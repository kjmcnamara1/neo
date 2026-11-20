use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    #[default]
    Reset,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub reverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
}

impl Style {
    /// Overlays the set fields of `top` onto `self`: colors other than
    /// `Reset` replace, attributes apply when true. Used for selection and
    /// cursor styles, which keep the glyph's own look otherwise.
    pub fn overlaid(mut self, top: Style) -> Style {
        if top.fg != Color::Reset {
            self.fg = top.fg;
        }
        if top.bg != Color::Reset {
            self.bg = top.bg;
        }
        self.reverse |= top.reverse;
        self.bold |= top.bold;
        self.italic |= top.italic;
        self.underline |= top.underline;
        self.strikethrough |= top.strikethrough;
        self
    }
}
