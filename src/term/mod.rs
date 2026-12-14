pub mod keys;
pub mod screen;
pub mod shell;

use std::path::PathBuf;

use ropey::Rope;

use crate::core::ids::BufferId;
use screen::{Phase, Screen};

/// Sequence bound in shell integration to clear the current command line.
pub const CLEAR_LINE_SEQ: &[u8] = b"\x1b[24;8~";
/// Sequence bound in `fish`/`zsh` shell integration to query the real
/// command line and cursor offset via `OSC 1337;neo_cmd=...`.
pub const QUERY_CMD_SEQ: &[u8] = b"\x1b[23;8~";

/// Per-buffer terminal state: pure VT100/xterm screen + shell integration +
/// draft state.
pub struct Terminal {
    pub screen: Screen,
    pub shell_integration: bool,
    pub has_cmd_query: bool,
    pub draft_dirty: bool,
    pub local_insert: bool,
    pub exited: bool,
    pub exit_code: Option<i32>,
    pub cwd: PathBuf,
    pub label: String,
    /// The command it runs (`None`: the user's shell); restored sessions rerun it.
    pub cmd: Option<String>,
}

impl Terminal {
    pub fn new(
        cols: u16,
        rows: u16,
        cwd: PathBuf,
        label: String,
        shell_integration: bool,
        has_cmd_query: bool,
    ) -> Self {
        Terminal {
            screen: Screen::new(cols, rows),
            shell_integration,
            has_cmd_query,
            draft_dirty: false,
            local_insert: false,
            exited: false,
            exit_code: None,
            cwd,
            label,
            cmd: None,
        }
    }

    pub fn in_alt_screen(&self) -> bool {
        self.screen.in_alt_screen()
    }

    /// Start char index of the editable command line on the primary screen
    /// when the shell is waiting for input, else `None`.
    pub fn editable_start(&self, text: &Rope) -> Option<usize> {
        if self.exited || self.in_alt_screen() || self.screen.phase() != Phase::Input {
            return None;
        }
        let pos = self.screen.zones().last()?.input_start?;
        self.screen.term_pos_to_char(text, pos)
    }

    pub fn editable_range(&self, text: &Rope) -> Option<std::ops::Range<usize>> {
        self.editable_start(text).map(|s| s..text.len_chars())
    }

    /// Builds the byte payload that replaces the shell's current command line
    /// with `cmd`, optionally moves the shell cursor to `cursor_char_offset`,
    /// presses Enter when `send_enter`, and appends `tail` (e.g. `\t`).
    pub fn flush_payload(
        &self,
        cmd: &str,
        cursor_char_offset: usize,
        send_enter: bool,
        tail: Option<&[u8]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        if self.shell_integration {
            out.extend_from_slice(CLEAR_LINE_SEQ);
        } else {
            out.extend_from_slice(b"\x15\x0b");
        }
        if !cmd.is_empty() {
            if self.screen.bracketed_paste() {
                out.extend_from_slice(b"\x1b[200~");
                out.extend_from_slice(cmd.as_bytes());
                out.extend_from_slice(b"\x1b[201~");
            } else {
                out.extend_from_slice(cmd.as_bytes());
            }
        }
        if !send_enter {
            let len = cmd.chars().count();
            let after = len.saturating_sub(cursor_char_offset);
            let left = if self.screen.app_cursor() {
                b"\x1bOD"
            } else {
                b"\x1b[D"
            };
            for _ in 0..after {
                out.extend_from_slice(left);
            }
        }
        if send_enter {
            out.push(b'\r');
        }
        if let Some(t) = tail {
            out.extend_from_slice(t);
        }
        out
    }
}

/// Request to spawn a terminal PTY in the server.
pub struct TermSpawn {
    pub buf: BufferId,
    pub cwd: PathBuf,
    pub cmd: Option<String>,
    pub cols: u16,
    pub rows: u16,
}

/// Session -> PTY process output/control queue item.
#[derive(Debug, PartialEq, Eq)]
pub enum TermOut {
    Write(BufferId, Vec<u8>),
    Resize { buf: BufferId, cols: u16, rows: u16 },
    Stop(BufferId),
}

/// PTY process -> Session input event.
#[derive(Debug)]
pub enum TermIn {
    Output(Vec<u8>),
    Exited(Option<i32>),
    SpawnFailed(String),
}
