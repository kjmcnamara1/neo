//! `:` command-line completion: command names, `:set` options (and boolean
//! values), and file paths, ranked with fzf-style fuzzy matching.

use std::cmp::Reverse;
use std::path::Path;

use nucleo::pattern::{CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher, Utf32Str};

use crate::core::bindings::ACTIONS;
use crate::core::options::{self, Options};
use crate::core::prompt::CompletionItem;
use crate::core::typed;

/// Completes the command line `before` (the text left of the cursor).
/// Returns `None` when the cursor is not in a completable position, or
/// `Some((start, items))` with the char index where the completed word starts
/// and ranked candidates replacing `before[start..]`.
pub fn complete_command_line(
    before: &str,
    root: &Path,
    options: &Options,
) -> Option<(usize, Vec<CompletionItem>)> {
    complete_command_line_with(before, root, options, &[], &[])
}

/// `complete_command_line`, with `buffers` (names) for `:bd` and the custom
/// `actions` (name, description) besides the built-in ones.
pub fn complete_command_line_with(
    before: &str,
    root: &Path,
    options: &Options,
    buffers: &[String],
    actions: &[(String, String)],
) -> Option<(usize, Vec<CompletionItem>)> {
    let lead = before.len() - before.trim_start().len();
    let rest = &before[lead..];
    let Some((raw_name, after_ws)) = rest.split_once(char::is_whitespace) else {
        let start = before[..lead].chars().count();
        let items = fuzzy_match(
            rest,
            typed::COMMANDS
                .iter()
                .map(|c| (c.to_string(), String::new()))
                .chain(
                    ACTIONS
                        .iter()
                        .filter(|(n, _)| !typed::COMMANDS.contains(n))
                        .map(|(n, d)| (n.to_string(), d.to_string())),
                )
                .chain(actions.iter().cloned()),
            false,
        );
        return Some((start, items));
    };
    let name = raw_name.strip_suffix('!').unwrap_or(raw_name);
    if name == "set" {
        return complete_set(before, after_ws, options);
    }
    if matches!(name, "bd" | "bdelete" | "buffer-delete") {
        let arg = after_ws.trim_start();
        let start = before[..before.len() - arg.len()].chars().count();
        let names = buffers.iter().map(|b| (b.clone(), String::new()));
        return Some((start, fuzzy_match(arg, names, true)));
    }
    if !typed::takes_path(name) {
        return None;
    }
    let arg = after_ws.trim_start();
    let start = before[..before.len() - arg.len()].chars().count();
    Some((start, complete_path(arg, root)))
}

/// Completes `:set <option>` and boolean values for `:set <opt> <val>` or
/// `:set <opt>=<val>`.
fn complete_set(
    before: &str,
    after_ws: &str,
    options: &Options,
) -> Option<(usize, Vec<CompletionItem>)> {
    // Do not strip `!` here: leading `!` is fzf negation syntax.
    let arg = after_ws.trim_start();
    let bool_values = |val: &str| {
        let start = before[..before.len() - val.len()].chars().count();
        let items = fuzzy_match(
            val,
            ["true", "false"].map(|v| (v.to_string(), String::new())),
            false,
        );
        Some((start, items))
    };
    if let Some((opt_raw, val_raw)) = arg.split_once('=') {
        let opt = opt_raw.trim();
        let val = val_raw.trim_start();
        if !options::is_bool_option(opt) || val.contains(char::is_whitespace) {
            return None;
        }
        return bool_values(val);
    }
    if let Some((opt, val_raw)) = arg.split_once(char::is_whitespace) {
        let val = val_raw.trim_start();
        if !options::is_bool_option(opt) || val.contains(char::is_whitespace) {
            return None;
        }
        return bool_values(val);
    }
    let start = before[..before.len() - arg.len()].chars().count();
    let candidates = options::OPTION_INFOS.iter().map(|info| {
        (
            info.name.to_string(),
            options.detail(info.name).unwrap_or_default(),
        )
    });
    Some((start, fuzzy_match(arg, candidates, false)))
}

