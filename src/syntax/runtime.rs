//! The runtime path: directories that may hold `parser/`, `queries/` and
//! `themes/`.

use std::path::{Path, PathBuf};

/// Config dir, site dir, `extra` (from `config.toml`), then the system
/// runtime, in that order. Entries that aren't directories are skipped.
pub fn runtime_dirs(
    config: Option<&Path>,
    site: Option<&Path>,
    extra: &[PathBuf],
    system: Option<&Path>,
) -> Vec<PathBuf> {
    config
        .into_iter()
        .chain(site)
        .chain(extra.iter().map(PathBuf::as_path))
        .chain(system)
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf)
        .collect()
}
