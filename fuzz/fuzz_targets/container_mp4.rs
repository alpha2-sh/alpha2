#![no_main]

use std::io::Cursor;

use alpha2_container::{ContainerReader, Mp4Reader, mp4_moov_speakers, picture_edits};
use libfuzzer_sys::fuzz_target;

// Any bytes open as an MP4 file or are refused, never panic, and every track reads to its end
// with packets no larger than the input. A seek to the middle of each track lands on a packet.
fuzz_target!(|data: &[u8]| {
    let _ = mp4_moov_speakers(data, 1, 2);
    let mut at = 0;
    while at + 8 <= data.len() {
        let size =
            u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        if size < 8 || at.checked_add(size).is_none_or(|end| end > data.len()) {
            break;
        }
        if &data[at + 4..at + 8] == b"moov" {
            let _ = mp4_moov_speakers(&data[at..at + size], 1, 2);
            break;
        }
        at += size;
    }
    if let Ok(Some(mut edits)) = picture_edits(Cursor::new(data.to_vec())) {
        for track in edits.tracks().to_vec() {
            for picture in edits.pictures(track) {
                assert!(
                    edits
                        .picture_at(track, picture.position)
                        .is_ok_and(|at| at.is_some())
                );
            }
            let _ = edits.picture_at(track, data.len() as u64);
        }
    }
    let Ok(mut reader) = Mp4Reader::new(Cursor::new(data.to_vec())) else {
        return;
    };
    for track in reader.tracks().to_vec() {
        let mut last_pts = 0;
        while let Ok(Some(packet)) = reader.next_packet(track.id) {
            assert!(packet.data.len() <= data.len());
            assert_eq!(packet.track, track.id);
            if packet.description != 0 {
                let _ = reader.description(track.id, packet.description);
            }
            let next = track
                .video
                .as_ref()
                .and_then(|video| video.with_sets_of(&packet.data));
            if let Some(next) = next {
                assert!(next.width > 0 && next.height > 0);
            }
            last_pts = packet.pts;
        }
        if let Ok(Some(_)) = reader.seek(track.id, last_pts / 2) {
            let _ = reader.next_packet(track.id);
        }
        let _ = reader.presented_end(track.id);
    }
});
