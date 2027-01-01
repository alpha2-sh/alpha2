//! Web binding public API.

// The release is built with SIMD (`.cargo/config.toml`); a `RUSTFLAGS` override would silently
// ship a slower module.
#[cfg(all(target_arch = "wasm32", not(target_feature = "simd128")))]
compile_error!(
    "alpha2's wasm modules require WebAssembly SIMD; add `-C target-feature=+simd128` to RUSTFLAGS"
);

/// Largest audio block the browser binding mixes in one call (`audioMaxBlock` in JS). Bounds
/// the wasm-side scratch buffers.
#[cfg(target_arch = "wasm32")]
pub(crate) const AUDIO_BLOCK: usize = 4_096;

#[cfg(target_arch = "wasm32")]
mod assets;
#[cfg(target_arch = "wasm32")]
mod audio_layout;
#[cfg(any(target_arch = "wasm32", test))]
mod audio_store;
#[cfg(target_arch = "wasm32")]
mod captions;
#[cfg(any(target_arch = "wasm32", test))]
mod completion;
#[cfg(target_arch = "wasm32")]
mod cpu_backend;
#[cfg(target_arch = "wasm32")]
mod curves;
#[cfg(any(target_arch = "wasm32", test))]
mod degraded;
#[cfg(target_arch = "wasm32")]
mod diagnose;
#[cfg(target_arch = "wasm32")]
mod edit;
#[cfg(any(target_arch = "wasm32", test))]
#[cfg(any(target_arch = "wasm32", test))]
mod error;
#[cfg(target_arch = "wasm32")]
mod extract;
#[cfg(target_arch = "wasm32")]
mod geometry;
#[cfg(target_arch = "wasm32")]
mod interop;
#[cfg(target_arch = "wasm32")]
mod layers;
#[cfg(target_arch = "wasm32")]
mod loudness;
#[cfg(target_arch = "wasm32")]
mod panic_hook;
#[cfg(target_arch = "wasm32")]
mod parameter_sets;
#[cfg(any(target_arch = "wasm32", test))]
mod placement;
#[cfg(target_arch = "wasm32")]
mod playback;
#[cfg(any(target_arch = "wasm32", test))]
mod plugin_manifest;
#[cfg(target_arch = "wasm32")]
mod present;
#[cfg(target_arch = "wasm32")]
mod process;
#[cfg(target_arch = "wasm32")]
mod project_audio;
#[cfg(target_arch = "wasm32")]
mod project_cache;
#[cfg(target_arch = "wasm32")]
mod project_handle;
#[cfg(target_arch = "wasm32")]
mod project_update;
#[cfg(any(target_arch = "wasm32", test))]
mod readback_wait;
#[cfg(target_arch = "wasm32")]
mod resample;
#[cfg(any(target_arch = "wasm32", test))]
mod rgb_to_i420;
#[cfg(target_arch = "wasm32")]
mod sound_stretches;
#[cfg(target_arch = "wasm32")]
mod submission_ticks;
#[cfg(any(target_arch = "wasm32", test))]
mod text;
#[cfg(target_arch = "wasm32")]
mod time_curves;
#[cfg(target_arch = "wasm32")]
mod waveform;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
mod working_set;
