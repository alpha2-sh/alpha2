# alpha2-audio

Platform-independent audio DSP core for alpha2.

Part of [alpha2](https://github.com/alpha2-sh/alpha2), a media engine that renders timeline projects on the GPU. It has second-order filters of eight shapes, a compressor, an expander, a ducker, a delay, a reverb, a stereo matrix, a limiter, loudness measurement, resampling and time stretching; processors run in a `ProcessorChain`, which also feeds them keys and control-rate parameter lanes. Most programs use it through the [`alpha2`](https://crates.io/crates/alpha2) crate, which re-exports it as `alpha2::audio`.

- [Documentation](https://docs.rs/alpha2-audio)
- [Repository](https://github.com/alpha2-sh/alpha2)

## License

MIT, copyright Alpha2 contributors.
