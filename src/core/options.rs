use serde::Deserialize;

/// How default yanks/deletes/pastes interact with the system clipboard (`+`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardMode {
    #[default]
    None,
    UnnamedPlus,
    YankOnly,
}

impl ClipboardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ClipboardMode::None => "none",
            ClipboardMode::UnnamedPlus => "unnamedplus",
            ClipboardMode::YankOnly => "yank_only",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "none" => Ok(ClipboardMode::None),
            "unnamedplus" => Ok(ClipboardMode::UnnamedPlus),
            "yank_only" => Ok(ClipboardMode::YankOnly),
            other => Err(format!(
                "invalid value for clipboard: {other} (expected none, unnamedplus, or yank_only)"
            )),
        }
    }
}

/// When to reserve the gutter's sign columns in file buffers: the 2-cell
/// sign column, the fold column and the git column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignColumn {
    #[default]
    Auto,
    Yes,
    No,
}

impl SignColumn {
    pub fn as_str(self) -> &'static str {
        match self {
            SignColumn::Auto => "auto",
            SignColumn::Yes => "yes",
            SignColumn::No => "no",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "auto" => Ok(SignColumn::Auto),
            "yes" => Ok(SignColumn::Yes),
            "no" => Ok(SignColumn::No),
            other => Err(format!(
                "invalid value for signcolumn: {other} (expected auto, yes, or no)"
            )),
        }
    }
}

/// Where fold ranges come from (`foldmethod`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldMethod {
    #[default]
    Indent,
    Syntax,
}

impl FoldMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            FoldMethod::Indent => "indent",
            FoldMethod::Syntax => "syntax",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "indent" => Ok(FoldMethod::Indent),
            "syntax" => Ok(FoldMethod::Syntax),
            other => Err(format!(
                "invalid value for foldmethod: {other} (expected indent or syntax)"
            )),
        }
    }
}

/// Default value for the `listchars` option (matches Neovim).
pub const DEFAULT_LISTCHARS: &str = "tab:> ,trail:-,nbsp:+";

/// Parsed `listchars` characters drawn when `list` is enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ListChars {
    pub tab: Option<(char, char, Option<char>)>,
    pub trail: Option<char>,
    pub nbsp: Option<char>,
    pub extends: Option<char>,
    pub precedes: Option<char>,
}

impl Default for ListChars {
    fn default() -> Self {
        Self::parse(DEFAULT_LISTCHARS).expect("default listchars is valid")
    }
}

impl ListChars {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut out = ListChars {
            tab: None,
            trail: None,
            nbsp: None,
            extends: None,
            precedes: None,
        };
        if s.is_empty() {
            return Ok(out);
        }
        let check_char = |key: &str, c: char| -> Result<char, String> {
            if c.is_control() || unicode_width::UnicodeWidthChar::width(c) != Some(1) {
                return Err(format!("listchars: {key}: invalid character"));
            }
            Ok(c)
        };
        for item in s.split(',') {
            if item.is_empty() {
                return Err("listchars: empty entry".into());
            }
            let Some((key, val)) = item.split_once(':') else {
                return Err(format!("listchars: missing ':' in {item:?}"));
            };
            let chars: Vec<char> = val.chars().collect();
            match key {
                "tab" => {
                    if !(2..=3).contains(&chars.len()) {
                        return Err("listchars: tab takes 2 or 3 characters".into());
                    }
                    out.tab = Some((
                        check_char(key, chars[0])?,
                        check_char(key, chars[1])?,
                        chars.get(2).map(|&c| check_char(key, c)).transpose()?,
                    ));
                }
                "trail" | "nbsp" | "extends" | "precedes" => {
                    if chars.len() != 1 {
                        return Err(format!("listchars: {key} takes 1 character"));
                    }
                    let c = check_char(key, chars[0])?;
                    match key {
                        "trail" => out.trail = Some(c),
                        "nbsp" => out.nbsp = Some(c),
                        "extends" => out.extends = Some(c),
                        "precedes" => out.precedes = Some(c),
                        _ => unreachable!(),
                    }
                }
                other => return Err(format!("listchars: unknown key {other:?}")),
            }
        }
        Ok(out)
    }
}

/// A typed resolved option value (used by Lua `neo.o` / `neo.bo`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionValue {
    Int(usize),
    Bool(bool),
    Str(String),
}

/// Whether an option is boolean, bounded integer or text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionKind {
    Bool,
    Int { min: usize, max: usize },
    Str,
}

/// Metadata for one editor option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionInfo {
    pub name: &'static str,
    pub kind: OptionKind,
    pub description: &'static str,
}

