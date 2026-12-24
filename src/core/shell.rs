//! Helix's shell commands: `|` pipes each selection through a command,
//! `alt-|` pipes it to one, `!`/`alt-!` insert a command's output before /
//! after each selection, and `:sh` shows a command's output.

use std::path::Path;
use std::time::Duration;

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::buffer::LineEnding;
use crate::core::changeset::ChangeSet;
use crate::core::edit::Edit;
use crate::core::ids::WindowId;
use crate::core::popup::Popup;
use crate::core::select;
use crate::core::selection::Selection;
use crate::core::session::{JobRequest, Session};

/// How long one command may run before it is killed.
const SHELL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOp {
    /// `|`: each selection replaced by the command's output for it.
    Pipe,
    /// `alt-|`: each selection piped to the command, its output dropped.
    PipeTo,
    /// `!`: the command's output inserted before each selection.
    Insert,
    /// `alt-!`: the command's output appended after each selection.
    Append,
    /// `:sh`: the command's output shown in a popup.
    Run,
}

impl ShellOp {
    pub fn label(self) -> &'static str {
        match self {
            ShellOp::Pipe => "pipe: ",
            ShellOp::PipeTo => "pipe-to: ",
            ShellOp::Insert => "insert-output: ",
            ShellOp::Append => "append-output: ",
            ShellOp::Run => "sh: ",
        }
    }

    /// Whether each selection goes to the command on stdin.
    fn pipes(self) -> bool {
        matches!(self, ShellOp::Pipe | ShellOp::PipeTo)
    }
}

/// The change that puts `outputs[i]` in place of (`Pipe`), before
/// (`Insert`) or after (`Append`) selection `i`, as one change; each
/// selection then covers its output. Output line breaks become the
/// buffer's, and a trailing one is dropped when the selection has none.
pub fn apply_outputs(
    text: &Rope,
    sel: &Selection,
    op: ShellOp,
    outputs: &[String],
    le: LineEnding,
) -> (ChangeSet, Selection) {
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .zip(outputs)
        .map(|(r, out)| {
            let mut out = out.replace("\r\n", "\n");
            if out.ends_with('\n') && !text.slice(r.from()..r.to()).to_string().ends_with('\n') {
                out.pop();
            }
            let out = out.replace('\n', le.as_str());
            match op {
                ShellOp::Insert => (r.from(), r.from(), out),
                ShellOp::Append => (r.to(), r.to(), out),
                _ => (r.from(), r.to(), out),
            }
        })
        .collect();
    select::place(text, sel, &edits)
}

/// Runs `cmd` with `sh -c` in `cwd`, `input` on stdin: its stdout, or the
/// error to show (spawn failure, timeout, or a non-zero exit's stderr).
fn run(cmd: &str, cwd: &Path, input: Option<String>) -> Result<String, String> {
    let r = crate::server::run_job(JobRequest {
        id: 0,
        cmd: vec!["sh".into(), "-c".into(), cmd.into()],
        cwd: Some(cwd.to_path_buf()),
        stdin: input.map(String::into_bytes),
        stdin_open: false,
        stream_stdout: false,
        stream_stderr: false,
        env: Vec::new(),
        timeout: Some(SHELL_TIMEOUT),
        cancel: Default::default(),
    });
    if let Some(e) = r.error {
        return Err(format!("shell: {e}"));
    }
    if r.timed_out {
        return Err(format!(
            "shell: timed out after {}s",
            SHELL_TIMEOUT.as_secs()
        ));
    }
    if r.status != 0 {
        let err = String::from_utf8_lossy(&r.stderr);
        return Err(match err.lines().rfind(|l| !l.trim().is_empty()) {
            Some(l) => format!("shell: {}", l.trim()),
            None => format!("shell: exit status {}", r.status),
        });
    }
    Ok(String::from_utf8_lossy(&r.stdout).into_owned())
}

impl Session {
    /// Runs `cmd` for `op` in the space root. The first failure stops it
    /// and changes nothing.
    // shortcut: blocks the server thread (up to SHELL_TIMEOUT per
    // selection), as Helix does; move to the job queue if that bites.
    pub(crate) fn shell(&mut self, w: WindowId, op: ShellOp, cmd: &str) -> Result<(), String> {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return Ok(());
        }
        let cwd = self.resolve_path(w, Path::new("."));
        if op == ShellOp::Run {
            let out = run(cmd, &cwd, None)?;
            let lines: Vec<String> = out
                .trim_end()
                .lines()
                .map(|l| l.replace('\t', "    "))
                .collect();
            self.window_mut(w).expect("window exists").popup =
                (!lines.is_empty()).then(|| Popup::new(lines));
            self.set_message(w, "Command run", false);
            return Ok(());
        }
        let v = self.view(w);
        let outputs = if op.pipes() {
            v.sel
                .ranges()
                .iter()
                .map(|r| run(cmd, &cwd, Some(v.text.slice(r.from()..r.to()).to_string())))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            vec![run(cmd, &cwd, None)?; v.sel.ranges().len()]
        };
        if op == ShellOp::PipeTo {
            return Ok(());
        }
        let (cs, after) = apply_outputs(&v.text, &v.sel, op, &outputs, v.le);
        self.edit(w, cs, after, None);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action;
    use crate::core::action::tests::fx;
    use crate::core::key::{Key, KeyCode};
    use crate::core::selection::Range;

