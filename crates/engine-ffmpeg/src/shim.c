// FFmpeg 의 구조체는 판마다 모양이 달라 Rust 에서 직접 읽지 않는다. 필요한 것만 여기서 꺼낸다.
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/display.h>
#include <math.h>
#include <libavutil/imgutils.h>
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

// 읽기(f), 영상(v, sws), 소리(a, swr)를 스레드 하나씩이 맡는다. 서로의 것은 만지지 않는다
typedef struct {
    AVFormatContext *f;
    Part v, a;
    struct SwsContext *sws;
    struct SwrContext *swr;
    int in_rate, in_fmt, in_ch, rate, ch, room;
    float *out;
    double start;
} LpFf;

static int stop_asked(void *p) { return __atomic_load_n((int *)p, __ATOMIC_SEQ_CST); }

void lpff_close(LpFf *s) {
    if (!s) return;
    sws_freeContext(s->sws);
    swr_free(&s->swr);
    av_freep(&s->out);
    for (Part *p = &s->v; p; p = p == &s->v ? &s->a : NULL) {
        av_frame_free(&p->fr);
        avcodec_free_context(&p->c);
    }
    avformat_close_input(&s->f);
    free(s);
}

static int part_open(LpFf *s, Part *p, enum AVMediaType kind, int want, int near, int live) {
    const AVCodec *dec = NULL;
    int r = p->i = av_find_best_stream(s->f, kind, want, near, (void *)&dec, 0);
    if (r < 0) return r;
    AVStream *st = s->f->streams[r];
    if (st->disposition & AV_DISPOSITION_ATTACHED_PIC) return p->i = AVERROR_STREAM_NOT_FOUND; // 음악 파일의 표지
    p->unit = av_q2d(st->time_base);
    if (!(p->c = avcodec_alloc_context3(dec)) || !(p->fr = av_frame_alloc())) return p->i = AVERROR(ENOMEM);
    if ((r = avcodec_parameters_to_context(p->c, st->codecpar)) < 0) return p->i = r;
    p->c->pkt_timebase = st->time_base;
    p->c->thread_count = live ? 1 : 0; // 여러 스레드로 풀면 그 수만큼 프레임이 밀린다
    if (live) p->c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    if ((r = avcodec_open2(p->c, dec, NULL)) < 0) return p->i = r;
    return 0;
}

// sound: 소리 트랙의 번호. -1 = 알아서, -2 = 없이
// stop: 0 이 아니게 되면 읽기를 그만둔다(닫을 때까지 살아 있어야 한다)
int lpff_open(const char *url, int live, int udp, int sound, int *stop, LpFf **out) {
    LpFf *s = calloc(1, sizeof *s);
    AVDictionary *o = NULL;
    int r = AVERROR(ENOMEM);
    if (!s) return r;
    av_log_set_level(AV_LOG_QUIET); // 주소의 비밀번호가 로그에 찍히지 않게
    s->v.i = s->a.i = -1;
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
    r = part_open(s, &s->v, AVMEDIA_TYPE_VIDEO, -1, -1, live);
    if ((sound == -2 || part_open(s, &s->a, AVMEDIA_TYPE_AUDIO, sound, s->v.i, live) < 0) && r < 0) goto fail; // 하나라도 있으면 된다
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
void lpff_send(LpFf *s, int audio, AVPacket *k) { avcodec_send_packet(audio ? s->a.c : s->v.c, k); }
void lpff_flush(LpFf *s, int audio) {
    avcodec_flush_buffers(audio ? s->a.c : s->v.c);
    if (audio) swr_free(&s->swr);
}
// 풀린 그림. 1 = 있음, 0 = 조각이 더 필요하거나 끝
// shown = 보일 때의 폭과 높이, 그리고 시계 방향으로 90도씩 돌릴 횟수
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
int lpff_picture(LpFf *s, double *pts, int *w, int *h, int shown[3]) {
    AVFrame *f = s->v.fr;
    if (avcodec_receive_frame(s->v.c, f) < 0) return 0;
    *pts = f->best_effort_timestamp == AV_NOPTS_VALUE ? -1 : f->best_effort_timestamp * s->v.unit - s->start;
    *w = f->width;
    *h = f->height;
    AVStream *st = s->f->streams[s->v.i];
    AVRational r = av_guess_sample_aspect_ratio(s->f, st, f);
    double k = r.num > 0 && r.den > 0 ? av_q2d(r) : 1;
    if (k < 0.05 || k > 20) k = 1; // 잘못 적힌 값
    int sw = k > 1 ? (int)lround(*w * k) : *w, sh = k < 1 ? (int)lround(*h / k) : *h; // 늘이기만 한다
    shown[2] = turns(st);
    shown[0] = shown[2] % 2 ? sh : sw;
    shown[1] = shown[2] % 2 ? sw : sh;
    return 1;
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

// 방금 푼 프레임을 RGBA 로. buf 는 w*h*4
int lpff_rgba(LpFf *s, uint8_t *buf) {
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
