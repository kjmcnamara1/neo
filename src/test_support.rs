//! Test-only helpers shared by unit tests.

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

fn build_fixture() -> Option<PathBuf> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest/src");
    // Kept for the process lifetime: tests load the .so from here, and a
    // loaded library must not have its file pulled out from under it mid-run.
    let dir = tempfile::Builder::new()
        .prefix("neo-fixture-")
        .tempdir()
        .ok()?
        .keep();
    let parser_dir = dir.join("parser");
    std::fs::create_dir_all(&parser_dir).ok()?;
    let out = parser_dir.join("neotest.so");
    let status = Command::new("cc")
        .args(["-shared", "-fPIC", "-O1", "-I"])
        .arg(&src)
        .arg(src.join("parser.c"))
        .arg("-o")
        .arg(&out)
        .status()
        .ok()?;
    status.success().then_some(dir)
}
