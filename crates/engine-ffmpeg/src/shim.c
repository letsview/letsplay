// FFmpeg 의 구조체는 판마다 모양이 달라 Rust 에서 직접 읽지 않는다. 필요한 것만 여기서 꺼낸다.
#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavfilter/buffersrc.h>
#include <libavformat/avformat.h>
#include <libavutil/display.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/mastering_display_metadata.h>
#include <libavutil/pixdesc.h>
#include <math.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>
#include <libswscale/swscale.h>

#define NEW_LAYOUT (LIBAVUTIL_VERSION_INT >= AV_VERSION_INT(57, 28, 100))

typedef struct {
    AVCodecContext *c;
    AVFrame *fr;
    double unit; // 시각 한 칸의 초
    int i;       // 스트림 번호. 음수 = 없음
} Part;

// 읽기(f), 영상(v, sws, 하드웨어, 필터), 소리(a, swr)를 스레드 하나씩이 맡는다. 서로의 것은 만지지 않는다
typedef struct {
    AVFormatContext *f;
    Part v, a;
    const AVCodec *soft; // 그래픽 카드 없이 풀 때 쓰는 것
    int live;
    AVBufferRef *card; // 풀어 줄 그래픽 카드. NULL = CPU 로 푼다
    enum AVPixelFormat card_fmt;
    int card_bad, missed; // 이것으로는 풀 수 없다, 잇달아 실패한 조각
    AVFilterGraph *weave; // 비월 주사(한 장에 두 순간이 한 줄씩 섞인 것) 풀기. 그런 그림이 나오면 만든다
    AVFilterContext *w_in, *w_out;
    int w_end, w_size[3];
    struct SwsContext *sws;
    struct SwrContext *swr;
    int in_rate, in_fmt, in_ch, rate, ch, room;
    float *out;
    double start;
} LpFf;

static int stop_asked(void *p) { return __atomic_load_n((int *)p, __ATOMIC_SEQ_CST); }

static void weave_close(LpFf *s) {
    avfilter_graph_free(&s->weave);
    s->w_end = 0;
}

void lpff_close(LpFf *s) {
    if (!s) return;
    weave_close(s);
    sws_freeContext(s->sws);
    swr_free(&s->swr);
    av_freep(&s->out);
    for (Part *p = &s->v; p; p = p == &s->v ? &s->a : NULL) {
        av_frame_free(&p->fr);
        avcodec_free_context(&p->c);
    }
    av_buffer_unref(&s->card);
    avformat_close_input(&s->f);
    free(s);
}

