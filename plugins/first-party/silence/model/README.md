# Voice-activity model

`../resources/vad.onnx` is the 16 kHz graph of [Silero VAD v5](https://github.com/snakers4/silero-vad) (MIT License, `LICENSE`). `derive.py` derives it from `src/silero_vad/data/silero_vad_op18_ifless.onnx` by keeping only the 16 kHz branch of its single `If` node (which `tract` cannot type with both branches); weights are unchanged.

| File | SHA-256 |
| --- | --- |
| `silero_vad_op18_ifless.onnx` (published) | `7671cd04b004e9076da0d4a7b1a5aec36adf161c39230c1cb94a4fd5db6bbd28` |
| `vad.onnx` (derived) | `a02089a54f5d8c9317c6b3b26745497d75b2d7ffb94521c918dcfc1b99bcf658` |

## Tensor contract

- Inputs: `input` `(1, 576)` (64 samples from the previous block followed by 512 new samples at 16 kHz) and `state` `(2, 1, 128)` (zeros at start).
- Outputs: `output` `(1, 1)` (speech probability) and `stateN` (next state).
