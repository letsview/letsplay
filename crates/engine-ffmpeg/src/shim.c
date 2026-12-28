// FFmpeg 의 구조체는 판마다 모양이 달라 Rust 에서 직접 읽지 않는다. 필요한 것만 여기서 꺼낸다.
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/display.h>
#include <libavutil/imgutils.h>
#include <libswscale/swscale.h>

typedef struct {
    AVFormatContext *f;
    AVCodecContext *c;
    AVFrame *fr;
    AVPacket *pk;
    struct SwsContext *sws;
    int si, eof;
    double start;
} LpFf;

static int stop_asked(void *p) { return __atomic_load_n((int *)p, __ATOMIC_SEQ_CST); }

void lpff_close(LpFf *s) {
    if (!s) return;
    sws_freeContext(s->sws);
    av_packet_free(&s->pk);
    av_frame_free(&s->fr);
    avcodec_free_context(&s->c);
    avformat_close_input(&s->f);
    free(s);
}

// stop: 1 이 되면 읽기를 그만둔다(닫을 때까지 살아 있어야 한다)
int lpff_open(const char *url, int live, int udp, int *stop, LpFf **out) {
    LpFf *s = calloc(1, sizeof *s);
    AVDictionary *o = NULL;
    const AVCodec *dec = NULL;
    int r = AVERROR(ENOMEM);
    if (!s) return r;
    av_log_set_level(AV_LOG_QUIET); // 주소의 비밀번호가 로그에 찍히지 않게
    if (!(s->f = avformat_alloc_context()) || !(s->pk = av_packet_alloc()) || !(s->fr = av_frame_alloc())) goto fail;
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
    if ((r = s->si = av_find_best_stream(s->f, AVMEDIA_TYPE_VIDEO, -1, -1, (void *)&dec, 0)) < 0) goto fail;
    AVStream *st = s->f->streams[s->si];
    r = AVERROR(ENOMEM);
    if (!(s->c = avcodec_alloc_context3(dec))) goto fail;
    if ((r = avcodec_parameters_to_context(s->c, st->codecpar)) < 0) goto fail;
    s->c->pkt_timebase = st->time_base;
    s->c->thread_count = live ? 1 : 0; // 여러 스레드로 풀면 그 수만큼 프레임이 밀린다
    if (live) s->c->flags |= AV_CODEC_FLAG_LOW_DELAY;
    if ((r = avcodec_open2(s->c, dec, NULL)) < 0) goto fail;
    s->start = s->f->start_time == AV_NOPTS_VALUE ? 0 : s->f->start_time / (double)AV_TIME_BASE;
    *out = s;
    return 0;
fail:
    lpff_close(s);
    return r;
}

double lpff_duration(LpFf *s) { return s->f->duration == AV_NOPTS_VALUE ? -1 : s->f->duration / (double)AV_TIME_BASE; }

// 다음 프레임을 푼다. 1 = 있음, 0 = 끝, 음수 = 오류
int lpff_next(LpFf *s, double *pts, int *w, int *h) {
    for (;;) {
        int r = avcodec_receive_frame(s->c, s->fr);
        if (r == 0) {
            int64_t t = s->fr->best_effort_timestamp;
            *pts = t == AV_NOPTS_VALUE ? -1 : t * av_q2d(s->f->streams[s->si]->time_base) - s->start;
            *w = s->fr->width;
            *h = s->fr->height;
            return 1;
        }
        if (r == AVERROR_EOF) return 0;
        if (r != AVERROR(EAGAIN)) return r;
        r = av_read_frame(s->f, s->pk);
        if (r == AVERROR_EOF) {
            avcodec_send_packet(s->c, NULL);
            continue;
        }
        if (r < 0) return r;
        if (s->pk->stream_index == s->si) avcodec_send_packet(s->c, s->pk); // 깨진 조각은 건너뛴다
        av_packet_unref(s->pk);
    }
}

// 방금 푼 프레임을 RGBA 로. buf 는 w*h*4
int lpff_rgba(LpFf *s, uint8_t *buf) {
    AVFrame *f = s->fr;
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