static enum AVPixelFormat pick_format(AVCodecContext *c, const enum AVPixelFormat *list) {
    LpFf *s = c->opaque;
    for (const enum AVPixelFormat *p = list; *p != AV_PIX_FMT_NONE; p++)
        if (*p == s->card_fmt) return *p;
    s->card_bad = 1; // 이 영상은 그래픽 카드가 못 푼다
    return avcodec_default_get_format(c, list);
}
static int coder_open(LpFf *s, Part *p, const AVCodec *dec) {
    int r, card = p == &s->v && s->card;
    AVStream *st = s->f->streams[p->i];
    if (!(p->c = avcodec_alloc_context3(dec))) return AVERROR(ENOMEM);
    if ((r = avcodec_parameters_to_context(p->c, st->codecpar)) < 0) return r;
    p->c->pkt_timebase = st->time_base;
    p->c->thread_count = s->live || card ? 1 : 0; // 여러 스레드로 풀면 그 수만큼 프레임이 밀린다
    if (s->live) p->c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    if (card) {
        p->c->opaque = s;
        p->c->get_format = pick_format;
        if (!(p->c->hw_device_ctx = av_buffer_ref(s->card))) return AVERROR(ENOMEM);
    }
    return avcodec_open2(p->c, dec, NULL);
}
// 이 코덱을 풀 줄 아는 그래픽 카드를 찾아 연다. 코덱마다 푸는 것이 여럿일 수 있다(AV1)
static int card_open(LpFf *s) {
    static const enum AVHWDeviceType kinds[] = {AV_HWDEVICE_TYPE_CUDA, AV_HWDEVICE_TYPE_VAAPI, AV_HWDEVICE_TYPE_VIDEOTOOLBOX, AV_HWDEVICE_TYPE_D3D11VA};
    for (size_t k = 0; k < sizeof kinds / sizeof *kinds; k++) {
        const AVCodec *dec;
        void *at = NULL;
        while ((dec = av_codec_iterate(&at))) {
            const AVCodecHWConfig *h;
            if (dec->id != s->soft->id || !av_codec_is_decoder(dec)) continue;
            for (int i = 0; (h = avcodec_get_hw_config(dec, i)); i++) {
                if (h->device_type != kinds[k] || !(h->methods & AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX)) continue;
                if (av_hwdevice_ctx_create(&s->card, kinds[k], NULL, NULL, 0) < 0) goto next;
                s->card_fmt = h->pix_fmt;
                if (coder_open(s, &s->v, dec) >= 0) return 1;
                avcodec_free_context(&s->v.c);
                av_buffer_unref(&s->card);
                goto next;
            }
        }
    next:;
    }
    return 0;
}
// 그래픽 카드로 풀다 안 되면 CPU 로 바꾼다
static void card_drop(LpFf *s) {
    AVCodecContext *old = s->v.c;
    AVBufferRef *card = s->card;
    s->card = NULL;
    s->card_bad = s->missed = 0;
    if (coder_open(s, &s->v, s->soft) < 0) {
        avcodec_free_context(&s->v.c);
        s->v.c = old; // 어차피 풀지 못한다
        s->card = card;
        return;
    }
    avcodec_free_context(&old);
    av_buffer_unref(&card);
}

static int part_open(LpFf *s, Part *p, enum AVMediaType kind, int want, int near, int card) {
    const AVCodec *dec = NULL;
    int r = p->i = av_find_best_stream(s->f, kind, want, near, (void *)&dec, 0);
    if (r < 0) return r;
    AVStream *st = s->f->streams[r];
    if (st->disposition & AV_DISPOSITION_ATTACHED_PIC) return p->i = AVERROR_STREAM_NOT_FOUND; // 음악 파일의 표지
    p->unit = av_q2d(st->time_base);
    if (!(p->fr = av_frame_alloc())) return p->i = AVERROR(ENOMEM);
    if (kind == AVMEDIA_TYPE_VIDEO) s->soft = dec;
    if (card && card_open(s)) return 0;
    if ((r = coder_open(s, p, dec)) < 0) return p->i = r;
    return 0;
}

// sound: 소리 트랙의 번호. -1 = 알아서, -2 = 없이
// card: 그래픽 카드로 풀 수 있으면 그렇게 한다
// stop: 0 이 아니게 되면 읽기를 그만둔다(닫을 때까지 살아 있어야 한다)
int lpff_open(const char *url, int live, int udp, int sound, int card, int *stop, LpFf **out) {
    LpFf *s = calloc(1, sizeof *s);
    AVDictionary *o = NULL;
    int r = AVERROR(ENOMEM);
    if (!s) return r;
    av_log_set_level(AV_LOG_QUIET); // 주소의 비밀번호가 로그에 찍히지 않게
    s->v.i = s->a.i = -1;
    s->live = live;
    if (!(s->f = avformat_alloc_context())) goto fail;
    s->f->interrupt_callback = (AVIOInterruptCB){stop_asked, stop};
    av_dict_set(&o, "tls_verify", "1", 0);
    if (live) {
        av_dict_set(&o, "rtsp_transport", udp ? "udp" : "tcp", 0);
        av_dict_set(&o, LIBAVFORMAT_VERSION_MAJOR < 59 ? "stimeout" : "timeout", "10000000", 0); // 마이크로초
        s->f->flags |= AVFMT_FLAG_NOBUFFER;
        s->f->max_analyze_duration = AV_TIME_BASE / 2;
    }
    r = avformat_open_input(&s->f, url, NULL, &o);
    av_dict_free(&o);
    if (r < 0) goto fail;
    if ((r = avformat_find_stream_info(s->f, NULL)) < 0) goto fail;
    r = part_open(s, &s->v, AVMEDIA_TYPE_VIDEO, -1, -1, card);
    if ((sound == -2 || part_open(s, &s->a, AVMEDIA_TYPE_AUDIO, sound, s->v.i, 0) < 0) && r < 0) goto fail; // 하나라도 있으면 된다
    for (unsigned k = 0; k < s->f->nb_streams; k++) // 쓰지 않는 것은 읽지 않는다
        if ((int)k != s->v.i && (int)k != s->a.i && s->f->streams[k]->codecpar->codec_type != AVMEDIA_TYPE_SUBTITLE) s->f->streams[k]->discard = AVDISCARD_ALL;
    s->start = s->f->start_time == AV_NOPTS_VALUE ? 0 : s->f->start_time / (double)AV_TIME_BASE;
    *out = s;
    return 0;
fail:
    lpff_close(s);
    return r;
}

