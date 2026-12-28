//! Tests that need a process of their own.

use std::process::Command;

const ALONE: &str = "ALPHA2_TEST_ALONE";

/// Runs the calling test's `body` in a child process of the test binary, which runs that test
/// alone.
///
/// # Panics
/// When the child does not pass the test, or `body` is not a closure written in a test.
pub fn in_own_process<Body: FnOnce()>(body: Body) {
    if std::env::var_os(ALONE).is_some() {
        body();
        return;
    }
    let path = std::any::type_name::<Body>();
    let test = path
        .split_once("::")
        .and_then(|(_, path)| path.strip_suffix("::{{closure}}"))
        .expect("a closure of a test");
    let child = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env(ALONE, "1")
        .output()
        .expect("child");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );
    eprintln!("{stderr}");
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{test}: {}\n{stdout}",
        child.status
    );
}
