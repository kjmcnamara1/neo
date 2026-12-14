//! `:` command-line completion: command names, then file paths for commands
//! that take one.

use std::path::Path;

use crate::core::typed;

/// Completes the command line `before` (the text left of the cursor).
/// Returns the char index where the completed word starts and the candidates,
/// each a full replacement for `before[start..]`.
pub fn complete_command_line(before: &str, root: &Path) -> (usize, Vec<String>) {
    let lead = before.len() - before.trim_start().len();
    let rest = &before[lead..];
    let Some((name, _)) = rest.split_once(char::is_whitespace) else {
        let items = typed::COMMANDS
            .iter()
            .filter(|c| c.starts_with(rest))
            .map(|c| c.to_string())
            .collect();
        return (before[..lead].chars().count(), items);
    };
    let name = name.strip_suffix('!').unwrap_or(name);
    if !typed::takes_path(name) {
        return (0, Vec::new());
    }
    let after_name = &rest[name.len()..];
    let arg = after_name.trim_start_matches(|c: char| c == '!' || c.is_whitespace());
    let start = before.len() - arg.len();
    (before[..start].chars().count(), complete_path(arg, root))
}

/// Entries of `arg`'s directory (relative to `root`) whose names start with
/// its last component. Directories end in `/`; dotfiles show only when the
/// typed name starts with `.`.
fn complete_path(arg: &str, root: &Path) -> Vec<String> {
    let (dir, file) = match arg.rfind('/') {
        Some(i) => (&arg[..=i], &arg[i + 1..]),
        None => ("", arg),
    };
    let Ok(entries) = std::fs::read_dir(root.join(if dir.is_empty() { "." } else { dir })) else {
        return Vec::new();
    };
    let mut items: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            if !name.starts_with(file) || (name.starts_with('.') && !file.starts_with('.')) {
                return None;
            }
            // Follows symlinks, so a link to a directory completes as one.
            let slash = if e.path().is_dir() { "/" } else { "" };
            Some(format!("{dir}{name}{slash}"))
        })
        .collect();
    items.sort();
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_command_names() {
        let root = Path::new("/");
        let (start, items) = complete_command_line("  wr", root);
        assert_eq!(start, 2);
        assert_eq!(items, ["write", "write-all", "write-quit", "write-raw"]);
        assert_eq!(complete_command_line("zzz", root).1, Vec::<String>::new());
    }

    #[test]
    fn completes_paths_for_path_commands() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/main.rs"), "").unwrap();
        std::fs::write(tmp.path().join("src/mod.rs"), "").unwrap();
        std::fs::write(tmp.path().join(".hidden"), "").unwrap();
        std::fs::write(tmp.path().join("setup"), "").unwrap();
        let root = tmp.path();
        assert_eq!(
            complete_command_line("e ", root),
            (2, vec!["setup".into(), "src/".into()])
        );
        assert_eq!(
            complete_command_line("e! src/m", root),
            (3, vec!["src/main.rs".into(), "src/mod.rs".into()])
        );
        assert_eq!(complete_command_line("vs .h", root).1, [".hidden"]);
        assert!(complete_command_line("set s", root).1.is_empty());
        assert!(complete_command_line("e nope/", root).1.is_empty());
    }
}
