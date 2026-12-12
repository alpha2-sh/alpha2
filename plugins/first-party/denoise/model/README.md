# Denoise models

- `../resources/enc.onnx`, `../resources/erb_dec.onnx`, `../resources/df_dec.onnx`: DeepFilterNet3 official ONNX export ([`DeepFilterNet3_onnx.tar.gz`](https://github.com/Rikorose/DeepFilterNet/raw/main/models/DeepFilterNet3_onnx.tar.gz)) from [Rikorose/DeepFilterNet](https://github.com/Rikorose/DeepFilterNet), dual-licensed under MIT (`LICENSE-MIT`) or Apache License 2.0 (`LICENSE-APACHE`). Used unmodified in `tract-onnx` when `quality` is `"high"`.
- Fast tier (`quality: "fast"`): uses the `nnnoiseless` crate (Rust port of RNNoise, BSD-3-Clause) with its embedded 48 kHz neural weights; zero external model files are fetched.

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `enc.onnx` | 1954042 | `7c5399d3da8a50ebef1c1a0ae421b33376aa5e45d0e92df16da7e83c9c131916` |
| `erb_dec.onnx` | 3292397 | `ab669a1d10afe20911728b33053a452071042317a90581092b325da7b2f9d895` |
| `df_dec.onnx` | 3340803 | `23114ce3b0f6464b763ee62f7bb8aab6b2a129a21eabd5bcfe59413db05f278a` |

## Signal and tensor contracts

- STFT: 48 kHz, 960-point FFT, 480-sample hop, Vorbis analysis/synthesis window (`sin(pi/2 * sin^2(pi * (n + 0.5) / 960))`), analysis scaled by `1 / 960`.
- ERB filterbank: 481 frequency bins mapped into 32 ERB bands (`min_nb_erb_freqs = 2`), log-power dB exponentially mean-normalized (`alpha = 0.99`, initialized linearly from `-60` to `-90` dB) and divided by `40`.
- Complex features: first 96 frequency bins unit-normalized by exponential moving magnitude (`alpha = 0.99`, initialized linearly from `0.001` to `0.0001`).
- `enc.onnx`: inputs `feat_erb` `(1, 1, S, 32)` and `feat_spec` `(1, 2, S, 96)`, both shifted left by `conv_lookahead = 2` frames with zero right padding. Outputs `e0` `(1, 64, S, 32)`, `e1` `(1, 64, S, 16)`, `e2` `(1, 64, S, 8)`, `e3` `(1, 64, S, 8)`, `emb` `(1, S, 512)`, `c0` `(1, 64, S, 96)`, and `lsnr` `(1, S, 1)`.
- `erb_dec.onnx`: inputs `(emb, e3, e2, e1, e0)`, output `m` `(1, 1, S, 32)` ERB band gains applied to bins `96..481`.
- `df_dec.onnx`: inputs `(emb, c0)`, output `coefs` `(1, S, 96, 10)` (5 complex taps per bin, `df_order = 5`, `df_lookahead = 2`) applied to bins `0..96`.