/// Every editor option in alphabetical order, as the single source of truth.
pub const OPTION_INFOS: [OptionInfo; 53] = [
    OptionInfo {
        name: "auto_close_terminal",
        kind: OptionKind::Bool,
        description: "close terminal buffers when their process exits",
    },
    OptionInfo {
        name: "autopairs",
        kind: OptionKind::Bool,
        description: "insert and delete bracket and quote pairs together",
    },
    OptionInfo {
        name: "autoreload",
        kind: OptionKind::Bool,
        description: "reload clean buffers changed on disk",
    },
    OptionInfo {
        name: "autowrite",
        kind: OptionKind::Bool,
        description: "write modified buffers when leaving them",
    },
    OptionInfo {
        name: "bigfile_threshold",
        kind: OptionKind::Int {
            min: 0,
            max: 100_000_000,
        },
        description: "buffers over this many bytes skip syntax and heavy visuals",
    },
    OptionInfo {
        name: "breakindent",
        kind: OptionKind::Bool,
        description: "indent wrapped continuation lines to the line's indent",
    },
    OptionInfo {
        name: "bufferline",
        kind: OptionKind::Bool,
        description: "show open buffers as tabs (inside the top statusline, or on row 0)",
    },
    OptionInfo {
        name: "bufferline_auto_hide",
        kind: OptionKind::Bool,
        description: "hide the standalone bufferline when there is one tab or none",
    },
    OptionInfo {
        name: "clipboard",
        kind: OptionKind::Str,
        description: "system clipboard use: none, unnamedplus or yank_only",
    },
    OptionInfo {
        name: "commentstring",
        kind: OptionKind::Str,
        description: "comment template, with %s for the text",
    },
    OptionInfo {
        name: "confirm",
        kind: OptionKind::Bool,
        description: "ask before closing a modified buffer instead of refusing",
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
        name: "detect_indent",
        kind: OptionKind::Bool,
        description: "take expandtab/indent_width/tab_width from the file's indentation",
    },
    OptionInfo {
        name: "diagnostic_lines",
        kind: OptionKind::Bool,
        description: "show the cursor line's diagnostics in full below it",
    },
    OptionInfo {
        name: "diagnostics",
        kind: OptionKind::Bool,
        description: "show diagnostic underlines and signs",
    },
    OptionInfo {
        name: "dim_scope",
        kind: OptionKind::Bool,
        description: "dim lines outside the cursor's fold scope",
    },
    OptionInfo {
        name: "expandtab",
        kind: OptionKind::Bool,
        description: "insert spaces for a tab",
    },
    OptionInfo {
        name: "fold_icons_cursorline",
        kind: OptionKind::Bool,
        description: "show fold icons on the cursor line only",
    },
    OptionInfo {
        name: "foldenable",
        kind: OptionKind::Bool,
        description: "enable folding (closed folds hide their lines)",
    },
    OptionInfo {
        name: "foldlevel",
        kind: OptionKind::Int { min: 0, max: 99 },
        description: "folds at or below this level start open",
    },
    OptionInfo {
        name: "foldmethod",
        kind: OptionKind::Str,
        description: "fold ranges from: indent or syntax (folds.scm)",
    },
    OptionInfo {
        name: "ignorecase",
        kind: OptionKind::Bool,
        description: "ignore case when searching",
    },
    OptionInfo {
        name: "image_preview",
        kind: OptionKind::Bool,
        description: "show images in picker/explorer previews (Kitty graphics)",
    },
    OptionInfo {
        name: "indent_guides",
        kind: OptionKind::Bool,
        description: "draw indent guides",
    },
    OptionInfo {
        name: "indent_width",
        kind: OptionKind::Int { min: 1, max: 16 },
        description: "spaces per indent step",
    },
    OptionInfo {
        name: "inlay_hints",
        kind: OptionKind::Bool,
        description: "show LSP inlay hints (hidden while inserting)",
    },
    OptionInfo {
        name: "linebreak",
        kind: OptionKind::Bool,
        description: "wrap at whitespace where it fits",
    },
    OptionInfo {
        name: "list",
        kind: OptionKind::Bool,
        description: "show invisible whitespace characters",
    },
    OptionInfo {
        name: "listchars",
        kind: OptionKind::Str,
        description: "characters used by list (tab, trail, nbsp, extends, precedes)",
    },
    OptionInfo {
        name: "mouse",
        kind: OptionKind::Bool,
        description: "capture the mouse (off: the terminal's own selection works)",
    },
    OptionInfo {
        name: "nerd_font",
        kind: OptionKind::Bool,
        description: "draw Nerd Font icons (devicons, git, pin, lock); off: plain text",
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
        name: "rainbow_delimiters",
        kind: OptionKind::Bool,
        description: "colour brackets by nesting depth",
    },
    OptionInfo {
        name: "references_highlight",
        kind: OptionKind::Bool,
        description: "highlight LSP references of the symbol under the cursor",
    },
    OptionInfo {
        name: "relativenumber",
        kind: OptionKind::Bool,
        description: "show line distances from the cursor line",
    },
    OptionInfo {
        name: "scroll_ops",
        kind: OptionKind::Bool,
        description: "use terminal scroll regions when scrolling panes",
    },
    OptionInfo {
        name: "scrollbar",
        kind: OptionKind::Bool,
        description: "show a scrollbar on the pane's right edge",
    },
    OptionInfo {
        name: "scrolloff",
        kind: OptionKind::Int { min: 0, max: 50 },
        description: "lines kept visible around the cursor",
    },
    OptionInfo {
        name: "shiftround",
        kind: OptionKind::Bool,
        description: "round indents to a multiple of indent_width",
    },
    OptionInfo {
        name: "sidescrolloff",
        kind: OptionKind::Int { min: 0, max: 50 },
        description: "columns kept visible around the cursor",
    },
    OptionInfo {
        name: "signcolumn",
        kind: OptionKind::Str,
        description: "show the sign column: auto, yes or no",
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
        name: "sticky_context",
        kind: OptionKind::Int { min: 0, max: 20 },
        description: "pinned ancestor lines above the cursor (0: off)",
    },
    OptionInfo {
        name: "tab_width",
        kind: OptionKind::Int { min: 1, max: 16 },
        description: "display width of a tab character",
    },
    OptionInfo {
        name: "treesitter",
        kind: OptionKind::Bool,
        description: "apply tree-sitter highlighting (off: plain text)",
    },
    OptionInfo {
        name: "undofile",
        kind: OptionKind::Bool,
        description: "keep undo history across server restarts",
    },
    OptionInfo {
        name: "undolevels",
        kind: OptionKind::Int {
            min: 0,
            max: 100000,
        },
        description: "undo revisions kept per buffer",
    },
    OptionInfo {
        name: "which_key_columns",
        kind: OptionKind::Int { min: 0, max: 20 },
        description: "most columns in the which-key popup (0: as many as fit)",
    },
    OptionInfo {
        name: "winbar",
        kind: OptionKind::Bool,
        description: "a breadcrumbs row (path ❯ symbols) atop each file pane",
    },
    OptionInfo {
        name: "wrap",
        kind: OptionKind::Bool,
        description: "soft-wrap long lines instead of horizontal scrolling",
    },
];

