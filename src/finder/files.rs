use std::sync::atomic::{AtomicBool, Ordering};

use super::{WalkOpts, dir_span, relative, walk};
use crate::core::items::{Item, Target, one_line};

/// One item per file: the path relative to `cwd`, its directory dimmed.
pub(super) fn run(
    opts: &WalkOpts,
    cancel: &AtomicBool,
    out: &mut dyn FnMut(Item),
) -> Result<(), String> {
    for path in walk(opts) {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let rel = one_line(&relative(&path, &opts.cwd));
        let mut item = Item::plain(&rel);
        item.spans.extend(dir_span(&rel));
        item.target = Some(Target::Path(path));
        out(item);
    }
    Ok(())
}
