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
    pub using_reported: bool,
    pub exited: bool,
    pub exit_code: Option<i32>,
    /// The foreground process's working directory (OSC 7 or the server).
    pub cwd: PathBuf,
    /// The command neo started, named until the server reports `process`.
    pub program: String,
    /// The foreground process's name, as the server last reported it.
    pub process: Option<String>,
    /// A name the user gave, shown instead of the title or `<cwd>: <process>`.
    pub rename: Option<String>,
    pub failed: bool,
    /// The command it runs (`None`: the user's shell); restored sessions rerun it.
    pub cmd: Option<String>,
}

impl Terminal {
    pub fn new(
        cols: u16,
        rows: u16,
        cwd: PathBuf,
        program: String,
        shell_integration: bool,
        has_cmd_query: bool,
    ) -> Self {
        let mut screen = Screen::new(cols, rows);
        screen.set_indent_continuations(program == "fish");
        Terminal {
            screen,
            shell_integration,
            has_cmd_query,
            draft_dirty: false,
            local_insert: false,
            using_reported: false,
            exited: false,
            exit_code: None,
            cwd,
            program,
            process: None,
            rename: None,
            failed: false,
            cmd: None,
        }
    }

    /// The tab name: the user's name, else the title the program set, else
    /// the cwd's last component and the foreground process, plus the exit
    /// status.
    pub fn display_name(&self) -> String {
        let title = self.screen.title().filter(|t| !t.trim().is_empty());
        let base = self
            .rename
            .clone()
            .or(title.map(str::to_string))
            .unwrap_or_else(|| {
                let dir = match self.cwd.file_name() {
                    _ if std::env::home_dir().is_some_and(|h| h == self.cwd) => "~".into(),
                    Some(n) => n.to_string_lossy(),
                    None => self.cwd.to_string_lossy(),
                };
                format!(
                    "{dir}: {}",
                    self.process.as_deref().unwrap_or(&self.program)
                )
            });
        match (self.failed, self.exited) {
            (true, _) => format!("{base} [failed]"),
            (_, true) => {
                let code = self.exit_code.map_or_else(|| "?".into(), |c| c.to_string());
                format!("{base} [exited {code}]")
            }
            _ => base,
        }
    }

    pub fn in_alt_screen(&self) -> bool {
        self.screen.in_alt_screen()
    }

    /// Visual column indent added to continuation lines of the current command
    /// when `b.text` holds a `reported_cmd` projection (e.g. fish).
    pub fn continuation_indent(&self, buf_row: usize) -> usize {
        if !self.using_reported {
            return 0;
        }
        self.screen.continuation_indent(buf_row)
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
    /// The foreground process changed name or directory (`None`: unknown).
    Process {
        name: String,
        cwd: Option<PathBuf>,
    },
    Exited(Option<i32>),
    SpawnFailed(String),
}

impl crate::core::viewport::RowIndent for Terminal {
    fn row_indent(&self, line: usize) -> usize {
        self.continuation_indent(line)
    }
}
