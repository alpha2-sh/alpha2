//! Non-UTF-8 arguments, a closed stdout and a picture too large to draw end the CLI with status 1
//! and one diagnostic, never a panic.

use std::path::PathBuf;
use std::process::{Command, Stdio};

#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_refused_without_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let output = Command::new(env!("CARGO_BIN_EXE_alpha2"))
        .arg("probe")
        .arg(std::ffi::OsStr::from_bytes(b"caf\xff.mp4"))
        .output()
        .expect("alpha2 runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is not valid UTF-8"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn a_closed_stdout_ends_the_command_with_status_1() {
    let corpus =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/h264-long-gop.mp4");
    // Close the reading end first so the first write fails however fast the command runs.
    let (reader, writer) = std::io::pipe().expect("a pipe");
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_alpha2"))
        .arg("probe")
        .arg(&corpus)
        .stdout(Stdio::from(writer))
        .stderr(Stdio::piped())
        .output()
        .expect("alpha2 runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("alpha2: standard output:"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_thumbnail_of_an_extreme_pixel_aspect_ratio_ends_with_a_message() {
    let corpus =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/h264-bt709-pasp.mp4");
    let bytes = std::fs::read(corpus).expect("corpus");
    let at = bytes
        .windows(4)
        .position(|window| window == b"pasp")
        .expect("a pasp box");
    for (ratio, refused) in [(4_u32, false), (40_000, true)] {
        let mut patched = bytes.clone();
        patched[at + 4..at + 8].copy_from_slice(&ratio.to_be_bytes());
        patched[at + 8..at + 12].copy_from_slice(&1_u32.to_be_bytes());
        let input = std::env::temp_dir().join(format!(
            "alpha2-pixel-aspect-{}-{ratio}.mp4",
            std::process::id()
        ));
        let picture = input.with_extension("png");
        std::fs::write(&input, patched).expect("input");
        for command in ["thumbnail", "render"] {
            let output = Command::new("sh")
                .arg("-c")
                .arg("ulimit -c 0; ulimit -v 4000000; exec \"$@\"")
                .arg("sh")
                .arg(env!("CARGO_BIN_EXE_alpha2"))
                .arg(command)
                .arg(&input)
                .arg(&picture)
                .output()
                .expect("alpha2 runs");
            let stderr = String::from_utf8_lossy(&output.stderr);
            if refused {
                assert_eq!(output.status.code(), Some(1), "{command}: {stderr}");
                assert!(
                    stderr.contains("(pixel aspect ratio 40000:1) is larger than alpha2 draws"),
                    "{command}: {stderr}"
                );
            } else {
                assert!(output.status.success(), "{command}: {stderr}");
            }
        }
        let _ = std::fs::remove_file(input);
        let _ = std::fs::remove_file(picture);
    }
}
