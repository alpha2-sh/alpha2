//! MP4 files made from others by changing their boxes.

use std::ops::Range;

/// `file` with the edit list of its sound replaced, each edit given as its milliseconds and the
/// first sample it plays.
///
/// # Panics
/// When the index (`moov`) is not the last box, its times are not in milliseconds, or the sound
/// has no edit list to replace.
#[must_use]
pub fn with_sound_edits(file: &[u8], edits: &[(u32, u32)]) -> Vec<u8> {
    let moov = last_index(file);
    let mvhd = child(file, inside(&moov), *b"mvhd");
    assert_eq!(
        file[mvhd.start + 20..mvhd.start + 24],
        1_000_u32.to_be_bytes(),
        "the movie counts milliseconds"
    );
    let sound = track(file, &moov, *b"soun");
    let replaced = child(file, inside(&sound), *b"edts");

    let mut list = vec![0; 4];
    list.extend(length(edits.len()));
    for (milliseconds, first_sample) in edits {
        list.extend(milliseconds.to_be_bytes());
        list.extend(first_sample.to_be_bytes());
        list.extend(0x0001_0000_u32.to_be_bytes());
    }
    let replacement = boxed(*b"edts", &boxed(*b"elst", &list));

    let mut edited = file.to_vec();
    for outer in [&moov, &sound] {
        let size = outer.len() - replaced.len() + replacement.len();
        edited[outer.start..outer.start + 4].copy_from_slice(&length(size));
    }
    edited.splice(replaced, replacement);
    edited
}

/// `file` with its video's clean aperture (`clap`) declared as the middle `width`x`height` of the
/// pictures.
///
/// # Panics
/// When the index (`moov`) is not the last box.
#[must_use]
pub fn with_clean_aperture(file: &[u8], width: u32, height: u32) -> Vec<u8> {
    let moov = last_index(file);
    let video = track(file, &moov, *b"vide");
    let media = child(file, inside(&video), *b"mdia");
    let information = child(file, inside(&media), *b"minf");
    let table = child(file, inside(&information), *b"stbl");
    let descriptions = child(file, inside(&table), *b"stsd");
    let (_, entry) = boxes(file, descriptions.start + 16..descriptions.end).swap_remove(0);
    let aperture = [width, 1, height, 1, 0, 1, 0, 1]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect::<Vec<_>>();
    let aperture = boxed(*b"clap", &aperture);

    let mut edited = file.to_vec();
    for outer in [
        &moov,
        &video,
        &media,
        &information,
        &table,
        &descriptions,
        &entry,
    ] {
        edited[outer.start..outer.start + 4].copy_from_slice(&length(outer.len() + aperture.len()));
    }
    edited.splice(entry.end..entry.end, aperture);
    edited
}

fn last_index(file: &[u8]) -> Range<usize> {
    let moov = child(file, 0..file.len(), *b"moov");
    assert_eq!(moov.end, file.len(), "the index is last");
    moov
}

fn track(file: &[u8], moov: &Range<usize>, media_kind: [u8; 4]) -> Range<usize> {
    boxes(file, inside(moov))
        .into_iter()
        .filter(|(kind, _)| *kind == *b"trak")
        .map(|(_, trak)| trak)
        .find(|trak| {
            let media = child(file, inside(trak), *b"mdia");
            let handler = child(file, inside(&media), *b"hdlr");
            file[handler.start + 16..handler.start + 20] == media_kind
        })
        .unwrap_or_else(|| panic!("no {} track", String::from_utf8_lossy(&media_kind)))
}

fn boxed(kind: [u8; 4], content: &[u8]) -> Vec<u8> {
    [&length(content.len() + 8), &kind[..], content].concat()
}

fn length(bytes: usize) -> [u8; 4] {
    u32::try_from(bytes).expect("a small file").to_be_bytes()
}

const fn inside(outer: &Range<usize>) -> Range<usize> {
    outer.start + 8..outer.end
}

fn child(file: &[u8], within: Range<usize>, kind: [u8; 4]) -> Range<usize> {
    boxes(file, within)
        .into_iter()
        .find(|(found, _)| *found == kind)
        .map_or_else(
            || panic!("no {} box", String::from_utf8_lossy(&kind)),
            |(_, range)| range,
        )
}

fn boxes(file: &[u8], within: Range<usize>) -> Vec<([u8; 4], Range<usize>)> {
    let mut found = Vec::new();
    let mut at = within.start;
    while at + 8 <= within.end {
        let word = |from: usize| <[u8; 4]>::try_from(&file[from..from + 4]).expect("four bytes");
        let size = usize::try_from(u32::from_be_bytes(word(at))).expect("a small file");
        found.push((word(at + 4), at..at + size));
        at += size.max(8);
    }
    found
}