/// Every option name, as accepted by `OptionsLayer::set`.
pub const OPTION_NAMES: [&str; 53] = {
    let mut out = [""; 53];
    let mut i = 0;
    while i < out.len() {
        out[i] = OPTION_INFOS[i].name;
        i += 1;
    }
    out
};

/// Metadata for `name`, if it is a known option.
pub fn option_info(name: &str) -> Option<OptionInfo> {
    OPTION_INFOS.iter().copied().find(|info| info.name == name)
}

/// Whether `name` is an on/off option (`:set name` turns it on).
pub fn is_bool_option(name: &str) -> bool {
    matches!(option_info(name).map(|i| i.kind), Some(OptionKind::Bool))
}

/// Resolved editor options for one window.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// Show open buffers as tabs (inside the top statusline, or on row 0).
    pub bufferline: bool,
    /// Hide the standalone bufferline while it would hold one tab or none.
    pub bufferline_auto_hide: bool,
    /// Show a statusline: one combined bar on the window's top row, or one per
    /// tiled pane with `pane_statusline`.
    pub statusline: bool,
    pub pane_statusline: bool,
    pub cursorblink: bool,
    pub expandtab: bool,
    pub detect_indent: bool,
    pub shiftround: bool,
    pub sidescrolloff: usize,
    pub signcolumn: SignColumn,
    pub clipboard: ClipboardMode,
    pub commentstring: String,
    /// Show images in picker/explorer previews when the terminal can.
    pub image_preview: bool,
    pub indent_guides: bool,
    pub list: bool,
    pub listchars: String,
    pub autopairs: bool,
    pub autoreload: bool,
    pub autowrite: bool,
    pub confirm: bool,
    pub undofile: bool,
    pub undolevels: usize,
    pub which_key_columns: usize,
    /// Soft-wrap long lines onto continuation rows.
    pub wrap: bool,
    /// Break wrapped lines at whitespace where it fits.
    pub linebreak: bool,
    /// Paint continuations shifted by the line's indent.
    pub breakindent: bool,
    pub foldenable: bool,
    /// Fold icons show on the cursor's line only, not on every fold.
    pub fold_icons_cursorline: bool,
    pub foldmethod: FoldMethod,
    /// Folds deeper than this start closed (99: all open).
    pub foldlevel: usize,
    /// Maximum pinned ancestor rows (0: off).
    pub sticky_context: usize,
    /// Buffers over this many bytes skip syntax and heavy visuals.
    pub bigfile_threshold: usize,
    /// Dim lines outside the cursor's fold scope.
    pub dim_scope: bool,
    /// Colour brackets by nesting depth.
    pub rainbow_delimiters: bool,
    /// Use terminal scroll regions when scrolling panes.
    pub scroll_ops: bool,
    /// Show a scrollbar on the pane's right edge.
    pub scrollbar: bool,
    /// Capture the mouse; off leaves selection to the terminal emulator.
    pub mouse: bool,
    /// Draw Nerd Font glyphs; off, every icon has a plain-text fallback.
    pub nerd_font: bool,
    /// A breadcrumbs row atop each tiled file pane.
    pub winbar: bool,
    pub diagnostic_lines: bool,
    pub diagnostics: bool,
    pub treesitter: bool,
    pub inlay_hints: bool,
    pub references_highlight: bool,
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
            expandtab: true,
            detect_indent: true,
            shiftround: true,
            sidescrolloff: 0,
            signcolumn: SignColumn::Auto,
            clipboard: ClipboardMode::None,
            commentstring: String::new(),
            image_preview: true,
            indent_guides: true,
            list: false,
            listchars: DEFAULT_LISTCHARS.into(),
            autopairs: true,
            autoreload: true,
            autowrite: false,
            confirm: false,
            undofile: true,
            undolevels: 10_000,
            which_key_columns: 1,
            // Wrap is opt-in: neo's panes were built on horizontal scroll.
            wrap: false,
            linebreak: false,
            breakindent: false,
            foldenable: true,
            fold_icons_cursorline: false,
            foldmethod: FoldMethod::Indent,
            foldlevel: 99,
            sticky_context: 0,
            bigfile_threshold: 1_500_000,
            dim_scope: false,
            rainbow_delimiters: false,
            scroll_ops: true,
            scrollbar: true,
            mouse: true,
            nerd_font: false,
            winbar: false,
            diagnostic_lines: false,
            diagnostics: true,
            treesitter: true,
            inlay_hints: false,
            references_highlight: true,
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
    pub sidescrolloff: Option<usize>,
    pub undolevels: Option<usize>,
    pub which_key_columns: Option<usize>,
    pub foldlevel: Option<usize>,
    pub sticky_context: Option<usize>,
    pub bigfile_threshold: Option<usize>,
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
    pub expandtab: Option<bool>,
    pub detect_indent: Option<bool>,
    pub shiftround: Option<bool>,
    pub clipboard: Option<ClipboardMode>,
    pub signcolumn: Option<SignColumn>,
    pub foldmethod: Option<FoldMethod>,
    pub commentstring: Option<String>,
    pub image_preview: Option<bool>,
    pub indent_guides: Option<bool>,
    pub list: Option<bool>,
    pub listchars: Option<String>,
    pub autopairs: Option<bool>,
    pub autoreload: Option<bool>,
    pub autowrite: Option<bool>,
    pub confirm: Option<bool>,
    pub undofile: Option<bool>,
    pub wrap: Option<bool>,
    pub linebreak: Option<bool>,
    pub breakindent: Option<bool>,
    pub foldenable: Option<bool>,
    pub fold_icons_cursorline: Option<bool>,
    pub dim_scope: Option<bool>,
    pub rainbow_delimiters: Option<bool>,
    pub scroll_ops: Option<bool>,
    pub scrollbar: Option<bool>,
    pub mouse: Option<bool>,
    pub nerd_font: Option<bool>,
    pub winbar: Option<bool>,
    pub diagnostic_lines: Option<bool>,
    pub diagnostics: Option<bool>,
    pub treesitter: Option<bool>,
    pub inlay_hints: Option<bool>,
    pub references_highlight: Option<bool>,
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
            "sidescrolloff" => Some(&mut self.sidescrolloff),
            "undolevels" => Some(&mut self.undolevels),
            "which_key_columns" => Some(&mut self.which_key_columns),
            "foldlevel" => Some(&mut self.foldlevel),
            "sticky_context" => Some(&mut self.sticky_context),
            "bigfile_threshold" => Some(&mut self.bigfile_threshold),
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
            "expandtab" => Some(&mut self.expandtab),
            "detect_indent" => Some(&mut self.detect_indent),
            "shiftround" => Some(&mut self.shiftround),
            "image_preview" => Some(&mut self.image_preview),
            "indent_guides" => Some(&mut self.indent_guides),
            "list" => Some(&mut self.list),
            "autopairs" => Some(&mut self.autopairs),
            "autoreload" => Some(&mut self.autoreload),
            "autowrite" => Some(&mut self.autowrite),
            "confirm" => Some(&mut self.confirm),
            "undofile" => Some(&mut self.undofile),
            "wrap" => Some(&mut self.wrap),
            "linebreak" => Some(&mut self.linebreak),
            "breakindent" => Some(&mut self.breakindent),
            "foldenable" => Some(&mut self.foldenable),
            "fold_icons_cursorline" => Some(&mut self.fold_icons_cursorline),
            "dim_scope" => Some(&mut self.dim_scope),
            "rainbow_delimiters" => Some(&mut self.rainbow_delimiters),
            "scroll_ops" => Some(&mut self.scroll_ops),
            "scrollbar" => Some(&mut self.scrollbar),
            "mouse" => Some(&mut self.mouse),
            "nerd_font" => Some(&mut self.nerd_font),
            "winbar" => Some(&mut self.winbar),
            "diagnostic_lines" => Some(&mut self.diagnostic_lines),
            "diagnostics" => Some(&mut self.diagnostics),
            "treesitter" => Some(&mut self.treesitter),
            "inlay_hints" => Some(&mut self.inlay_hints),
            "references_highlight" => Some(&mut self.references_highlight),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self == &OptionsLayer::default()
    }

    /// Overlays set fields from `top` onto `self`.
    pub fn overlay(&mut self, top: &OptionsLayer) {
        macro_rules! ov {
            ($field:ident) => {
                if top.$field.is_some() {
                    self.$field = top.$field;
                }
            };
        }
        ov!(tab_width);
        ov!(indent_width);
        ov!(scrolloff);
        ov!(sidescrolloff);
        ov!(undolevels);
        ov!(which_key_columns);
        ov!(foldlevel);
        ov!(sticky_context);
        ov!(cursorline);
        ov!(ignorecase);
        ov!(smartcase);
        ov!(number);
        ov!(relativenumber);
        ov!(auto_close_terminal);
        ov!(bufferline);
        ov!(bufferline_auto_hide);
        ov!(statusline);
        ov!(pane_statusline);
        ov!(cursorblink);
        ov!(expandtab);
        ov!(detect_indent);
        ov!(shiftround);
        ov!(clipboard);
        ov!(signcolumn);
        ov!(foldmethod);
        ov!(image_preview);
        ov!(indent_guides);
        ov!(list);
        ov!(autopairs);
        ov!(autoreload);
        ov!(autowrite);
        ov!(confirm);
        ov!(undofile);
        ov!(wrap);
        ov!(linebreak);
        ov!(breakindent);
        ov!(foldenable);
        ov!(fold_icons_cursorline);
        ov!(bigfile_threshold);
        ov!(dim_scope);
        ov!(rainbow_delimiters);
        ov!(scroll_ops);
        ov!(scrollbar);
        ov!(mouse);
        ov!(nerd_font);
        ov!(winbar);
        ov!(diagnostic_lines);
        ov!(diagnostics);
        ov!(treesitter);
        ov!(inlay_hints);
        ov!(references_highlight);
        if let Some(cs) = &top.commentstring {
            self.commentstring = Some(cs.clone());
        }
        if let Some(lc) = &top.listchars {
            self.listchars = Some(lc.clone());
        }
    }

    /// Sets one option by name from text. A failed call leaves the layer
    /// unchanged.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        if name == "clipboard" {
            self.clipboard = Some(ClipboardMode::parse(value)?);
            return Ok(());
        }
        if name == "signcolumn" {
            self.signcolumn = Some(SignColumn::parse(value)?);
            return Ok(());
        }
        if name == "foldmethod" {
            self.foldmethod = Some(FoldMethod::parse(value)?);
            return Ok(());
        }
        if name == "commentstring" {
            self.commentstring = Some(value.to_string());
            return Ok(());
        }
        if name == "listchars" {
            ListChars::parse(value)?;
            self.listchars = Some(value.to_string());
            return Ok(());
        }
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
        if name == "clipboard" {
            self.clipboard = None;
            return Ok(());
        }
        if name == "signcolumn" {
            self.signcolumn = None;
            return Ok(());
        }
        if name == "foldmethod" {
            self.foldmethod = None;
            return Ok(());
        }
        if name == "commentstring" {
            self.commentstring = None;
            return Ok(());
        }
        if name == "listchars" {
            self.listchars = None;
            return Ok(());
        }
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
        if let Some(lc) = &self.listchars {
            ListChars::parse(lc)?;
        }
        Ok(())
    }
}

