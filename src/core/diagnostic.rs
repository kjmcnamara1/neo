//! Diagnostics: char ranges in a buffer, mapped through edits, plus
//! jumping between them.

use std::ops::Range as Span;

use serde::{Deserialize, Serialize};

use crate::core::action::ActionError;
use crate::core::changeset::{Assoc, ChangeSet};
use crate::core::ids::WindowId;
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::crlf_safe;
use crate::lsp::ClientId;

/// Lower is more severe, as in LSP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error = 1,
    Warn = 2,
    Info = 3,
    Hint = 4,
}

impl Severity {
    /// LSP's `DiagnosticSeverity`; a missing or unknown one is an error.
    pub fn from_lsp(n: Option<i64>) -> Severity {
        match n {
            Some(2) => Severity::Warn,
            Some(3) => Severity::Info,
            Some(4) => Severity::Hint,
            _ => Severity::Error,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warn => "warn",
            Severity::Info => "info",
            Severity::Hint => "hint",
        }
    }

    /// The highlight group suffix (`DiagnosticUnderline<suffix>`).
    pub fn group(self) -> &'static str {
        match self {
            Severity::Error => "Error",
            Severity::Warn => "Warn",
            Severity::Info => "Info",
            Severity::Hint => "Hint",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Chars; may be empty.
    pub range: Span<usize>,
    pub severity: Severity,
    pub message: String,
    pub source: Option<String>,
    pub code: Option<String>,
    pub client: ClientId,
}

impl Diagnostic {
    /// `error: message (source)`, on one line.
    pub fn summary(&self) -> String {
        let msg = crate::config::one_line(&self.message);
        match &self.source {
            Some(src) => format!("{}: {msg} ({src})", self.severity.name()),
            None => format!("{}: {msg}", self.severity.name()),
        }
    }
}

/// Maps every range through `cs` like a selection (text inserted at an
/// edge stays outside), keeping the list sorted by start.
pub fn map(list: &mut [Diagnostic], cs: &ChangeSet) {
    if list.is_empty() {
        return;
    }
    // Sorted by start; ends mostly are too (a mapper per side).
    let (mut starts, mut ends) = (cs.map_sorted(), cs.map_sorted());
    for d in list.iter_mut() {
        let start = starts.map(d.range.start, Assoc::After);
        let end = ends.map(d.range.end, Assoc::Before).max(start);
        d.range = start..end;
    }
    list.sort_by_key(|d| d.range.start);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagJump {
    Next,
    Prev,
    First,
    Last,
}

/// The diagnostic `jump` reaches from `pos` in `list` (sorted by start);
/// next and previous wrap around.
pub fn target(list: &[Diagnostic], pos: usize, jump: DiagJump) -> Option<&Diagnostic> {
    match jump {
        DiagJump::First => list.first(),
        DiagJump::Last => list.last(),
        DiagJump::Next => list.iter().find(|d| d.range.start > pos).or(list.first()),
        DiagJump::Prev => list
            .iter()
            .rev()
            .find(|d| d.range.start < pos)
            .or(list.last()),
    }
}

impl Session {
    /// Selects the diagnostic `jump` reaches from the primary cursor and
    /// shows its summary.
    pub(crate) fn goto_diagnostic(
        &mut self,
        w: WindowId,
        jump: DiagJump,
    ) -> Result<(), ActionError> {
        let (focus, extend) = {
            let win = self.window(w).ok_or(ActionError::NoSuchWindow)?;
            (win.focus, win.mode == crate::core::mode::Mode::Extend)
        };
        let buf = self.focused_buffer(w);
        let pane = self.pane(focus).expect("focused pane exists");
        let b = self.buffer(buf).expect("pane buffer exists");
        let pos = pane.selection.primary().cursor();
        let Some(d) = target(b.diagnostics(), pos, jump) else {
            return Err(ActionError::Failed("no diagnostics".to_string()));
        };
        let len = b.text.len_chars();
        let (start, end) = (d.range.start.min(len), d.range.end.min(len));
        let r = if extend {
            let at = match jump {
                DiagJump::Next | DiagJump::Last => end.saturating_sub(1).max(start),
                DiagJump::Prev | DiagJump::First => start,
            };
            pane.selection.primary().put_cursor(at, len, true)
        } else if end > start {
            Range::new(start, end)
        } else {
            Range::point(start, len)
        };
        let summary = d.summary();
        let sel = if extend {
            pane.selection.clone().replace_primary(r)
        } else {
            Selection::single(r)
        };
        let sel = crlf_safe(&b.text, sel);
        self.pane_mut(focus).expect("focused pane exists").selection = sel;
        self.set_message(w, summary, false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(start: usize, end: usize, severity: Severity) -> Diagnostic {
        Diagnostic {
            range: start..end,
            severity,
            message: "m".into(),
            source: None,
            code: None,
            client: ClientId(1),
        }
    }

    #[test]
    fn edits_shift_and_shrink_ranges() {
        let mut list = vec![d(4, 6, Severity::Error), d(0, 1, Severity::Warn)];
        // Insert 2 chars at 0, delete chars 5..8 of the old text.
        let cs = ChangeSet::from_changes(10, [(0, 0, Some("ab".into())), (5, 8, None)]);
        map(&mut list, &cs);
        assert_eq!(list[0].range, 2..3); // text inserted at its start stays outside
        assert_eq!(list[1].range, 6..7);
    }

    #[test]
    fn jumps_wrap() {
        let list = vec![d(2, 3, Severity::Error), d(8, 9, Severity::Hint)];
        assert_eq!(target(&list, 2, DiagJump::Next).unwrap().range.start, 8);
        assert_eq!(target(&list, 8, DiagJump::Next).unwrap().range.start, 2);
        assert_eq!(target(&list, 2, DiagJump::Prev).unwrap().range.start, 8);
        assert_eq!(target(&list, 5, DiagJump::Prev).unwrap().range.start, 2);
        assert_eq!(target(&list, 5, DiagJump::Last).unwrap().range.start, 8);
        assert!(target(&[], 0, DiagJump::First).is_none());
    }

    #[test]
    fn summary_is_one_line() {
        let mut x = d(0, 1, Severity::Warn);
        x.message = "unused\n  variable".into();
        x.source = Some("rustc".into());
        assert_eq!(x.summary(), "warn: unused variable (rustc)");
    }

    #[test]
    fn goto_diagnostic_extends_in_extend_mode() {
        let mut f = crate::core::action::tests::fx(80, 24);
        f.open_text("0123456789abcdef");
        let buf = f.buffer_of(f.focus());
        *f.s.buffer_mut(buf).unwrap().diagnostics_mut() =
            vec![d(2, 5, Severity::Error), d(10, 13, Severity::Warn)];
        f.set_sel(Range::new(0, 1));
        f.do_(crate::core::action::Action::ToggleExtend);
        f.s.goto_diagnostic(f.w, DiagJump::Next).unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 5));
        f.s.goto_diagnostic(f.w, DiagJump::Next).unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 13));
        f.s.goto_diagnostic(f.w, DiagJump::Prev).unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 11));
        f.s.goto_diagnostic(f.w, DiagJump::Prev).unwrap();
        assert_eq!(f.sel().primary(), Range::new(0, 3));
    }
}
