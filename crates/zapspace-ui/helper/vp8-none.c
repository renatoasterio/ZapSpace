// The camera helper without libvpx: no VP8, every call says so.

#include <stddef.h>

#include "vp8.h"

int zs_vp8_available(void) { return 0; }

zs_vp8_encoder *zs_vp8_encoder_new(int width, int height, int kbps, int fps) {
    (void)width, (void)height, (void)kbps, (void)fps;
    return NULL;
}

int zs_vp8_encode(zs_vp8_encoder *encoder, const uint8_t *i420, int64_t at_ms, int force_key, uint8_t *out,
                  int capacity, int *key) {
    (void)encoder, (void)i420, (void)at_ms, (void)force_key, (void)out, (void)capacity, (void)key;
    return -1;
}

void zs_vp8_encoder_free(zs_vp8_encoder *encoder) { (void)encoder; }

zs_vp8_decoder *zs_vp8_decoder_new(void) { return NULL; }

int zs_vp8_decode(zs_vp8_decoder *decoder, const uint8_t *data, int length, uint8_t *out, int capacity, int *width,
                  int *height) {
    (void)decoder, (void)data, (void)length, (void)out, (void)capacity, (void)width, (void)height;
    return -1;
}

void zs_vp8_decoder_free(zs_vp8_decoder *decoder) { (void)decoder; }