impl Options {
    /// One typed option value by name.
    pub fn get_value(&self, name: &str) -> Option<OptionValue> {
        match name {
            "tab_width" => Some(OptionValue::Int(self.tab_width)),
            "indent_width" => Some(OptionValue::Int(self.indent_width)),
            "scrolloff" => Some(OptionValue::Int(self.scrolloff)),
            "sidescrolloff" => Some(OptionValue::Int(self.sidescrolloff)),
            "undolevels" => Some(OptionValue::Int(self.undolevels)),
            "which_key_columns" => Some(OptionValue::Int(self.which_key_columns)),
            "foldlevel" => Some(OptionValue::Int(self.foldlevel)),
            "sticky_context" => Some(OptionValue::Int(self.sticky_context)),
            "bigfile_threshold" => Some(OptionValue::Int(self.bigfile_threshold)),
            "cursorline" => Some(OptionValue::Bool(self.cursorline)),
            "ignorecase" => Some(OptionValue::Bool(self.ignorecase)),
            "smartcase" => Some(OptionValue::Bool(self.smartcase)),
            "number" => Some(OptionValue::Bool(self.number)),
            "relativenumber" => Some(OptionValue::Bool(self.relativenumber)),
            "auto_close_terminal" => Some(OptionValue::Bool(self.auto_close_terminal)),
            "bufferline" => Some(OptionValue::Bool(self.bufferline)),
            "bufferline_auto_hide" => Some(OptionValue::Bool(self.bufferline_auto_hide)),
            "statusline" => Some(OptionValue::Bool(self.statusline)),
            "pane_statusline" => Some(OptionValue::Bool(self.pane_statusline)),
            "cursorblink" => Some(OptionValue::Bool(self.cursorblink)),
            "expandtab" => Some(OptionValue::Bool(self.expandtab)),
            "detect_indent" => Some(OptionValue::Bool(self.detect_indent)),
            "shiftround" => Some(OptionValue::Bool(self.shiftround)),
            "image_preview" => Some(OptionValue::Bool(self.image_preview)),
            "indent_guides" => Some(OptionValue::Bool(self.indent_guides)),
            "list" => Some(OptionValue::Bool(self.list)),
            "autopairs" => Some(OptionValue::Bool(self.autopairs)),
            "autoreload" => Some(OptionValue::Bool(self.autoreload)),
            "autowrite" => Some(OptionValue::Bool(self.autowrite)),
            "confirm" => Some(OptionValue::Bool(self.confirm)),
            "undofile" => Some(OptionValue::Bool(self.undofile)),
            "wrap" => Some(OptionValue::Bool(self.wrap)),
            "linebreak" => Some(OptionValue::Bool(self.linebreak)),
            "breakindent" => Some(OptionValue::Bool(self.breakindent)),
            "foldenable" => Some(OptionValue::Bool(self.foldenable)),
            "fold_icons_cursorline" => Some(OptionValue::Bool(self.fold_icons_cursorline)),
            "dim_scope" => Some(OptionValue::Bool(self.dim_scope)),
            "rainbow_delimiters" => Some(OptionValue::Bool(self.rainbow_delimiters)),
            "scroll_ops" => Some(OptionValue::Bool(self.scroll_ops)),
            "scrollbar" => Some(OptionValue::Bool(self.scrollbar)),
            "mouse" => Some(OptionValue::Bool(self.mouse)),
            "nerd_font" => Some(OptionValue::Bool(self.nerd_font)),
            "winbar" => Some(OptionValue::Bool(self.winbar)),
            "diagnostic_lines" => Some(OptionValue::Bool(self.diagnostic_lines)),
            "diagnostics" => Some(OptionValue::Bool(self.diagnostics)),
            "treesitter" => Some(OptionValue::Bool(self.treesitter)),
            "inlay_hints" => Some(OptionValue::Bool(self.inlay_hints)),
            "references_highlight" => Some(OptionValue::Bool(self.references_highlight)),
            "foldmethod" => Some(OptionValue::Str(self.foldmethod.as_str().to_string())),
            "clipboard" => Some(OptionValue::Str(self.clipboard.as_str().to_string())),
            "signcolumn" => Some(OptionValue::Str(self.signcolumn.as_str().to_string())),
            "commentstring" => Some(OptionValue::Str(self.commentstring.clone())),
            "listchars" => Some(OptionValue::Str(self.listchars.clone())),
            _ => None,
        }
    }

