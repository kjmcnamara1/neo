use serde::Deserialize;

/// Whether an option is boolean or bounded integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    Bool,
    Int { min: usize, max: usize },
}

/// Metadata for one editor option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionInfo {
    pub name: &'static str,
    pub kind: OptionKind,
    pub description: &'static str,
}

/// Every editor option in alphabetical order, as the single source of truth.
pub const OPTION_INFOS: [OptionInfo; 14] = [
    OptionInfo {
        name: "auto_close_terminal",
        kind: OptionKind::Bool,
        description: "close terminal buffers when their process exits",
    },
    OptionInfo {
        name: "bufferline",
        kind: OptionKind::Bool,
        description: "show open buffers as tabs on the top row",
    },
    OptionInfo {
        name: "bufferline_auto_hide",
        kind: OptionKind::Bool,
        description: "hide the bufferline when there is one tab or none",
    },
    OptionInfo {
        name: "cursorblink",
        kind: OptionKind::Bool,
        description: "blink the terminal cursor",
    },
    OptionInfo {
        name: "cursorline",
        kind: OptionKind::Bool,
        description: "highlight the cursor line",
    },
    OptionInfo {
        name: "ignorecase",
        kind: OptionKind::Bool,
        description: "ignore case when searching",
    },
    OptionInfo {
        name: "indent_width",
        kind: OptionKind::Int { min: 1, max: 16 },
        description: "spaces per indent step",
    },
    OptionInfo {
        name: "number",
        kind: OptionKind::Bool,
        description: "show line numbers in the gutter",
    },
    OptionInfo {
        name: "pane_statusline",
        kind: OptionKind::Bool,
        description: "show one statusline per tiled pane",
    },
    OptionInfo {
        name: "relativenumber",
        kind: OptionKind::Bool,
        description: "show line distances from the cursor line",
    },
    OptionInfo {
        name: "scrolloff",
        kind: OptionKind::Int { min: 0, max: 50 },
        description: "lines kept visible around the cursor",
    },
    OptionInfo {
        name: "smartcase",
        kind: OptionKind::Bool,
        description: "case-sensitive search when pattern has uppercase",
    },
    OptionInfo {
        name: "statusline",
        kind: OptionKind::Bool,
        description: "show the statusline",
    },
    OptionInfo {
        name: "tab_width",
        kind: OptionKind::Int { min: 1, max: 16 },
        description: "display width of a tab character",
    },
];

/// Every option name, as accepted by `OptionsLayer::set`.
pub const OPTION_NAMES: [&str; 14] = [
    OPTION_INFOS[0].name,
    OPTION_INFOS[1].name,
    OPTION_INFOS[2].name,
    OPTION_INFOS[3].name,
    OPTION_INFOS[4].name,
    OPTION_INFOS[5].name,
    OPTION_INFOS[6].name,
    OPTION_INFOS[7].name,
    OPTION_INFOS[8].name,
    OPTION_INFOS[9].name,
    OPTION_INFOS[10].name,
    OPTION_INFOS[11].name,
    OPTION_INFOS[12].name,
    OPTION_INFOS[13].name,
];

/// Metadata for `name`, if it is a known option.
pub fn option_info(name: &str) -> Option<OptionInfo> {
    OPTION_INFOS.iter().copied().find(|info| info.name == name)
}

/// Whether `name` is an on/off option (`:set name` turns it on).
pub fn is_bool_option(name: &str) -> bool {
    matches!(option_info(name).map(|i| i.kind), Some(OptionKind::Bool))
}

