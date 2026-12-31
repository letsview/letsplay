// 자막: FFmpeg 으로 풀고 libass 로 그린다. 부르는 쪽(subs.rs)이 한 번에 한 스레드만 들어오게 지킨다
#include <ass/ass.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avstring.h>
#include <libavutil/opt.h>
#include <stdint.h>

typedef struct {
    ASS_Library *l;
    ASS_Renderer *r;
} LpAss;
typedef struct {
    AVCodecContext *c;
    ASS_Track *t; // NULL = 그림 자막
    AVSubtitle s;
    double unit;
    int native, order; // native = 모양이 정해진 자막(ASS)
} LpTrack;
typedef struct {
    const char *font;
    double size, outline, bottom, side, zoom;
    uint32_t color, outline_color, back_color; // RRGGBBTT, TT 는 투명한 정도
    int bold, box, force;
} LpStyle;

static void quiet(int level, const char *fmt, va_list va, void *data) { (void)level, (void)fmt, (void)va, (void)data; }

LpAss *lpass_new(void) {
    LpAss *a = calloc(1, sizeof *a);
    if (!a || !(a->l = ass_library_init())) return free(a), NULL;
    ass_set_message_cb(a->l, quiet, NULL);
    ass_set_extract_fonts(a->l, 1);
    return a;
}
void lpass_free(LpAss *a) {
    if (!a) return;
    if (a->r) ass_renderer_done(a->r);
    ass_library_done(a->l);
    free(a);
}

static LpTrack *track(LpAss *a, AVStream *st) {
    LpTrack *t = calloc(1, sizeof *t);
    const AVCodec *dec = avcodec_find_decoder(st->codecpar->codec_id);
    const AVCodecDescriptor *d = avcodec_descriptor_get(st->codecpar->codec_id);
    if (!t || !dec || !d || !(t->c = avcodec_alloc_context3(dec))) goto fail;
    if (avcodec_parameters_to_context(t->c, st->codecpar) < 0) goto fail;
    t->c->pkt_timebase = st->time_base;
    av_opt_set(t->c, "sub_text_format", "ass", 0); // 옛 FFmpeg(4)은 시각을 글자에 넣어 준다. 새 것에는 없는 설정이다
    if (avcodec_open2(t->c, dec, NULL) < 0) goto fail;
    t->unit = av_q2d(st->time_base);
    t->native = st->codecpar->codec_id == AV_CODEC_ID_ASS;
    if (d->props & AV_CODEC_PROP_TEXT_SUB) {
        if (!(t->t = ass_new_track(a->l))) goto fail;
        if (t->c->subtitle_header) ass_process_codec_private(t->t, (char *)t->c->subtitle_header, t->c->subtitle_header_size);
    }
    return t;
fail:
    if (t) avcodec_free_context(&t->c);
    free(t);
    return NULL;
}
void lptrack_free(LpTrack *t) {
    if (!t) return;
    avsubtitle_free(&t->s);
    if (t->t) ass_free_track(t->t);
    avcodec_free_context(&t->c);
    free(t);
}
const char *lptrack_codec(LpTrack *t) { return avcodec_get_name(t->c->codec_id); }
int lptrack_is_text(LpTrack *t) { return t->t != NULL; }

// 영상 파일 안의 것
LpTrack *lpsub_embedded(LpAss *a, AVFormatContext *f, int i) {
    AVStream *st = f->streams[i];
    AVDictionaryEntry *name = av_dict_get(st->metadata, "filename", NULL, 0);
    if (st->codecpar->codec_type == AVMEDIA_TYPE_ATTACHMENT && name && st->codecpar->extradata_size > 0)
        ass_add_font(a->l, name->value, (char *)st->codecpar->extradata, st->codecpar->extradata_size);
    return st->codecpar->codec_type == AVMEDIA_TYPE_SUBTITLE ? track(a, st) : NULL;
}