/// Filters and ranks `(text, detail)` candidates with fzf-style `nucleo-matcher`
/// syntax (`'exact`, `^prefix`, `suffix$`, `!not`). An empty query keeps input
/// order with no highlight hits.
pub(crate) fn fuzzy_match(
    query: &str,
    candidates: impl IntoIterator<Item = (String, String)>,
    paths: bool,
) -> Vec<CompletionItem> {
    if query.trim().is_empty() {
        return candidates
            .into_iter()
            .map(|(text, detail)| CompletionItem {
                text,
                detail,
                hits: Vec::new(),
            })
            .collect();
    }
    let mut cfg = if paths {
        Config::DEFAULT.match_paths()
    } else {
        Config::DEFAULT
    };
    cfg.prefer_prefix = true;
    let mut matcher = Matcher::new(cfg);
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut buf = Vec::new();
    let mut scored: Vec<(u32, usize, usize, CompletionItem)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(idx, (text, detail))| {
            let score = pattern.score(Utf32Str::new(&text, &mut buf), &mut matcher)?;
            let mut hits = Vec::new();
            pattern.indices(Utf32Str::new(&text, &mut buf), &mut matcher, &mut hits);
            hits.sort_unstable();
            hits.dedup();
            let len = text.chars().count();
            Some((score, len, idx, CompletionItem { text, detail, hits }))
        })
        .collect();
    scored.sort_by_key(|(score, len, idx, _)| (Reverse(*score), *len, *idx));
    scored.into_iter().map(|(_, _, _, item)| item).collect()
}