double lpff_duration(LpFf *s) { return s->f->duration == AV_NOPTS_VALUE ? -1 : s->f->duration / (double)AV_TIME_BASE; }

int lpff_has(LpFf *s, int audio) { return (audio ? s->a.i : s->v.i) >= 0; }

AVFormatContext *lpff_format(LpFf *s) { return s->f; }
double lpff_start(LpFf *s) { return s->start; }
// i 번째 트랙. 돌려주는 것은 종류: 1 = 영상, 2 = 소리, 3 = 자막, 0 = 그 밖, -1 = 더 없음
int lpff_track(LpFf *s, int i, const char **title, const char **lang, const char **codec, int *used, int *first) {
    if (i >= (int)s->f->nb_streams) return -1;
    AVStream *st = s->f->streams[i];
    AVDictionaryEntry *e = av_dict_get(st->metadata, "title", NULL, 0);
    *title = e ? e->value : NULL;
    e = av_dict_get(st->metadata, "language", NULL, 0);
    *lang = e && strcmp(e->value, "und") ? e->value : NULL;
    *codec = avcodec_get_name(st->codecpar->codec_id);
    *used = i == s->v.i || i == s->a.i;
    *first = !!(st->disposition & (AV_DISPOSITION_DEFAULT | AV_DISPOSITION_FORCED));
    if (st->disposition & AV_DISPOSITION_ATTACHED_PIC) return 0;
    switch (st->codecpar->codec_type) {
    case AVMEDIA_TYPE_VIDEO: return 1;
    case AVMEDIA_TYPE_AUDIO: return 2;
    case AVMEDIA_TYPE_SUBTITLE: return 3;
    default: return 0;
    }
}

// 다음 조각. 1 = 영상, 2 = 소리, 3 = 자막(stream 번째), 0 = 끝, 음수 = 오류. at 은 그 조각의 시각(모르면 -1)
int lpff_read(LpFf *s, AVPacket **out, double *at, int *size, int *stream) {
    AVPacket *k = av_packet_alloc();
    if (!k) return AVERROR(ENOMEM);
    for (;;) {
        int r = av_read_frame(s->f, k);
        if (r < 0) {
            av_packet_free(&k);
            return r == AVERROR_EOF ? 0 : r;
        }
        int v = k->stream_index == s->v.i;
        int sub = s->f->streams[k->stream_index]->codecpar->codec_type == AVMEDIA_TYPE_SUBTITLE;
        *stream = k->stream_index;
        if (v || sub || k->stream_index == s->a.i) {
            int64_t t = k->dts == AV_NOPTS_VALUE ? k->pts : k->dts;
            *at = t == AV_NOPTS_VALUE ? -1 : t * (v ? s->v.unit : s->a.unit) - s->start;
            *size = k->size;
            *out = k;
            return v ? 1 : sub ? 3 : 2;
        }
        av_packet_unref(k);
    }
}
void lpff_packet_free(AVPacket *k) { av_packet_free(&k); }

