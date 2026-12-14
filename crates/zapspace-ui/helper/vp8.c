// VP8 through libvpx, behind six plain functions (vp8.h): the camera helper
// never sees a libvpx structure. Built with libvpx linked statically; without
// libvpx, vp8-none.c stands in and the helper has no VP8.
//
// Pictures go in and come out as I420: the Y plane, then U, then V, with no
// padding, the width and the height even.

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <vpx/vp8cx.h>
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>
#include <vpx/vpx_encoder.h>

#include "vp8.h"

struct zs_vp8_encoder {
    vpx_codec_ctx_t codec;
    vpx_image_t image;
    int width;
    int height;
    int64_t pts;
};

struct zs_vp8_decoder {
    vpx_codec_ctx_t codec;
};

int zs_vp8_available(void) { return 1; }

zs_vp8_encoder *zs_vp8_encoder_new(int width, int height, int kbps, int fps) {
    if (width <= 0 || height <= 0 || (width & 1) || (height & 1) || fps <= 0) {
        return NULL;
    }
    vpx_codec_enc_cfg_t config;
    if (vpx_codec_enc_config_default(vpx_codec_vp8_cx(), &config, 0) != VPX_CODEC_OK) {
        return NULL;
    }
    config.g_w = (unsigned)width;
    config.g_h = (unsigned)height;
    config.g_timebase.num = 1;
    config.g_timebase.den = 1000;
    config.rc_target_bitrate = (unsigned)kbps;
    config.rc_end_usage = VPX_CBR;
    config.g_lag_in_frames = 0;
    config.g_error_resilient = VPX_ERROR_RESILIENT_DEFAULT;
    config.g_threads = 2;
    config.kf_mode = VPX_KF_AUTO;
    config.kf_max_dist = (unsigned)(fps * 3);
    config.rc_min_quantizer = 4;
    config.rc_max_quantizer = 56;
    config.rc_undershoot_pct = 100;
    config.rc_overshoot_pct = 15;
    config.rc_buf_initial_sz = 500;
    config.rc_buf_optimal_sz = 600;
    config.rc_buf_sz = 1000;

    zs_vp8_encoder *encoder = calloc(1, sizeof(zs_vp8_encoder));
    if (!encoder) {
        return NULL;
    }
    if (vpx_codec_enc_init(&encoder->codec, vpx_codec_vp8_cx(), &config, 0) != VPX_CODEC_OK) {
        free(encoder);
        return NULL;
    }
    vpx_codec_control(&encoder->codec, VP8E_SET_CPUUSED, -6);
    vpx_codec_control(&encoder->codec, VP8E_SET_STATIC_THRESHOLD, 1);
    if (!vpx_img_alloc(&encoder->image, VPX_IMG_FMT_I420, (unsigned)width, (unsigned)height, 1)) {
        vpx_codec_destroy(&encoder->codec);
        free(encoder);
        return NULL;
    }
    encoder->width = width;
    encoder->height = height;
    return encoder;
}

static void copy_plane(uint8_t *to, int to_stride, const uint8_t *from, int width, int height) {
    for (int row = 0; row < height; row++) {
        memcpy(to + (size_t)row * (size_t)to_stride, from + (size_t)row * (size_t)width, (size_t)width);
    }
}