// 조각을 푼다. 돌려주는 것은 든 자막의 수, 0 = 앞의 것을 지우라, 음수 = 없음. 끝을 모르면 to = -1
int lptrack_decode(LpTrack *t, AVPacket *k, double shift, double *from, double *to) {
    int got = 0;
    avsubtitle_free(&t->s);
    memset(&t->s, 0, sizeof t->s);
    if (avcodec_decode_subtitle2(t->c, &t->s, &got, k) < 0 || !got) return -1;
    int64_t p = k->pts == AV_NOPTS_VALUE ? k->dts : k->pts;
    double at = t->s.pts != AV_NOPTS_VALUE ? t->s.pts / (double)AV_TIME_BASE : p != AV_NOPTS_VALUE ? p * t->unit : 0;
    at -= shift;
    *from = at + t->s.start_display_time / 1000.0;
    if (t->s.end_display_time > t->s.start_display_time && t->s.end_display_time != UINT32_MAX) *to = at + t->s.end_display_time / 1000.0;
    else *to = k->duration > 0 ? at + k->duration * t->unit : -1;
    return t->s.num_rects;
}
const char *lptrack_text(LpTrack *t, int i) { return t->t ? t->s.rects[i]->ass : NULL; }
// 그림 자막 한 장. 팔레트를 미리 곱한 RGBA 로. out 이 NULL 이면 크기만
int lptrack_image(LpTrack *t, int i, int box[6], uint8_t *out) {
    AVSubtitleRect *r = t->s.rects[i];
    if (r->type != SUBTITLE_BITMAP || r->w <= 0 || r->h <= 0 || !r->data[0] || !r->data[1]) return 0;
    int b[6] = {r->x, r->y, r->w, r->h, t->c->width, t->c->height};
    memcpy(box, b, sizeof b);
    for (int y = 0; out && y < r->h; y++)
        for (int x = 0; x < r->w; x++) {
            uint32_t c = ((uint32_t *)r->data[1])[r->data[0][y * r->linesize[0] + x]], a = c >> 24;
            *out++ = (c >> 16 & 255) * a / 255;
            *out++ = (c >> 8 & 255) * a / 255;
            *out++ = (c & 255) * a / 255;
            *out++ = a;
        }
    return 1;
}
// 글자를 그릴 것에 더한다. 번호를 새로 매겨 같은 번호라고 버려지지 않게 한다
void lptrack_add(LpTrack *t, const char *text, int64_t from, int64_t length) {
    const char *rest = strchr(text, ',');
    char *line = rest ? av_asprintf("%d%s", t->order++, rest) : NULL;
    if (line) ass_process_chunk(t->t, line, strlen(line), from, length);
    av_free(line);
}

// ── 따로 있는 자막 파일(메모리에 읽어 둔 것)
typedef struct {
    const uint8_t *p;
    int64_t n, at;
} Mem;
static int mem_read(void *o, uint8_t *b, int n) {
    Mem *m = o;
    if (m->at >= m->n) return AVERROR_EOF;
    if (n > m->n - m->at) n = m->n - m->at;
    memcpy(b, m->p + m->at, n);
    m->at += n;
    return n;
}
static int64_t mem_seek(void *o, int64_t to, int how) {
    Mem *m = o;
    if (how == AVSEEK_SIZE) return m->n;
    to += how == SEEK_CUR ? m->at : how == SEEK_END ? m->n : 0;
    return to < 0 || to > m->n ? AVERROR(EINVAL) : (m->at = to);
}
typedef void (*Each)(void *who, LpTrack *t, AVPacket *k, double shift);
LpTrack *lpsub_file(LpAss *a, const uint8_t *p, int64_t n, const char *name, Each each, void *who) {
    Mem m = {p, n, 0};
    LpTrack *t = NULL;
    AVPacket *k = av_packet_alloc();
    AVFormatContext *f = avformat_alloc_context();
    uint8_t *buf = av_malloc(32768);
    AVIOContext *io = buf ? avio_alloc_context(buf, 32768, 0, &m, mem_read, NULL, mem_seek) : NULL;
    if (!k || !f || !io) goto end;
    f->pb = io;
    if (avformat_open_input(&f, name, NULL, NULL) < 0) goto end; // 실패하면 f 는 NULL 이 된다
    if (avformat_find_stream_info(f, NULL) < 0) goto end;
    int i = av_find_best_stream(f, AVMEDIA_TYPE_SUBTITLE, -1, -1, NULL, 0);
    if (i < 0 || !(t = track(a, f->streams[i]))) goto end;
    while (av_read_frame(f, k) >= 0) {
        if (k->stream_index == i) each(who, t, k, 0);
        av_packet_unref(k);
    }
end:
    avformat_close_input(&f);
    if (io) av_freep(&io->buffer);
    avio_context_free(&io);
    av_packet_free(&k);
    return t;
}
void lpff_tls(AVDictionary **o); // shim.c
// 주소나 파일을 통째로. 돌려준 것은 av_free 로. 너무 크면 실패
int lpsub_load(const char *url, int64_t most, uint8_t **out, int64_t *size) {
    AVIOContext *io = NULL;
    AVDictionary *o = NULL;
    av_log_set_level(AV_LOG_QUIET);
    lpff_tls(&o);
    av_dict_set(&o, "rw_timeout", "15000000", 0);
    int r = avio_open2(&io, url, AVIO_FLAG_READ, NULL, &o);
    av_dict_free(&o);
    if (r < 0) return r;
    int64_t n = 0, room = 0;
    uint8_t *b = NULL;
    for (;;) {
        if (n == room) {
            uint8_t *c = room < most ? av_realloc(b, room = room ? room * 2 : 1 << 16) : NULL;
            if (!c) {
                r = AVERROR(EFBIG);
                break;
            }
            b = c;
        }
        r = avio_read(io, b + n, (int)FFMIN(room - n, 1 << 20));
        if (r <= 0) break;
        n += r;
    }
    avio_closep(&io);
    if (r < 0 && r != AVERROR_EOF) return av_free(b), r;
    *out = b;
    *size = n;
    return 0;
}
void lpsub_unload(uint8_t *b) { av_free(b); }

