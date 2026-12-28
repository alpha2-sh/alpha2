use super::*;
use alpha2_extensions::Registry;

fn picture() -> Picture {
    Picture {
        width: 3,
        height: 2,
        format: PixelLayout::Rgba8,
        index: 0,
        start: i64::MIN,
        end: Some(i64::MAX),
        diagnostics: vec![Diagnostic::ReducedPrecision],
    }
}

fn drawn(picture: Picture, place: Place) -> ReaderMessage {
    ReaderMessage::Drawn {
        sequence: 1,
        picture,
        place,
        resident: 0,
    }
}

fn read(message: &ReaderMessage) -> Result<ReaderMessage, WireError> {
    parse_reader(&serde_json::to_vec(message).expect("json"))
}

#[test]
fn a_picture_crosses_with_its_whole_time() {
    let message = drawn(picture(), Place::Stream { length: 24 });
    assert_eq!(read(&message), Ok(message));
}

#[test]
fn a_picture_that_cannot_be_is_refused() {
    let stream = |length| Place::Stream { length };
    let half = Picture {
        format: PixelLayout::LinearF16,
        ..picture()
    };
    assert!(read(&drawn(half.clone(), stream(48))).is_ok());
    let wide = Picture {
        width: u32::MAX,
        height: u32::MAX,
        ..picture()
    };
    let backwards = Picture {
        end: Some(i64::MIN),
        ..picture()
    };
    let talkative = Picture {
        diagnostics: vec![Diagnostic::ReducedPrecision; MAX_DIAGNOSTICS + 1],
        ..picture()
    };
    for (picture, place) in [
        (half, stream(24)),
        (picture(), stream(23)),
        (
            picture(),
            Place::Region {
                offset: 0,
                length: 25,
            },
        ),
        (wide, Place::Same),
        (backwards, stream(24)),
        (talkative, stream(24)),
    ] {
        let message = drawn(picture, place);
        assert!(read(&message).is_err(), "{message:?}");
    }
}

#[test]
fn a_report_that_cannot_be_is_refused() {
    let mut report = Registry::with_defaults()
        .probe(br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"/>"#)
        .expect("an svg")
        .expect("a report")
        .1;
    let opened = |report: &ProbeReport| {
        read(&ReaderMessage::Opened {
            sequence: 1,
            report: report.clone(),
            resident: 0,
        })
    };
    assert!(opened(&report).is_ok());
    for durations in [vec![], vec![0], vec![1, -1], vec![i64::MAX, 1]] {
        report.timing = Timing::Frames { durations };
        assert!(opened(&report).is_err(), "{:?}", report.timing);
    }
    report.timing = Timing::Static;
    report.width = 0;
    assert!(opened(&report).is_err());
}

#[test]
fn diagnostics_are_cut_to_what_an_answer_holds() {
    let image = |length| Diagnostic::MissingImage {
        href: "\u{1}".repeat(length),
    };
    let many = vec![image(1); MAX_DIAGNOSTICS + 5];
    assert_eq!(bounded_diagnostics(&many).len(), MAX_DIAGNOSTICS);
    let long = vec![image(MAX_DIAGNOSTIC_TEXT / 2); 3];
    let bounded = bounded_diagnostics(&long);
    assert_eq!(bounded.len(), 2);
    let message = drawn(
        Picture {
            diagnostics: bounded,
            ..picture()
        },
        Place::Same,
    );
    let payload = serde_json::to_vec(&message).expect("json");
    assert!(payload.len() <= MAX_MESSAGE_BYTES);
    assert!(parse_reader(&payload).is_ok());
}

#[test]
fn an_error_crosses_with_its_kind() {
    for error in [
        ExtensionError::Unsupported("a".into()),
        ExtensionError::Malformed("b".into()),
        ExtensionError::Budget("c".into()),
        ExtensionError::MissingResource("d".into()),
        ExtensionError::Mismatch("e".into()),
        ExtensionError::Cancelled,
    ] {
        assert_eq!(ExtensionError::from(Failure::from(&error)), error);
    }
    let long = Failure::from(&ExtensionError::Malformed("\u{e9}".repeat(MAX_ERROR_TEXT)));
    assert_eq!(long.text.len(), MAX_ERROR_TEXT);
}
