//! Nerd Font glyphs outside the devicon table (`devicons.rs`), each with
//! the plain text drawn instead while the `nerd_font` option is off.
//! Nerd Font glyphs are Private Use Area code points: without the font they
//! show as boxes. Only the files in `GLYPH_FILES` may hold them.

/// A glyph and its plain-text stand-in.
#[derive(Clone, Copy, Debug)]
pub struct Icon {
    nerd: &'static str,
    plain: &'static str,
}

impl Icon {
    pub fn get(self, nerd_font: bool) -> &'static str {
        if nerd_font { self.nerd } else { self.plain }
    }
}

/// A pinned tab's mark.
pub const PIN: Icon = Icon {
    nerd: "\u{f0403}",
    plain: "^",
};
/// Before the git branch in the statusline.
pub const BRANCH: Icon = Icon {
    nerd: "\u{e0a0} ",
    plain: "git:",
};
/// A buffer whose edits are refused or that can't be written.
pub const READONLY: Icon = Icon {
    nerd: "\u{f023}",
    plain: "[RO]",
};
/// A buffer read or written through sudo.
pub const SUDO: Icon = Icon {
    nerd: "\u{f09c}",
    plain: "[sudo]",
};
const FOLDER_OPEN: Icon = Icon {
    nerd: "\u{f07c}",
    plain: "▾",
};
const FOLDER_CLOSED: Icon = Icon {
    nerd: "\u{f07b}",
    plain: "▸",
};
/// The devicon of a file no table entry matches.
pub const FILE: &str = "\u{f0f6}";

/// An explorer directory's icon.
pub fn folder(open: bool, nerd_font: bool) -> &'static str {
    if open { FOLDER_OPEN } else { FOLDER_CLOSED }.get(nerd_font)
}

/// Is `c` a Private Use Area code point (where Nerd Fonts put their glyphs)?
pub fn is_private_use(c: char) -> bool {
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..)
}

/// The files that may draw Nerd Font glyphs, each choosing a fallback by
/// `nerd_font` (`todo.lua` by `neo.o.nerd_font`). Test code is exempt.
#[cfg(test)]
const GLYPH_FILES: &[&str] = &[
    "src/core/devicons.rs",
    "src/core/icons.rs",
    "src/git.rs",
    "src/lsp/completion.rs",
    "runtime/lua/neo/todo.lua",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The Private Use Area chars of `line`, literal or as a `\u{…}` escape.
    fn glyphs(line: &str) -> Vec<char> {
        let mut out: Vec<char> = line.chars().filter(|&c| is_private_use(c)).collect();
        for (i, _) in line.match_indices("\\u{") {
            let hex: String = line[i + 3..]
                .chars()
                .take_while(|c| c.is_ascii_hexdigit())
                .collect();
            if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                out.extend(Some(c).filter(|&c| is_private_use(c)));
            }
        }
        out
    }

    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs" || x == "lua") {
                out.push(p);
            }
        }
    }

    /// Every Nerd Font glyph in `src/` and `runtime/` outside test code, as
    /// `path:line: U+XXXX`. Anything listed outside `GLYPH_FILES` would draw
    /// a box without a Nerd Font: route it through an `Icon`.
    #[test]
    fn nerd_font_glyphs_stay_in_their_files() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        walk(&root.join("src"), &mut files);
        walk(&root.join("runtime"), &mut files);
        let mut stray = Vec::new();
        for path in files {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy();
            let name = path.file_name().unwrap().to_string_lossy();
            if GLYPH_FILES.contains(&rel.as_ref())
                || name.ends_with("_tests.rs")
                || name == "tests.rs"
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let mut prev = "";
            for (n, line) in text.lines().enumerate() {
                // A file's `#[cfg(test)] mod` comes last.
                if prev == "#[cfg(test)]" && line.trim_start().starts_with("mod ") {
                    break;
                }
                prev = line.trim();
                for c in glyphs(line) {
                    stray.push(format!("{rel}:{}: U+{:04X}", n + 1, c as u32));
                }
            }
        }
        assert!(
            stray.is_empty(),
            "Nerd Font glyphs outside GLYPH_FILES:\n{}",
            stray.join("\n")
        );
    }

    #[test]
    fn glyphs_finds_literals_and_escapes() {
        assert_eq!(
            glyphs("a \u{f07c} b \\u{e0a0} \\u{2502}"),
            ['\u{f07c}', '\u{e0a0}']
        );
        assert_eq!(PIN.get(false), "^");
        assert_eq!(folder(true, true), "\u{f07c}");
        assert_eq!(folder(false, false), "▸");
    }
}
