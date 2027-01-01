use super::*;

fn padded_png(length: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(length, 0);
    bytes
}

#[test]
fn a_still_is_read_up_to_its_cap_and_refused_past_it() {
    let dir = std::env::temp_dir().join(format!("alpha2-read-still-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let cap = 64 * 1024;
    let at = dir.join("at.png");
    std::fs::write(&at, padded_png(cap)).expect("write");
    let over = dir.join("over.png");
    std::fs::write(&over, padded_png(cap + 1)).expect("write");
    let other = dir.join("other.bin");
    std::fs::write(&other, vec![0; cap + 1]).expect("write");
    let read_at = read_still_within(&at, cap as u64);
    let read_over = read_still_within(&over, cap as u64);
    let read_other = read_still_within(&other, cap as u64);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(read_at.expect("at the cap"), Some(padded_png(cap)));
    assert!(
        matches!(read_over, Err(DecodeError::Unsupported(_))),
        "{read_over:?}"
    );
    assert_eq!(read_other.expect("not a still"), None);
}

#[cfg(target_os = "linux")]
#[test]
fn a_still_whose_length_is_not_known_ahead_is_read_only_one_byte_past_its_cap() {
    let dir = std::env::temp_dir().join(format!("alpha2-read-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let cap = 64 * 1024;
    let read = |length: usize| {
        let fifo = dir.join(format!("{length}.png"));
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        let writer = {
            let fifo = fifo.clone();
            std::thread::spawn(move || {
                use std::io::Write as _;
                let mut pipe = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&fifo)
                    .expect("writer");
                let _ = pipe.write_all(&padded_png(length));
            })
        };
        let read = read_still_within(&fifo, cap as u64);
        writer.join().expect("writer");
        read
    };
    let at = read(cap);
    let over = read(cap + 1);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(at.expect("at the cap").map(|bytes| bytes.len()), Some(cap));
    assert!(matches!(over, Err(DecodeError::Unsupported(_))), "{over:?}");
}

#[test]
fn a_flush_continues_after_the_picture_given() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/exif-orientation-6.jpg");
    let cancel = CancelToken::default();
    let mut stream = StillStream::open(&path).expect("still");
    stream.flush().expect("flush");
    assert!(matches!(
        stream.decode_next(&cancel).expect("picture"),
        DecodeEvent::Video(_)
    ));
    stream.flush().expect("flush");
    assert!(matches!(
        stream.decode_next(&cancel).expect("end"),
        DecodeEvent::EndOfStream
    ));
}
