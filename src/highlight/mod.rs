//! Highlight groups: attributes, theme layering, namespaces and resolution.

pub mod theme;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::render::style::{Color, Style};
pub use theme::{Theme, default_theme, find_theme};

const MAX_LINK_DEPTH: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HlAttrs {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub sp: Option<Color>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub undercurl: Option<bool>,
    pub reverse: Option<bool>,
    pub link: Option<String>,
}

pub type Groups = BTreeMap<String, HlAttrs>;

const ANSI: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

pub fn parse_color(v: &toml::Value) -> Result<Color, String> {
    match v {
        toml::Value::Integer(n) => u8::try_from(*n)
            .map(Color::Indexed)
            .map_err(|_| format!("color index {n} out of range 0-255")),
        toml::Value::String(s) => {
            if s == "none" {
                return Ok(Color::Reset);
            }
            if let Some(hex) = s.strip_prefix('#') {
                if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    let n = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap();
                    return Ok(Color::Rgb(n(0), n(2), n(4)));
                }
                return Err(format!("invalid color {s:?}"));
            }
            let (bright, base) = match s.strip_prefix("bright_") {
                Some(rest) => (8, rest),
                None => (0, s.as_str()),
            };
            match ANSI.iter().position(|n| *n == base) {
                Some(i) => Ok(Color::Indexed(bright + i as u8)),
                None => Err(format!("invalid color {s:?}")),
            }
        }
        _ => Err("color must be a string or integer".into()),
    }
}

impl HlAttrs {
    pub fn from_toml(t: &toml::Table) -> Result<HlAttrs, String> {
        let mut a = HlAttrs::default();
        let boolean =
            |k: &str, v: &toml::Value| v.as_bool().ok_or_else(|| format!("{k} must be a boolean"));
        for (k, v) in t {
            match k.as_str() {
                "fg" => a.fg = Some(parse_color(v).map_err(|e| format!("fg: {e}"))?),
                "bg" => a.bg = Some(parse_color(v).map_err(|e| format!("bg: {e}"))?),
                "sp" => a.sp = Some(parse_color(v).map_err(|e| format!("sp: {e}"))?),
                "bold" => a.bold = Some(boolean(k, v)?),
                "italic" => a.italic = Some(boolean(k, v)?),
                "underline" => a.underline = Some(boolean(k, v)?),
                "strikethrough" => a.strikethrough = Some(boolean(k, v)?),
                "undercurl" => a.undercurl = Some(boolean(k, v)?),
                "reverse" => a.reverse = Some(boolean(k, v)?),
                "link" => {
                    a.link = Some(
                        v.as_str()
                            .ok_or_else(|| "link must be a string".to_string())?
                            .to_string(),
                    )
                }
                _ => return Err(format!("unknown key {k}")),
            }
        }
        Ok(a)
    }

    /// Apply the `Some` fields over `base`. `link` is resolved by `Highlights`.
    pub fn overlay(&self, mut base: Style) -> Style {
        if let Some(c) = self.fg {
            base.fg = c;
        }
        if let Some(c) = self.bg {
            base.bg = c;
        }
        if let Some(b) = self.bold {
            base.bold = b;
        }
        if let Some(b) = self.italic {
            base.italic = b;
        }
        if let Some(b) = self.underline {
            base.underline = b;
        }
        if let Some(b) = self.strikethrough {
            base.strikethrough = b;
        }
        if let Some(b) = self.undercurl {
            base.undercurl = b;
        }
        if let Some(c) = self.sp {
            base.sp = c;
        }
        if let Some(b) = self.reverse {
            base.reverse = b;
        }
        base
    }
}

static NEXT_HL_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The merged highlight stack: global groups plus per-namespace Lua groups.
pub struct Highlights {
    global: Groups,
    namespaces: BTreeMap<u32, Groups>,
    generation: u64,
}

