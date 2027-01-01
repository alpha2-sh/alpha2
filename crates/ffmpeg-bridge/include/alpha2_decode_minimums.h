#ifndef ALPHA2_DECODE_MINIMUMS_H
#define ALPHA2_DECODE_MINIMUMS_H

#include <stdint.h>

/* The smallest coded picture a device decodes. Zero sets no limit. */
typedef struct Alpha2DecodeMinimum {
    uint32_t width;
    uint32_t height;
} Alpha2DecodeMinimum;

typedef struct Alpha2DecodeMinimums {
    Alpha2DecodeMinimum h264;
    Alpha2DecodeMinimum hevc;
    Alpha2DecodeMinimum vp9;
    Alpha2DecodeMinimum av1;
} Alpha2DecodeMinimums;

typedef struct Alpha2RefusedSize {
    uint32_t width;
    uint32_t height;
    Alpha2DecodeMinimum minimum;
} Alpha2RefusedSize;

#ifdef AVCODEC_AVCODEC_H
static inline Alpha2DecodeMinimum alpha2_decode_minimum(
    const Alpha2DecodeMinimums *minimums, enum AVCodecID codec
) {
    switch (codec) {
    case AV_CODEC_ID_H264: return minimums->h264;
    case AV_CODEC_ID_HEVC: return minimums->hevc;
    case AV_CODEC_ID_VP9: return minimums->vp9;
    case AV_CODEC_ID_AV1: return minimums->av1;
    default: return (Alpha2DecodeMinimum){0};
    }
}

/* The coded size of `context` in one integer when it is below its codec's minimum, else 0. */
static inline uint64_t alpha2_size_below_minimum(
    const Alpha2DecodeMinimums *minimums, const AVCodecContext *context
) {
    Alpha2DecodeMinimum minimum = alpha2_decode_minimum(minimums, context->codec_id);
    uint32_t width = (uint32_t)context->coded_width;
    uint32_t height = (uint32_t)context->coded_height;
    if (width >= minimum.width && height >= minimum.height) return 0;
    return (uint64_t)width << 32 | height;
}

/* Returns 1 and fills `output` when `size` comes from `alpha2_size_below_minimum` and is not 0. */
static inline int alpha2_read_refused_size(
    const Alpha2DecodeMinimums *minimums, enum AVCodecID codec, uint64_t size,
    Alpha2RefusedSize *output
) {
    if (size == 0 || output == NULL) return 0;
    *output = (Alpha2RefusedSize){
        .width = (uint32_t)(size >> 32),
        .height = (uint32_t)size,
        .minimum = alpha2_decode_minimum(minimums, codec),
    };
    return 1;
}
#endif

#endif
