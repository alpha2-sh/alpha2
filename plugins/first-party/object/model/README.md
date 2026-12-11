# Object models

- `../resources/tracker.onnx`: VitTrack `2023sep` ([`object_tracking_vittrack_2023sep.onnx`](https://github.com/opencv/opencv_zoo/tree/main/models/object_tracking_vittrack)) from the OpenCV Model Zoo, Apache License 2.0 (`LICENSE`, `NOTICE`). Loaded lazily when `params.mode` is `"track"`, used unmodified via `tract-onnx`.
- `../resources/detector.onnx`: YOLOX-Nano `0.1.1rc0` ([`yolox_nano.onnx`](https://github.com/Megvii-BaseDetection/YOLOX/releases/tag/0.1.1rc0)) by Megvii Technology, Apache License 2.0 (`LICENSE`, `NOTICE`). Loaded lazily when `params.mode` is `"detect"`, used unmodified via `tract-onnx`.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `tracker.onnx` | 714726 | `2990f0b7cd44d92afa48cd97db6de7be113fc1d9594fddb74e2725c10478e91d` |
| `detector.onnx` | 3659407 | `c789161ed43c8269fcd4e67c67eeeb4e80c622da2eb296a20bc6007bd18a0b7d` |

## Tensor contracts

- `tracker.onnx`: inputs `template` `(1, 3, 128, 128)` and `search` `(1, 3, 256, 256)` in RGB ImageNet normalization (`mean = [0.485, 0.456, 0.406]`, `std = [0.229, 0.224, 0.225]`), cropped around the box at factors `2.0` and `4.0` (widened up to `6.0` during occlusion) with zero padding outside the frame. Outputs on a `16x16` grid: `output1` `(1, 1, 16, 16)` score map, `output2` `(1, 2, 16, 16)` normalized box `(width, height)`, and `output3` `(1, 2, 16, 16)` cell center offsets `(dx, dy)`. Peak selection weights `output1` by a `16x16` 2D Hanning window and reads the unwindowed score at the selected cell.
- `detector.onnx`: input `(1, 3, 416, 416)` top-left letterboxed BGR in `0..255` with pad value `114.0`. Output `(1, 3549, 85)` over row-major anchors at strides 8 (`52x52`), 16 (`26x26`), and 32 (`13x13`): `(tx, ty, tw, th, objectness, class_0..class_79)` for the 80 COCO classes, where `objectness` and `class_*` are sigmoid probabilities and box size is `exp(tw) * stride` by `exp(th) * stride`.
