pub mod client;
pub mod clipboard;
#[cfg(test)]
mod colors_tests;
pub mod config;
pub mod core;
#[cfg(test)]
mod editing_tests;
#[cfg(test)]
mod explorer_tests;
pub mod finder;
#[cfg(test)]
mod flash_tests;
pub mod fsops;
pub mod git;
pub mod graphics;
pub mod highlight;
pub mod install;
pub mod lsp;
pub mod lua;
#[cfg(test)]
mod multi_tests;
pub mod paths;
#[cfg(test)]
mod picker_tests;
#[cfg(test)]
mod plugins_tests;
pub mod protocol;
pub mod render;
pub mod server;
pub mod syntax;
pub mod term;
#[cfg(test)]
mod term_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod textobjects_tests;
#[cfg(test)]
mod todo_tests;
#[cfg(test)]
mod ui_tests;