// 자리를 옮길 수 있나. HTTP 서버가 이어받기를 모르면 안 된다(조각으로 나뉜 HLS·DASH 는 상관없다)
int lpff_seekable(LpFf *s) {
    const char *n = s->f->iformat->name;
    return !s->f->pb || (s->f->pb->seekable & AVIO_SEEKABLE_NORMAL) || strstr(n, "hls") || strstr(n, "dash");
}
// t 초나 그 바로 앞의 그림부터 읽게 한다
int lpff_seek(LpFf *s, double t) {
    int64_t at = (int64_t)((t + s->start) * AV_TIME_BASE);
    return avformat_seek_file(s->f, -1, INT64_MIN, at, at, 0);
}

// 조각을 넣는다. NULL = 끝. 깨진 조각은 건너뛴다
void lpff_send(LpFf *s, int audio, AVPacket *k) {
    int r = avcodec_send_packet(audio ? s->a.c : s->v.c, k);
    if (audio || !s->card) return;
    if (r < 0 && r != AVERROR(EAGAIN) && r != AVERROR_EOF && ++s->missed >= 10) s->card_bad = 1;
    if (!s->card_bad) return;
    card_drop(s);
    avcodec_send_packet(s->v.c, k); // 첫 조각에서 바뀌므로 대개 빠지는 그림이 없다
}
void lpff_flush(LpFf *s, int audio) {
    avcodec_flush_buffers(audio ? s->a.c : s->v.c);
    if (audio) swr_free(&s->swr);
    else weave_close(s);
}

// 그래픽 카드에 있는 그림을 보통 메모리로. 화면과 메모리째 나눠 쓰면 드라이버에 따라 서로 기다리느라 멈춘다
static int fetch(LpFf *s) {
    AVFrame *f = s->v.fr, *m;
    int r;
    if (!s->card || f->format != s->card_fmt) return 0;
    if (!(m = av_frame_alloc())) return AVERROR(ENOMEM);
    if ((r = av_hwframe_transfer_data(m, f, 0)) >= 0 && (r = av_frame_copy_props(m, f)) >= 0) {
        av_frame_unref(f);
        av_frame_move_ref(f, m);
    } else s->card_bad = 1;
    av_frame_free(&m);
    return r;
}

static int interlaced(const AVFrame *f) {
#if LIBAVUTIL_VERSION_INT >= AV_VERSION_INT(58, 7, 100)
    return !!(f->flags & AV_FRAME_FLAG_INTERLACED);
#else
    return f->interlaced_frame;
#endif
}
// 순간마다 한 장씩, 초당 두 배로 낸다. 섞이지 않은 그림은 그대로 지나간다
static int weave_open(LpFf *s, const AVFrame *f) {
    char a[200];
    AVRational u = s->f->streams[s->v.i]->time_base;
    AVFilterContext *w;
    int r = AVERROR(ENOMEM);
    snprintf(a, sizeof a, "video_size=%dx%d:pix_fmt=%d:time_base=%d/%d", f->width, f->height, f->format, u.num, u.den);
    if (!(s->weave = avfilter_graph_alloc())) return r;
    if ((r = avfilter_graph_create_filter(&s->w_in, avfilter_get_by_name("buffer"), "in", a, NULL, s->weave)) < 0 ||
        (r = avfilter_graph_create_filter(&w, avfilter_get_by_name("bwdif"), "w", "mode=send_field:deint=interlaced", NULL, s->weave)) < 0 ||
        (r = avfilter_graph_create_filter(&s->w_out, avfilter_get_by_name("buffersink"), "out", NULL, NULL, s->weave)) < 0 ||
        (r = avfilter_link(s->w_in, 0, w, 0)) < 0 || (r = avfilter_link(w, 0, s->w_out, 0)) < 0 || (r = avfilter_graph_config(s->weave, NULL)) < 0) {
        weave_close(s);
        return r;
    }
    s->w_size[0] = f->width, s->w_size[1] = f->height, s->w_size[2] = f->format;
    return 0;
}

