use serde::Deserialize;

/// The one table of options: (name, min, max).
const OPTION_TABLE: [(&str, usize, usize); 3] = [
    ("tab_width", 1, 16),
    ("indent_width", 1, 16),
    ("scrolloff", 0, 50),
];

/// The on/off options.
const BOOL_OPTIONS: [&str; 1] = ["cursorline"];

/// Every option name, as accepted by `OptionsLayer::set`.
pub const OPTION_NAMES: [&str; 4] = [
    OPTION_TABLE[0].0,
    OPTION_TABLE[1].0,
    OPTION_TABLE[2].0,
    BOOL_OPTIONS[0],
];

/// Whether `name` is an on/off option (`:set name` turns it on).
pub fn is_bool_option(name: &str) -> bool {
    BOOL_OPTIONS.contains(&name)
}

/// Resolved editor options for one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub tab_width: usize,
    pub indent_width: usize,
    pub scrolloff: usize,
    /// Highlight the primary cursor's line.
    pub cursorline: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tab_width: 4,
            indent_width: 4,
            scrolloff: 5,
            cursorline: false,
        }
    }
}

/// A partial set of options from one source (config, env, flags, `:set`).
#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionsLayer {
    pub tab_width: Option<usize>,
    pub indent_width: Option<usize>,
    pub scrolloff: Option<usize>,
    pub cursorline: Option<bool>,
}

fn check(name: &str, value: usize, min: usize, max: usize) -> Result<(), String> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(format!("{name} must be {min}-{max}"))
    }
}

impl OptionsLayer {
    fn slot(&mut self, name: &str) -> Option<&mut Option<usize>> {
        match name {
            "tab_width" => Some(&mut self.tab_width),
            "indent_width" => Some(&mut self.indent_width),
            "scrolloff" => Some(&mut self.scrolloff),
            _ => None,
        }
    }

    /// Sets one option by name from text. A failed call leaves the layer
    /// unchanged.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        if name == "cursorline" {
            let on = match value.trim() {
                "true" | "on" | "1" => true,
                "false" | "off" | "0" => false,
                _ => return Err(format!("invalid value for {name}: {value}")),
            };
            self.cursorline = Some(on);
            return Ok(());
        }
        let &(_, min, max) = OPTION_TABLE
            .iter()
            .find(|(n, ..)| *n == name)
            .ok_or_else(|| format!("unknown option: {name}"))?;
        let n: usize = value
            .trim()
            .parse()
            .map_err(|_| format!("invalid value for {name}: {value}"))?;
        check(name, n, min, max)?;
        *self.slot(name).expect("table names have slots") = Some(n);
        Ok(())
    }

    /// Removes one option by name, so lower layers show through.
    pub fn clear(&mut self, name: &str) -> Result<(), String> {
        if name == "cursorline" {
            self.cursorline = None;
            return Ok(());
        }
        *self
            .slot(name)
            .ok_or_else(|| format!("unknown option: {name}"))? = None;
        Ok(())
    }

    /// Checks every set field against its range.
    pub fn validate(&self) -> Result<(), String> {
        let mut layer = self.clone();
        for (name, min, max) in OPTION_TABLE {
            if let Some(n) = *layer.slot(name).expect("table names have slots") {
                check(name, n, min, max)?;
            }
        }
        Ok(())
    }
}

impl Options {
    /// One option's value by name.
    pub fn get(&self, name: &str) -> Option<usize> {
        match name {
            "tab_width" => Some(self.tab_width),
            "indent_width" => Some(self.indent_width),
            "scrolloff" => Some(self.scrolloff),
            "cursorline" => Some(self.cursorline as usize),
            _ => None,
        }
    }

    /// Folds layers over the defaults; later layers win.
    pub fn resolve(layers: &[&OptionsLayer]) -> Options {
        let mut o = Options::default();
        for l in layers {
            o.tab_width = l.tab_width.unwrap_or(o.tab_width);
            o.indent_width = l.indent_width.unwrap_or(o.indent_width);
            o.scrolloff = l.scrolloff.unwrap_or(o.scrolloff);
            o.cursorline = l.cursorline.unwrap_or(o.cursorline);
        }
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_resolve() {
        let mut l = OptionsLayer::default();
        l.set("tab_width", "2").unwrap();
        let o = Options::resolve(&[&l]);
        assert_eq!(o.tab_width, 2);
        assert_eq!(o.indent_width, 4);
        assert_eq!(o.scrolloff, 5);
    }

    #[test]
    fn later_layer_wins() {
        let (mut a, mut b) = (OptionsLayer::default(), OptionsLayer::default());
        a.set("scrolloff", "1").unwrap();
        b.set("scrolloff", "2").unwrap();
        assert_eq!(Options::resolve(&[&a, &b]).scrolloff, 2);
        assert_eq!(Options::resolve(&[&b, &a]).scrolloff, 1);
    }

    #[test]
    fn set_errors_leave_layer_unchanged() {
        let mut l = OptionsLayer::default();
        let cases = [
            ("tab_width", "0", "tab_width must be 1-16"),
            ("tab_width", "17", "tab_width must be 1-16"),
            ("scrolloff", "51", "scrolloff must be 0-50"),
            ("tab_width", "x", "invalid value for tab_width: x"),
            ("nope", "1", "unknown option: nope"),
        ];
        for (n, v, e) in cases {
            assert_eq!(l.set(n, v), Err(e.to_string()));
        }
        assert_eq!(l, OptionsLayer::default());
    }

    #[test]
    fn bool_option_parses() {
        let mut l = OptionsLayer::default();
        l.set("cursorline", "on").unwrap();
        assert_eq!(l.cursorline, Some(true));
        assert_eq!(
            l.set("cursorline", "2"),
            Err("invalid value for cursorline: 2".to_string())
        );
        let o = Options::resolve(&[&l]);
        assert!(o.cursorline);
        assert_eq!(o.get("cursorline"), Some(1));
        l.clear("cursorline").unwrap();
        assert!(!Options::resolve(&[&l]).cursorline);
    }

    #[test]
    fn validate_rejects_out_of_range() {
        let l = OptionsLayer {
            tab_width: Some(0),
            ..OptionsLayer::default()
        };
        assert_eq!(l.validate(), Err("tab_width must be 1-16".to_string()));
        assert_eq!(OptionsLayer::default().validate(), Ok(()));
    }
}