// Encodes one picture taken `at_ms` after the start. Writes the encoded frame
// to `out` and returns its length, 0 when the encoder dropped the picture, -1
// on error, -2 when `out` is too small. `*key` says whether it stands alone.
int zs_vp8_encode(zs_vp8_encoder *encoder, const uint8_t *i420, int64_t at_ms, int force_key, uint8_t *out,
                  int capacity, int *key) {
    int width = encoder->width, height = encoder->height;
    int half_w = width / 2, half_h = height / 2;
    vpx_image_t *image = &encoder->image;
    copy_plane(image->planes[VPX_PLANE_Y], image->stride[VPX_PLANE_Y], i420, width, height);
    copy_plane(image->planes[VPX_PLANE_U], image->stride[VPX_PLANE_U], i420 + (size_t)width * (size_t)height, half_w,
               half_h);
    copy_plane(image->planes[VPX_PLANE_V], image->stride[VPX_PLANE_V],
               i420 + (size_t)width * (size_t)height + (size_t)half_w * (size_t)half_h, half_w, half_h);
    if (at_ms <= encoder->pts) {
        at_ms = encoder->pts + 1;
    }
    unsigned long duration = (unsigned long)(at_ms - encoder->pts);
    encoder->pts = at_ms;
    vpx_enc_frame_flags_t flags = force_key ? VPX_EFLAG_FORCE_KF : 0;
    if (vpx_codec_encode(&encoder->codec, image, at_ms, duration, flags, VPX_DL_REALTIME) != VPX_CODEC_OK) {
        return -1;
    }
    int length = 0;
    *key = 0;
    vpx_codec_iter_t iter = NULL;
    const vpx_codec_cx_pkt_t *packet;
    while ((packet = vpx_codec_get_cx_data(&encoder->codec, &iter)) != NULL) {
        if (packet->kind != VPX_CODEC_CX_FRAME_PKT) {
            continue;
        }
        if ((size_t)length + packet->data.frame.sz > (size_t)capacity) {
            return -2;
        }
        memcpy(out + length, packet->data.frame.buf, packet->data.frame.sz);
        length += (int)packet->data.frame.sz;
        if (packet->data.frame.flags & VPX_FRAME_IS_KEY) {
            *key = 1;
        }
    }
    return length;
}

void zs_vp8_encoder_free(zs_vp8_encoder *encoder) {
    if (encoder) {
        vpx_img_free(&encoder->image);
        vpx_codec_destroy(&encoder->codec);
        free(encoder);
    }
}

zs_vp8_decoder *zs_vp8_decoder_new(void) {
    zs_vp8_decoder *decoder = calloc(1, sizeof(zs_vp8_decoder));
    if (!decoder) {
        return NULL;
    }
    vpx_codec_dec_cfg_t config = {0};
    config.threads = 2;
    if (vpx_codec_dec_init(&decoder->codec, vpx_codec_vp8_dx(), &config, 0) != VPX_CODEC_OK) {
        free(decoder);
        return NULL;
    }
    return decoder;
}

// Decodes one frame. Returns 1 with the picture in `out` (I420, even size,
// written to `*width` and `*height`), 0 when there is no picture yet, -1 when
// the frame could not be decoded (a whole picture is needed), -2 when `out`
// is too small.
int zs_vp8_decode(zs_vp8_decoder *decoder, const uint8_t *data, int length, uint8_t *out, int capacity, int *width,
                  int *height) {
    if (vpx_codec_decode(&decoder->codec, data, (unsigned)length, NULL, 0) != VPX_CODEC_OK) {
        return -1;
    }
    vpx_codec_iter_t iter = NULL;
    vpx_image_t *image = vpx_codec_get_frame(&decoder->codec, &iter);
    if (!image || image->fmt != VPX_IMG_FMT_I420) {
        return 0;
    }
    int w = (int)image->d_w & ~1, h = (int)image->d_h & ~1;
    size_t needed = (size_t)w * (size_t)h * 3 / 2;
    if (w <= 0 || h <= 0 || needed > (size_t)capacity) {
        return -2;
    }
    uint8_t *at = out;
    for (int row = 0; row < h; row++, at += w) {
        memcpy(at, image->planes[VPX_PLANE_Y] + (size_t)row * (size_t)image->stride[VPX_PLANE_Y], (size_t)w);
    }
    for (int plane = VPX_PLANE_U; plane <= VPX_PLANE_V; plane++) {
        for (int row = 0; row < h / 2; row++, at += w / 2) {
            memcpy(at, image->planes[plane] + (size_t)row * (size_t)image->stride[plane], (size_t)(w / 2));
        }
    }
    *width = w;
    *height = h;
    return 1;
}

void zs_vp8_decoder_free(zs_vp8_decoder *decoder) {
    if (decoder) {
        vpx_codec_destroy(&decoder->codec);
        free(decoder);
    }
}
