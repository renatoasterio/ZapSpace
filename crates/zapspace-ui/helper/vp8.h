// The camera helper's VP8 (vp8.c with libvpx, or vp8-none.c without it).
// Pictures are I420: the Y plane, then U, then V, no padding, even sizes.

#include <stdint.h>

typedef struct zs_vp8_encoder zs_vp8_encoder;
typedef struct zs_vp8_decoder zs_vp8_decoder;

// 1 when this helper was built with libvpx.
int zs_vp8_available(void);

zs_vp8_encoder *zs_vp8_encoder_new(int width, int height, int kbps, int fps);
// The encoded frame's length (0 when the picture was dropped), -1 on error,
// -2 when `out` is too small; `*key` says whether it stands alone.
int zs_vp8_encode(zs_vp8_encoder *encoder, const uint8_t *i420, int64_t at_ms, int force_key, uint8_t *out,
                  int capacity, int *key);
void zs_vp8_encoder_free(zs_vp8_encoder *encoder);

zs_vp8_decoder *zs_vp8_decoder_new(void);
// 1 with a picture in `out` (I420, its size in `*width` and `*height`), 0 when
// there is none yet, -1 when a whole picture is needed, -2 when `out` is too small.
int zs_vp8_decode(zs_vp8_decoder *decoder, const uint8_t *data, int length, uint8_t *out, int capacity, int *width,
                  int *height);
void zs_vp8_decoder_free(zs_vp8_decoder *decoder);
