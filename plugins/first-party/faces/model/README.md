# The face models

`../resources/detector.onnx` is YuNet, the 2023mar release from the OpenCV Model Zoo
(https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet, file
`face_detection_yunet_2023mar.onnx`), by Shiqi Yu and contributors, MIT License (the text in
`LICENSE`). It is used as published: tract types the graph once its input is fixed at 640x640.

`../resources/landmarks.tflite` is MediaPipe's face landmark network (Face Mesh, 468 points), the
file `face_landmark.tflite` Google publishes at
https://storage.googleapis.com/mediapipe-assets/face_landmark.tflite, Copyright The MediaPipe
Authors, Apache License 2.0 (the text in `LICENSE-face-landmark`). It is used as published, read
by `tract-tflite`.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `detector.onnx` | 232589 | `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` |
| `landmarks.tflite` | 1242398 | `1055cb9d4a9ca8b8c688902a3a5194311138ba256bcc94e336d8373a5f30c814` |

`detector.onnx`: input `input` (1, 3, 640, 640), BGR, 0 to 255, not normalized. Outputs, for
strides 8, 16 and 32 (6400, 1600 and 400 anchors, one per grid cell, row-major): `cls_<stride>`
and `obj_<stride>` (sigmoid scores; a face scores `sqrt(cls * obj)`), `bbox_<stride>` (centre
offset in cells, then the log of the width and height in cells) and `kps_<stride>` (five points
as offsets in cells: the right eye, the left eye, the nose tip, the right and the left mouth
corner, the face's own right and left).

`landmarks.tflite`: input (1, 192, 192, 3), RGB, 0 to 1, a square around the face as MediaPipe
crops it (the detector's box, its longer side times 1.5, turned so that the eyes are level).
Outputs: `conv2d_21` (1, 1, 1, 1404), 468 points of x, y and z in input pixels, and `conv2d_31`
(1, 1, 1, 1), the face score before the sigmoid. The outline is MediaPipe's `FACEMESH_FACE_OVAL`
loop of 36 of the 468 points.
