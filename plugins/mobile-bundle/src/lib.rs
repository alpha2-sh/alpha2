//! Mobile static library combining `alpha2-mobile` with the statically linked first-party Rust
//! plugins.

pub use alpha2_mobile::*;

#[expect(unsafe_code, reason = "exports the linked-plugins hook symbol")]
#[unsafe(no_mangle)]
extern "Rust" fn _alpha2_linked_plugins() -> &'static [alpha2_mobile::LinkedPluginEntry] {
    &[
        ("alpha2.beats", alpha2_plugin_beats::plugin_table),
        ("alpha2.scenes", alpha2_plugin_scenes::plugin_table),
        ("alpha2.silence", alpha2_plugin_silence::plugin_table),
        ("alpha2.track", alpha2_plugin_track::plugin_table),
        ("alpha2.denoise", alpha2_plugin_denoise::plugin_table),
        ("alpha2.object", alpha2_plugin_object::plugin_table),
        ("alpha2.matte", alpha2_plugin_matte::plugin_table),
        ("alpha2.faces", alpha2_plugin_faces::plugin_table),
    ]
}
