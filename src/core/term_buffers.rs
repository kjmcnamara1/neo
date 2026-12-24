//! Session-side logic for PTY-backed terminal buffers (`crate::term`).

use std::path::PathBuf;

use ropey::Rope;

use crate::core::action::{Action, ActionError, InsertPos};
use crate::core::changeset::ChangeSet;
use crate::core::edit;
use crate::core::ids::{BufferId, PaneId, PanelId, WindowId};
use crate::core::key::{Key, KeyCode};
use crate::core::mode::Mode;
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::{crlf_safe, last_line, line_end};
use crate::term::keys::encode_key;
use crate::term::screen::Phase;
use crate::term::{QUERY_CMD_SEQ, TermIn, TermOut, TermSpawn, Terminal};

/// Computes the minimal single-span `ChangeSet` turning `old` into `new`, or
/// `None` when equal.
pub(crate) fn diff_changeset(old: &Rope, new: &str) -> Option<ChangeSet> {
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let prefix = old_chars
        .iter()
        .zip(&new_chars)
        .take_while(|(a, b)| a == b)
        .count();
    let room = old_chars.len().min(new_chars.len()) - prefix;
    let suffix = old_chars
        .iter()
        .rev()
        .zip(new_chars.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    if prefix == old_chars.len() && prefix == new_chars.len() {
        return None;
    }
    let middle: String = new_chars[prefix..new_chars.len() - suffix].iter().collect();
    let ins = (!middle.is_empty()).then_some(middle);
    Some(ChangeSet::from_changes(
        old_chars.len(),
        [(prefix, old_chars.len() - suffix, ins)],
    ))
}

/// Clamps backward deletions so they never delete or move before `cmd_start`.
pub(crate) fn clamp_term_delete(
    cs: &ChangeSet,
    cmd_start: usize,
    after: &Selection,
) -> (ChangeSet, Selection) {
    let len = cs.len();
    let changes: Vec<_> = cs
        .changes()
        .into_iter()
        .filter_map(|(from, to, ins)| {
            if to <= cmd_start && ins.is_empty() {
                return None;
            }
            let from = from.max(cmd_start);
            let to = to.max(from);
            if from == to && ins.is_empty() {
                None
            } else {
                Some((from, to, (!ins.is_empty()).then_some(ins)))
            }
        })
        .collect();
    let cs = ChangeSet::from_changes(len, changes);
    let len_after = cs.len_after();
    let after = after
        .clone()
        .transform(|r| Range::new(r.anchor.max(cmd_start), r.head.max(cmd_start)))
        .clamp(len_after);
    (cs, after)
}

impl Session {
    pub fn take_term_spawns(&mut self) -> Vec<TermSpawn> {
        std::mem::take(&mut self.term_spawns)
    }

    pub fn take_term_outbox(&mut self) -> Vec<TermOut> {
        std::mem::take(&mut self.term_outbox)
    }

    pub fn term_send(&mut self, buf: BufferId, bytes: Vec<u8>) {
        if let Some(b) = self.buffer(buf)
            && let Some(t) = &b.term
            && !t.exited
        {
            self.term_outbox.push(TermOut::Write(buf, bytes));
        }
    }

    pub(crate) fn create_terminal(
        &mut self,
        cwd: PathBuf,
        cmd: Option<String>,
        name: Option<String>,
        cols: u16,
        rows: u16,
    ) -> BufferId {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let (integration, has_cmd_query) = crate::term::shell::detect_shell(cmd.as_deref());
        let program = match &cmd {
            Some(c) => c.split_whitespace().next().unwrap_or(c).to_string(),
            None => crate::term::shell::shell_program(),
        };
        let program = crate::term::shell::shell_basename(&program).to_string();
        let id = self.create_scratch(None, false);
        let b = self.buffer_mut(id).expect("just made");
        let mut term = Terminal::new(cols, rows, cwd.clone(), program, integration, has_cmd_query);
        term.rename = name;
        term.cmd = cmd.clone();
        b.term = Some(term);
        self.term_spawns.push(TermSpawn {
            buf: id,
            cwd,
            cmd,
            cols,
            rows,
        });
        id
    }

    pub(crate) fn open_terminal(
        &mut self,
        w: WindowId,
        cmd: Option<String>,
    ) -> Result<BufferId, ActionError> {
        let win = self.window(w).ok_or(ActionError::NoSuchWindow)?;
        let focus = win.focus;
        let cwd = self
            .space(win.space)
            .map(|s| s.root.clone())
            .unwrap_or_else(|| PathBuf::from("."));
        let (cols, rows) = self
            .text_rect(w, focus)
            .map_or((80, 24), |r| (r.width.max(1), r.height.max(1)));
        let buf = self.create_terminal(cwd, cmd, None, cols, rows);
        self.push_jump(w);
        self.show_buffer(w, buf);
        if let Some(win) = self.window_mut(w) {
            win.mode = Mode::Insert;
            win.term_escape_pending = false;
        }
        Ok(buf)
    }

    /// Handles output, exit, or spawn failure from a PTY process.
    pub fn term_input(&mut self, buf: BufferId, input: TermIn) {
        match input {
            TermIn::Output(bytes) => self.term_output(buf, &bytes),
            TermIn::Process { name, cwd } => {
                if let Some(term) = self.buffer_mut(buf).and_then(|b| b.term.as_mut()) {
                    term.process = Some(name);
                    if let Some(cwd) = cwd {
                        term.cwd = cwd;
                    }
                }
            }
            TermIn::Exited(code) => {
                let code_str = code.map_or_else(|| "?".to_string(), |c| c.to_string());
                {
                    let Some(b) = self.buffer_mut(buf) else {
                        return;
                    };
                    let Some(term) = b.term.as_mut() else {
                        return;
                    };
                    term.exited = true;
                    term.exit_code = code;
                    term.draft_dirty = false;
                    term.local_insert = false;
                }
                let showing: Vec<(WindowId, bool)> = self
                    .windows_iter()
                    .filter(|win| {
                        win.layout
                            .panes()
                            .into_iter()
                            .any(|pid| self.pane(pid).is_some_and(|p| p.buffer == buf))
                    })
                    .map(|win| (win.id, win.options.auto_close_terminal))
                    .collect();
                self.emit_event(
                    "TermExit",
                    showing.first().map(|&(w, _)| w),
                    Some(buf),
                    code.map(|c| c.to_string()),
                );
                if showing.is_empty() {
                    if self.auto_close_hidden_terminal(buf) {
                        self.remove_buffer(buf);
                    }
                    return;
                }
                for (w, auto_close) in showing {
                    if auto_close {
                        self.close_terminal_in_window(w, buf, code);
                    } else if self
                        .window(w)
                        .and_then(|win| self.pane(win.focus))
                        .is_some_and(|p| p.buffer == buf)
                    {
                        if let Some(win) = self.window_mut(w) {
                            if win.mode == Mode::Insert {
                                win.mode = Mode::Normal;
                            }
                            win.term_escape_pending = false;
                        }
                        self.set_message(w, format!("terminal exited ({code_str})"), false);
                    }
                }
            }
            TermIn::SpawnFailed(err) => {
                let Some(b) = self.buffer_mut(buf) else {
                    return;
                };
                if let Some(term) = b.term.as_mut() {
                    term.exited = true;
                    term.failed = true;
                    term.draft_dirty = false;
                    term.local_insert = false;
                }
                b.set_text_untracked(&format!("terminal spawn failed: {err}"));
                let wins: Vec<WindowId> = self
                    .windows_iter()
                    .filter(|win| self.pane(win.focus).is_some_and(|p| p.buffer == buf))
                    .map(|win| win.id)
                    .collect();
                for w in wins {
                    if let Some(win) = self.window_mut(w) {
                        if win.mode == Mode::Insert {
                            win.mode = Mode::Normal;
                        }
                        win.term_escape_pending = false;
                    }
                    self.set_message(w, format!("terminal: {err}"), true);
                }
            }
        }
    }

    fn close_terminal_in_window(&mut self, w: WindowId, buf: BufferId, code: Option<i32>) {
        let Some(focus) = self.window(w).map(|win| win.focus) else {
            return;
        };
        let mut focus_affected = self.pane(focus).is_some_and(|p| p.buffer == buf);

        let panel_ids: Vec<(PanelId, bool)> = self
            .window(w)
            .map(|win| {
                win.layout
                    .panels()
                    .iter()
                    .filter(|panel| {
                        panel
                            .panes()
                            .into_iter()
                            .any(|pid| self.pane(pid).is_some_and(|p| p.buffer == buf))
                    })
                    .map(|panel| (panel.id, panel.panes().contains(&win.focus)))
                    .collect()
            })
            .unwrap_or_default();
        for (panel_id, had_focus) in panel_ids {
            if had_focus {
                focus_affected = true;
            }
            self.close_panel(w, panel_id);
        }

        while let Some((space, tiled)) = self
            .window(w)
            .map(|win| (win.space, win.layout.tiled_panes()))
        {
            let Some(idx) = tiled
                .iter()
                .position(|pid| self.pane(*pid).is_some_and(|p| p.buffer == buf))
            else {
                break;
            };
            let pid = tiled[idx];
            if tiled.len() > 1 {
                let removed = if let Some(win) = self.window_mut(w) {
                    let was_focus = win.focus == pid;
                    if win.layout.remove(pid) {
                        if was_focus {
                            focus_affected = true;
                            let remaining = win.layout.tiled_panes();
                            win.focus = remaining[idx.saturating_sub(1).min(remaining.len() - 1)];
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if removed {
                    self.drop_pane(pid);
                } else {
                    break;
                }
            } else {
                // Sole tiled pane: swap to a fallback buffer rather than closing the window.
                self.replace_pane_with_fallback(pid, space, buf);
                self.drop_if_orphan(buf);
                break;
            }
        }

        if focus_affected {
            if let Some(win) = self.window_mut(w) {
                if win.mode == Mode::Insert {
                    win.mode = Mode::Normal;
                }
                win.term_escape_pending = false;
            }
            if code != Some(0) {
                let code_str = code.map_or_else(|| "?".to_string(), |c| c.to_string());
                self.set_message(w, format!("terminal exited ({code_str})"), false);
            }
        }
    }

    fn term_output(&mut self, buf: BufferId, bytes: &[u8]) {
        let (was_alt, was_phase, old_dropped, old_zones_len, replies) = {
            let Some(b) = self.buffer_mut(buf) else {
                return;
            };
            let Some(term) = b.term.as_mut() else {
                return;
            };
            let was_alt = term.in_alt_screen();
            let was_phase = term.screen.phase();
            let old_dropped = term.screen.scrollback_dropped();
            let old_zones_len = term.screen.zones().len();
            term.screen.feed(bytes);
            let replies = term.screen.take_replies();
            (was_alt, was_phase, old_dropped, old_zones_len, replies)
        };
        for reply in replies {
            self.term_outbox.push(TermOut::Write(buf, reply));
        }

        let any_insert = self.windows_iter().any(|win| {
            win.mode == Mode::Insert && self.pane(win.focus).is_some_and(|p| p.buffer == buf)
        });

        let (
            now_alt,
            dropped_delta,
            cs,
            cur_pos,
            cmd_start,
            cmd_start_after,
            live_insert_buf,
            text,
        ) = {
            let Some(b) = self.buffer_mut(buf) else {
                return;
            };
            let (now_alt, now_phase, dropped_delta, new_zones_len) = {
                let Some(term) = b.term.as_mut() else {
                    return;
                };
                if let Some(cwd) = term.screen.cwd() {
                    term.cwd = cwd.clone();
                }
                let now_alt = term.in_alt_screen();
                let now_phase = term.screen.phase();
                let dropped_delta =
                    term.screen.scrollback_dropped().saturating_sub(old_dropped) as usize;
                let new_zones_len = term.screen.zones().len();
                if now_alt || now_phase != Phase::Input {
                    term.draft_dirty = false;
                    term.local_insert = false;
                }
                (now_alt, now_phase, dropped_delta, new_zones_len)
            };
            if was_alt != now_alt
                || now_phase != Phase::Input
                || was_phase != now_phase
                || new_zones_len != old_zones_len
            {
                b.clear_history();
            }

            let term = b.term.as_ref().expect("term checked above");
            // Preserve unsent user draft edits while waiting on the same prompt.
            if term.draft_dirty && !now_alt && now_phase == Phase::Input {
                return;
            }
            let use_reported = !any_insert && term.screen.reported_cmd().is_some();
            let projected = term.screen.project_text(use_reported);
            let cmd_start_after = use_reported
                .then(|| term.screen.reported_cmd().map(|(c, _)| c))
                .flatten();
            let cs = diff_changeset(&b.text, &projected);
            if let Some(cs) = &cs {
                b.clear_history();
                b.apply_untracked(cs);
            }
            if let Some(term) = b.term.as_mut() {
                term.using_reported = use_reported;
            }
            let term = b.term.as_ref().expect("term checked above");
            let cur_pos = term.screen.cursor_char(&b.text);
            let cmd_start = term.editable_start(&b.text);
            let live_insert_buf = !term.local_insert && !term.draft_dirty;
            (
                now_alt,
                dropped_delta,
                cs,
                cur_pos,
                cmd_start,
                cmd_start_after,
                live_insert_buf,
                b.text.clone(),
            )
        };

        let len = text.len_chars();
        let last = last_line(&text);
        let pane_ids: Vec<PaneId> = self.panes_on(buf);

        if let Some(cs) = cs {
            for pid in pane_ids {
                let win_info = self
                    .windows_iter()
                    .find(|win| win.focus == pid)
                    .map(|win| (win.id, win.mode));
                let height = win_info
                    .and_then(|(wid, _)| self.text_rect(wid, pid))
                    .map_or(24, |r| r.height as usize);
                let live_insert =
                    win_info.is_some_and(|(_, m)| m == Mode::Insert) && live_insert_buf;

                if now_alt
                    && !was_alt
                    && let Some((wid, _)) = win_info
                    && let Some(win) = self.window_mut(wid)
                {
                    win.mode = Mode::Insert;
                    win.term_escape_pending = false;
                }

                if let Some(pane) = self.pane_mut(pid) {
                    pane.jumps.map(buf, &cs);
                    if (now_alt && !was_alt) || live_insert {
                        pane.selection = Selection::single(Range::new(cur_pos, cur_pos));
                        if now_alt {
                            pane.scroll = 0;
                            pane.hscroll = 0;
                        } else {
                            let target_bottom = last.saturating_sub(height.saturating_sub(1));
                            let cur_line = text.char_to_line(cur_pos.min(len));
                            pane.scroll = target_bottom.min(cur_line);
                            pane.hscroll = 0;
                        }
                    } else {
                        let mut sel =
                            crlf_safe(&text, cs.map_selection(&pane.selection).clamp(len));
                        if let (Some(cs_start), Some(rep_cur)) = (cmd_start, cmd_start_after)
                            && sel.ranges().len() == 1
                        {
                            let p = sel.primary();
                            if p.cursor() > cs_start + rep_cur {
                                let target = (cs_start + rep_cur).min(len);
                                sel = Selection::single(Range::point(target, len));
                            }
                        }
                        pane.selection = sel;
                        pane.scroll = pane.scroll.saturating_sub(dropped_delta).min(last);
                    }
                }
                if let Some((wid, _)) = win_info
                    && (live_insert || (now_alt && !was_alt))
                {
                    self.ensure_cursor_visible(wid);
                }
            }
        } else {
            for pid in pane_ids {
                let win_info = self
                    .windows_iter()
                    .find(|win| win.focus == pid)
                    .map(|win| (win.id, win.mode));
                if now_alt
                    && !was_alt
                    && let Some((wid, _)) = win_info
                {
                    if let Some(win) = self.window_mut(wid) {
                        win.mode = Mode::Insert;
                        win.term_escape_pending = false;
                    }
                    if let Some(pane) = self.pane_mut(pid) {
                        pane.selection = Selection::single(Range::new(cur_pos, cur_pos));
                        pane.scroll = 0;
                        pane.hscroll = 0;
                    }
                    self.ensure_cursor_visible(wid);
                } else if live_insert_buf && let Some((wid, Mode::Insert)) = win_info {
                    if let Some(pane) = self.pane_mut(pid) {
                        pane.selection = Selection::single(Range::new(cur_pos, cur_pos));
                        if now_alt {
                            pane.scroll = 0;
                            pane.hscroll = 0;
                        }
                    }
                    self.ensure_cursor_visible(wid);
                }
            }
        }
    }

    pub(crate) fn term_edit(
        &mut self,
        w: WindowId,
        buf: BufferId,
        changes: ChangeSet,
        after: Selection,
        group: Option<WindowId>,
    ) -> bool {
        let Some(focus) = self.window(w).map(|x| x.focus) else {
            return false;
        };
        let Some(pane) = self.pane(focus) else {
            return false;
        };
        let before = pane.selection.clone();
        let Some(b) = self.buffer(buf) else {
            return false;
        };
        let Some(term) = b.term.as_ref() else {
            return false;
        };
        let Some(cmd_start) = term.editable_start(&b.text) else {
            self.set_message(w, "terminal is read-only", true);
            return false;
        };
        let any_before = changes
            .changes()
            .into_iter()
            .any(|(from, _, _)| from < cmd_start);
        let sel_before =
            changes.is_identity() && before.ranges().iter().any(|r| r.from() < cmd_start);
        if any_before || sel_before {
            self.set_message(w, "terminal scrollback is read-only", true);
            return false;
        }
        let changed = !changes.is_identity();
        if changed && let Some(b) = self.buffer_mut(buf) {
            b.edit(changes.clone(), &before, &after, group);
            if let Some(t) = b.term.as_mut() {
                t.draft_dirty = true;
            }
            self.change_tick += 1;
        }
        self.sync_panes(Some((focus, after)), buf, &changes);
        true
    }

    pub(crate) fn term_enter_insert(&mut self, w: WindowId, pos: InsertPos) {
        let Some(win) = self.window(w) else { return };
        let focus = win.focus;
        let Some(pane) = self.pane(focus) else { return };
        let buf = pane.buffer;
        let sel = pane.selection.clone();
        let Some(b) = self.buffer(buf) else { return };
        let Some(term) = b.term.as_ref() else { return };

        if term.exited {
            self.set_message(w, "terminal process exited", true);
            return;
        }

        let mut text = b.text.clone();
        let mut len = text.len_chars();
        let cmd_start = term.editable_start(&text);
        let alt = term.in_alt_screen();
        let draft_dirty = term.draft_dirty;
        let cur_pty = if !draft_dirty
            && term.using_reported
            && let (Some(cs), Some((rep_cur, _))) = (cmd_start, term.screen.reported_cmd())
        {
            (cs + rep_cur).min(len)
        } else {
            term.screen.cursor_char(&text)
        };

        let (mut next_sel, local_insert, jump_live) = match (alt, cmd_start, pos) {
            (true, _, _) | (_, None, _) => {
                (Selection::single(Range::new(cur_pty, cur_pty)), false, true)
            }
            (false, Some(cmd_start), InsertPos::LineStart) => {
                let at_pty = !draft_dirty && cmd_start == cur_pty;
                (
                    Selection::single(Range::new(cmd_start, cmd_start)),
                    !at_pty,
                    true,
                )
            }
            (false, Some(cmd_start), pos) => {
                let cmd_row = text.char_to_line(cmd_start);
                let in_cmd = sel.ranges().iter().all(|r| r.from() >= cmd_start)
                    || (pos == InsertPos::LineEnd
                        && sel.ranges().len() == 1
                        && text.char_to_line(sel.primary().cursor().min(len)) >= cmd_row);
                if !in_cmd {
                    let target = if draft_dirty { len } else { cur_pty };
                    (
                        Selection::single(Range::new(target, target)),
                        draft_dirty,
                        true,
                    )
                } else {
                    let gaps = edit::gaps_at(&sel, |r| match pos {
                        InsertPos::Before => r.from().max(cmd_start),
                        InsertPos::After => r.to().max(cmd_start),
                        InsertPos::LineStart => cmd_start,
                        InsertPos::LineEnd => {
                            let row = text.char_to_line(r.cursor().min(len));
                            line_end(&text, row).max(cmd_start)
                        }
                    });
                    let at_pty =
                        !draft_dirty && gaps.ranges().len() == 1 && gaps.primary().head == cur_pty;
                    (gaps, !at_pty, false)
                }
            }
        };

        let mut live_sync_cs = None;
        if let Some(b) = self.buffer_mut(buf) {
            let cs = if let Some(t) = b.term.as_mut() {
                t.local_insert = local_insert;
                if !local_insert && !draft_dirty {
                    t.using_reported = false;
                    t.screen.clear_reported_cmd();
                    let projected = t.screen.project_text(false);
                    diff_changeset(&b.text, &projected)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(cs) = cs {
                b.clear_history();
                b.apply_untracked(&cs);
                text = b.text.clone();
                len = text.len_chars();
                if let Some(t) = b.term.as_ref() {
                    let cur_live = t.screen.cursor_char(&text);
                    next_sel = Selection::single(Range::new(cur_live, cur_live));
                }
                live_sync_cs = Some(cs);
            }
        }
        if let Some(cs) = live_sync_cs {
            self.sync_panes(None, buf, &cs);
            for pid in self.panes_on(buf) {
                if let Some(pane) = self.pane_mut(pid) {
                    pane.jumps.map(buf, &cs);
                }
            }
        }
        let h = self.text_rect(w, focus).map_or(24, |r| r.height as usize);
        if let Some(pane) = self.pane_mut(focus) {
            pane.selection = crlf_safe(&text, next_sel.clamp(len));
            if jump_live {
                if alt {
                    pane.scroll = 0;
                    pane.hscroll = 0;
                } else {
                    pane.scroll = last_line(&text).saturating_sub(h.saturating_sub(1));
                }
            }
        }
        if let Some(win) = self.window_mut(w) {
            win.mode = Mode::Insert;
            win.term_escape_pending = false;
        }
        self.ensure_cursor_visible(w);
    }

    pub(crate) fn term_exit_insert(&mut self, w: WindowId) {
        let Some(focus) = self.window_mut(w).map(|win| {
            win.term_escape_pending = false;
            win.focus
        }) else {
            return;
        };
        let Some(pane) = self.pane(focus) else {
            if let Some(win) = self.window_mut(w) {
                win.mode = Mode::Normal;
            }
            return;
        };
        let buf = pane.buffer;
        let sel = pane.selection.clone();
        let (need_query, text) = {
            let Some(b) = self.buffer_mut(buf) else {
                if let Some(win) = self.window_mut(w) {
                    win.mode = Mode::Normal;
                }
                return;
            };
            if b.pending_owner() == Some(w) {
                b.commit_pending();
            }
            let need_query = if let Some(t) = b.term.as_mut() {
                let q = !t.draft_dirty
                    && !t.local_insert
                    && !t.in_alt_screen()
                    && !t.exited
                    && t.screen.phase() == Phase::Input
                    && t.has_cmd_query;
                t.local_insert = false;
                q
            } else {
                false
            };
            (need_query, b.text.clone())
        };
        if need_query {
            self.term_outbox
                .push(TermOut::Write(buf, QUERY_CMD_SEQ.to_vec()));
        }
        if let Some(pane) = self.pane_mut(focus) {
            pane.selection = crlf_safe(
                &text,
                edit::gaps_to_points(&text, &sel).clamp(text.len_chars()),
            );
        }
        if let Some(win) = self.window_mut(w) {
            win.mode = Mode::Normal;
        }
    }

    pub(crate) fn term_flush_draft(
        &mut self,
        w: WindowId,
        buf: BufferId,
        send_enter: bool,
        tail: Option<&[u8]>,
    ) {
        let Some(focus) = self.window(w).map(|x| x.focus) else {
            return;
        };
        let cursor_head = self.pane(focus).map_or(0, |p| p.selection.primary().head);
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        b.commit_pending();
        let Some(t) = b.term.as_mut() else {
            return;
        };
        let Some(cmd_start) = t.editable_start(&b.text) else {
            return;
        };
        let cmd = b.text.slice(cmd_start..).to_string();
        let cursor_offset = cursor_head.saturating_sub(cmd_start);
        let payload = t.flush_payload(&cmd, cursor_offset, send_enter, tail);
        t.draft_dirty = false;
        t.local_insert = false;
        self.term_outbox.push(TermOut::Write(buf, payload));
    }

    pub(crate) fn terminal_insert_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        let Some(win) = self.window(w) else {
            return Ok(());
        };
        let focus = win.focus;
        let escape_pending = win.term_escape_pending;
        let Some(pane) = self.pane(focus) else {
            return Ok(());
        };
        let buf = pane.buffer;

        // A Lua binding in Insert scope (e.g. the terminal toggle) wins
        // over the PTY; built-in insert actions still go to the program.
        if let Some(crate::core::keymap::Binding::Action(Action::CallLua(i))) =
            self.binding_for(w, Mode::Insert, &[key])
        {
            return self.apply(w, Action::CallLua(i));
        }

        if escape_pending {
            if let Some(win) = self.window_mut(w) {
                win.term_escape_pending = false;
            }
            if key == Key::ctrl('n') || key == Key::char('n') {
                self.term_exit_insert(w);
                return Ok(());
            }
            if key.code == KeyCode::Esc && key.mods == Default::default() {
                self.term_send(buf, vec![0x1b]);
                return Ok(());
            }
            if key == Key::ctrl('\\') {
                self.term_send(buf, vec![0x1c]);
                return Ok(());
            }
            return Ok(());
        }

        if key == Key::ctrl('\\') {
            if let Some(win) = self.window_mut(w) {
                win.term_escape_pending = true;
            }
            return Ok(());
        }

        let (exited, in_alt, local_draft, app_cursor, app_keypad, cmd_start, text_len, sel) = {
            let Some(b) = self.buffer(buf) else {
                return Ok(());
            };
            let Some(t) = b.term.as_ref() else {
                return Ok(());
            };
            let cmd_start = t.editable_start(&b.text);
            let local_draft =
                !t.in_alt_screen() && (t.draft_dirty || t.local_insert) && cmd_start.is_some();
            (
                t.exited,
                t.in_alt_screen(),
                local_draft,
                t.screen.app_cursor(),
                t.screen.app_keypad(),
                cmd_start,
                b.text.len_chars(),
                pane.selection.clone(),
            )
        };

        if exited {
            if key.code == KeyCode::Esc && key.mods == Default::default() {
                self.term_exit_insert(w);
                return Ok(());
            }
            return Err(ActionError::Failed("terminal process exited".into()));
        }

        if local_draft {
            let cmd_start = cmd_start.expect("checked above");
            let plain = key.mods == Default::default();
            if plain && key.code == KeyCode::Esc {
                self.term_exit_insert(w);
                return Ok(());
            }
            if plain && key.code == KeyCode::Enter {
                self.term_flush_draft(w, buf, true, None);
                return Ok(());
            }
            if key.code == KeyCode::Enter && (key.mods.shift || key.mods.alt) {
                return self.apply(w, Action::InsertNewline);
            }
            if plain && key.code == KeyCode::Tab {
                self.term_flush_draft(w, buf, false, Some(b"\t"));
                return Ok(());
            }
            if key == Key::ctrl('c') {
                if let Some(b) = self.buffer_mut(buf)
                    && let Some(t) = b.term.as_mut()
                {
                    t.draft_dirty = false;
                    t.local_insert = false;
                }
                self.term_send(buf, vec![0x03]);
                return Ok(());
            }
            if key == Key::ctrl('d') && cmd_start == text_len {
                if self
                    .buffer(buf)
                    .and_then(|b| b.term.as_ref())
                    .is_some_and(|t| t.draft_dirty)
                {
                    self.term_flush_draft(w, buf, false, Some(&[0x04]));
                    return Ok(());
                }
                if let Some(b) = self.buffer_mut(buf)
                    && let Some(t) = b.term.as_mut()
                {
                    t.draft_dirty = false;
                    t.local_insert = false;
                }
                self.term_send(buf, vec![0x04]);
                return Ok(());
            }
            if key == Key::ctrl('r') || key == Key::ctrl('l') {
                let tail = encode_key(key, app_cursor, app_keypad);
                self.term_flush_draft(w, buf, false, tail.as_deref());
                return Ok(());
            }
            if plain && matches!(key.code, KeyCode::Up | KeyCode::Down) {
                let at_edge = if let Some(b) = self.buffer(buf) {
                    let cmd_row = b.text.char_to_line(cmd_start);
                    let cur_row = b.text.char_to_line(sel.primary().head.min(text_len));
                    let last = last_line(&b.text);
                    sel.ranges().len() == 1
                        && ((key.code == KeyCode::Up && cur_row == cmd_row)
                            || (key.code == KeyCode::Down && cur_row == last))
                } else {
                    false
                };
                if at_edge {
                    let tail = encode_key(key, app_cursor, app_keypad);
                    self.term_flush_draft(w, buf, false, tail.as_deref());
                    return Ok(());
                }
            }
            if plain
                && key.code == KeyCode::Home
                && let Some(b) = self.buffer(buf)
            {
                let cmd_row = b.text.char_to_line(cmd_start);
                let cur_row = b.text.char_to_line(sel.primary().head.min(text_len));
                if cur_row == cmd_row {
                    let next = sel.transform(|r| {
                        let row = b.text.char_to_line(r.head.min(text_len));
                        let pos = if row == cmd_row {
                            cmd_start
                        } else {
                            b.text.line_to_char(row)
                        };
                        Range::new(pos, pos)
                    });
                    if let Some(pane) = self.pane_mut(focus) {
                        pane.selection = next;
                    }
                    self.ensure_cursor_visible(w);
                    return Ok(());
                }
            }
            self.insert_key(w, key)?;
            // Clamp cursors on the prompt line so Left cannot step onto the prompt.
            if let Some(b) = self.buffer(buf)
                && let Some(t) = b.term.as_ref()
                && let Some(cs) = t.editable_start(&b.text)
                && let Some(pane) = self.pane_mut(focus)
            {
                let clamped = pane
                    .selection
                    .clone()
                    .transform(|r| Range::new(r.anchor.max(cs), r.head.max(cs)));
                pane.selection = clamped;
            }
            return Ok(());
        }

        // Live PTY pass-through (used on alt-screen apps and at the live PTY cursor).
        if !in_alt && key.code == KeyCode::Esc && key.mods == Default::default() {
            self.term_exit_insert(w);
            return Ok(());
        }
        if let Some(bytes) = encode_key(key, app_cursor, app_keypad) {
            self.term_send(buf, bytes);
        }
        Ok(())
    }

    pub(crate) fn terminal_enter(&mut self, w: WindowId) -> Result<(), ActionError> {
        let buf = self.focused_buffer(w);
        let (exited, flush) = {
            let Some(b) = self.buffer(buf) else {
                return Ok(());
            };
            let Some(t) = b.term.as_ref() else {
                return Err(ActionError::Failed("not a terminal buffer".into()));
            };
            (
                t.exited,
                t.draft_dirty && t.editable_start(&b.text).is_some(),
            )
        };
        if exited {
            return Err(ActionError::Failed("terminal process exited".into()));
        }
        if flush {
            self.term_flush_draft(w, buf, true, None);
        } else {
            self.term_send(buf, vec![b'\r']);
        }
        Ok(())
    }

    pub(crate) fn terminal_interrupt(&mut self, w: WindowId) -> Result<(), ActionError> {
        let buf = self.focused_buffer(w);
        let Some(b) = self.buffer_mut(buf) else {
            return Ok(());
        };
        let Some(t) = b.term.as_mut() else {
            return Err(ActionError::Failed("not a terminal buffer".into()));
        };
        if t.exited {
            return Err(ActionError::Failed("terminal process exited".into()));
        }
        t.draft_dirty = false;
        t.local_insert = false;
        self.term_send(buf, vec![0x03]);
        Ok(())
    }

    pub(crate) fn terminal_goto_zone(
        &mut self,
        w: WindowId,
        output: bool,
        next: bool,
        count: usize,
    ) -> Result<(), ActionError> {
        let Some(win) = self.window(w) else {
            return Ok(());
        };
        let (focus, extend) = (win.focus, win.mode == Mode::Extend);
        let Some(pane) = self.pane(focus) else {
            return Ok(());
        };
        let buf = pane.buffer;
        let sel = pane.selection.clone();
        let Some(b) = self.buffer(buf) else {
            return Ok(());
        };
        let Some(t) = b.term.as_ref() else {
            return Err(ActionError::Failed("not a terminal buffer".into()));
        };
        let zones = t.screen.zone_ranges(&b.text);
        let mut targets: Vec<usize> = zones
            .iter()
            .filter_map(|z| {
                if output {
                    z.output_inner.as_ref().map(|r| r.start)
                } else {
                    Some(z.command.as_ref().map_or(z.prompt.start, |r| r.start))
                }
            })
            .collect();
        targets.dedup();
        let cur = sel.primary().cursor();
        let step = count.max(1);
        let target = if next {
            let after: Vec<usize> = targets.into_iter().filter(|&p| p > cur).collect();
            if after.is_empty() {
                None
            } else {
                Some(after[(step - 1).min(after.len() - 1)])
            }
        } else {
            let before: Vec<usize> = targets.into_iter().filter(|&p| p < cur).collect();
            if before.is_empty() {
                None
            } else {
                Some(before[before.len().saturating_sub(step)])
            }
        };
        let Some(target) = target else {
            return Err(ActionError::Failed(
                if output {
                    "no more outputs"
                } else {
                    "no more prompts"
                }
                .into(),
            ));
        };
        let len = b.text.len_chars();
        let next_sel = crlf_safe(
            &b.text,
            sel.transform(|r| r.put_cursor(target, len, extend))
                .clamp(len),
        );
        if let Some(pane) = self.pane_mut(focus) {
            pane.selection = next_sel;
        }
        Ok(())
    }

    /// Syncs every active terminal's PTY size to the pane currently showing it.
    pub fn update_terminals(&mut self) {
        let mut resizes = Vec::new();
        for b in self.buffers_iter() {
            let Some(t) = b.term.as_ref() else { continue };
            if t.exited {
                continue;
            }
            let size = self
                .windows_iter()
                .filter(|win| win.is_attached())
                .find_map(|win| {
                    let p = self.pane(win.focus)?;
                    (p.buffer == b.id).then(|| self.text_rect(win.id, win.focus))?
                })
                .or_else(|| {
                    self.windows_iter()
                        .filter(|win| win.is_attached())
                        .find_map(|win| {
                            win.layout.panes().into_iter().find_map(|pid| {
                                (self.pane(pid)?.buffer == b.id)
                                    .then(|| self.text_rect(win.id, pid))?
                            })
                        })
                });
            if let Some(rect) = size {
                let (w, h) = (rect.width.max(1), rect.height.max(1));
                if (w, h) != (t.screen.cols(), t.screen.rows()) {
                    resizes.push((b.id, w, h));
                }
            }
        }
        for (buf, cols, rows) in resizes {
            let any_insert = self.windows_iter().any(|win| {
                win.mode == Mode::Insert && self.pane(win.focus).is_some_and(|p| p.buffer == buf)
            });
            let cs = {
                let Some(b) = self.buffer_mut(buf) else {
                    continue;
                };
                let cs = {
                    let Some(t) = b.term.as_mut() else {
                        continue;
                    };
                    t.screen.resize(cols, rows);
                    if !t.draft_dirty {
                        let use_reported = !any_insert && t.screen.reported_cmd().is_some();
                        t.using_reported = use_reported;
                        let projected = t.screen.project_text(use_reported);
                        diff_changeset(&b.text, &projected)
                    } else {
                        None
                    }
                };
                if let Some(cs) = &cs {
                    b.clear_history();
                    b.apply_untracked(cs);
                }
                cs
            };
            if let Some(spawn) = self.term_spawns.iter_mut().find(|s| s.buf == buf) {
                spawn.cols = cols;
                spawn.rows = rows;
            } else {
                self.term_outbox.push(TermOut::Resize { buf, cols, rows });
            }
            if let Some(cs) = cs {
                self.sync_panes(None, buf, &cs);
            }
            if self
                .buffer(buf)
                .and_then(|b| b.term.as_ref())
                .is_some_and(|t| t.in_alt_screen())
            {
                for pid in self.panes_on(buf) {
                    if let Some(p) = self.pane_mut(pid) {
                        p.scroll = 0;
                        p.hscroll = 0;
                    }
                }
            } else {
                let live_wins: Vec<WindowId> = self
                    .windows_iter()
                    .filter(|win| {
                        win.is_attached()
                            && win.mode == Mode::Insert
                            && self.pane(win.focus).is_some_and(|p| p.buffer == buf)
                            && self
                                .buffer(buf)
                                .and_then(|b| b.term.as_ref())
                                .is_some_and(|t| !t.local_insert && !t.draft_dirty)
                    })
                    .map(|win| win.id)
                    .collect();
                for wid in live_wins {
                    self.ensure_cursor_visible(wid);
                }
            }
        }
    }
}
