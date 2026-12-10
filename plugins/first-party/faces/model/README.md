# Face models

- `../resources/detector.onnx`: YuNet `2023mar` (`face_detection_yunet_2023mar.onnx`) from the [OpenCV Model Zoo](https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet), by Shiqi Yu and contributors, MIT License (`LICENSE`). Used as published; `tract` types the graph once the input is fixed at `640x640`.
- `../resources/landmarks.tflite`: MediaPipe Face Mesh (468 points, [`face_landmark.tflite`](https://storage.googleapis.com/mediapipe-assets/face_landmark.tflite)), Copyright The MediaPipe Authors, Apache License 2.0 (`LICENSE-face-landmark`). Used as published via `tract-tflite`.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `detector.onnx` | 232589 | `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` |
| `landmarks.tflite` | 1242398 | `1055cb9d4a9ca8b8c688902a3a5194311138ba256bcc94e336d8373a5f30c814` |

## Tensor contracts

- `detector.onnx`: input `input` `(1, 3, 640, 640)` BGR in `0..255` (unnormalized). Outputs for strides 8, 16, and 32 (6400, 1600, and 400 row-major anchors): `cls_<stride>` and `obj_<stride>` (sigmoid scores; face score is `sqrt(cls * obj)`), `bbox_<stride>` (center offset in cells, log width, log height), and `kps_<stride>` (5 keypoints in cell offsets: face's right eye, left eye, nose tip, right mouth corner, left mouth corner).
- `landmarks.tflite`: input `(1, 192, 192, 3)` RGB in `0..1`, cropped to a square of 1.5x the detector box's longer side rotated so the eyes are level. Outputs: `conv2d_21` `(1, 1, 1, 1404)` (468 `(x, y, z)` points in input pixels) and `conv2d_31` `(1, 1, 1, 1)` (pre-sigmoid face score). The outline uses MediaPipe's 36-point `FACEMESH_FACE_OVAL` loop.