    /// One option's value formatted for display (`"true"`/`"false"` or number).
    pub fn display_value(&self, name: &str) -> Option<String> {
        let info = option_info(name)?;
        if info.kind == OptionKind::Str {
            return self.get_str(name);
        }
        let val = self.get(name)?;
        Some(match info.kind {
            OptionKind::Bool => (val != 0).to_string(),
            OptionKind::Int { .. } => val.to_string(),
            OptionKind::Str => unreachable!("handled above"),
        })
    }

    /// One option's current value and allowed range (for completion details).
    pub fn detail(&self, name: &str) -> Option<String> {
        let info = option_info(name)?;
        if info.kind == OptionKind::Str {
            return self.get_str(name);
        }
        let val = self.get(name)?;
        Some(match info.kind {
            OptionKind::Bool => (val != 0).to_string(),
            OptionKind::Int { min, max } => format!("{val} ({min}-{max})"),
            OptionKind::Str => unreachable!("handled above"),
        })
    }

    /// A text option's value.
    fn get_str(&self, name: &str) -> Option<String> {
        match self.get_value(name)? {
            OptionValue::Str(s) => Some(s),
            _ => None,
        }
    }

    /// One option's numeric value by name (bools become `0` or `1`).
    pub fn get(&self, name: &str) -> Option<usize> {
        match self.get_value(name)? {
            OptionValue::Int(n) => Some(n),
            OptionValue::Bool(b) => Some(b as usize),
            OptionValue::Str(_) => None,
        }
    }

