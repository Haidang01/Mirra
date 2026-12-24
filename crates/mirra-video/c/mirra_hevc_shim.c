/*
 * Mirra HEVC C shim (MIT License - Mirra source).
 *
 * Wraps the FFmpeg LGPL HEVC decoder behind a small C ABI. It is compiled together with
 * mirra_eld_shim.c into mirra_ffmpeg.dll, which the app loads at run time and which the
 * user can replace with their own build (LGPL v2.1 section 6).
 *
 * Every pointer is allocated and freed on this side of the DLL boundary, because the DLL
 * and the Rust executable may use different C runtimes.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <emmintrin.h>

#include <libavcodec/avcodec.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/mem.h>

#if defined(_WIN32) && defined(MIRRA_ELD_SHIM_EXPORT)
#define MIRRA_API __declspec(dllexport)
#else
#define MIRRA_API
#endif

/* Bump when the ABI below changes; the app refuses a DLL with another version. */
#define MIRRA_HEVC_ABI_VERSION 1

enum {
    MIRRA_HEVC_NO_FRAME = 0,
    MIRRA_HEVC_FRAME = 1,
    MIRRA_HEVC_ERR_ARGS = -1,
    MIRRA_HEVC_ERR_SEND = -2,
    MIRRA_HEVC_ERR_RECEIVE = -3,
    MIRRA_HEVC_ERR_FORMAT = -4,
    MIRRA_HEVC_ERR_MEMORY = -5,
};

typedef struct MirraHevcDecoder {
    AVCodecContext* ctx;
    AVPacket* pkt;
    AVFrame* recv;
    AVFrame* latest;
    uint8_t* in_buf;
    size_t in_buf_cap;
} MirraHevcDecoder;

typedef struct MirraHevcFrameInfo {
    uint32_t width;
    uint32_t height;
    uint32_t color_range; /* AVColorRange: 0 unspecified, 1 limited, 2 full */
} MirraHevcFrameInfo;

MIRRA_API uint32_t mirra_hevc_abi_version(void) {
    return MIRRA_HEVC_ABI_VERSION;
}

MIRRA_API void mirra_hevc_close(MirraHevcDecoder* dec) {
    if (!dec) return;
    av_free(dec->in_buf);
    av_frame_free(&dec->recv);
    av_frame_free(&dec->latest);
    av_packet_free(&dec->pkt);
    avcodec_free_context(&dec->ctx);
    free(dec);
}

MIRRA_API MirraHevcDecoder* mirra_hevc_open(uint32_t threads) {
    av_log_set_level(AV_LOG_QUIET);

    const AVCodec* codec = avcodec_find_decoder(AV_CODEC_ID_HEVC);
    if (!codec) return NULL;

    MirraHevcDecoder* dec = (MirraHevcDecoder*)calloc(1, sizeof(MirraHevcDecoder));
    if (!dec) return NULL;

    dec->ctx = avcodec_alloc_context3(codec);
    dec->pkt = av_packet_alloc();
    dec->recv = av_frame_alloc();
    dec->latest = av_frame_alloc();
    if (!dec->ctx || !dec->pkt || !dec->recv || !dec->latest) goto fail;

    dec->ctx->flags |= AV_CODEC_FLAG_LOW_DELAY;
    /* Slice threads only: frame threads hold back one frame per thread. */
    dec->ctx->thread_type = FF_THREAD_SLICE;
    dec->ctx->thread_count = threads ? (int)threads : 1;

    if (avcodec_open2(dec->ctx, codec, NULL) < 0) goto fail;
    return dec;

fail:
    mirra_hevc_close(dec);
    return NULL;
}

MIRRA_API void mirra_hevc_flush(MirraHevcDecoder* dec) {
    if (!dec) return;
    avcodec_flush_buffers(dec->ctx);
    av_frame_unref(dec->latest);
}

/*
 * Decodes one Annex-B access unit. On MIRRA_HEVC_FRAME the newest picture is kept until the
 * next call and can be read once with mirra_hevc_copy_nv12.
 */