/// Resolved editor options for one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub tab_width: usize,
    pub indent_width: usize,
    pub scrolloff: usize,
    /// Highlight the primary cursor's line.
    pub cursorline: bool,
    /// Search ignores case (with `smartcase`, unless the pattern has an
    /// uppercase letter). Both on by default: smart-case search.
    pub ignorecase: bool,
    pub smartcase: bool,
    /// Show line numbers in the gutter.
    pub number: bool,
    /// Show other lines' distance from the cursor line (the cursor line
    /// itself shows its absolute number when `number` is on, else 0).
    pub relativenumber: bool,
    /// Close terminal buffers/panes automatically when their process exits.
    pub auto_close_terminal: bool,
    /// Show a tab per file and terminal buffer on the top row.
    pub bufferline: bool,
    /// Hide the bufferline while it would hold one tab or none.
    pub bufferline_auto_hide: bool,
    /// Show a statusline: one above the message row, or one per tiled
    /// pane with `pane_statusline`.
    pub statusline: bool,
    pub pane_statusline: bool,
    pub cursorblink: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tab_width: 4,
            indent_width: 4,
            scrolloff: 5,
            cursorline: false,
            ignorecase: true,
            smartcase: true,
            number: true,
            relativenumber: true,
            auto_close_terminal: true,
            bufferline: true,
            bufferline_auto_hide: true,
            statusline: true,
            pane_statusline: false,
            cursorblink: false,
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
    pub ignorecase: Option<bool>,
    pub smartcase: Option<bool>,
    pub number: Option<bool>,
    pub relativenumber: Option<bool>,
    pub auto_close_terminal: Option<bool>,
    pub bufferline: Option<bool>,
    pub bufferline_auto_hide: Option<bool>,
    pub statusline: Option<bool>,
    pub pane_statusline: Option<bool>,
    pub cursorblink: Option<bool>,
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

    fn bool_slot(&mut self, name: &str) -> Option<&mut Option<bool>> {
        match name {
            "cursorline" => Some(&mut self.cursorline),
            "ignorecase" => Some(&mut self.ignorecase),
            "smartcase" => Some(&mut self.smartcase),
            "number" => Some(&mut self.number),
            "relativenumber" => Some(&mut self.relativenumber),
            "auto_close_terminal" => Some(&mut self.auto_close_terminal),
            "bufferline" => Some(&mut self.bufferline),
            "bufferline_auto_hide" => Some(&mut self.bufferline_auto_hide),
            "statusline" => Some(&mut self.statusline),
            "pane_statusline" => Some(&mut self.pane_statusline),
            "cursorblink" => Some(&mut self.cursorblink),
            _ => None,
        }
    }

    /// Sets one option by name from text. A failed call leaves the layer
    /// unchanged.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        if let Some(slot) = self.bool_slot(name) {
            let on = match value.trim() {
                "true" | "on" | "1" => true,
                "false" | "off" | "0" => false,
                _ => return Err(format!("invalid value for {name}: {value}")),
            };
            *slot = Some(on);
            return Ok(());
        }
        let Some(OptionInfo {
            kind: OptionKind::Int { min, max },
            ..
        }) = option_info(name)
        else {
            return Err(format!("unknown option: {name}"));
        };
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
        if let Some(slot) = self.bool_slot(name) {
            *slot = None;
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
        for info in OPTION_INFOS {
            if let OptionKind::Int { min, max } = info.kind
                && let Some(n) = *layer.slot(info.name).expect("int options have slots")
            {
                check(info.name, n, min, max)?;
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
            "ignorecase" => Some(self.ignorecase as usize),
            "smartcase" => Some(self.smartcase as usize),
            "number" => Some(self.number as usize),
            "relativenumber" => Some(self.relativenumber as usize),
            "auto_close_terminal" => Some(self.auto_close_terminal as usize),
            "bufferline" => Some(self.bufferline as usize),
            "bufferline_auto_hide" => Some(self.bufferline_auto_hide as usize),
            "statusline" => Some(self.statusline as usize),
            "pane_statusline" => Some(self.pane_statusline as usize),
            "cursorblink" => Some(self.cursorblink as usize),
            _ => None,
        }
    }

    /// One option's value formatted for display (`"true"`/`"false"` or number).
    pub fn display_value(&self, name: &str) -> Option<String> {
        let info = option_info(name)?;
        let val = self.get(name)?;
        Some(match info.kind {
            OptionKind::Bool => (val != 0).to_string(),
            OptionKind::Int { .. } => val.to_string(),
        })
    }

    /// One option's current value and allowed range (for completion details).
    pub fn detail(&self, name: &str) -> Option<String> {
        let info = option_info(name)?;
        let val = self.get(name)?;
        Some(match info.kind {
            OptionKind::Bool => (val != 0).to_string(),
            OptionKind::Int { min, max } => format!("{val} ({min}-{max})"),
        })
    }

    /// Folds layers over the defaults; later layers win.
    pub fn resolve(layers: &[&OptionsLayer]) -> Options {
        let mut o = Options::default();
        for l in layers {
            o.tab_width = l.tab_width.unwrap_or(o.tab_width);
            o.indent_width = l.indent_width.unwrap_or(o.indent_width);
            o.scrolloff = l.scrolloff.unwrap_or(o.scrolloff);
            o.cursorline = l.cursorline.unwrap_or(o.cursorline);
            o.ignorecase = l.ignorecase.unwrap_or(o.ignorecase);
            o.smartcase = l.smartcase.unwrap_or(o.smartcase);
            o.number = l.number.unwrap_or(o.number);
            o.relativenumber = l.relativenumber.unwrap_or(o.relativenumber);
            o.auto_close_terminal = l.auto_close_terminal.unwrap_or(o.auto_close_terminal);
            o.bufferline = l.bufferline.unwrap_or(o.bufferline);
            o.bufferline_auto_hide = l.bufferline_auto_hide.unwrap_or(o.bufferline_auto_hide);
            o.statusline = l.statusline.unwrap_or(o.statusline);
            o.pane_statusline = l.pane_statusline.unwrap_or(o.pane_statusline);
            o.cursorblink = l.cursorblink.unwrap_or(o.cursorblink);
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

        assert!(Options::default().auto_close_terminal);
        assert_eq!(Options::default().get("auto_close_terminal"), Some(1));
        for (raw, want) in [
            ("false", false),
            ("off", false),
            ("0", false),
            ("true", true),
            ("on", true),
            ("1", true),
        ] {
            l.set("auto_close_terminal", raw).unwrap();
            assert_eq!(Options::resolve(&[&l]).auto_close_terminal, want);
        }
        assert_eq!(
            l.set("auto_close_terminal", "2"),
            Err("invalid value for auto_close_terminal: 2".to_string())
        );
        l.clear("auto_close_terminal").unwrap();
        assert!(Options::resolve(&[&l]).auto_close_terminal);
    }

    #[test]
    fn search_case_defaults_to_smart() {
        let o = Options::default();
        assert!(o.ignorecase && o.smartcase);
        let mut l = OptionsLayer::default();
        l.set("ignorecase", "off").unwrap();
        l.set("smartcase", "false").unwrap();
        let o = Options::resolve(&[&l]);
        assert!(!o.ignorecase && !o.smartcase);
        assert_eq!(o.get("ignorecase"), Some(0));
        l.clear("ignorecase").unwrap();
        assert!(Options::resolve(&[&l]).ignorecase);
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

    #[test]
    fn option_infos_sorted_and_consistent() {
        let names: Vec<&str> = OPTION_INFOS.iter().map(|i| i.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(names, sorted);
        assert_eq!(names.as_slice(), OPTION_NAMES.as_slice());

        let defaults = Options::default();
        let mut layer = OptionsLayer::default();
        for info in OPTION_INFOS {
            assert!(!info.description.is_empty());
            assert_eq!(option_info(info.name), Some(info));
            assert!(defaults.get(info.name).is_some());
            assert!(defaults.display_value(info.name).is_some());
            assert!(defaults.detail(info.name).is_some());
            match info.kind {
                OptionKind::Bool => {
                    assert!(is_bool_option(info.name));
                    layer.set(info.name, "true").unwrap();
                    layer.set(info.name, "false").unwrap();
                }
                OptionKind::Int { min, max } => {
                    assert!(!is_bool_option(info.name));
                    layer.set(info.name, &min.to_string()).unwrap();
                    layer.set(info.name, &max.to_string()).unwrap();
                }
            }
            layer.clear(info.name).unwrap();
        }
        assert_eq!(layer, OptionsLayer::default());
        assert_eq!(
            defaults.display_value("cursorline").as_deref(),
            Some("false")
        );
        assert_eq!(defaults.detail("tab_width").as_deref(), Some("4 (1-16)"));
    }
}