    /// Applies one non-empty layer onto these options.
    pub fn apply(&mut self, l: &OptionsLayer) {
        self.tab_width = l.tab_width.unwrap_or(self.tab_width);
        self.indent_width = l.indent_width.unwrap_or(self.indent_width);
        self.scrolloff = l.scrolloff.unwrap_or(self.scrolloff);
        self.sidescrolloff = l.sidescrolloff.unwrap_or(self.sidescrolloff);
        self.undolevels = l.undolevels.unwrap_or(self.undolevels);
        self.which_key_columns = l.which_key_columns.unwrap_or(self.which_key_columns);
        self.foldlevel = l.foldlevel.unwrap_or(self.foldlevel);
        self.sticky_context = l.sticky_context.unwrap_or(self.sticky_context);
        self.bigfile_threshold = l.bigfile_threshold.unwrap_or(self.bigfile_threshold);
        self.cursorline = l.cursorline.unwrap_or(self.cursorline);
        self.ignorecase = l.ignorecase.unwrap_or(self.ignorecase);
        self.smartcase = l.smartcase.unwrap_or(self.smartcase);
        self.number = l.number.unwrap_or(self.number);
        self.relativenumber = l.relativenumber.unwrap_or(self.relativenumber);
        self.auto_close_terminal = l.auto_close_terminal.unwrap_or(self.auto_close_terminal);
        self.bufferline = l.bufferline.unwrap_or(self.bufferline);
        self.bufferline_auto_hide = l.bufferline_auto_hide.unwrap_or(self.bufferline_auto_hide);
        self.statusline = l.statusline.unwrap_or(self.statusline);
        self.pane_statusline = l.pane_statusline.unwrap_or(self.pane_statusline);
        self.cursorblink = l.cursorblink.unwrap_or(self.cursorblink);
        self.expandtab = l.expandtab.unwrap_or(self.expandtab);
        self.detect_indent = l.detect_indent.unwrap_or(self.detect_indent);
        self.shiftround = l.shiftround.unwrap_or(self.shiftround);
        self.image_preview = l.image_preview.unwrap_or(self.image_preview);
        self.clipboard = l.clipboard.unwrap_or(self.clipboard);
        self.signcolumn = l.signcolumn.unwrap_or(self.signcolumn);
        self.indent_guides = l.indent_guides.unwrap_or(self.indent_guides);
        self.list = l.list.unwrap_or(self.list);
        self.autopairs = l.autopairs.unwrap_or(self.autopairs);
        self.autoreload = l.autoreload.unwrap_or(self.autoreload);
        self.autowrite = l.autowrite.unwrap_or(self.autowrite);
        self.confirm = l.confirm.unwrap_or(self.confirm);
        self.undofile = l.undofile.unwrap_or(self.undofile);
        self.wrap = l.wrap.unwrap_or(self.wrap);
        self.linebreak = l.linebreak.unwrap_or(self.linebreak);
        self.breakindent = l.breakindent.unwrap_or(self.breakindent);
        self.foldenable = l.foldenable.unwrap_or(self.foldenable);
        self.fold_icons_cursorline = l
            .fold_icons_cursorline
            .unwrap_or(self.fold_icons_cursorline);
        self.dim_scope = l.dim_scope.unwrap_or(self.dim_scope);
        self.rainbow_delimiters = l.rainbow_delimiters.unwrap_or(self.rainbow_delimiters);
        self.scroll_ops = l.scroll_ops.unwrap_or(self.scroll_ops);
        self.scrollbar = l.scrollbar.unwrap_or(self.scrollbar);
        self.mouse = l.mouse.unwrap_or(self.mouse);
        self.nerd_font = l.nerd_font.unwrap_or(self.nerd_font);
        self.winbar = l.winbar.unwrap_or(self.winbar);
        self.diagnostic_lines = l.diagnostic_lines.unwrap_or(self.diagnostic_lines);
        self.diagnostics = l.diagnostics.unwrap_or(self.diagnostics);
        self.treesitter = l.treesitter.unwrap_or(self.treesitter);
        self.inlay_hints = l.inlay_hints.unwrap_or(self.inlay_hints);
        self.references_highlight = l.references_highlight.unwrap_or(self.references_highlight);
        self.foldmethod = l.foldmethod.unwrap_or(self.foldmethod);
        if let Some(cs) = &l.commentstring {
            self.commentstring = cs.clone();
        }
        if let Some(lc) = &l.listchars {
            self.listchars = lc.clone();
        }
    }