// 풀린 그림을 하나 꺼낸다. 1 = 있음, 0 = 조각이 더 필요하거나 끝
int lpff_picture(LpFf *s, double *pts) {
    AVFrame *f = s->v.fr;
    double unit = s->v.unit;
    for (;;) {
        if (s->weave) {
            int r = av_buffersink_get_frame(s->w_out, f);
            if (r >= 0) {
                unit = av_q2d(av_buffersink_get_time_base(s->w_out));
                break;
            }
            if (r == AVERROR_EOF) return 0;
        }
        int r = avcodec_receive_frame(s->v.c, f);
        if (r == AVERROR_EOF && s->weave && !s->w_end) {
            s->w_end = 1;
            if (av_buffersrc_add_frame(s->w_in, NULL) < 0) return 0;
            continue;
        }
        if (r < 0) return 0;
        s->missed = 0;
        f->pts = f->best_effort_timestamp;
        if (!s->weave && !interlaced(f)) break;
        if (fetch(s) < 0) continue;
        if (s->weave && (s->w_size[0] != f->width || s->w_size[1] != f->height || s->w_size[2] != f->format)) weave_close(s);
        if (!s->weave && weave_open(s, f) < 0) break; // 섞인 채로라도 보인다
        if (av_buffersrc_add_frame(s->w_in, f) < 0) weave_close(s);
    }
    *pts = f->pts == AV_NOPTS_VALUE ? -1 : f->pts * unit - s->start;
    return 1;
}
// 시계 방향으로 90도씩 돌려 보일 횟수
static int turns(AVStream *st) {
    const int32_t *m = NULL;
#if LIBAVFORMAT_VERSION_INT >= AV_VERSION_INT(60, 15, 100)
    const AVPacketSideData *d = av_packet_side_data_get(st->codecpar->coded_side_data, st->codecpar->nb_coded_side_data, AV_PKT_DATA_DISPLAYMATRIX);
    if (d && d->size >= 9 * sizeof *m) m = (const int32_t *)d->data;
#else
    m = (const int32_t *)av_stream_get_side_data(st, AV_PKT_DATA_DISPLAYMATRIX, NULL);
#endif
    double a = m ? av_display_rotation_get(m) : 0; // 반시계 방향
    return isnan(a) ? 0 : ((int)lround(-a / 90) % 4 + 4) % 4;
}

// 방금 꺼낸 그림의 모양. lib.rs 의 Shape 과 같아야 한다
typedef struct {
    int w, h, shown[3]; // shown = 보일 때의 폭과 높이, 돌릴 횟수
    int planes;         // 0 = 그대로 줄 수 없어 RGBA 로 바꿔 준다
    int pw[3], ph[3], channels[3], bytes, depth, shift, sub[2];
    int matrix, full, curve, primaries, chroma; // 국제 표준(H.273)의 번호
    double peak;                                // 가장 밝은 곳의 밝기(nit). 0 = 모름
    const char *card;
} LpShape;

