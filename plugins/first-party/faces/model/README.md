# The face detection model

`../resources/detector.onnx` is YuNet, the 2023mar release from the OpenCV Model Zoo
(https://github.com/opencv/opencv_zoo/tree/main/models/face_detection_yunet, file
`face_detection_yunet_2023mar.onnx`), by Shiqi Yu and contributors, MIT License (the text in
`LICENSE`). It is used as published: tract types the graph once its input is fixed at 640x640.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `detector.onnx` | 232589 | `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` |

Input: `input` (1, 3, 640, 640), BGR, 0 to 255, not normalized. Outputs, for strides 8, 16 and 32
(6400, 1600 and 400 anchors, one per grid cell, row-major): `cls_<stride>` and `obj_<stride>`
(sigmoid scores; a face scores `sqrt(cls * obj)`), `bbox_<stride>` (centre offset in cells, then
the log of the width and height in cells) and `kps_<stride>` (five points as offsets in cells: the
right eye, the left eye, the nose tip, the right and the left mouth corner, the face's own right
and left).