    /// Folds layers over the defaults; later layers win.
    pub fn resolve(layers: &[&OptionsLayer]) -> Options {
        let mut o = Options::default();
        for l in layers {
            o.apply(l);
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
            assert!(defaults.get_value(info.name).is_some());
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
                OptionKind::Str => {
                    assert!(!is_bool_option(info.name));
                    let v = match info.name {
                        "clipboard" => "none",
                        "signcolumn" => "yes",
                        "foldmethod" => "indent",
                        "listchars" => DEFAULT_LISTCHARS,
                        _ => "# %s",
                    };
                    layer.set(info.name, v).unwrap();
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

    #[test]
    fn clipboard_mode_parses_and_resolves() {
        let mut l = OptionsLayer::default();
        assert_eq!(Options::resolve(&[&l]).clipboard, ClipboardMode::None);
        for (raw, want) in [
            ("none", ClipboardMode::None),
            ("unnamedplus", ClipboardMode::UnnamedPlus),
            ("yank_only", ClipboardMode::YankOnly),
        ] {
            l.set("clipboard", raw).unwrap();
            let o = Options::resolve(&[&l]);
            assert_eq!(o.clipboard, want);
            assert_eq!(o.get_value("clipboard"), Some(OptionValue::Str(raw.into())));
        }
        assert!(l.set("clipboard", "bogus").is_err());
        l.clear("clipboard").unwrap();
        assert_eq!(Options::resolve(&[&l]).clipboard, ClipboardMode::None);
        let parsed: OptionsLayer = toml::from_str("clipboard = \"yank_only\"").unwrap();
        assert_eq!(parsed.clipboard, Some(ClipboardMode::YankOnly));
        assert!(toml::from_str::<OptionsLayer>("clipboard = \"bad\"").is_err());
    }

    #[test]
    fn signcolumn_parses_and_resolves() {
        let mut l = OptionsLayer::default();
        assert_eq!(Options::resolve(&[&l]).signcolumn, SignColumn::Auto);
        for (raw, want) in [
            ("auto", SignColumn::Auto),
            ("yes", SignColumn::Yes),
            ("no", SignColumn::No),
        ] {
            l.set("signcolumn", raw).unwrap();
            let o = Options::resolve(&[&l]);
            assert_eq!(o.signcolumn, want);
            assert_eq!(
                o.get_value("signcolumn"),
                Some(OptionValue::Str(raw.into()))
            );
        }
        assert!(l.set("signcolumn", "bogus").is_err());
        l.clear("signcolumn").unwrap();
        assert_eq!(Options::resolve(&[&l]).signcolumn, SignColumn::Auto);
        let parsed: OptionsLayer = toml::from_str("signcolumn = \"yes\"").unwrap();
        assert_eq!(parsed.signcolumn, Some(SignColumn::Yes));
        assert!(toml::from_str::<OptionsLayer>("signcolumn = \"bad\"").is_err());
    }

    #[test]
    fn listchars_parses_and_validates() {
        let def = ListChars::default();
        assert_eq!(def.tab, Some(('>', ' ', None)));
        assert_eq!(def.trail, Some('-'));
        assert_eq!(def.nbsp, Some('+'));
        assert_eq!(def.extends, None);
        assert_eq!(def.precedes, None);

        let three = ListChars::parse("tab:<->,extends:>,precedes:<,trail::").unwrap();
        assert_eq!(three.tab, Some(('<', '-', Some('>'))));
        assert_eq!(three.extends, Some('>'));
        assert_eq!(three.precedes, Some('<'));
        assert_eq!(three.trail, Some(':'));
        assert_eq!(three.nbsp, None);

        assert_eq!(
            ListChars::parse("").unwrap(),
            ListChars {
                tab: None,
                trail: None,
                nbsp: None,
                extends: None,
                precedes: None,
            }
        );

        for bad in [
            "bogus:x",
            "tab:x",
            "tab:abcd",
            "trail:ab",
            "trail:",
            "tab:a\tb",
            "trail:界",
            "tab:> ,",
            "trail",
        ] {
            assert!(ListChars::parse(bad).is_err(), "{bad}");
        }

        let mut l = OptionsLayer::default();
        l.set("listchars", "tab:> ").unwrap();
        assert_eq!(l.listchars.as_deref(), Some("tab:> "));
        assert!(l.set("listchars", "space:.").is_err());
        assert_eq!(l.listchars.as_deref(), Some("tab:> "));

        let bad_toml: OptionsLayer = toml::from_str("listchars = \"bad:x\"").unwrap();
        assert!(bad_toml.validate().is_err());
    }
}