static int as_is(const AVFrame *f, LpShape *o) {
    const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(f->format);
    if (!d || d->flags & (AV_PIX_FMT_FLAG_RGB | AV_PIX_FMT_FLAG_PAL | AV_PIX_FMT_FLAG_BITSTREAM | AV_PIX_FMT_FLAG_HWACCEL | AV_PIX_FMT_FLAG_FLOAT | AV_PIX_FMT_FLAG_BAYER)) return 0;
    const AVComponentDescriptor *c = d->comp;
    int n = av_pix_fmt_count_planes(f->format), b = c->depth + c->shift > 8 ? 2 : 1;
    if ((b == 2 && d->flags & AV_PIX_FMT_FLAG_BE) || c->step != b || c->offset || o->matrix == AVCOL_SPC_RGB || o->matrix == AVCOL_SPC_YCGCO) return 0;
    if (d->nb_components == 1) n = 1;
    else if (d->nb_components != 3) return 0;
    else if (n == 3 && (c[1].plane != 1 || c[1].step != b || c[2].step != b)) return 0;
    else if (n == 2 && (c[1].plane != 1 || c[2].plane != 1 || c[1].step != 2 * b || c[1].offset || c[2].offset != b)) return 0;
    else if (n < 2) return 0;
    for (int i = 0; i < n; i++) {
        o->pw[i] = i ? AV_CEIL_RSHIFT(f->width, d->log2_chroma_w) : f->width;
        o->ph[i] = i ? AV_CEIL_RSHIFT(f->height, d->log2_chroma_h) : f->height;
        o->channels[i] = i && n == 2 ? 2 : 1;
    }
    o->bytes = b;
    o->depth = c->depth;
    o->shift = c->shift;
    o->sub[0] = d->log2_chroma_w;
    o->sub[1] = d->log2_chroma_h;
    return n;
}
static double peak(const AVFrame *f) {
    double most = 0;
    AVFrameSideData *d = av_frame_get_side_data(f, AV_FRAME_DATA_MASTERING_DISPLAY_METADATA);
    if (d && ((AVMasteringDisplayMetadata *)d->data)->has_luminance) most = av_q2d(((AVMasteringDisplayMetadata *)d->data)->max_luminance);
    d = av_frame_get_side_data(f, AV_FRAME_DATA_CONTENT_LIGHT_LEVEL);
    double cll = d ? ((AVContentLightMetadata *)d->data)->MaxCLL : 0;
    return cll > 0 && (cll < most || !(most > 0)) ? cll : most;
}
// 담을 자리의 크기. 0 = 이 그림은 버린다, 음수 = 오류
int64_t lpff_shape(LpFf *s, LpShape *o) {
    AVFrame *f = s->v.fr;
    AVStream *st = s->f->streams[s->v.i];
    memset(o, 0, sizeof *o);
    if (fetch(s) < 0) return 0;
    if (s->card) o->card = av_hwdevice_get_type_name(((AVHWDeviceContext *)s->card->data)->type);
    int w = o->w = f->width, h = o->h = f->height;
    AVRational r = av_guess_sample_aspect_ratio(s->f, st, f);
    double k = r.num > 0 && r.den > 0 ? av_q2d(r) : 1;
    if (k < 0.05 || k > 20) k = 1; // 잘못 적힌 값
    int sw = k > 1 ? (int)lround(w * k) : w, sh = k < 1 ? (int)lround(h / k) : h; // 늘이기만 한다
    o->shown[2] = turns(st);
    o->shown[0] = o->shown[2] % 2 ? sh : sw;
    o->shown[1] = o->shown[2] % 2 ? sw : sh;
    o->matrix = f->colorspace;
    o->full = f->color_range == AVCOL_RANGE_JPEG || !strncmp(av_get_pix_fmt_name(f->format), "yuvj", 4);
    o->curve = f->color_trc;
    o->primaries = f->color_primaries;
    o->chroma = f->chroma_location;
    o->peak = peak(f);
    if (!(o->planes = as_is(f, o))) return (int64_t)w * h * 4;
    int64_t size = 0;
    for (int i = 0; i < o->planes; i++) size += (int64_t)o->pw[i] * o->ph[i] * o->channels[i] * o->bytes;
    return size;
}
static int rgba(LpFf *s, uint8_t *buf);
// 판을 차례로, 줄 사이 빈칸 없이 담는다
int lpff_copy(LpFf *s, const LpShape *o, uint8_t *buf) {
    if (!o->planes) return rgba(s, buf);
    for (int i = 0; i < o->planes; i++) {
        int line = o->pw[i] * o->channels[i] * o->bytes;
        av_image_copy_plane(buf, line, s->v.fr->data[i], s->v.fr->linesize[i], line, o->ph[i]);
        buf += (int64_t)line * o->ph[i];
    }
    return 0;
}

