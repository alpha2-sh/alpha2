use std::sync::Arc;

use super::*;
use crate::outline::OUTLINES_READ;

fn faces(bytes: Vec<u8>) -> Result<Vec<CheckedFont>, (u32, TextRasterError)> {
    crate::check_font_file("", &Arc::from(bytes))
}

#[test]
fn every_test_font_reads_whole() {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fonts");
    let mut read = 0;
    for file in std::fs::read_dir(directory).expect("the fonts") {
        let path = file.expect("a file").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        if !name.starts_with("Alpha2Fixture") {
            continue;
        }
        let faces = faces(std::fs::read(&path).expect("the font")).expect("checked");
        assert_eq!(read_whole_font(&faces), Ok(()), "{name}");
        read += 1;
    }
    assert_eq!(read, 10);
}

#[test]
fn faces_that_share_their_glyphs_are_read_once() {
    let pair = include_bytes!("../../../tests/fonts/Alpha2FixturePair.ttc").to_vec();
    let both = faces(pair).expect("checked");
    let outlines = |faces: &[CheckedFont]| {
        OUTLINES_READ.set(0);
        read_whole_font(faces).expect("read");
        OUTLINES_READ.get()
    };
    let first = outlines(&both[..1]);
    let twice = [both[0].clone(), both[0].clone()];
    let lines = {
        OUTLINES_READ.set(0);
        read_line(
            &both[0],
            &LoadedFont::parse(both[0].clone()).expect("parsed"),
        );
        OUTLINES_READ.get()
    };
    assert_eq!(outlines(&twice), first + lines);
    assert!(outlines(&both) > outlines(&twice));
}

#[test]
fn a_variable_font_is_read_at_both_ends_of_its_weights() {
    let font = include_bytes!("../../../tests/fonts/Alpha2FixtureVariable.ttf").to_vec();
    let checked = faces(font).expect("checked").remove(0);
    let font = LoadedFont::parse(checked).expect("parsed");
    assert_eq!(weights(&font), [100, 400, 900]);
}

#[test]
#[ignore = "a measurement; ALPHA2_TIMED_FONT names the file"]
fn time_a_whole_read() {
    let path = std::env::var_os("ALPHA2_TIMED_FONT").expect("ALPHA2_TIMED_FONT");
    let bytes: Arc<[u8]> = std::fs::read(path).expect("the font").into();
    for _ in 0..3 {
        let started = std::time::Instant::now();
        let faces = crate::check_font_file("", &bytes).expect("checked");
        let checked = started.elapsed();
        let started = std::time::Instant::now();
        read_whole_font(&faces).expect("read");
        println!(
            "{} faces: check {checked:?}, whole read {:?}",
            faces.len(),
            started.elapsed()
        );
    }
}