    fn sel(ranges: &[(usize, usize)]) -> Selection {
        Selection::new(ranges.iter().map(|&(a, h)| Range::new(a, h)).collect(), 0)
    }

    fn outs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn outputs_replace_insert_append_and_select() {
        let text = Rope::from("ab cd\n");
        let s = sel(&[(0, 2), (5, 3)]);
        let o = outs(&["X\n", "YY\n"]);
        let apply = |op| {
            let (cs, after) = apply_outputs(&text, &s, op, &o, LineEnding::Lf);
            let mut t = text.clone();
            cs.apply(&mut t);
            let r: Vec<(usize, usize)> =
                after.ranges().iter().map(|r| (r.anchor, r.head)).collect();
            (t.to_string(), r)
        };
        // The trailing break goes (the selections have none); a backward
        // selection stays backward.
        assert_eq!(
            apply(ShellOp::Pipe),
            ("X YY\n".into(), vec![(0, 1), (4, 2)])
        );
        assert_eq!(
            apply(ShellOp::Insert),
            ("Xab YYcd\n".into(), vec![(0, 1), (6, 4)])
        );
        assert_eq!(
            apply(ShellOp::Append),
            ("abX cdYY\n".into(), vec![(2, 3), (8, 6)])
        );
    }

    #[test]
    fn output_keeps_break_when_selection_has_one_and_uses_crlf() {
        let text = Rope::from("a\r\nb\r\n");
        let s = sel(&[(0, 3)]);
        let (cs, _) = apply_outputs(
            &text,
            &s,
            ShellOp::Pipe,
            &outs(&["x\ny\n"]),
            LineEnding::Crlf,
        );
        let mut t = text.clone();
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "x\r\ny\r\nb\r\n");
    }

    fn shell(op: ShellOp, cmd: &str) -> Action {
        Action::Shell {
            op,
            cmd: cmd.into(),
        }
    }

    #[test]
    fn pipe_key_replaces_every_selection_in_one_undo_step() {
        let mut f = fx(40, 10);
        f.open_text("ab cd\n");
        f.s.set_selection(f.w, sel(&[(0, 2), (3, 5)]));
        f.s.handle_key(f.w, Key::char('|'));
        for c in "tr a-z A-Z".chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Enter,
                mods: Default::default(),
            },
        );
        assert_eq!(f.text(), "AB CD\n");
        assert_eq!(f.s.prompt_history[&'|'], vec!["tr a-z A-Z"]);
        f.do_(Action::Undo);
        assert_eq!(f.text(), "ab cd\n");
    }

    #[test]
    fn dot_repeats_a_pipe() {
        let mut f = fx(40, 10);
        f.open_text("ab cd\n");
        f.s.set_selection(f.w, sel(&[(0, 2)]));
        for c in "|sed s/^/x/".chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
        let enter = Key {
            code: KeyCode::Enter,
            mods: Default::default(),
        };
        f.s.handle_key(f.w, enter);
        assert_eq!(f.text(), "xab cd\n");
        f.s.set_selection(f.w, sel(&[(4, 6)]));
        f.s.handle_key(f.w, Key::char('.'));
        assert_eq!(f.text(), "xab xcd\n");
    }

    #[test]
    fn insert_and_append_run_once_without_stdin() {
        let mut f = fx(40, 10);
        f.open_text("ab cd\n");
        f.s.set_selection(f.w, sel(&[(0, 2), (3, 5)]));
        let cmd = "printf '<%s>' \"$(cat)\"";
        f.do_(shell(ShellOp::Insert, cmd));
        assert_eq!(f.text(), "<>ab <>cd\n");
        // The selections cover the inserted text, so this lands after it.
        f.do_(shell(ShellOp::Append, cmd));
        assert_eq!(f.text(), "<><>ab <><>cd\n");
    }

    #[test]
    fn pipe_to_and_failures_change_nothing() {
        let mut f = fx(40, 10);
        f.open_text("ab cd\n");
        f.s.set_selection(f.w, sel(&[(0, 2), (3, 5)]));
        let before = f.sel();
        f.do_(shell(ShellOp::PipeTo, "cat >/dev/null"));
        let err = f.do_err(shell(ShellOp::Pipe, "echo oops >&2; false"));
        assert_eq!(err.to_string(), "shell: oops");
        let err = f.do_err(shell(ShellOp::Insert, "false"));
        assert_eq!(err.to_string(), "shell: exit status 1");
        // The second selection's run fails, so the first one's output goes too.
        f.do_err(shell(ShellOp::Pipe, "read x; [ \"$x\" = ab ] && echo X"));
        assert_eq!((f.text(), f.sel()), ("ab cd\n".to_string(), before));
    }

    #[test]
    fn run_shows_output_in_a_popup() {
        let mut f = fx(40, 10);
        f.open_text("ab\n");
        f.do_(shell(ShellOp::Run, "printf 'one\\ttab\\ntwo\\n'"));
        let popup = f.win().popup.clone().unwrap();
        assert_eq!(popup.lines, vec!["one    tab", "two"]);
        assert_eq!(f.text(), "ab\n");
    }
}