void lpff_sound_format(LpFf *s, int rate, int ch) {
    s->rate = rate;
    s->ch = ch;
}
static int resampler(LpFf *s, AVFrame *f, int ch) {
    swr_free(&s->swr);
#if NEW_LAYOUT
    int r;
    AVChannelLayout to, from;
    av_channel_layout_default(&to, s->ch);
    if (f->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) av_channel_layout_default(&from, f->ch_layout.nb_channels);
    else if ((r = av_channel_layout_copy(&from, &f->ch_layout)) < 0) return r;
    r = swr_alloc_set_opts2(&s->swr, &to, AV_SAMPLE_FMT_FLT, s->rate, &from, f->format, f->sample_rate, 0, NULL);
    av_channel_layout_uninit(&to);
    av_channel_layout_uninit(&from);
    if (r < 0) return r;
#else
    int64_t from = f->channel_layout ? (int64_t)f->channel_layout : av_get_default_channel_layout(f->channels);
    s->swr = swr_alloc_set_opts(NULL, av_get_default_channel_layout(s->ch), AV_SAMPLE_FMT_FLT, s->rate, from, f->format, f->sample_rate, 0, NULL);
#endif
    if (!s->swr) return AVERROR(ENOMEM);
    if (ch == 1 && s->ch >= 2 && s->ch <= 64) {
        double both[64] = {1, 1}; // 모노는 양쪽에 그대로. 맡겨 두면 3dB 작아진다
        swr_set_matrix(s->swr, both, 1);
    }
    return swr_init(s->swr);
}
// 풀린 소리를 장치의 모양으로. 돌려주는 것은 채널마다의 표본 수. 0 = 조각이 더 필요하거나 끝
int lpff_sound(LpFf *s, float **out, double *pts) {
    AVFrame *f = s->a.fr;
    for (;;) {
        if (avcodec_receive_frame(s->a.c, f) < 0) return 0;
#if NEW_LAYOUT
        int ch = f->ch_layout.nb_channels;
#else
        int ch = f->channels;
#endif
        if (!s->swr || s->in_rate != f->sample_rate || s->in_fmt != f->format || s->in_ch != ch) {
            s->in_rate = f->sample_rate;
            s->in_fmt = f->format;
            s->in_ch = ch;
            if (resampler(s, f, ch) < 0) {
                swr_free(&s->swr);
                continue;
            }
        }
        *pts = f->best_effort_timestamp == AV_NOPTS_VALUE ? -1 : f->best_effort_timestamp * s->a.unit - s->start - swr_get_delay(s->swr, 1000000) / 1e6;
        int n = swr_get_out_samples(s->swr, f->nb_samples);
        if (n > s->room) {
            av_freep(&s->out);
            s->room = 0;
            if (!(s->out = av_malloc_array(n, sizeof(float) * s->ch))) return 0;
            s->room = n;
        }
        n = swr_convert(s->swr, (uint8_t **)&s->out, s->room, (const uint8_t **)f->extended_data, f->nb_samples);
        if (n > 0) {
            *out = s->out;
            return n;
        }
    }
}

// 드문 모양(RGB, 팔레트 …)은 여기서 바꾼다
static int rgba(LpFf *s, uint8_t *buf) {
    AVFrame *f = s->v.fr;
    s->sws = sws_getCachedContext(s->sws, f->width, f->height, f->format, f->width, f->height, AV_PIX_FMT_RGBA, SWS_BILINEAR, NULL, NULL, NULL);
    if (!s->sws) return AVERROR(EINVAL);
    int cs = f->colorspace == AVCOL_SPC_UNSPECIFIED ? (f->height >= 720 ? SWS_CS_ITU709 : SWS_CS_ITU601) : (int)f->colorspace;
    sws_setColorspaceDetails(s->sws, sws_getCoefficients(cs), f->color_range == AVCOL_RANGE_JPEG, sws_getCoefficients(SWS_CS_DEFAULT), 1, 0, 1 << 16, 1 << 16);
    uint8_t *dst[4] = {buf};
    int line[4] = {f->width * 4};
    return sws_scale(s->sws, (const uint8_t *const *)f->data, f->linesize, 0, f->height, dst, line);
}

void lpff_error(int code, char *buf, int n) { av_strerror(code, buf, n); }
int lpff_is_auth_error(int c) { return c == AVERROR_HTTP_UNAUTHORIZED; }
int lpff_is_format_error(int c) { return c == AVERROR_INVALIDDATA || c == AVERROR_STREAM_NOT_FOUND || c == AVERROR_DECODER_NOT_FOUND || c == AVERROR_DEMUXER_NOT_FOUND; }