static void dress(ASS_Style *d, const LpStyle *s, double k) {
    free(d->FontName);
    d->FontName = strdup(s->font);
    d->FontSize = s->size * k;
    d->PrimaryColour = d->SecondaryColour = s->color;
    d->OutlineColour = s->outline_color;
    d->BackColour = s->back_color;
    d->Outline = s->outline * k;
    d->Shadow = 0;
    d->BorderStyle = s->box ? 4 : 1;
    d->Bold = s->bold;
    d->Italic = d->Underline = d->StrikeOut = 0;
    d->ScaleX = d->ScaleY = 1;
    d->Spacing = d->Angle = 0;
    d->MarginV = s->bottom * k;
    d->MarginL = d->MarginR = s->side * k;
    d->Alignment = 2;
}

// 화면(w x h) 안의 영상 자리(vx, vy, vw, vh) 위에, 원본의 크기(ow, oh)를 참고해 ms 때의 글자를 그린다. box 는 그림이 놓일 자리.
// 돌려주는 것은 새로 그릴 바이트 수, 0 = 아무것도 없음, -1 = 앞과 같음
int64_t lpass_draw(LpAss *a, LpTrack *t, const LpStyle *s, double inset, int again, const int v[8], int64_t ms, int box[4], ASS_Image **out) {
    if (!a->r) {
        if (!(a->r = ass_renderer_init(a->l))) return 0;
        ass_set_fonts(a->r, NULL, "sans-serif", ASS_FONTPROVIDER_AUTODETECT, NULL, 1);
        again = 1;
    }
    if (again) {
        ass_set_frame_size(a->r, v[0], v[1]);
        ass_set_margins(a->r, v[3], v[1] - v[3] - v[5], v[2], v[0] - v[2] - v[4]);
        ass_set_use_margins(a->r, !t->native || s->force); // 영상 밖 검은 곳에도 글자를 둔다
        ass_set_line_position(a->r, inset * 100);
        ass_set_storage_size(a->r, t->native ? v[6] : 0, t->native ? v[7] : 0); // 늘인 영상이면 글자도 그만큼 늘인다
        ASS_Style o = {0};
        double k = 288 / 720.0; // 크기는 높이 720 을 기준으로 받는다
        if (t->native) {
            ass_set_font_scale(a->r, s->zoom);
            dress(&o, s, k);
            o.FontSize /= s->zoom;
            ass_set_selective_style_override(a->r, &o);
            ass_set_selective_style_override_enabled(a->r, !s->force ? 0 : ASS_OVERRIDE_BIT_STYLE | ASS_OVERRIDE_BIT_FONT_NAME | ASS_OVERRIDE_BIT_FONT_SIZE_FIELDS | ASS_OVERRIDE_BIT_COLORS | ASS_OVERRIDE_BIT_BORDER | ASS_OVERRIDE_BIT_ATTRIBUTES);
        } else {
            ass_set_font_scale(a->r, 1);
            ass_set_selective_style_override_enabled(a->r, 0);
            t->t->PlayResY = 288;
            t->t->PlayResX = 288 * v[4] / FFMAX(v[5], 1);
            t->t->ScaledBorderAndShadow = 1;
            // libass 는 영상의 높이를 기준으로 삼는다. 위아래가 검어도 글자 크기는 창을 따르게(libmpv 와 같다)
            k *= (double)v[1] / FFMAX(v[5], 1);
            for (int i = 0; i < t->t->n_styles; i++) dress(&t->t->styles[i], s, k);
        }
        free(o.FontName);
    }
    int changed = 0, x0 = INT32_MAX, y0 = INT32_MAX, x1 = 0, y1 = 0;
    ASS_Image *m = ass_render_frame(a->r, t->t, ms, &changed);
    if (!changed && !again) return -1;
    for (ASS_Image *i = *out = m; i; i = i->next) {
        if (!i->w || !i->h) continue;
        x0 = FFMIN(x0, i->dst_x), y0 = FFMIN(y0, i->dst_y), x1 = FFMAX(x1, i->dst_x + i->w), y1 = FFMAX(y1, i->dst_y + i->h);
    }
    if (x1 <= x0 || y1 <= y0) return 0;
    box[0] = x0, box[1] = y0, box[2] = x1 - x0, box[3] = y1 - y0;
    return (int64_t)box[2] * box[3] * 4;
}
// 위에서 받은 것을 미리 곱한 RGBA 로 칠한다. b 는 0 으로 채워 온다
void lpass_paint(ASS_Image *m, const int box[4], uint8_t *b) {
    for (; m; m = m->next) {
        uint32_t c[3] = {m->color >> 24, m->color >> 16 & 255, m->color >> 8 & 255}, solid = 255 - (m->color & 255);
        for (int y = 0; y < m->h; y++) {
            uint8_t *d = b + ((int64_t)(m->dst_y - box[1] + y) * box[2] + m->dst_x - box[0]) * 4, *s = m->bitmap + y * m->stride;
            for (int x = 0; x < m->w; x++, d += 4) {
                uint32_t k = s[x] * solid / 255;
                if (!k) continue;
                for (int j = 0; j < 3; j++) d[j] = (c[j] * k + d[j] * (255 - k)) / 255;
                d[3] = k + d[3] * (255 - k) / 255;
            }
        }
    }
}
