//! Prints the native determinism hashes, or a browser fixture with `fixture` or `bus-fixture`.

fn main() {
    let fixture = match std::env::args().nth(1).as_deref() {
        Some("fixture") => Some(alpha2_audio_determinism::browser_fixture()),
        Some("bus-fixture") => Some(alpha2_audio_determinism::browser_bus_fixture()),
        _ => None,
    };
    if let Some(fixture) = fixture {
        println!("{}", serde_json::to_string_pretty(&fixture).expect("JSON"));
        return;
    }
    println!("{:016x}", alpha2_audio_determinism::render_hash());
    println!("{:016x}", alpha2_audio_determinism::waveform_hash());
    println!("{:016x}", alpha2_audio_determinism::loudness_hash());
    println!("{:016x}", alpha2_audio_determinism::time_map_hash());
    println!("{:016x}", alpha2_audio_determinism::resample_hash());
    println!("{:016x}", alpha2_audio_determinism::mono_hash());
    println!("{:016x}", alpha2_audio_determinism::rate_and_blocks_hash());
    println!("{:016x}", alpha2_audio_determinism::stretch_hash());
    println!("{:016x}", alpha2_audio_determinism::bus_mix_hash());
    println!("{:016x}", alpha2_audio_determinism::tapped_bus_hash());
    println!(
        "{:016x}",
        alpha2_audio_determinism::mapped_and_pitched_mix_hash()
    );
    println!("{:016x}", alpha2_audio_determinism::curved_mix_hash());
    println!("{:016x}", alpha2_audio_determinism::integer_pcm_hash());
    println!("{:016x}", alpha2_audio_determinism::time_curve_hash());
}
