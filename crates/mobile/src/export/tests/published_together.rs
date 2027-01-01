use alpha2_host_media::partial::hooks::ON_EVENT;

use super::*;

const EARLIER: &[u8] = b"the file of the export before";

/// Exports a main file and two stems over older files. The cancel comes at the `at`th `step` of
/// publishing. Returns the outcome and which files are new: the stems, then the main file.
fn cancelled_at(
    step: &'static str,
    at: usize,
    (name, video): (&str, bool),
) -> (Result<serde_json::Value, Alpha2Error>, [bool; 3]) {
    let main = temp_output(name);
    let stems = ["first", "second"].map(|stem| temp_output(&format!("{name}.{stem}.wav")));
    let outputs = [&stems[0], &stems[1], &main];
    for path in outputs {
        std::fs::write(path, EARLIER).expect("an older file");
    }
    let encoders = Arc::new(Encoders::default());
    let (cancel, reached) = (encoders.cancel.clone(), std::cell::Cell::new(0));
    ON_EVENT.set(Some(Box::new(move |event| {
        if event == step {
            reached.set(reached.get() + 1);
            if reached.get() == at {
                cancel.cancel();
            }
        }
    })));
    let outcome = export_tone(
        &encoders,
        &main,
        crate::ExportRequest {
            include_video: Some(video),
            video_codec: video.then(|| "vp9".into()),
            include_audio: true,
            audio_codec: Some("aac".into()),
            stems: stems.iter().map(|path| stem(path)).collect(),
            overwrite: true,
            ..crate::ExportRequest::default()
        },
    );
    ON_EVENT.set(None);
    assert!(
        encoders.cancel.is_cancelled(),
        "{name}: {step} {at} is never reached"
    );
    let new = outputs.map(|path| std::fs::read(path).expect("an output") != EARLIER);
    let left = std::fs::read_dir(std::env::temp_dir())
        .expect("the folder")
        .filter_map(|entry| entry.expect("an entry").file_name().into_string().ok())
        .filter(|file| file.contains("a2partial") && file.contains(&format!("-{name}")))
        .collect::<Vec<_>>();
    assert!(left.is_empty(), "{left:?}");
    for path in outputs {
        let _ = std::fs::remove_file(path);
    }
    (outcome, new)
}

#[test]
fn a_cancel_replaces_every_output_of_an_export_or_none() {
    for output in [("together.mkv", true), ("together.m4a", false)] {
        for at in 1..=3 {
            let (outcome, new) = cancelled_at("sync", at, output);
            assert!(
                matches!(outcome, Err(Alpha2Error::Aborted)),
                "{output:?}, sync {at}: {outcome:?}"
            );
            assert_eq!(new, [false; 3], "{output:?}, sync {at}");

            let (outcome, new) = cancelled_at("rename", at, output);
            outcome.expect("a cancel after the first move is too late");
            assert_eq!(new, [true; 3], "{output:?}, rename {at}");
        }
    }
}
