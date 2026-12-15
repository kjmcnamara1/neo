//! Toast notifications (snacks.notifier style): boxes stacked in a
//! window's top-right corner until their time runs out or they are
//! dismissed, plus a session-wide history.

use std::time::{Duration, Instant};

use crate::core::ids::WindowId;
use crate::core::session::Session;

/// How long a toast stays by default.
pub const TOAST_TIMEOUT: Duration = Duration::from_secs(3);
/// Toasts kept in the history.
const HISTORY: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }

    /// The highlight group of its border and title.
    pub fn group(self) -> &'static str {
        match self {
            Level::Info => "DiagnosticInfo",
            Level::Warn => "DiagnosticWarn",
            Level::Error => "DiagnosticError",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub title: Option<String>,
    pub text: String,
    pub level: Level,
    pub until: Instant,
}

impl Session {
    /// Shows a toast in window `w` (newest on top) for `timeout` and
    /// records it in the history.
    pub fn toast(
        &mut self,
        w: WindowId,
        text: impl Into<String>,
        level: Level,
        title: Option<String>,
        timeout: Duration,
    ) {
        let t = Toast {
            title,
            text: text.into(),
            level,
            until: Instant::now() + timeout,
        };
        if self.toast_history.len() == HISTORY {
            self.toast_history.pop_front();
        }
        self.toast_history.push_back(t.clone());
        if let Some(win) = self.window_mut(w) {
            win.toasts.insert(0, t);
        }
    }

    pub(crate) fn dismiss_toasts(&mut self, w: WindowId) {
        if let Some(win) = self.window_mut(w) {
            win.toasts.clear();
        }
    }

    /// Drops the toasts whose time is up.
    pub fn expire_toasts(&mut self) {
        let now = Instant::now();
        let ws: Vec<WindowId> = self.windows_iter().map(|w| w.id).collect();
        for w in ws {
            let win = self.window_mut(w).expect("window exists");
            win.toasts.retain(|t| t.until > now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::tests::fx;

    #[test]
    fn toasts_stack_expire_and_stay_in_history() {
        let mut f = fx(80, 20);
        f.s.toast(f.w, "one", Level::Info, None, TOAST_TIMEOUT);
        f.s.toast(f.w, "two", Level::Error, Some("t".into()), Duration::ZERO);
        assert_eq!(f.win().toasts[0].text, "two");
        assert!(f.s.next_wake().is_some());
        f.s.expire_toasts();
        assert_eq!(f.win().toasts.len(), 1);
        f.s.dismiss_toasts(f.w);
        assert!(f.win().toasts.is_empty());
        assert_eq!(f.s.toast_history.len(), 2);
    }
}
