/*
 * Mirra Experimental Direct libavcodec AAC-ELD C Shim (MIT License — Mirra source).
 *
 * Wraps FFmpeg LGPL libavcodec (AV_CODEC_ID_AAC with AudioSpecificConfig extradata)
 * behind a minimal 3-function C ABI so Mirra can decode raw CoreDevice PT 101 AAC-ELD
 * packets directly to interleaved f32 PCM in-process with ZERO Matroska muxing and
 * ZERO external ffmpeg subprocess.
 *
 * NOTE: Public binary redistribution of builds linked against FFmpeg LGPL libavcodec
 * remains gated by LGPL v2.1 compliance and ISO/IEC 14496-3 (Via LA AAC-ELD) patent review.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/frame.h>
#include <libavutil/log.h>
#include <libavutil/mem.h>

#if defined(_WIN32) && defined(MIRRA_ELD_SHIM_EXPORT)
#define MIRRA_ELD_API __declspec(dllexport)
#else
#define MIRRA_ELD_API
#endif

typedef struct MirraEldDecoder {
    AVCodecContext* ctx;
    AVPacket* pkt;
    AVFrame* frame;
    uint8_t* in_buf;
    size_t in_buf_cap;
} MirraEldDecoder;

MIRRA_ELD_API MirraEldDecoder* mirra_eld_open(
    const uint8_t* asc,
    uint32_t asc_len,
    uint32_t sample_rate_hz,
    uint32_t channels
) {
    if (!asc || asc_len == 0 || asc_len > 64 || sample_rate_hz == 0 || channels == 0 || channels > 8) {
        return NULL;
    }

    av_log_set_level(AV_LOG_QUIET);

    const AVCodec* codec = avcodec_find_decoder(AV_CODEC_ID_AAC);
    if (!codec) {
        return NULL;
    }

    MirraEldDecoder* dec = (MirraEldDecoder*)calloc(1, sizeof(MirraEldDecoder));
    if (!dec) {
        return NULL;
    }

    dec->ctx = avcodec_alloc_context3(codec);
    dec->pkt = av_packet_alloc();
    dec->frame = av_frame_alloc();
    if (!dec->ctx || !dec->pkt || !dec->frame) {
        goto fail;
    }

    dec->ctx->extradata = (uint8_t*)av_mallocz((size_t)asc_len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!dec->ctx->extradata) {
        goto fail;
    }
    memcpy(dec->ctx->extradata, asc, asc_len);
    dec->ctx->extradata_size = (int)asc_len;
    dec->ctx->sample_rate = (int)sample_rate_hz;
    av_channel_layout_default(&dec->ctx->ch_layout, (int)channels);

    if (avcodec_open2(dec->ctx, codec, NULL) < 0) {
        goto fail;
    }
    return dec;

fail:
    if (dec->in_buf) av_free(dec->in_buf);
    if (dec->frame) av_frame_free(&dec->frame);
    if (dec->pkt) av_packet_free(&dec->pkt);
    if (dec->ctx) avcodec_free_context(&dec->ctx);
    free(dec);
    return NULL;
}

MIRRA_ELD_API void mirra_eld_flush(MirraEldDecoder* dec) {
    if (dec && dec->ctx) {
        avcodec_flush_buffers(dec->ctx);
    }
}

/*
 * Decodes one raw AAC-ELD Access Unit into interleaved f32 samples in `out_pcm`.
 * Returns:
 *   >= 0 : total f32 samples written (`frames_per_ch * out_channels`)
 *    < 0 : negative error code
 */
MIRRA_ELD_API int32_t mirra_eld_decode_f32(
    MirraEldDecoder* dec,
    const uint8_t* au,
    uint32_t au_len,
    float* out_pcm,
    uint32_t out_pcm_cap_samples,
    uint32_t* out_sample_rate_hz,
    uint32_t* out_channels
) {
    if (!dec || !au || au_len == 0 || !out_pcm || out_pcm_cap_samples == 0) {
        return -1;
    }

    size_t needed = (size_t)au_len + AV_INPUT_BUFFER_PADDING_SIZE;
    if (needed > dec->in_buf_cap) {
        size_t alloc_cap = needed < 2048 ? 2048 : needed;
        uint8_t* new_buf = (uint8_t*)av_mallocz(alloc_cap);
        if (!new_buf) {
            return -5;
        }
        if (dec->in_buf) {
            av_free(dec->in_buf);
        }
        dec->in_buf = new_buf;
        dec->in_buf_cap = alloc_cap;
    }
    memcpy(dec->in_buf, au, (size_t)au_len);
    memset(dec->in_buf + au_len, 0, AV_INPUT_BUFFER_PADDING_SIZE);

    dec->pkt->data = dec->in_buf;
    dec->pkt->size = (int)au_len;

    int ret = avcodec_send_packet(dec->ctx, dec->pkt);
    if (ret < 0) {
        return -2;
    }

    uint32_t written = 0;
    uint32_t last_sr = (uint32_t)dec->ctx->sample_rate;
    uint32_t last_ch = (uint32_t)dec->ctx->ch_layout.nb_channels;

    while ((ret = avcodec_receive_frame(dec->ctx, dec->frame)) == 0) {
        int nb = dec->frame->nb_samples;
        int ch = dec->frame->ch_layout.nb_channels;
        if (nb <= 0 || ch <= 0) {
            continue;
        }
        last_sr = (uint32_t)dec->frame->sample_rate;
        last_ch = (uint32_t)ch;

        uint32_t need = (uint32_t)nb * (uint32_t)ch;
        if (written + need > out_pcm_cap_samples) {
            av_frame_unref(dec->frame);
            return -3;
        }

        if (dec->frame->format == AV_SAMPLE_FMT_FLTP) {
            for (int s = 0; s < nb; ++s) {
                for (int c = 0; c < ch; ++c) {
                    const float* plane = (const float*)dec->frame->extended_data[c];
                    out_pcm[written++] = plane ? plane[s] : 0.0f;
                }
            }
        } else if (dec->frame->format == AV_SAMPLE_FMT_FLT) {
            const float* src = (const float*)dec->frame->extended_data[0];
            if (src) {
                memcpy(out_pcm + written, src, (size_t)need * sizeof(float));
                written += need;
            }
        } else if (dec->frame->format == AV_SAMPLE_FMT_S16P) {
            for (int s = 0; s < nb; ++s) {
                for (int c = 0; c < ch; ++c) {
                    const int16_t* plane = (const int16_t*)dec->frame->extended_data[c];
                    out_pcm[written++] = plane ? ((float)plane[s] / 32768.0f) : 0.0f;
                }
            }
        } else if (dec->frame->format == AV_SAMPLE_FMT_S16) {
            const int16_t* src = (const int16_t*)dec->frame->extended_data[0];
            if (src) {
                for (uint32_t k = 0; k < need; ++k) {
                    out_pcm[written++] = (float)src[k] / 32768.0f;
                }
            }
        } else {
            av_frame_unref(dec->frame);
            return -4;
        }
        av_frame_unref(dec->frame);
    }

    if (out_sample_rate_hz) *out_sample_rate_hz = last_sr;
    if (out_channels) *out_channels = last_ch;
    return (int32_t)written;
}

MIRRA_ELD_API void mirra_eld_close(MirraEldDecoder* dec) {
    if (!dec) return;
    if (dec->in_buf) av_free(dec->in_buf);
    if (dec->frame) av_frame_free(&dec->frame);
    if (dec->pkt) av_packet_free(&dec->pkt);
    if (dec->ctx) avcodec_free_context(&dec->ctx);
    free(dec);
}