impl Highlights {
    /// Layers, lowest to highest: default theme (UI groups always, syntax
    /// groups only without a theme), `theme`, `config`, `lua[0]`. Other `lua`
    /// keys are namespaces.
    pub fn new(
        theme: Option<Theme>,
        config: Groups,
        lua: &BTreeMap<u32, Groups>,
    ) -> Result<Highlights, String> {
        let mut global = Groups::new();
        let has_theme = theme.is_some();
        for (k, v) in default_theme().groups {
            if !k.starts_with('@') || !has_theme {
                global.insert(k, v);
            }
        }
        if let Some(t) = theme {
            global.extend(t.groups);
        }
        global.extend(config);
        let mut namespaces = BTreeMap::new();
        for (ns, g) in lua {
            if *ns == 0 {
                global.extend(g.clone());
            } else {
                namespaces.insert(*ns, g.clone());
            }
        }
        let mut h = Highlights {
            global,
            namespaces,
            generation: NEXT_HL_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        };
        h.check_cycles()?;
        h.derive_staged();
        Ok(h)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Like gitsigns, each unset `GitSignsStaged*` group is its unstaged
    /// group with the colours halved. Palette colours have no RGB here, so
    /// red/green/yellow map to dark 256-colour cube entries instead.
    fn derive_staged(&mut self) {
        fn dim(c: Color) -> Option<Color> {
            match c {
                Color::Rgb(r, g, b) => Some(Color::Rgb(r / 2, g / 2, b / 2)),
                Color::Indexed(1 | 9) => Some(Color::Indexed(88)),
                Color::Indexed(2 | 10) => Some(Color::Indexed(22)),
                Color::Indexed(3 | 11) => Some(Color::Indexed(94)),
                Color::Reset => None,
                c => Some(c),
            }
        }
        for kind in ["Add", "Change", "Delete", "Topdelete", "Changedelete"] {
            let name = format!("GitSignsStaged{kind}");
            if self.global.contains_key(&name) {
                continue;
            }
            let base = self.resolve(0, &format!("GitSigns{kind}"));
            let attrs = HlAttrs {
                fg: dim(base.fg),
                bg: dim(base.bg),
                ..HlAttrs::default()
            };
            self.global.insert(name, attrs);
        }
    }

    /// The merged global group names, sorted (the `highlights` picker).
    pub fn group_names(&self) -> Vec<String> {
        self.global.keys().cloned().collect()
    }

    /// One global group's own attributes, if defined.
    pub fn group_attrs(&self, name: &str) -> Option<&HlAttrs> {
        self.global.get(name)
    }

    fn exact(&self, ns: u32, name: &str) -> Option<&HlAttrs> {
        self.namespaces
            .get(&ns)
            .and_then(|g| g.get(name))
            .or_else(|| self.global.get(name))
    }

    fn check_cycles(&self) -> Result<(), String> {
        let spaces = std::iter::once(0u32).chain(self.namespaces.keys().copied());
        for ns in spaces {
            let mut names: Vec<&String> = self.global.keys().collect();
            if let Some(g) = self.namespaces.get(&ns) {
                names.extend(g.keys());
            }
            for start in names {
                let mut chain = vec![start.as_str()];
                let mut cur = start.as_str();
                while let Some(next) = self.exact(ns, cur).and_then(|a| a.link.as_deref()) {
                    if let Some(i) = chain.iter().position(|n| *n == next) {
                        let mut cyc: Vec<&str> = chain[i..].to_vec();
                        cyc.push(next);
                        return Err(format!("link cycle: {}", cyc.join(" -> ")));
                    }
                    chain.push(next);
                    cur = next;
                }
            }
        }
        Ok(())
    }

    pub fn resolve(&self, ns: u32, name: &str) -> Style {
        self.resolve_depth(ns, name, 0)
    }

    pub fn ui(&self, name: &str) -> Style {
        self.resolve(0, name)
    }

    fn resolve_depth(&self, ns: u32, name: &str, depth: usize) -> Style {
        if depth > MAX_LINK_DEPTH {
            return Style::default();
        }
        let mut cand = name;
        loop {
            if let Some(attrs) = self.exact(ns, cand) {
                let base = match &attrs.link {
                    Some(l) => self.resolve_depth(ns, l, depth + 1),
                    None => Style::default(),
                };
                return attrs.overlay(base);
            }
            match cand.rfind('.') {
                Some(i) => cand = &cand[..i],
                None => return Style::default(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(s: &str) -> HlAttrs {
        HlAttrs::from_toml(&toml::from_str::<toml::Table>(s).unwrap()).unwrap()
    }
    fn g(items: &[(&str, &str)]) -> Groups {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), attrs(v)))
            .collect()
    }
    fn theme(items: &[(&str, &str)]) -> Theme {
        Theme {
            name: "t".into(),
            groups: g(items),
        }
    }
    fn hl(t: Option<Theme>, c: Groups) -> Highlights {
        Highlights::new(t, c, &BTreeMap::new()).unwrap()
    }
    fn idx(n: u8) -> Color {
        Color::Indexed(n)
    }

    #[test]
    fn staged_git_signs_halve_their_base_colour() {
        let h = hl(
            Some(theme(&[("GitSignsAdd", r##"fg = "#A0B0C0""##)])),
            g(&[("GitSignsStagedDelete", "fg = 5")]),
        );
        assert_eq!(h.ui("GitSignsStagedAdd").fg, Color::Rgb(0x50, 0x58, 0x60));
        assert_eq!(h.ui("GitSignsStagedChange").fg, idx(94), "default yellow");
        assert_eq!(h.ui("GitSignsStagedDelete").fg, idx(5), "set by config");
    }

    #[test]
    fn git_groups_follow_added_changed_removed() {
        let h = hl(
            Some(theme(&[
                ("Added", r##"fg = "#00ff00""##),
                ("Removed", "fg = 5"),
            ])),
            Groups::new(),
        );
        assert_eq!(h.ui("ExplorerGitAdded").fg, Color::Rgb(0, 0xff, 0));
        assert_eq!(h.ui("GitSignsAdd").fg, Color::Rgb(0, 0xff, 0));
        assert_eq!(h.ui("ExplorerGitDeleted").fg, idx(5));
        assert_eq!(h.ui("ExplorerGitModified").fg, idx(3), "default Changed");
        assert_eq!(h.ui("GitSignsStagedAdd").fg, Color::Rgb(0, 0x7f, 0));
    }

    #[test]
    fn colors() {
        let p = |s: &str| parse_color(&toml::Value::String(s.into()));
        assert_eq!(p("#c678dd"), Ok(Color::Rgb(0xc6, 0x78, 0xdd)));
        assert_eq!(parse_color(&toml::Value::Integer(238)), Ok(idx(238)));
        assert_eq!(p("bright_black"), Ok(idx(8)));
        assert_eq!(p("red"), Ok(idx(1)));
        assert_eq!(p("bright_white"), Ok(idx(15)));
        assert_eq!(p("none"), Ok(Color::Reset));
        assert!(p("#12345").is_err());
        assert!(parse_color(&toml::Value::Integer(256)).is_err());
        assert!(parse_color(&toml::Value::Integer(-1)).is_err());
        assert!(p("pink").is_err());
    }

    #[test]
    fn link_then_override() {
        let h = hl(
            Some(theme(&[])),
            g(&[
                ("@string", "fg='green'\nitalic=true"),
                ("@string.prefix", "link='@string'\nfg='red'"),
            ]),
        );
        let s = h.resolve(0, "@string.prefix");
        assert_eq!(s.fg, idx(1));
        assert!(s.italic);
    }

    #[test]
    fn fallback_chain() {
        let h = hl(Some(theme(&[("@keyword", "fg='red'")])), Groups::new());
        let want = h.resolve(0, "@keyword");
        assert_eq!(want.fg, idx(1));
        assert_eq!(h.resolve(0, "@keyword.function.python"), want);
    }

    #[test]
    fn layers_replace_whole_group() {
        let h = hl(
            Some(theme(&[("@keyword", "fg='red'\nbold=true")])),
            g(&[("@keyword", "italic=true")]),
        );
        let s = h.resolve(0, "@keyword");
        assert!(!s.bold && s.italic);
        assert_eq!(s.fg, Color::Reset);
    }

    #[test]
    fn default_ui_under_theme_but_not_syntax() {
        let h = hl(Some(theme(&[])), Groups::new());
        assert_eq!(h.ui("Selection").bg, idx(8));
        assert_eq!(h.resolve(0, "@string"), Style::default());
        let h = hl(None, Groups::new());
        assert_eq!(h.resolve(0, "@string").fg, idx(2));
    }

    #[test]
    fn namespace_overrides_global() {
        let mut lua = BTreeMap::new();
        lua.insert(0, g(&[("@keyword", "fg='red'")]));
        lua.insert(2, g(&[("@keyword", "fg='blue'")]));
        let h = Highlights::new(None, Groups::new(), &lua).unwrap();
        assert_eq!(h.resolve(2, "@keyword.lua").fg, idx(4));
        assert_eq!(h.resolve(0, "@keyword.lua").fg, idx(1));

        let mut lua = BTreeMap::new();
        lua.insert(0, g(&[("@keyword.function", "fg='red'")]));
        lua.insert(2, g(&[("@keyword", "fg='blue'")]));
        let h = Highlights::new(None, Groups::new(), &lua).unwrap();
        assert_eq!(h.resolve(2, "@keyword.function").fg, idx(1));
    }

    #[test]
    fn link_cycle_rejected() {
        let r = Highlights::new(
            None,
            g(&[("A", "link='B'"), ("B", "link='A'")]),
            &BTreeMap::new(),
        );
        let e = r.err().unwrap();
        assert!(e.contains("link cycle: A -> B -> A"), "{e}");
    }
}
