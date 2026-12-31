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
    AVFilterGraph *level; // 소리 고르기. 앞을 미리 듣느라 1초 남짓을 붙들고 있다
    AVFilterContext *l_in, *l_out;
    AVFrame *l_wait;      // 앞의 것이 다 나온 뒤에 넣을 소리
    int l_end;
    int64_t l_next, l_put, l_got; // 다음에 넣을 시각, 넣은 것과 꺼낸 것(표본 수)
    double start;
} LpFf;

static int stop_asked(void *p) { return __atomic_load_n((int *)p, __ATOMIC_SEQ_CST); }

static void weave_close(LpFf *s) {
    avfilter_graph_free(&s->weave);
    s->w_end = 0;
}

static void level_close(LpFf *s) {
    avfilter_graph_free(&s->level);
    s->l_end = 0;
    s->l_put = s->l_got = 0;
}

void lpff_close(LpFf *s) {
    if (!s) return;
    weave_close(s);
    level_close(s);
    av_frame_free(&s->l_wait);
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

static const char *ca; // 인증서 목록. NULL = FFmpeg 이 아는 자리
void lpff_ca(const char *path) { __atomic_store_n(&ca, path, __ATOMIC_SEQ_CST); }
// 서버의 인증서를 확인하게 한다. FFmpeg 은 기본이 꺼짐이다
void lpff_tls(AVDictionary **o) {
    const char *f = __atomic_load_n(&ca, __ATOMIC_SEQ_CST);
    av_dict_set(o, "tls_verify", "1", 0);
    if (f) av_dict_set(o, "ca_file", f, 0);
}
// HLS·DASH 의 조각과 열쇠도 여기를 지난다. FFmpeg 은 위의 설정을 거기까지 넘기지 않는다
static int (*open_default)(AVFormatContext *, AVIOContext **, const char *, int, AVDictionary **);
static int open_checked(AVFormatContext *f, AVIOContext **io, const char *url, int flags, AVDictionary **o) {
    AVDictionary *mine = NULL;
    if (!o) o = &mine;
    lpff_tls(o);
    int r = open_default(f, io, url, flags, o);
    av_dict_free(&mine);
    return r;
}
static AVFormatContext *new_input(int *stop) {
    AVFormatContext *f = avformat_alloc_context();
    if (!f) return NULL;
    __atomic_store_n(&open_default, f->io_open, __ATOMIC_SEQ_CST); // 늘 같은 것이다
    f->io_open = open_checked;
    f->interrupt_callback = (AVIOInterruptCB){stop_asked, stop};
    return f;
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
    if (!(s->f = new_input(stop))) goto fail;
    lpff_tls(&o);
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

// 파일에 적힌 것을 하나씩 알린다. i 는 스트림 번호, 파일 전체의 것은 -1. 꼬리표의 이름은 앞에 '#' 이 붙는다
typedef void (*LpSay)(void *to, int i, const char *key, const char *value);
static void say_number(LpSay say, void *to, int i, const char *key, double v) {
    char b[32];
    if (!(v > 0)) return;
    snprintf(b, sizeof b, v == floor(v) ? "%.0f" : "%.3f", v);
    say(to, i, key, b);
}
static void say_tags(LpSay say, void *to, const AVDictionary *d) {
    for (AVDictionaryEntry *e = NULL; (e = av_dict_get(d, "", e, AV_DICT_IGNORE_SUFFIX));) {
        char k[64];
        snprintf(k, sizeof k, "#%s", e->key);
        say(to, -1, k, e->value);
    }
}
void lpff_details(LpFf *s, LpSay say, void *to) {
    say(to, -1, "format", s->f->iformat->name);
    if (s->f->pb) say_number(say, to, -1, "bytes", (double)avio_size(s->f->pb));
    say_number(say, to, -1, "bitrate", (double)s->f->bit_rate);
    say_tags(say, to, s->f->metadata);
    for (int i = 0; i < (int)s->f->nb_streams; i++) {
        AVStream *st = s->f->streams[i];
        AVCodecParameters *p = st->codecpar;
        int video = p->codec_type == AVMEDIA_TYPE_VIDEO;
        if ((!video && p->codec_type != AVMEDIA_TYPE_AUDIO) || st->disposition & AV_DISPOSITION_ATTACHED_PIC) continue;
        if (!strcmp(s->f->iformat->name, "ogg")) say_tags(say, to, st->metadata); // Ogg 는 꼬리표를 스트림에 적는다
        say(to, i, video ? "video" : "audio", avcodec_get_name(p->codec_id));
        const char *profile = avcodec_profile_name(p->codec_id, p->profile);
        if (profile) say(to, i, "profile", profile);
        AVDictionaryEntry *bps = av_dict_get(st->metadata, "BPS", NULL, 0); // MKV 는 여기에 적기도 한다
        say_number(say, to, i, "bitrate", p->bit_rate > 0 ? (double)p->bit_rate : bps ? atof(bps->value) : 0);
        if (video) {
            const AVPixFmtDescriptor *d = av_pix_fmt_desc_get(p->format);
            say_number(say, to, i, "width", p->width);
            say_number(say, to, i, "height", p->height);
            say_number(say, to, i, "fps", st->avg_frame_rate.den ? av_q2d(st->avg_frame_rate) : 0);
            if (d) say_number(say, to, i, "depth", d->comp[0].depth);
            if (p->color_trc == AVCOL_TRC_SMPTE2084) say(to, i, "hdr", "PQ");
            if (p->color_trc == AVCOL_TRC_ARIB_STD_B67) say(to, i, "hdr", "HLG");
            continue;
        }
        char l[128] = "";
        say_number(say, to, i, "rate", p->sample_rate);
#if NEW_LAYOUT
        AVChannelLayout from = p->ch_layout, known = {0};
        if (from.order == AV_CHANNEL_ORDER_UNSPEC) {
            av_channel_layout_default(&known, from.nb_channels);
            from = known;
        }
        if (from.nb_channels > 0) av_channel_layout_describe(&from, l, sizeof l);
        av_channel_layout_uninit(&known);
#else
        if (p->channels > 0) av_get_channel_layout_string(l, sizeof l, p->channels, p->channel_layout ? p->channel_layout : (uint64_t)av_get_default_channel_layout(p->channels));
#endif
        if (*l) say(to, i, "channels", l);
    }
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
    if (audio) {
        swr_free(&s->swr);
        level_close(s);
        av_frame_free(&s->l_wait);
    } else weave_close(s);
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
static int level_open(LpFf *s, const char *how) {
    char a[200], l[64];
    AVFilterContext *w, *t;
    int r;
#if NEW_LAYOUT
    AVChannelLayout to;
    av_channel_layout_default(&to, s->ch);
    av_channel_layout_describe(&to, l, sizeof l);
    av_channel_layout_uninit(&to);
#else
    snprintf(l, sizeof l, "0x%llx", (unsigned long long)av_get_default_channel_layout(s->ch));
#endif
    snprintf(a, sizeof a, "sample_rate=%d:sample_fmt=flt:channel_layout=%s:time_base=1/%d", s->rate, l, s->rate);
    if (!(s->level = avfilter_graph_alloc())) return AVERROR(ENOMEM);
    s->level->nb_threads = 1;
    const char *args = strchr(how, '=');
    char name[32];
    snprintf(name, sizeof name, "%.*s", args ? (int)(args - how) : (int)strlen(how), how);
    if ((r = avfilter_graph_create_filter(&s->l_in, avfilter_get_by_name("abuffer"), "in", a, NULL, s->level)) < 0 ||
        (r = avfilter_graph_create_filter(&w, avfilter_get_by_name(name), "l", args ? args + 1 : NULL, NULL, s->level)) < 0 ||
        (r = avfilter_graph_create_filter(&t, avfilter_get_by_name("aformat"), "f", "sample_fmts=flt", NULL, s->level)) < 0 ||
        (r = avfilter_graph_create_filter(&s->l_out, avfilter_get_by_name("abuffersink"), "out", NULL, NULL, s->level)) < 0 ||
        (r = avfilter_link(s->l_in, 0, w, 0)) < 0 || (r = avfilter_link(w, 0, t, 0)) < 0 || (r = avfilter_link(t, 0, s->l_out, 0)) < 0 ||
        (r = avfilter_graph_config(s->level, NULL)) < 0)
        level_close(s);
    return r;
}
// 붙들고 있는 것을 모두 내보내게 한다. lpff_sound 로 꺼낸다
void lpff_level_end(LpFf *s) {
    if (!s->level || s->l_end) return;
    s->l_end = 1;
    if (av_buffersrc_add_frame(s->l_in, NULL) < 0) level_close(s);
}
// 붙들고 있는 초
double lpff_level_held(LpFf *s) { return s->level ? (double)(s->l_put - s->l_got) / s->rate : 0; }

static int room(LpFf *s, int n) {
    if (n <= s->room) return 0;
    av_freep(&s->out);
    s->room = 0;
    if (!(s->out = av_malloc_array(n, sizeof(float) * s->ch))) return AVERROR(ENOMEM);
    s->room = n;
    return 0;
}
// s->out 의 소리를 필터에 넣을 모양으로
static AVFrame *wrap(LpFf *s, int n, double pts) {
    AVFrame *f = av_frame_alloc();
    if (!f) return NULL;
    f->format = AV_SAMPLE_FMT_FLT;
    f->sample_rate = s->rate;
    f->nb_samples = n;
#if NEW_LAYOUT
    av_channel_layout_default(&f->ch_layout, s->ch);
#else
    f->channel_layout = av_get_default_channel_layout(s->ch);
    f->channels = s->ch;
#endif
    if (av_frame_get_buffer(f, 0) < 0) {
        av_frame_free(&f);
        return NULL;
    }
    memcpy(f->data[0], s->out, sizeof(float) * s->ch * n);
    f->pts = pts == -1 ? (s->level ? s->l_next : AV_NOPTS_VALUE) : llrint(pts * s->rate);
    return f;
}
// 고르기에서 나온 것. 1 이상 = 표본 수, 0 = 더 넣어야 한다
static int leveled(LpFf *s, const char *how, float **out, double *pts) {
    AVFrame *f = s->a.fr;
    for (;;) {
        if (s->level) {
            int r = av_buffersink_get_frame(s->l_out, f);
            if (r >= 0) {
                int n = f->nb_samples;
                *pts = f->pts == AV_NOPTS_VALUE ? -1 : (double)f->pts / s->rate;
                s->l_got += n;
                if (n <= 0) continue;
                if (room(s, n) < 0) return 0;
                memcpy(s->out, f->data[0], sizeof(float) * s->ch * n);
                *out = s->out;
                return n;
            }
            if (r != AVERROR(EAGAIN)) level_close(s);
            else if (!s->l_wait) return 0;
        }
        AVFrame *k = s->l_wait;
        if (!k) return 0;
        // 시각이 건너뛰면 필터는 모르고 이어 붙인다. 앞의 것을 비우고 새로 시작한다
        if (s->level && !s->l_end && k->pts != AV_NOPTS_VALUE && s->l_next != AV_NOPTS_VALUE && llabs(k->pts - s->l_next) > s->rate / 20) {
            lpff_level_end(s);
            continue;
        }
        s->l_wait = NULL;
        int n = k->nb_samples;
        int64_t next = k->pts == AV_NOPTS_VALUE ? k->pts : k->pts + n;
        if ((!s->level && (!how || level_open(s, how) < 0)) || av_buffersrc_add_frame_flags(s->l_in, k, AV_BUFFERSRC_FLAG_KEEP_REF) < 0) {
            // 껐거나 고르지 못하면 있는 그대로 — 소리가 사라지는 것보다 낫다
            level_close(s);
            int bad = room(s, n);
            if (!bad) memcpy(s->out, k->data[0], sizeof(float) * s->ch * n);
            av_frame_free(&k);
            if (bad) return 0;
            *out = s->out;
            *pts = next == AV_NOPTS_VALUE ? -1 : (double)(next - n) / s->rate;
            return n;
        }
        av_frame_free(&k);
        s->l_next = next;
        s->l_put += n;
    }
}

// 풀린 소리를 장치의 모양으로. 돌려주는 것은 채널마다의 표본 수. 0 = 조각이 더 필요하거나 끝.
// how = 소리를 고르게 하는 필터, NULL = 그대로
int lpff_sound(LpFf *s, const char *how, float **out, double *pts) {
    AVFrame *f = s->a.fr;
    if (!how) lpff_level_end(s);
    for (;;) {
        int got = leveled(s, how, out, pts);
        if (got) return got;
        got = avcodec_receive_frame(s->a.c, f);
        if (got == AVERROR_EOF && s->level) {
            lpff_level_end(s);
            continue;
        }
        if (got < 0) return 0;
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
        if (room(s, n) < 0) return 0;
        n = swr_convert(s->swr, (uint8_t **)&s->out, s->room, (const uint8_t **)f->extended_data, f->nb_samples);
        if (n <= 0 || (how && (s->l_wait = wrap(s, n, *pts)))) continue;
        *out = s->out;
        return n;
    }
}

// 필터를 지나온 소리에 붙은 결과를 읽는다. 값은 앞의 것을 모두 셈한 것이라 마지막 것만 남으면 된다
static int measured(AVFilterContext *out, AVFrame *f, double *lufs, double *peak) {
    int n = 0;
    while (av_buffersink_get_frame(out, f) >= 0) {
        AVDictionaryEntry *e = av_dict_get(f->metadata, "lavfi.r128.I", NULL, 0);
        if (e) *lufs = strtod(e->value, NULL), n = 1;
        for (e = NULL; (e = av_dict_get(f->metadata, "lavfi.r128.sample_peaks_ch", e, AV_DICT_IGNORE_SUFFIX));) *peak = fmax(*peak, strtod(e->value, NULL));
        av_frame_unref(f);
    }
    return n;
}
static int meter_open(AVFilterGraph *g, const AVFrame *f, const char *how, AVFilterContext **in, AVFilterContext **out) {
    char a[256], l[128], all[256];
    AVFilterInOut *i = NULL, *o = NULL;
    int r;
#if NEW_LAYOUT
    int ch = f->ch_layout.nb_channels;
    AVChannelLayout from;
    if (f->ch_layout.order == AV_CHANNEL_ORDER_UNSPEC) av_channel_layout_default(&from, ch);
    else if ((r = av_channel_layout_copy(&from, &f->ch_layout)) < 0) return r;
    av_channel_layout_describe(&from, l, sizeof l);
    av_channel_layout_uninit(&from);
#else
    int ch = f->channels;
    snprintf(l, sizeof l, "0x%llx", f->channel_layout ? (unsigned long long)f->channel_layout : (unsigned long long)av_get_default_channel_layout(ch));
#endif
    snprintf(a, sizeof a, "sample_rate=%d:sample_fmt=%d:channel_layout=%s:time_base=1/%d", f->sample_rate, f->format, l, f->sample_rate);
    // 모노는 양쪽에서 그대로 난다. 맡겨 두면 3dB 작아진다
    snprintf(all, sizeof all, "[in]%s,%s[out]", ch == 1 ? "pan=stereo|c0=c0|c1=c0" : "aformat=sample_fmts=flt:channel_layouts=stereo", how);
    g->nb_threads = 1;
    if ((r = avfilter_graph_create_filter(in, avfilter_get_by_name("abuffer"), "src", a, NULL, g)) < 0 ||
        (r = avfilter_graph_create_filter(out, avfilter_get_by_name("abuffersink"), "sink", NULL, NULL, g)) < 0) return r;
    if (!(o = avfilter_inout_alloc()) || !(i = avfilter_inout_alloc())) r = AVERROR(ENOMEM);
    else {
        *o = (AVFilterInOut){av_strdup("in"), *in, 0, NULL};
        *i = (AVFilterInOut){av_strdup("out"), *out, 0, NULL};
        if ((r = avfilter_graph_parse_ptr(g, all, &i, &o, NULL)) >= 0) r = avfilter_graph_config(g, NULL);
    }
    avfilter_inout_free(&i);
    avfilter_inout_free(&o);
    return r;
}
// 파일의 소리를 끝까지 풀어 크기를 잰다. 재생할 때 저절로 고르는 소리 트랙으로. 1 = 쟀다, 0 이하 = 못 쟀거나 그만뒀다
int lpff_measure(const char *url, const char *how, int *stop, double *lufs, double *peak) {
    AVFormatContext *f = new_input(stop);
    AVPacket *k = av_packet_alloc();
    AVFrame *fr = av_frame_alloc(), *res = av_frame_alloc();
    AVCodecContext *c = NULL;
    AVFilterGraph *g = NULL;
    AVFilterContext *in = NULL, *out = NULL;
    const AVCodec *dec = NULL;
    int r = AVERROR(ENOMEM), i, got = 0, rate = 0, fmt = 0, ch = 0;
    av_log_set_level(AV_LOG_QUIET);
    if (!f || !k || !fr || !res) goto end;
    if ((r = avformat_open_input(&f, url, NULL, NULL)) < 0 || (r = avformat_find_stream_info(f, NULL)) < 0) goto end;
    if ((r = i = av_find_best_stream(f, AVMEDIA_TYPE_AUDIO, -1, av_find_best_stream(f, AVMEDIA_TYPE_VIDEO, -1, -1, NULL, 0), (void *)&dec, 0)) < 0) goto end;
    for (unsigned n = 0; n < f->nb_streams; n++)
        if ((int)n != i) f->streams[n]->discard = AVDISCARD_ALL;
    r = AVERROR(ENOMEM);
    if (!(c = avcodec_alloc_context3(dec))) goto end;
    if ((r = avcodec_parameters_to_context(c, f->streams[i]->codecpar)) < 0) goto end;
    c->thread_count = 1;
    if ((r = avcodec_open2(c, dec, NULL)) < 0) goto end;
    for (int more = 1; more;) {
        if (stop_asked(stop)) {
            got = 0;
            break;
        }
        more = av_read_frame(f, k) >= 0;
        if (more && k->stream_index != i) {
            av_packet_unref(k);
            continue;
        }
        avcodec_send_packet(c, more ? k : NULL); // 깨진 조각은 건너뛴다
        av_packet_unref(k);
        while (avcodec_receive_frame(c, fr) >= 0) {
#if NEW_LAYOUT
            int now = fr->ch_layout.nb_channels;
#else
            int now = fr->channels;
#endif
            if (!g) {
                rate = fr->sample_rate, fmt = fr->format, ch = now;
                if (!(g = avfilter_graph_alloc()) || (r = meter_open(g, fr, how, &in, &out)) < 0) goto end;
            }
            fr->pts = AV_NOPTS_VALUE;
            // 도중에 모양이 바뀌는 드문 것은 그 부분을 빼고 잰다
            if (fr->sample_rate == rate && fr->format == fmt && now == ch && av_buffersrc_add_frame(in, fr) >= 0) got |= measured(out, res, lufs, peak);
            av_frame_unref(fr);
        }
    }
    if (g && got && av_buffersrc_add_frame(in, NULL) >= 0) measured(out, res, lufs, peak);
    if (stop_asked(stop)) got = 0;
    r = got;
end:
    avfilter_graph_free(&g);
    avcodec_free_context(&c);
    av_frame_free(&fr);
    av_frame_free(&res);
    av_packet_free(&k);
    avformat_close_input(&f);
    return r;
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
