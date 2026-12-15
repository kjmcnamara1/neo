use std::sync::atomic::AtomicBool;

use super::{WalkOpts, dir_span, relative, walk};
use crate::core::items::{Item, Target, one_line};

/// One item per file: the path relative to `cwd`, its directory dimmed.
pub(super) fn run(
    opts: &WalkOpts,
    cancel: &AtomicBool,
    out: &(dyn Fn(Vec<Item>) + Sync),
) -> Result<(), String> {
    walk(opts, cancel, || {
        |path: std::path::PathBuf| {
            let rel = one_line(&relative(&path, &opts.cwd));
            let mut item = Item::plain(&rel);
            item.spans.extend(dir_span(&rel));
            item.target = Some(Target::Path(path));
            out(vec![item]);
        }
    });
    Ok(())
}
