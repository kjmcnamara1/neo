use std::sync::atomic::AtomicBool;

use super::{WalkOpts, dir_span, relative, walk};
use crate::core::explorer::devicon;
use crate::core::items::{Item, Span, Target, one_line};

/// One item per file: the path relative to `cwd`, its directory dimmed. With
/// `filename_first`: its devicon (with `icons`), its file name, then its
/// directory dimmed.
pub(super) fn run(
    opts: &WalkOpts,
    cancel: &AtomicBool,
    out: &(dyn Fn(Vec<Item>) + Sync),
) -> Result<(), String> {
    let first = opts.filename_first;
    let icons = opts.icons;
    let cwd = opts.cwd.clone();
    walk(opts, cancel, || {
        let cwd = cwd.clone();
        move |path: std::path::PathBuf| {
            let rel = one_line(&relative(&path, &cwd));
            let mut item = if first {
                let name = path.file_name().map_or("", |n| n.to_str().unwrap_or(""));
                let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
                let mut text = String::new();
                let mut spans = Vec::new();
                if icons {
                    let (icon, _) = devicon(name);
                    text = format!("{icon} ");
                    spans.push(Span {
                        start: 0,
                        end: icon.len() as u32,
                        group: "DevIcon".to_string(),
                    });
                }
                text.push_str(name);
                if !dir.is_empty() {
                    let start = text.len() as u32 + 2;
                    text.push_str("  ");
                    text.push_str(dir);
                    spans.push(Span {
                        start,
                        end: text.len() as u32,
                        group: "PickerDir".to_string(),
                    });
                }
                let mut item = Item::plain(&text);
                item.spans = spans;
                item
            } else {
                let mut item = Item::plain(&rel);
                item.spans.extend(dir_span(&rel));
                item
            };
            item.target = Some(Target::Path(path));
            out(vec![item]);
        }
    });
    Ok(())
}
