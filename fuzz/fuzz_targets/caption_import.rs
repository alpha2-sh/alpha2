#![no_main]

use alpha2_model::{
    Captions, MAX_CUES_AT_ONCE, MAX_TEXT_CONTENT_BYTES, parse_srt, parse_webvtt, stack_cues,
};
use alpha2_time::{MAX_SERIALIZED_TICKS, MediaTime};
use libfuzzer_sys::fuzz_target;

// Any text reads as SRT or WebVTT cues or is refused, never panics, and runs in time linear in its
// size. Cues come out as a caption track holds them, and no two cues of one row are shown at once.
// The first byte picks the format: odd for WebVTT.
fuzz_target!(|data: &[u8]| {
    let Some((&format, text)) = data.split_first() else {
        return;
    };
    let Ok(text) = std::str::from_utf8(text) else {
        return;
    };
    let parsed = if format & 1 == 1 {
        parse_webvtt(text)
    } else {
        parse_srt(text)
    };
    let Ok(imported) = parsed else {
        return;
    };
    let cues = &imported.cues;
    for cue in cues {
        let range = cue.timeline_range;
        assert!(
            !range.is_empty() && range.start() >= MediaTime::ZERO,
            "{cue:?}"
        );
        assert!(range.end().ticks() <= MAX_SERIALIZED_TICKS, "{cue:?}");
        let text = cue.text.text();
        assert!(!text.trim().is_empty() && text.len() <= MAX_TEXT_CONTENT_BYTES);
    }
    assert!(cues.is_sorted_by_key(|cue| cue.timeline_range.start()));
    let mut ends = Vec::<MediaTime>::new();
    for (cue, stacked) in cues.iter().zip(stack_cues(&Captions::default(), cues)) {
        assert!(stacked.row < MAX_CUES_AT_ONCE && stacked.row <= ends.len());
        let end = cue.timeline_range.end();
        match ends.get_mut(stacked.row) {
            Some(held) => {
                assert!(*held <= cue.timeline_range.start(), "{cue:?}");
                *held = end;
            }
            None => ends.push(end),
        }
    }
});
