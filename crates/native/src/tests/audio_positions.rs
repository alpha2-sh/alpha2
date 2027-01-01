use super::*;

fn decoded(path: &Path, rate: u32) -> Vec<(i64, f32)> {
    let mut decoder = NativeAudioDecoder::open(path, rate).expect("audio decoder");
    let cancel = CancelToken::default();
    let mut samples = Vec::new();
    while let DecodeEvent::Audio(block) = decoder.decode_next(&cancel).expect("audio block") {
        samples.extend((block.start_sample..).zip(block.channels[0].iter().copied()));
    }
    samples
}

#[test]
fn a_file_is_heard_from_its_first_to_its_last_audible_sample() {
    let corpus_file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/audio-sample-positions.json");
    let cases: serde_json::Value =
        serde_json::from_slice(&fs::read(corpus_file).expect("cases")).expect("valid cases");
    let threshold = cases["threshold"].as_f64().expect("threshold");
    let mut wrong = Vec::new();
    for case in cases["files"].as_array().expect("files") {
        let name = case["file"].as_str().expect("file");
        let rate = u32::try_from(case["rate"].as_u64().expect("rate")).expect("small");
        let audible: Vec<i64> = decoded(&corpus(name), rate)
            .into_iter()
            .filter(|(_, sample)| f64::from(sample.abs()) > threshold)
            .map(|(at, _)| at)
            .collect();
        let found = [audible[0], audible[audible.len() - 1]];
        let expected = ["first", "last"].map(|edge| case[edge].as_i64().expect("a sample"));
        if (0..2).any(|edge| (found[edge] - expected[edge]).abs() > 2) {
            wrong.push(format!("{name}: {found:?}, not {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
