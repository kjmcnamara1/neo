use std::path::PathBuf;

use super::{Groups, HlAttrs};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub groups: Groups,
}

impl Theme {
    pub fn parse(text: &str) -> Result<Theme, String> {
        let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut name = None;
        let mut groups = Groups::new();
        for (k, v) in &table {
            if k == "name" {
                match v {
                    toml::Value::String(s) => name = Some(s.clone()),
                    _ => return Err("name must be a string".into()),
                }
                continue;
            }
            let t = v
                .as_table()
                .ok_or_else(|| format!("{k}: expected a table"))?;
            let attrs = HlAttrs::from_toml(t).map_err(|e| format!("{k}: {e}"))?;
            groups.insert(k.clone(), attrs);
        }
        let name = name.ok_or("missing name")?;
        Ok(Theme { name, groups })
    }
}

pub fn find_theme(dirs: &[PathBuf], name: &str) -> Result<Theme, String> {
    let mut skipped = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir.join("themes")) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for file in files {
            let fname = file.display().to_string();
            let text = match std::fs::read_to_string(&file) {
                Ok(t) => t,
                Err(e) => {
                    skipped.push(format!("theme: {fname}: {e}"));
                    continue;
                }
            };
            let found = match toml::from_str::<toml::Table>(&text) {
                Ok(t) => match t.get("name") {
                    Some(toml::Value::String(s)) => s.clone(),
                    Some(_) => {
                        skipped.push(format!("theme: {fname}: name must be a string"));
                        continue;
                    }
                    None => {
                        skipped.push(format!("theme: {fname}: missing name"));
                        continue;
                    }
                },
                Err(e) => {
                    skipped.push(format!("theme: {fname}: {e}"));
                    continue;
                }
            };
            if found == name {
                return Theme::parse(&text).map_err(|e| format!("theme: {fname}: {e}"));
            }
        }
    }
    let mut msg = format!("theme {name:?} not found");
    for s in skipped {
        msg.push_str("; ");
        msg.push_str(&s);
    }
    Err(msg)
}

/// Every theme name in `dirs` (first dir wins on a duplicate), in
/// directory then file order.
pub fn list_themes(dirs: &[PathBuf]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir.join("themes")) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let Ok(t) = toml::from_str::<toml::Table>(&text) else {
                continue;
            };
            if let Some(toml::Value::String(name)) = t.get("name")
                && !out.contains(name)
            {
                out.push(name.clone());
            }
        }
    }
    out
}

pub fn default_theme() -> Theme {
    Theme::parse(include_str!("default.toml")).expect("embedded default.toml is valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::style::Color;

    const SAMPLE: &str = r##"
name = "Sample Dark"

["@keyword"]
fg = "#c678dd"
italic = true

["@keyword.function.python"]
bold = true

["@string.prefix"]
link = "@string"

[Selection]
bg = "#3e4451"
"##;

    #[test]
    fn theme_parse_flat_names() {
        let t = Theme::parse(SAMPLE).unwrap();
        assert_eq!(t.name, "Sample Dark");
        assert_eq!(t.groups.len(), 4);
        assert_eq!(t.groups["@keyword.function.python"].bold, Some(true));
        assert!(Theme::parse("[Selection]\nbg = 1").is_err());
        let e = Theme::parse("name = \"x\"\n[\"@keyword\"]\nfoo = 1").unwrap_err();
        assert!(e.contains("@keyword: unknown key foo"), "{e}");
    }

    fn write(dir: &std::path::Path, file: &str, fg: &str, name: &str) {
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes").join(file),
            format!("name = \"{name}\"\n[Normal]\nfg = \"{fg}\"\n"),
        )
        .unwrap();
    }

    #[test]
    fn find_theme_first_dir_wins() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        write(a.path(), "x.toml", "red", "T");
        write(b.path(), "x.toml", "blue", "T");
        let dirs = vec![a.path().to_path_buf(), b.path().to_path_buf()];
        let t = find_theme(&dirs, "T").unwrap();
        assert_eq!(t.groups["Normal"].fg, Some(Color::Indexed(1)));
        assert_eq!(
            find_theme(&dirs, "Nope").unwrap_err(),
            "theme \"Nope\" not found"
        );
    }

    #[test]
    fn find_theme_reports_unreadable_name() {
        let a = tempfile::tempdir().unwrap();
        write(a.path(), "a.toml", "red", "T");
        std::fs::write(a.path().join("themes/bad.toml"), "[Normal]\n").unwrap();
        let dirs = vec![a.path().to_path_buf()];
        let e = find_theme(&dirs, "Nope").unwrap_err();
        assert!(e.contains("theme: ") && e.contains("bad.toml"), "{e}");
    }

    #[test]
    fn default_theme_is_ansi_and_grays() {
        let t = default_theme();
        let ok = |k: &str, c: &Option<Color>| match c {
            None | Some(Color::Reset) => true,
            // The 16 ANSI colours, or the 256-colour gray ramp (which
            // terminal themes leave alone). The dimmed staged-sign
            // colours are the one deliberate exception (dark cube hues).
            Some(Color::Indexed(n)) => *n <= 15 || *n >= 232 || k.starts_with("GitSignsStaged"),
            Some(Color::Rgb(..)) => false,
        };
        for (k, g) in &t.groups {
            assert!(ok(k, &g.fg) && ok(k, &g.bg), "{k}");
        }
        assert_eq!(t.groups["Selection"].bg, Some(Color::Indexed(8)));
        assert_eq!(t.groups["ErrorMsg"].fg, Some(Color::Indexed(1)));
        assert!(t.groups["ModeExtend"].bg.is_some());
        assert_eq!(t.groups["@keyword"].fg, Some(Color::Indexed(5)));
        assert_eq!(t.groups["@number"].fg, Some(Color::Indexed(6)));
        assert_eq!(t.groups["@comment"].fg, Some(Color::Indexed(8)));
        assert_eq!(t.groups["@comment"].italic, Some(true));
    }
}
