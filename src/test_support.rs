//! Test-only helpers shared by unit tests.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// A runtime-path directory holding `parser/neotest.so`, compiled once per
/// test process from the committed fixture grammar in
/// `tests/fixtures/neotest/`. Returns `None` (after an `eprintln!` note) when
/// `cc` is unavailable, so callers can skip:
///
/// ```ignore
/// let Some(rt) = fixture_runtime() else { return };
/// ```
pub fn fixture_runtime() -> Option<PathBuf> {
    static RUNTIME: OnceLock<Option<PathBuf>> = OnceLock::new();
    let rt = RUNTIME.get_or_init(build_fixture).clone();
    if rt.is_none() {
        eprintln!("skipping: no cc");
    }
    rt
}

/// Skips (returns `None`) only when `cc` is not installed. Any other failure
/// (temp dir setup, `cc` exiting non-zero) panics, so a broken fixture can't
/// silently skip every test that needs it.
fn build_fixture() -> Option<PathBuf> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest/src");
    // Kept for the process lifetime: tests load the .so from here, and a
    // loaded library must not have its file pulled out from under it mid-run.
    let dir = tempfile::Builder::new()
        .prefix("neo-fixture-")
        .tempdir()
        .expect("fixture: create temp dir")
        .keep();
    let parser_dir = dir.join("parser");
    std::fs::create_dir_all(&parser_dir).expect("fixture: create parser dir");
    let out = parser_dir.join("neotest.so");
    let output = match Command::new("cc")
        .args(["-shared", "-fPIC", "-O1", "-I"])
        .arg(&src)
        .arg(src.join("parser.c"))
        .arg("-o")
        .arg(&out)
        .output()
    {
        Ok(output) => output,
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        Err(e) => panic!("fixture: spawning cc failed: {e}"),
    };
    assert!(
        output.status.success(),
        "fixture: cc failed ({}):\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Some(dir)
}
