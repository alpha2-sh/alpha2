# Matte models

- `../resources/person_square.tflite`: Google MediaPipe Selfie Segmenter ([`selfie_segmenter.tflite`](https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter/float16/latest/selfie_segmenter.tflite), float16), Copyright The MediaPipe Authors, Apache License 2.0 (`LICENSE`).
- `../resources/person_landscape.tflite`: Google MediaPipe Selfie Segmenter Landscape ([`selfie_segmenter_landscape.tflite`](https://storage.googleapis.com/mediapipe-models/image_segmenter/selfie_segmenter_landscape/float16/latest/selfie_segmenter_landscape.tflite), float16), Copyright The MediaPipe Authors, Apache License 2.0 (`LICENSE`).

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `person_square.tflite` | 249537 | `191ac9529ae506ee0beefa6b2c945a172dab9d07d1e802a290a4e4038226658b` |
| `person_landscape.tflite` | 250177 | `490e9ea734313e0de10fa0cd9e3c6133e36ea4db2b7a49bde9ef019f72796b8e` |

## Tensor contracts

- `person_square.tflite`: input `(1, 256, 256, 3)` RGB in `0..1` (NHWC), output `(1, 256, 256, 1)` foreground probability in `0..1`.
- `person_landscape.tflite`: input `(1, 144, 256, 3)` RGB in `0..1` (NHWC), output `(1, 144, 256, 1)` foreground probability in `0..1`.

## In-memory tail patch

Both `.tflite` files are stored unmodified and verified by SHA-256. Each graph ends with two `DEQUANTIZE` ops (64 float16 weights `[1, 2, 2, 16]` and 1 float16 bias `[1]`), a custom `Convolution2DTransposeBias` op (2x2 kernel, stride 2, `SAME` padding), and a `LOGISTIC` op. Because `tract-tflite` does not implement MediaPipe's custom `Convolution2DTransposeBias` operator, the loader copies the verified FlatBuffer in memory, extracts the float16 kernel and bias buffers, trims the last four operators and retargets `subgraph.outputs[0]` to the preceding `(1, H/2, W/2, 16)` feature map, compiles the body with `tract-tflite`, and evaluates the final 2x2 stride-2 transpose convolution and sigmoid in Rust.
