use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    #[default]
    Reset,
    Indexed(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub reverse: bool,
    pub bold: bool,
}

pub const SELECTION_BG: Color = Color::Indexed(238);
pub const ERROR_FG: Color = Color::Indexed(1);
pub const CURSOR_STYLE: Style = Style {
    fg: Color::Reset,
    bg: Color::Reset,
    reverse: true,
    bold: false,
};