/// Entries of `arg`'s directory (relative to `root`) matched fuzzily against
/// its last component. Directories end in `/`; dotfiles show only when the
/// typed name starts with `.`.
fn complete_path(arg: &str, root: &Path) -> Vec<CompletionItem> {
    let (dir, file) = match arg.rfind('/') {
        Some(i) => (&arg[..=i], &arg[i + 1..]),
        None => ("", arg),
    };
    let read = crate::paths::expand_tilde(Path::new(if dir.is_empty() { "." } else { dir }));
    let Ok(entries) = std::fs::read_dir(root.join(read)) else {
        return Vec::new();
    };
    let mut names: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if name.starts_with('.') && !file.starts_with('.') {
                return None;
            }
            // Follows symlinks, so a link to a directory completes as one.
            let slash = if e.path().is_dir() { "/" } else { "" };
            Some((name, slash.to_string()))
        })
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));
    let dir_chars = dir.chars().count() as u32;
    let mut items = fuzzy_match(file, names, true);
    for item in &mut items {
        let slash = std::mem::take(&mut item.detail);
        item.text = format!("{dir}{}{slash}", item.text);
        if dir_chars > 0 {
            for hit in &mut item.hits {
                *hit += dir_chars;
            }
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(res: Option<(usize, Vec<CompletionItem>)>) -> Option<(usize, Vec<String>)> {
        res.map(|(start, items)| (start, items.into_iter().map(|i| i.text).collect()))
    }

    #[test]
    fn completes_command_names_fuzzily() {
        let root = Path::new("/");
        let opts = Options::default();
        let (start, wr) = texts(complete_command_line("  wr", root, &opts)).unwrap();
        assert_eq!(start, 2);
        // Commands, then action names (on a tie), then fuzzy: `w`, `r` in order.
        assert_eq!(
            wr[..8],
            [
                "write",
                "write-all",
                "write-raw",
                "write_all",
                "write-quit",
                "write_quit",
                "write_no_format",
                "workspace",
            ]
        );
        let (start, items) = complete_command_line("rc", root, &opts).unwrap();
        assert_eq!(start, 0);
        assert_eq!(items[0].text, "reload-config");
        assert_eq!(items[0].hits, vec![0, 7]);

        let (_, lsr) = complete_command_line("lsr", root, &opts).unwrap();
        assert_eq!(lsr[0].text, "lsp-restart");

        // fzf syntax: prefix, suffix, negation.
        let (_, prefix) = complete_command_line("^b", root, &opts).unwrap();
        assert!(prefix.iter().all(|i| i.text.starts_with('b')));
        assert!(prefix.iter().any(|i| i.text == "bnext"));

        let (_, suffix) = complete_command_line("quit$", root, &opts).unwrap();
        assert_eq!(
            suffix.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(),
            vec!["quit", "write-quit", "write_quit"]
        );

        let (_, negated) = complete_command_line("!w", root, &opts).unwrap();
        assert!(!negated.is_empty());
        assert!(negated.iter().all(|i| !i.text.contains('w')));

        assert_eq!(
            complete_command_line("zzz", root, &opts),
            Some((0, Vec::new()))
        );
    }

    #[test]
    fn completes_set_options_and_bool_values() {
        let root = Path::new("/");
        let opts = Options {
            tab_width: 2,
            cursorline: true,
            ..Default::default()
        };

        let (start, all) = complete_command_line("set ", root, &opts).unwrap();
        assert_eq!(start, 4);
        assert_eq!(all.len(), options::OPTION_INFOS.len());
        let tw = all.iter().find(|i| i.text == "tab_width").unwrap();
        assert_eq!(tw.detail, "2 (1-16)");
        let cl = all.iter().find(|i| i.text == "cursorline").unwrap();
        assert_eq!(cl.detail, "true");

        let (_, rn) = complete_command_line("set rn", root, &opts).unwrap();
        let rn: Vec<&str> = rn.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(
            rn[..3],
            [
                "rainbow_delimiters",
                "references_highlight",
                "relativenumber"
            ]
        );

        assert_eq!(
            texts(complete_command_line("set reln", root, &opts)),
            Some((4, vec!["relativenumber".into()]))
        );

        let (_, cul_hits) = complete_command_line("set cul", root, &opts).unwrap();
        assert_eq!(cul_hits[0].text, "cursorline");
        assert_eq!(cul_hits[0].hits, vec![0, 1, 6]);
        assert_eq!(cul_hits[1].text, "cursorblink");

        let (_, cl_hits) = complete_command_line("set cl", root, &opts).unwrap();
        assert_eq!(cl_hits[0].text, "clipboard");
        assert_eq!(cl_hits[0].hits, vec![0, 1]);

        let (_, no_line) = complete_command_line("set !line", root, &opts).unwrap();
        assert!(no_line.iter().all(|i| !i.text.contains("line")));
        assert!(no_line.iter().any(|i| i.text == "tab_width"));

        assert_eq!(
            texts(complete_command_line("set ^b", root, &opts)),
            Some((
                4,
                vec![
                    "bufferline".into(),
                    "breakindent".into(),
                    "bigfile_threshold".into(),
                    "bufferline_auto_hide".into()
                ]
            ))
        );

        assert_eq!(
            texts(complete_command_line("set cursorline ", root, &opts)),
            Some((15, vec!["true".into(), "false".into()]))
        );
        assert_eq!(
            texts(complete_command_line("set cursorline f", root, &opts)),
            Some((15, vec!["false".into()]))
        );
        assert_eq!(
            texts(complete_command_line("set cursorline=", root, &opts)),
            Some((15, vec!["true".into(), "false".into()]))
        );
        assert_eq!(
            texts(complete_command_line("set cursorline=t", root, &opts)),
            Some((15, vec!["true".into()]))
        );
        assert_eq!(
            texts(complete_command_line("set cursorline = f", root, &opts)),
            Some((17, vec!["false".into()]))
        );
        assert!(complete_command_line("set cursorline true ", root, &opts).is_none());
        assert!(complete_command_line("set tab_width ", root, &opts).is_none());
        assert!(complete_command_line("set nope ", root, &opts).is_none());
    }

    #[test]
    fn completes_paths_fuzzily_for_path_commands() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/main.rs"), "").unwrap();
        std::fs::write(tmp.path().join("src/mod.rs"), "").unwrap();
        std::fs::write(tmp.path().join(".hidden"), "").unwrap();
        std::fs::write(tmp.path().join("setup"), "").unwrap();
        let root = tmp.path();
        let opts = Options::default();

        assert_eq!(
            texts(complete_command_line("e ", root, &opts)),
            Some((2, vec!["setup".into(), "src/".into()]))
        );
        // Shorter filename ranks ahead on equal prefix score.
        assert_eq!(
            texts(complete_command_line("e! src/m", root, &opts)),
            Some((3, vec!["src/mod.rs".into(), "src/main.rs".into()]))
        );
        let (start, items) = complete_command_line("e src/mrs", root, &opts).unwrap();
        assert_eq!(start, 2);
        assert_eq!(items[0].text, "src/mod.rs");
        // "src/" is 4 chars, so hits in "mod.rs" shift by 4.
        assert_eq!(items[0].hits, vec![4, 8, 9]);

        assert_eq!(
            texts(complete_command_line("vs .h", root, &opts)),
            Some((3, vec![".hidden".into()]))
        );
        assert_eq!(
            texts(complete_command_line("e nope/", root, &opts)),
            Some((2, Vec::new()))
        );
    }

    #[test]
    fn completes_action_names_with_descriptions() {
        let opts = Options::default();
        let custom = [("my-act".to_string(), "Mine".to_string())];
        let (_, items) =
            complete_command_line_with("goto_next_buf", Path::new("/"), &opts, &[], &custom)
                .unwrap();
        assert_eq!(items[0].text, "goto_next_buffer");
        assert_eq!(items[0].detail, "Go to the next buffer");
        let (_, items) =
            complete_command_line_with("my-a", Path::new("/"), &opts, &[], &custom).unwrap();
        assert_eq!((&*items[0].text, &*items[0].detail), ("my-act", "Mine"));
    }
}
