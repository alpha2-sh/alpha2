# alpha2-compose

Compiles alpha2 compose specs into project documents.

Part of [alpha2](https://github.com/alpha2-sh/alpha2), a media engine that renders timeline projects on the GPU. A compose spec describes a video by intent: sequences with transitions, stacks, grids, media fitted to their areas, captions, and components such as slideshows, title cards, lower thirds, and comparison grids. `compile` turns it into an ordinary `project.v1` document that `alpha2-model` validates, without reading files or touching a GPU: media facts are passed in by the binding. `diagnose_spec` and `diagnose_template` report every problem in a spec or template at once with paths and fixes ([diagnostics](https://github.com/alpha2-sh/alpha2/blob/main/docs/diagnostics.md)). Exposed in Python (`alpha2.compose`), JavaScript/WebAssembly (`alpha2/compose`), and the Android and Swift mobile bindings.

- [Documentation](https://docs.rs/alpha2-compose)
- [Repository](https://github.com/alpha2-sh/alpha2)

## License

MIT, copyright Alpha2 contributors.
