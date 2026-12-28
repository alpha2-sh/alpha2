#![no_main]

use alpha2_host_readers::protocol::{
    MAGIC, MAX_DIAGNOSTICS, MAX_ERROR_TEXT, MAX_MESSAGE_BYTES, Place, ReaderMessage, parse_host,
    parse_reader, tag,
};
use alpha2_host_worker::{read_frame, skip_to_magic};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut reader = data;
    if skip_to_magic(&mut reader, &MAGIC).is_err() {
        return;
    }
    while let Ok(frame) = read_frame(&mut reader, MAX_MESSAGE_BYTES) {
        assert!(frame.payload.len() <= MAX_MESSAGE_BYTES);
        if frame.tag != tag::MESSAGE {
            continue;
        }
        if let Ok(asked) = parse_host(&frame.payload) {
            let written = serde_json::to_vec(&asked).expect("a message is written");
            assert_eq!(parse_host(&written).expect("a message is read back"), asked);
        }
        let Ok(message) = parse_reader(&frame.payload) else {
            continue;
        };
        match &message {
            ReaderMessage::Opened { report, .. }
            | ReaderMessage::Probed {
                report: Some(report),
                ..
            } => {
                assert!(report.width > 0 && report.height > 0);
                assert!(report.diagnostics.len() <= MAX_DIAGNOSTICS);
                let _ = report.timing.duration();
            }
            ReaderMessage::Drawn { picture, place, .. } => {
                let length = picture.byte_len().expect("a checked picture has a length") as u64;
                if let Place::Region { length: stated, .. } | Place::Stream { length: stated } =
                    place
                {
                    assert_eq!(*stated, length);
                }
            }
            ReaderMessage::Failed { failure, .. } => assert!(failure.text.len() <= MAX_ERROR_TEXT),
            _ => {}
        }
        let written = serde_json::to_vec(&message).expect("a message is written");
        assert_eq!(
            parse_reader(&written).expect("a message is read back"),
            message
        );
    }
});