MIRRA_API int32_t mirra_hevc_decode(
    MirraHevcDecoder* dec,
    const uint8_t* au,
    uint32_t au_len,
    int64_t pts,
    MirraHevcFrameInfo* out_info
) {
    if (!dec || !au || au_len == 0 || au_len > INT32_MAX - AV_INPUT_BUFFER_PADDING_SIZE || !out_info) {
        return MIRRA_HEVC_ERR_ARGS;
    }

    size_t needed = (size_t)au_len + AV_INPUT_BUFFER_PADDING_SIZE;
    if (needed > dec->in_buf_cap) {
        size_t cap = needed < 256 * 1024 ? 256 * 1024 : needed + needed / 2;
        uint8_t* grown = (uint8_t*)av_malloc(cap);
        if (!grown) return MIRRA_HEVC_ERR_MEMORY;
        av_free(dec->in_buf);
        dec->in_buf = grown;
        dec->in_buf_cap = cap;
    }
    memcpy(dec->in_buf, au, au_len);
    memset(dec->in_buf + au_len, 0, AV_INPUT_BUFFER_PADDING_SIZE);

    av_frame_unref(dec->latest);
    dec->pkt->data = dec->in_buf;
    dec->pkt->size = (int)au_len;
    dec->pkt->pts = pts;

    /* The output is always drained below, so EAGAIN cannot happen here. */
    if (avcodec_send_packet(dec->ctx, dec->pkt) < 0) return MIRRA_HEVC_ERR_SEND;

    int got = 0;
    for (;;) {
        int ret = avcodec_receive_frame(dec->ctx, dec->recv);
        if (ret == AVERROR(EAGAIN) || ret == AVERROR_EOF) break;
        if (ret < 0) return MIRRA_HEVC_ERR_RECEIVE;
        av_frame_unref(dec->latest);
        av_frame_move_ref(dec->latest, dec->recv);
        got = 1;
    }
    if (!got) return MIRRA_HEVC_NO_FRAME;

    const AVFrame* f = dec->latest;
    if (f->format != AV_PIX_FMT_YUV420P && f->format != AV_PIX_FMT_YUVJ420P) {
        return MIRRA_HEVC_ERR_FORMAT;
    }
    if (f->width <= 0 || f->height <= 0 || (f->width & 1) || (f->height & 1)) {
        return MIRRA_HEVC_ERR_FORMAT;
    }
    out_info->width = (uint32_t)f->width;
    out_info->height = (uint32_t)f->height;
    out_info->color_range = f->format == AV_PIX_FMT_YUVJ420P ? 2u : (uint32_t)f->color_range;
    return MIRRA_HEVC_FRAME;
}

static void interleave_uv(uint8_t* dst, const uint8_t* u, const uint8_t* v, int pairs) {
    int x = 0;
    for (; x + 16 <= pairs; x += 16) {
        __m128i mu = _mm_loadu_si128((const __m128i*)(u + x));
        __m128i mv = _mm_loadu_si128((const __m128i*)(v + x));
        _mm_storeu_si128((__m128i*)(dst + 2 * x), _mm_unpacklo_epi8(mu, mv));
        _mm_storeu_si128((__m128i*)(dst + 2 * x + 16), _mm_unpackhi_epi8(mu, mv));
    }
    for (; x < pairs; ++x) {
        dst[2 * x] = u[x];
        dst[2 * x + 1] = v[x];
    }
}

/* Writes the kept picture as NV12: `stride * height` luma bytes, then `stride * height / 2`. */
MIRRA_API int32_t mirra_hevc_copy_nv12(
    MirraHevcDecoder* dec,
    uint8_t* dst,
    uint32_t stride,
    size_t dst_len
) {
    if (!dec || !dst || !dec->latest->data[0]) return MIRRA_HEVC_ERR_ARGS;
    const AVFrame* f = dec->latest;
    size_t w = (size_t)f->width, h = (size_t)f->height;
    if (stride < w || dst_len < (size_t)stride * (h + h / 2)) return MIRRA_HEVC_ERR_ARGS;

    for (size_t y = 0; y < h; ++y) {
        memcpy(dst + y * stride, f->data[0] + (ptrdiff_t)y * f->linesize[0], w);
    }
    uint8_t* uv = dst + (size_t)stride * h;
    for (size_t y = 0; y < h / 2; ++y) {
        interleave_uv(uv + y * stride,
                      f->data[1] + (ptrdiff_t)y * f->linesize[1],
                      f->data[2] + (ptrdiff_t)y * f->linesize[2],
                      (int)(w / 2));
    }
    return MIRRA_HEVC_FRAME;
}
