use std::sync::atomic::{AtomicBool, Ordering};

use grep_matcher::Matcher;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};

use super::{WalkOpts, dir_span, relative, walk};
use crate::core::items::{Item, ItemPos, Span, Target, one_line};

/// One item per matching line, `path:row:col: line` (1-based on screen),
/// with the match's position. Smart case; binary files are skipped.
pub(super) fn run(
    opts: &WalkOpts,
    pattern: &str,
    cancel: &AtomicBool,
    out: &(dyn Fn(Vec<Item>) + Sync),
) -> Result<(), String> {
    let matcher = RegexMatcherBuilder::new()
        .case_smart(true)
        .build(pattern)
        .map_err(|e| format!("grep: {}", last_line(&e.to_string())))?;
    walk(opts, cancel, || {
        let mut searcher = SearcherBuilder::new()
            .binary_detection(BinaryDetection::quit(0))
            .line_number(true)
            .build();
        let matcher = matcher.clone();
        move |path: std::path::PathBuf| {
            let mut found = Vec::new();
            let rel = one_line(&relative(&path, &opts.cwd));
            let sink = Lossy(|lnum, line: &str| {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                let line = line.trim_end_matches(['\n', '\r']);
                let col = matcher
                    .find(line.as_bytes())
                    .ok()
                    .flatten()
                    .map_or(0, |m| m.start());
                let row = lnum.saturating_sub(1) as usize;
                let pos = format!("{}:{}", row + 1, col + 1);
                let text = one_line(&format!("{rel}:{pos}: {line}"));
                let mut item = Item::plain(&text);
                item.spans.extend(dir_span(&rel));
                let start = rel.len() as u32 + 1;
                item.spans.push(Span {
                    start,
                    end: start + pos.len() as u32,
                    group: "PickerPos".to_string(),
                });
                item.target = Some(Target::Path(path.clone()));
                item.pos = Some(ItemPos { row, col });
                found.push(item);
                Ok(true)
            });
            // An unreadable file is skipped.
            let _ = searcher.search_path(&matcher, &path, sink);
            if !found.is_empty() {
                out(found);
            }
        }
    });
    Ok(())
}

/// The last non-empty line of a multi-line regex error (the reason; the
/// lines before point at the pattern).
fn last_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}
