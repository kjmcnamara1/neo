use crate::core::action::{Action, ActionError, Ctx};
use crate::core::complete::complete_command_line_with;

/// `:` and `/` lines kept for Up/Down, per kind.
const PROMPT_HISTORY: usize = 100;
use crate::core::ids::{BufferId, WindowId};
use crate::core::key::{Key, KeyCode};
use crate::core::keymap::{Binding, CharAction, KeyState};
use crate::core::keyparse::key_name;
use crate::core::menu::{Menu, MenuKey, MenuSource};
use crate::core::mode::Mode;
use crate::core::motion::Motion;
use crate::core::prompt::{Prompt, PromptEvent, PromptKind};
use crate::core::session::Session;
use crate::core::typed;
use crate::lua::LuaCall;

const MAX_COUNT: usize = 1_000_000;

fn plain_char(key: &Key) -> Option<char> {
    match key.code {
        KeyCode::Char(c) if !key.mods.ctrl && !key.mods.alt => Some(c),
        _ => None,
    }
}

impl Session {
    /// Feeds one key to the window's modal input state machine. While a
    /// macro records, the key is added to it (unless this key started or
    /// stopped the recording, or a macro is replaying).
    pub fn handle_key(&mut self, w: WindowId, key: Key) {
        let Some(win) = self.window(w) else { return };
        // A password typed into a secret prompt never lands in a macro or `.`.
        let secret = win.prompt.as_ref().is_some_and(|p| p.secret);
        let recording = win.recording.is_some() && !secret;
        let sw = self.window_switches.len();
        let view = |s: &Self| {
            let p = s.pane(s.window(w)?.focus)?;
            Some((p.id, p.buffer, p.scroll))
        };
        let before = view(self);
        if let Some(win) = self.window_mut(w) {
            win.last_key_at = Some(std::time::Instant::now());
        }
        let tick = self.change_tick;
        self.handle_key_inner(w, key);
        let edited = self.change_tick != tick;
        let active = self.window_after(w, sw);
        self.clamp_explorer_cursors(active);
        self.sync_scrolled_panes();
        self.fire_cursor_moved();
        if active != w {
            return;
        }
        // A macro's keys are commands too (`.` in it repeats its own change),
        // a `.` replay's are not.
        if !self.repeating {
            self.record_change(w, (!secret).then_some(key), edited);
        }
        if self.replaying > 0 {
            return;
        }
        // A key that scrolled the focused pane (same buffer): `detail` is
        // the scroll before it, for smooth scrolling to animate from.
        if let (Some((p, b, from)), Some((p2, b2, to))) = (before, view(self))
            && (p, b) == (p2, b2)
            && from != to
        {
            self.emit_event("WinScrolled", Some(w), Some(b), Some(from.to_string()));
        }
        let Some(win) = self.window_mut(w) else {
            return;
        };
        if recording && let Some((_, keys)) = win.recording.as_mut() {
            keys.push(key);
        }
    }

    /// Feeds `key` (`None`: a secret one) to the command being recorded for
    /// `.`: from the first key typed in an idle window through the one that
    /// leaves it idle again (an Insert session, a pending char or a Lua
    /// prompt included). One that edited text becomes the last change; a
    /// leading count and register are kept apart so a count on `.` can
    /// replace them.
    fn record_change(&mut self, w: WindowId, key: Option<Key>, edited: bool) {
        let Some(win) = self.window_mut(w) else {
            return;
        };
        let rec = win.change.get_or_insert_with(Default::default);
        match key {
            Some(key) => rec.change.keys.push(key),
            None => rec.skip = true,
        }
        rec.edited |= edited;
        if win
            .prompt
            .as_ref()
            .is_some_and(|p| p.kind == PromptKind::Command)
        {
            rec.skip = true;
        }
        let k = &win.keys;
        if win.mode == Mode::Insert
            || win.prompt.is_some()
            || !k.pending.is_empty()
            || k.awaiting.is_some_and(|a| a != CharAction::SelectRegister)
        {
            return;
        }
        if k.count.is_some() || k.register.is_some() || k.awaiting.is_some() {
            rec.change.keys.clear();
            rec.change.count = k.count;
            rec.change.register = k.register;
            return;
        }
        if let Some(rec) = win.change.take()
            && rec.edited
            && !rec.skip
        {
            win.last_change = Some(rec.change);
        }
    }

    fn handle_key_inner(&mut self, w: WindowId, key: Key) {
        let sw = self.window_switches.len();
        // `ctrl-d`/`ctrl-u` scroll an open which-key popup, unless the
        // pending prefix binds them.
        if let Some(down) = [(Key::ctrl('d'), true), (Key::ctrl('u'), false)]
            .into_iter()
            .find_map(|(k, d)| (k == key).then_some(d))
            && self.which_key_popup(w).is_some()
            && let Some(win) = self.window(w)
            && (win.keys.pending.is_empty()
                || self
                    .binding_for(w, win.mode, &[win.keys.pending.as_slice(), &[key]].concat())
                    .is_none())
        {
            self.which_key_scroll(w, down);
            return;
        }
        if let Some(win) = self.window_mut(w) {
            win.which_key_scroll = 0;
        }
        let Some(win) = self.window_mut(w) else {
            return;
        };
        win.message = None;
        win.which_key = None;
        // A confirmation takes the next key: `y` applies, anything else
        // cancels.
        if let Some(c) = win.confirm.take() {
            match c {
                crate::core::session::Confirm::Explorer(c) => {
                    if key == Key::char('y') {
                        self.explorer_apply(w, c);
                    } else {
                        self.set_message(w, "explorer: changes not applied", false);
                    }
                }
                crate::core::session::Confirm::Unsaved(u) => {
                    self.confirm_unsaved_key(w, u, key);
                }
            }
            return;
        }
        // A popup closes on any key; Esc does nothing else.
        if win.popup.take().is_some() && key.code == KeyCode::Esc && key.mods == Default::default()
        {
            return;
        }
        let result = if win.prompt.is_some() {
            self.prompt_key(w, key)
        } else if win.keys.awaiting.is_some() {
            self.awaiting_key(w, key)
        } else {
            match self.menu_key(w, key) {
                Ok(true) => Ok(()),
                Ok(false) if self.window(w).is_some_and(|x| x.mode == Mode::Insert) => {
                    let buf = self.focused_buffer(w);
                    if self.buffer(buf).is_some_and(|b| b.term.is_some()) {
                        self.terminal_insert_key(w, key)
                    } else {
                        self.insert_key(w, key)
                    }
                }
                Ok(false) => self.normal_key(w, key),
                Err(e) => Err(e),
            }
        };
        if let Err(e) = result {
            let target = self.window_after(w, sw);
            self.set_message(target, e.to_string(), true);
        }
    }

    fn prompt_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        // `ctrl-?` / `f1` / `shift-f1`: the prompt's keys and every binding.
        if key == Key::ctrl('?') || matches!(key.code, KeyCode::F(1)) {
            return self.apply(w, Action::WhichKey { all: true });
        }
        // Flash search mode: a label key jumps instead of editing the line.
        let kind0 = self
            .window(w)
            .and_then(|win| win.prompt.as_ref().map(|p| p.kind));
        if matches!(kind0, Some(PromptKind::Search { .. }))
            && plain_char(&key).is_some_and(|c| self.search_label_jump(w, c))
        {
            return Ok(());
        }
        if matches!(kind0, Some(PromptKind::Search { .. }))
            && key.mods.alt
            && !key.mods.ctrl
            && key.code == KeyCode::Char('s')
        {
            let win = self.window_mut(w).expect("window exists");
            win.search_labels = !win.search_labels;
            self.update_search_flash(w);
            return Ok(());
        }
        // A menu that opened as you typed has nothing picked: Up/Down still
        // walk history until Tab / ctrl-n / ctrl-p pick an item.
        let (space, options, kind, has_completion, picked) = {
            let win = self.window(w).expect("window exists");
            let prompt = win.prompt.as_ref().expect("prompt open");
            (
                win.space,
                win.options.clone(),
                prompt.kind,
                prompt.completion.is_some(),
                prompt
                    .completion
                    .as_ref()
                    .is_some_and(|c| c.selected.is_some()),
            )
        };
        let plain = key.mods == Default::default();
        let history_kind = match kind {
            PromptKind::Command => Some(':'),
            PromptKind::Search { .. } => Some('/'),
            PromptKind::Shell(_) => Some('|'),
            PromptKind::Expression => Some('='),
            _ => None,
        };
        if let Some(h) = history_kind
            && !picked
            && plain
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            let entries = self.prompt_history.get(&h).cloned().unwrap_or_default();
            let win = self.window_mut(w).expect("window exists");
            let prompt = win.prompt.as_mut().expect("prompt open");
            prompt.completion = None;
            prompt.history_step(&entries, key.code == KeyCode::Up);
            if h == '/' {
                self.incsearch(w);
                self.update_search_flash(w);
            }
            return Ok(());
        }
        if matches!(kind, PromptKind::Search { .. })
            && plain
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
        {
            let words = self.buffer_words(self.focused_buffer(w));
            let prompt = self
                .window_mut(w)
                .expect("window exists")
                .prompt
                .as_mut()
                .expect("prompt open");
            prompt.complete(key.code == KeyCode::Tab, |before| {
                let start = before
                    .char_indices()
                    .rev()
                    .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
                    .last()
                    .map_or(before.len(), |(i, _)| i);
                let word = &before[start..];
                let items = crate::core::complete::fuzzy_match(
                    word,
                    words
                        .into_iter()
                        .filter(|x| x != word)
                        .map(|x| (x, String::new())),
                    false,
                );
                Some((before[..start].chars().count(), items))
            });
            return Ok(());
        }
        if kind == PromptKind::Command {
            let ctrl = key.mods.ctrl && !key.mods.alt;
            if plain && matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
                let root = self.space(space).expect("space exists").root.clone();
                let names = self.buffer_names(w);
                let actions = self.custom_action_names();
                let prompt = self
                    .window_mut(w)
                    .expect("window exists")
                    .prompt
                    .as_mut()
                    .expect("prompt open");
                prompt.complete(key.code == KeyCode::Tab, |before| {
                    complete_command_line_with(before, &root, &options, &names, &actions)
                });
                return Ok(());
            }
            if has_completion {
                let prompt = self
                    .window_mut(w)
                    .expect("window exists")
                    .prompt
                    .as_mut()
                    .expect("prompt open");
                if (plain && key.code == KeyCode::Down) || (ctrl && key.code == KeyCode::Char('n'))
                {
                    prompt.complete_step(true);
                    return Ok(());
                }
                if (plain && key.code == KeyCode::Up) || (ctrl && key.code == KeyCode::Char('p')) {
                    prompt.complete_step(false);
                    return Ok(());
                }
                if plain && key.code == KeyCode::Enter {
                    if prompt.accept_completion() {
                        return Ok(());
                    }
                } else if ctrl && key.code == KeyCode::Char('y') {
                    if prompt
                        .completion
                        .as_ref()
                        .is_some_and(|c| c.selected.is_none())
                    {
                        prompt.complete_step(true);
                    }
                    if !prompt.accept_completion() {
                        prompt.completion = None;
                    }
                    return Ok(());
                } else if (plain && key.code == KeyCode::Esc)
                    || (ctrl && key.code == KeyCode::Char('e'))
                {
                    prompt.completion = None;
                    return Ok(());
                }
            }
        }
        if kind == PromptKind::Filter {
            return self.filter_key(w, key);
        }
        let is_edit_key = matches!(key.code, KeyCode::Backspace | KeyCode::Delete)
            || (matches!(key.code, KeyCode::Char(_)) && !key.mods.ctrl && !key.mods.alt);
        let id = match kind {
            PromptKind::Lua(id) => Some(id),
            _ => None,
        };
        let win = self.window_mut(w).expect("window exists");
        let prompt = win.prompt.as_mut().expect("prompt open");
        match prompt.handle(key) {
            PromptEvent::Pending => {
                if kind == PromptKind::Command && is_edit_key {
                    let root = self.space(space).expect("space exists").root.clone();
                    let names = self.buffer_names(w);
                    let actions = self.custom_action_names();
                    let win = self.window_mut(w).expect("window exists");
                    let options = win.options.clone();
                    let prompt = win.prompt.as_mut().expect("prompt open");
                    prompt.auto_complete(|before| {
                        complete_command_line_with(before, &root, &options, &names, &actions)
                    });
                }
                if matches!(kind, PromptKind::Search { .. }) {
                    self.incsearch(w);
                    self.update_search_flash(w);
                }
                if kind == PromptKind::Command {
                    self.update_subst_preview(w);
                }
                Ok(())
            }
            PromptEvent::Cancel => {
                win.prompt = None;
                win.flash = None;
                win.subst_preview = None;
                win.after_save = None;
                self.restore_search_origin(w);
                self.window_mut(w).expect("window exists").search_origin = None;
                if let Some(id) = id {
                    self.drop_pending(id);
                }
                if kind == PromptKind::Expression {
                    self.window_mut(w).expect("window exists").keys = KeyState::default();
                }
                Ok(())
            }
            PromptEvent::Submit(s) => {
                if let Some(h) = history_kind
                    && !s.trim().is_empty()
                {
                    let list = self.prompt_history.entry(h).or_default();
                    list.retain(|e| *e != s);
                    list.push(s.clone());
                    if list.len() > PROMPT_HISTORY {
                        list.remove(0);
                    }
                }
                let win = self.window_mut(w).expect("window exists");
                win.prompt = None;
                win.flash = None;
                win.subst_preview = None;
                let after_save = win.after_save.take();
                // The search runs again from where the prompt started.
                self.restore_search_origin(w);
                self.window_mut(w).expect("window exists").search_origin = None;
                match kind {
                    PromptKind::Command => {
                        if s.trim().is_empty() {
                            return Ok(());
                        }
                        let actions = match self.lua_layer.actions.contains_key(s.trim()) {
                            true => vec![Action::Custom(s.trim().to_string())],
                            false => typed::parse(&s).map_err(ActionError::Failed)?,
                        };
                        let mut cur = w;
                        for a in actions {
                            let sw = self.window_switches.len();
                            self.apply(cur, a)?;
                            cur = self.window_after(cur, sw);
                        }
                        Ok(())
                    }
                    PromptKind::Lua(id) => self.run_lua(w, LuaCall::Prompt(id, s)),
                    PromptKind::Sudo => self.sudo_submit(w, &s).map_err(ActionError::Failed),
                    // Register `=` stays selected for the `p`/`P`/`R` that
                    // follows; an empty line reuses the last value.
                    PromptKind::Expression if s.trim().is_empty() => Ok(()),
                    PromptKind::Expression => self.run_lua(w, LuaCall::Expr(s)).inspect_err(|_| {
                        self.window_mut(w).expect("window exists").keys = KeyState::default();
                    }),
                    PromptKind::SaveAs => {
                        let p = s.trim();
                        if p.is_empty() {
                            return Err(ActionError::Failed("no file name".into()));
                        }
                        if let Some((buf, next)) = after_save {
                            let full = self.resolve_path(w, std::path::Path::new(p));
                            self.write_buffer(Some(w), buf, Some(full))?;
                            self.apply(w, next)?;
                        }
                        Ok(())
                    }
                    PromptKind::Filter => unreachable!("filter keys go to filter_key"),
                    PromptKind::Rename => self.apply(w, Action::LspRename(s)),
                    PromptKind::RenameSpace => self.apply(w, Action::RenameSpace(Some(s))),
                    PromptKind::Regex(op) => self.apply(w, Action::SelectRegex { op, pattern: s }),
                    PromptKind::Shell(op) => self.apply(w, Action::Shell { op, cmd: s }),
                    PromptKind::Search { forward } => {
                        let a = if s.is_empty() {
                            if forward {
                                Action::SearchNext
                            } else {
                                Action::SearchPrev
                            }
                        } else {
                            Action::Search {
                                pattern: s,
                                forward,
                            }
                        };
                        self.apply(w, a)
                    }
                }
            }
        }
    }

    /// A key for the filter prompt: list moves, live query edits, Esc
    /// (keeps the query) and Enter (then `enter` as in Normal mode, so the
    /// buffer's own binding confirms).
    fn filter_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        let plain = key.mods == Default::default();
        let ctrl = key.mods.ctrl && !key.mods.alt;
        let down = (plain && key.code == KeyCode::Down)
            || (ctrl && matches!(key.code, KeyCode::Char('n' | 'j')));
        let up = (plain && key.code == KeyCode::Up)
            || (ctrl && matches!(key.code, KeyCode::Char('p' | 'k')));
        if down || up {
            let m = if down {
                Motion::LineDown
            } else {
                Motion::LineUp
            };
            return self.apply(w, Action::Move(m));
        }
        let buf = self.focused_buffer(w);
        // An explorer's filter toggles work while typing.
        if self.buffer(buf).is_some_and(|b| b.explorer.is_some())
            && let Some(Binding::Action(
                a @ (Action::ExplorerToggleHidden
                | Action::ExplorerToggleIgnored
                | Action::ExplorerToggleRegex
                | Action::ExplorerTogglePreview),
            )) = self.keymaps.explorer().lookup(&[key]).cloned()
        {
            return self.apply(w, a);
        }
        let win = self.window_mut(w).expect("window exists");
        let prompt = win.prompt.as_mut().expect("prompt open");
        let event = prompt.handle(key);
        let line = prompt.line.clone();
        match event {
            PromptEvent::Pending => {
                if self.filter_query(buf).is_some_and(|q| q == line) {
                    return Ok(());
                }
                self.set_filter_query(w, buf, &line)
                    .map_err(ActionError::Failed)
            }
            PromptEvent::Cancel => {
                self.window_mut(w).expect("window exists").prompt = None;
                // An explorer's filter is cleared with its box.
                let explorer = self.buffer(buf).is_some_and(|b| b.explorer.is_some());
                if explorer && self.filter_query(buf).is_some_and(|q| !q.is_empty()) {
                    return self
                        .set_filter_query(w, buf, "")
                        .map_err(ActionError::Failed);
                }
                Ok(())
            }
            PromptEvent::Submit(_) => {
                self.window_mut(w).expect("window exists").prompt = None;
                self.normal_key(w, key)
            }
        }
    }

    fn awaiting_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        let win = self.window_mut(w).expect("window exists");
        let ca = win.keys.awaiting.take().expect("awaiting set");
        let (count, register) = (win.keys.count, win.keys.register);
        if let CharAction::Lua(id) = ca {
            win.keys = KeyState::default();
            return self.run_lua(w, LuaCall::Key(id, key_name(&key)));
        }
        let ch = plain_char(&key);
        if let (CharAction::SetMark | CharAction::GotoMark, Some(c)) = (ca, ch) {
            win.keys = KeyState::default();
            let action = match (ca, c) {
                (CharAction::GotoMark, '\'') => Action::JumpAlternate,
                (CharAction::GotoMark, c) => Action::GotoMark(c),
                (_, c) => Action::SetMark(c),
            };
            return self.apply_with(w, action, ctx(count, register));
        }
        if ca == CharAction::SelectRegister {
            win.keys.pending.clear();
            win.keys.count = None;
            win.keys.register = ch.or(register);
            if ch == Some('=') {
                win.prompt = Some(Prompt::new(PromptKind::Expression));
            }
            return Ok(());
        }
        win.keys = KeyState::default();
        let Some(ch) = ch else {
            return Ok(());
        };
        let action = match ca {
            CharAction::Find { kind, forward } => {
                let m = Motion::Find { ch, kind, forward };
                self.window_mut(w).expect("window exists").last_find = Some(m);
                Action::Move(m)
            }
            CharAction::Replace => Action::Replace(ch),
            CharAction::SetMark | CharAction::GotoMark => return Ok(()),
            CharAction::SelectRegister | CharAction::Lua(_) => unreachable!("handled above"),
        };
        self.apply_with(w, action, ctx(count, register))
    }

    /// Gives an open menu the key first. True when the menu used it; a
    /// key it passes on acts as usual.
    fn menu_key(&mut self, w: WindowId, key: Key) -> Result<bool, ActionError> {
        let win = self.window_mut(w).expect("window exists");
        let Some(menu) = win.menu.as_mut() else {
            return Ok(false);
        };
        match MenuKey::of(&key) {
            MenuKey::Next | MenuKey::Prev => {
                if MenuKey::of(&key) == MenuKey::Next {
                    menu.next();
                } else {
                    menu.prev();
                }
                self.completion_selected(w);
                self.code_action_selected(w);
            }
            MenuKey::Accept => {
                let Some(row) = menu.selected else {
                    win.menu = None;
                    return Ok(false);
                };
                let menu = win.menu.take().expect("menu open");
                self.menu_accept(w, menu, row)?;
            }
            MenuKey::Close => win.menu = None,
            MenuKey::Escape => {
                win.menu = None;
                return Ok(false);
            }
            MenuKey::Other => {
                // Completion decides after the key's action; any other menu
                // just closes.
                if !matches!(menu.source, MenuSource::Completion(_)) {
                    win.menu = None;
                }
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn menu_accept(&mut self, w: WindowId, menu: Menu, row: usize) -> Result<(), ActionError> {
        match menu.source {
            MenuSource::Completion(st) => self.completion_accept(w, &st, row),
            MenuSource::CodeActions(list) => match list.into_iter().nth(row) {
                Some((client, action)) => self.code_action_accept(w, client, action),
                None => Ok(()),
            },
        }
    }

    /// The binding for `keys` in `mode`: the focused buffer's keymap
    /// first, then the session's.
    pub(crate) fn binding_for(&self, w: WindowId, mode: Mode, keys: &[Key]) -> Option<Binding> {
        let buffer = self
            .window(w)
            .and_then(|win| self.pane(win.focus))
            .and_then(|p| self.buffer(p.buffer));
        if let Some(b) = buffer.and_then(|b| b.keymaps.mode(mode).lookup(keys)) {
            return Some(b.clone());
        }
        if mode != Mode::Insert
            && buffer.is_some_and(|b| b.explorer.is_some())
            && let Some(b) = self.keymaps.explorer().lookup(keys)
        {
            return Some(b.clone());
        }
        if mode != Mode::Insert
            && buffer.is_some_and(|b| b.term.is_some())
            && let Some(b) = self.keymaps.terminal().lookup(keys)
        {
            return Some(b.clone());
        }
        self.keymaps.mode(mode).lookup(keys).cloned()
    }

    /// The one-key level of what `binding_for` resolves in the focused
    /// pane: the mode's keys, then the explorer/terminal scope's, then the
    /// buffer's own, later ones winning.
    /// The custom actions as (name, description), for `:` completion.
    fn custom_action_names(&self) -> Vec<(String, String)> {
        let acts = &self.lua_layer.actions;
        acts.iter()
            .map(|(n, a)| (n.clone(), a.desc.clone()))
            .collect()
    }

    /// Names `:bd` completes: the window's tabs, as paths under the space root.
    fn buffer_names(&self, w: WindowId) -> Vec<String> {
        let root = self
            .window(w)
            .and_then(|win| self.space(win.space))
            .map(|sp| sp.root.clone())
            .unwrap_or_default();
        self.tab_buffers(w)
            .into_iter()
            .filter_map(|b| {
                let p = self.buffer(b)?.path.as_ref()?;
                Some(p.strip_prefix(&root).unwrap_or(p).display().to_string())
            })
            .collect()
    }

    /// Distinct words (letters, digits, `_`; 3+ chars) of `buf`, for
    /// completing search patterns. Capped for big buffers.
    pub(crate) fn buffer_words(&self, buf: BufferId) -> Vec<String> {
        let Some(b) = self.buffer(buf) else {
            return Vec::new();
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut word = String::new();
        for c in b.text.chars().take(1 << 20).chain(['\n']) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else {
                if word.chars().count() >= 3 {
                    seen.insert(std::mem::take(&mut word));
                }
                word.clear();
            }
        }
        seen.into_iter().collect()
    }

    pub fn context_keymap(&self, w: WindowId, mode: Mode) -> crate::core::keymap::Keymap {
        let buffer = self
            .window(w)
            .and_then(|win| self.pane(win.focus))
            .and_then(|p| self.buffer(p.buffer));
        let mut out = self.keymaps.mode(mode).clone();
        let mut overlay = |m: &crate::core::keymap::Keymap| {
            for (k, b) in m.entries() {
                out.bind(&[*k], b.clone());
                if let Some(l) = m.label(k) {
                    out.set_label(&[*k], Some(l.to_string()));
                }
            }
        };
        if mode != Mode::Insert && buffer.is_some_and(|b| b.explorer.is_some()) {
            overlay(self.keymaps.explorer());
        }
        if mode != Mode::Insert && buffer.is_some_and(|b| b.term.is_some()) {
            overlay(self.keymaps.terminal());
        }
        if let Some(b) = buffer {
            overlay(b.keymaps.mode(mode));
        }
        out
    }

    pub(crate) fn insert_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        if key.mods == Default::default()
            && matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            && self.snippet_jump(w, key.code == KeyCode::Tab)
        {
            return Ok(());
        }
        let action = match self.binding_for(w, Mode::Insert, &[key]) {
            Some(Binding::Action(a)) => a,
            _ => match plain_char(&key) {
                Some(c) => Action::InsertChar(c),
                None => return Ok(()),
            },
        };
        if !self.snippet_before_insert(w, &action) {
            self.apply(w, action.clone())?;
        }
        self.lsp_after_insert(w, &action);
        Ok(())
    }

    fn normal_key(&mut self, w: WindowId, key: Key) -> Result<(), ActionError> {
        let win = self.window_mut(w).expect("window exists");
        let mode = win.mode;
        if win.keys.pending.is_empty()
            && let Some(d) = plain_char(&key).and_then(|c| c.to_digit(10))
            && (d != 0 || win.keys.count.is_some())
        {
            let n = win.keys.count.unwrap_or(0) * 10 + d as usize;
            win.keys.count = Some(n.min(MAX_COUNT));
            return Ok(());
        }
        win.keys.pending.push(key);
        let pending = win.keys.pending.clone();
        let (count, register) = (win.keys.count, win.keys.register);
        let binding = self.binding_for(w, mode, &pending);
        let win = self.window_mut(w).expect("window exists");
        match binding {
            Some(Binding::Prefix(_)) => Ok(()),
            Some(Binding::Char(ca)) => {
                win.keys.awaiting = Some(ca);
                Ok(())
            }
            Some(Binding::Action(a)) => {
                win.keys = KeyState::default();
                self.apply_with(w, a, ctx(count, register))
            }
            None => {
                win.keys = KeyState::default();
                Ok(())
            }
        }
    }
}

fn ctx(count: Option<usize>, register: Option<char>) -> Ctx {
    Ctx {
        count: count.unwrap_or(1),
        register: register.unwrap_or('"'),
        has_count: count.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::tests::{Fx, fx};
    use crate::core::ids::WindowId;
    use crate::core::key::{Key, KeyCode};
    use crate::core::mode::Mode;
    use crate::core::selection::Range;
    use crate::core::session::{Message, Session};

    fn k(s: &mut Session, w: WindowId, keys: &str) {
        for c in keys.chars() {
            s.handle_key(w, Key::char(c));
        }
    }
    fn press_key(s: &mut Session, w: WindowId, key: Key) {
        s.handle_key(w, key);
    }
    fn press(s: &mut Session, w: WindowId, code: KeyCode) {
        s.handle_key(
            w,
            Key {
                code,
                mods: Default::default(),
            },
        );
    }
    fn with_text(body: &str) -> Fx {
        let mut f = fx(80, 24);
        f.open_text(body);
        f
    }
    fn cursor_line(f: &Fx) -> usize {
        let b = f.buffer_of(f.focus());
        f.s.buffer(b)
            .unwrap()
            .text
            .char_to_line(f.sel().primary().cursor())
    }
    fn panes(f: &Fx) -> usize {
        f.win().layout.panes().len()
    }

    fn prompt_line(f: &Fx) -> String {
        f.win()
            .prompt
            .as_ref()
            .map(|p| p.line.clone())
            .unwrap_or_default()
    }

    #[test]
    fn command_menu_opens_as_you_type_and_enter_runs_the_line() {
        let mut f = with_text("x\n");
        k(&mut f.s, f.w, ":noh");
        let c = f
            .win()
            .prompt
            .as_ref()
            .unwrap()
            .completion
            .as_ref()
            .unwrap();
        assert_eq!(c.items[0].text, "noh");
        assert_eq!(c.selected, None);
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.win().prompt.is_none());
    }

    #[test]
    fn prompt_history_walks_matching_entries() {
        let mut f = with_text("alpha beta alphabet\n");
        for cmd in ["set number", "noh", "set wrap"] {
            k(&mut f.s, f.w, ":");
            k(&mut f.s, f.w, cmd);
            press(&mut f.s, f.w, KeyCode::Enter);
        }
        k(&mut f.s, f.w, ":se");
        press(&mut f.s, f.w, KeyCode::Up);
        assert_eq!(prompt_line(&f), "set wrap");
        press(&mut f.s, f.w, KeyCode::Up);
        assert_eq!(prompt_line(&f), "set number");
        press(&mut f.s, f.w, KeyCode::Up);
        assert_eq!(prompt_line(&f), "set number");
        press(&mut f.s, f.w, KeyCode::Down);
        press(&mut f.s, f.w, KeyCode::Down);
        assert_eq!(prompt_line(&f), "se");
        press(&mut f.s, f.w, KeyCode::Esc);
        // Search keeps its own list; Tab completes buffer words.
        k(&mut f.s, f.w, "/alph");
        press(&mut f.s, f.w, KeyCode::Tab);
        assert_eq!(
            f.win()
                .prompt
                .as_ref()
                .unwrap()
                .completion
                .as_ref()
                .unwrap()
                .items
                .len(),
            2
        );
        press(&mut f.s, f.w, KeyCode::Esc);
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "/");
        press(&mut f.s, f.w, KeyCode::Up);
        assert_eq!(prompt_line(&f), "");
    }

    #[test]
    fn bd_completes_buffer_names() {
        let mut f = fx(80, 24);
        let root = f.root();
        for n in ["one.rs", "two.rs"] {
            std::fs::write(root.join(n), "x\n").unwrap();
            f.do_(crate::core::action::Action::OpenFile {
                path: root.join(n),
                force: false,
            });
        }
        k(&mut f.s, f.w, ":bd tw");
        press(&mut f.s, f.w, KeyCode::Tab);
        assert_eq!(prompt_line(&f), "bd two.rs");
    }

    #[test]
    fn count_and_motion() {
        let mut f = with_text("a b c d");
        k(&mut f.s, f.w, "3w");
        assert_eq!(f.sel().primary(), Range::new(4, 6));
    }
    #[test]
    fn goto_prefix() {
        let mut f = with_text("a\nb\nc");
        k(&mut f.s, f.w, "ge");
        assert_eq!(cursor_line(&f), 2);
        k(&mut f.s, f.w, "gg");
        assert_eq!(cursor_line(&f), 0);
    }
    #[test]
    fn find_char_awaits() {
        let mut f = with_text("a,b");
        k(&mut f.s, f.w, "f,");
        assert_eq!(f.sel().primary(), Range::new(0, 2));
    }
    #[test]
    fn changelist_walks_back_and_forth_with_counts() {
        // One change per line 0, 2 and 4, then g; / g, move between them.
        let mut f = with_text("a\nb\nc\nd\ne\n");
        k(&mut f.s, f.w, "ix");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "jjiy");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "jjiz");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "gg");
        assert_eq!(cursor_line(&f), 0);
        k(&mut f.s, f.w, "g;");
        assert_eq!(cursor_line(&f), 4);
        k(&mut f.s, f.w, "g;");
        assert_eq!(cursor_line(&f), 2);
        k(&mut f.s, f.w, "g,");
        assert_eq!(cursor_line(&f), 4);
        k(&mut f.s, f.w, "2g;");
        assert_eq!(cursor_line(&f), 0);
        k(&mut f.s, f.w, "g;");
        assert!(f.win().message.as_ref().is_some_and(|m| m.error));
        assert_eq!(cursor_line(&f), 0);
        // An edit above shifts the recorded positions down a line.
        k(&mut f.s, f.w, "O");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "jjjg;");
        assert_eq!(cursor_line(&f), 0, "the newest change is the O line");
        k(&mut f.s, f.w, "g;");
        assert_eq!(cursor_line(&f), 5, "z moved from line 4 to 5");
    }
    #[test]
    fn numbered_registers_keep_the_last_yank_and_deletes() {
        let mut f = with_text("abcd");
        k(&mut f.s, f.w, "y");
        k(&mut f.s, f.w, "\"ay");
        assert_eq!(
            f.s.registers().get('0').unwrap(),
            ["a"],
            "named yanks skip 0"
        );
        k(&mut f.s, f.w, "d");
        k(&mut f.s, f.w, "\"bd");
        k(&mut f.s, f.w, "\"_d");
        assert_eq!(f.text(), "d");
        let r = f.s.registers();
        assert_eq!(r.get('1').unwrap(), ["b"], "named deletes still shift in");
        assert_eq!(r.get('2').unwrap(), ["a"]);
        assert!(r.get('3').is_none(), "the black hole doesn't shift");
        assert_eq!(r.get('0').unwrap(), ["a"]);
        k(&mut f.s, f.w, "\"2P\"0p");
        assert_eq!(f.text(), "aad");
    }
    #[test]
    fn expression_register_pastes_the_lua_value() {
        let mut f = with_text("a\nb\n");
        k(&mut f.s, f.w, "\"=");
        assert_eq!(f.win().prompt.as_ref().unwrap().prefix_text(), "=");
        k(&mut f.s, f.w, "1 + 2");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "p");
        assert_eq!(f.text(), "a3\nb\n");
        assert_eq!(f.s.registers().get('=').unwrap(), ["3"]);
        // An empty line reuses the last value.
        k(&mut f.s, f.w, "\"=");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "P");
        assert_eq!(f.text(), "a33\nb\n");
        // A table gives one value per selection.
        k(&mut f.s, f.w, "%");
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-s").unwrap()[0]);
        k(&mut f.s, f.w, "\"={'x', 'y'}");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "R");
        assert_eq!(f.text(), "x\ny\n");
        // A bad expression reports and drops the register; Esc does too.
        k(&mut f.s, f.w, "\"=nope(");
        press(&mut f.s, f.w, KeyCode::Enter);
        let m = f.win().message.clone().unwrap();
        assert!(m.error && m.text.starts_with("lua:"), "{}", m.text);
        assert_eq!(f.win().keys.register, None);
        k(&mut f.s, f.w, "\"=");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert!(f.win().prompt.is_none());
        assert_eq!(f.win().keys.register, None);
    }
    #[test]
    fn register_prefix_then_yank() {
        let mut f = with_text("ab");
        k(&mut f.s, f.w, "\"ay");
        assert_eq!(f.s.registers().get('a').unwrap(), ["a"]);
    }
    #[test]
    fn insert_typing_and_escape() {
        let mut f = with_text("");
        k(&mut f.s, f.w, "ihi");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.text(), "hi");
        assert_eq!(f.mode(), Mode::Normal);
    }
    #[test]
    fn insert_enter_keeps_indent_and_arrows_home_end_move() {
        let mut f = with_text("    ab\n");
        k(&mut f.s, f.w, "A");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "x");
        assert_eq!(f.text(), "    ab\n    x\n");
        press(&mut f.s, f.w, KeyCode::Home);
        k(&mut f.s, f.w, "<");
        assert_eq!(f.text(), "    ab\n<    x\n");
        press(&mut f.s, f.w, KeyCode::Up);
        k(&mut f.s, f.w, "^");
        let text = f.text();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].contains('^') && lines[0].len() == 7, "{text:?}");
        assert_eq!(lines[1], "<    x");
    }
    #[test]
    fn insert_backspace_and_delete_at_every_cursor() {
        let mut f = with_text("abc\nabc\n");
        k(&mut f.s, f.w, "lC");
        k(&mut f.s, f.w, "i");
        press(&mut f.s, f.w, KeyCode::Backspace);
        assert_eq!(f.text(), "bc\nbc\n");
        press(&mut f.s, f.w, KeyCode::Delete);
        assert_eq!(f.text(), "c\nc\n");
        assert_eq!(f.sel().ranges().len(), 2);
    }
    fn texts(f: &Fx) -> Vec<String> {
        let t = f.text();
        let chars: Vec<char> = t.chars().collect();
        f.sel()
            .ranges()
            .iter()
            .map(|r| chars[r.from()..r.to()].iter().collect())
            .collect()
    }
    #[test]
    fn regex_select_split_keep_remove() {
        let mut f = with_text("foo bar baz\n");
        k(&mut f.s, f.w, "%s");
        assert_eq!(f.win().prompt.as_ref().unwrap().prefix_text(), "select: ");
        k(&mut f.s, f.w, "ba.");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(texts(&f), ["bar", "baz"]);
        k(&mut f.s, f.w, "Kz");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(texts(&f), ["baz"]);
        k(&mut f.s, f.w, "%S ");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(texts(&f), ["foo", "bar", "baz\n"]);
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-K").unwrap()[0]);
        k(&mut f.s, f.w, "o");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(texts(&f), ["bar", "baz\n"]);
        // No match: an error, and the selection stays.
        k(&mut f.s, f.w, "sq");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.message().unwrap().text, "no matches");
        assert_eq!(texts(&f), ["bar", "baz\n"]);
    }
    #[test]
    fn empty_regex_reuses_the_search() {
        let mut f = with_text("ab cb ab\n");
        k(&mut f.s, f.w, "/b");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "%s");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(texts(&f), ["b", "b", "b"]);
    }
    #[test]
    fn join_case_trim_and_replace() {
        let mut f = with_text("one\n  two\n  three\n");
        k(&mut f.s, f.w, "xxxJ");
        assert_eq!(f.text(), "one two three\n");
        k(&mut f.s, f.w, "u");
        assert_eq!(f.text(), "one\n  two\n  three\n");
        k(&mut f.s, f.w, "%~");
        assert_eq!(f.text(), "ONE\n  TWO\n  THREE\n");
        k(&mut f.s, f.w, "%gu");
        assert_eq!(f.text(), "one\n  two\n  three\n");
        k(&mut f.s, f.w, "%");
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-s").unwrap()[0]);
        k(&mut f.s, f.w, "_");
        assert_eq!(texts(&f), ["one", "two", "three"]);
        // Yank "one" to register a, then replace every line with it.
        k(&mut f.s, f.w, ",\"ay%");
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-s").unwrap()[0]);
        k(&mut f.s, f.w, "_\"aR");
        assert_eq!(f.text(), "one\n  one\n  one\n");
    }
    #[test]
    fn view_and_window_motions() {
        let mut f = fx(80, 12);
        f.open_lines(100);
        // Line 50, then centre it in the 12-row pane.
        k(&mut f.s, f.w, "50ggzz");
        assert_eq!(cursor_line(&f), 49);
        assert_eq!(f.scroll(), 49 - 6);
        k(&mut f.s, f.w, "zt");
        assert_eq!(f.scroll(), 49 - 5); // scrolloff 5 keeps lines above
        k(&mut f.s, f.w, "gb");
        assert_eq!(cursor_line(&f), f.scroll() + 12 - 1 - 5);
        let before = f.scroll();
        press(&mut f.s, f.w, KeyCode::PageDown);
        assert_eq!(f.scroll(), before + 12);
        k(&mut f.s, f.w, "zk");
        assert_eq!(f.scroll(), before + 11);
    }
    #[test]
    fn half_page_keeps_the_cursor_out_of_the_scrolloff_band() {
        let mut f = fx(80, 12);
        f.open_lines(100);
        let so = 5;
        press_key(&mut f.s, f.w, Key::ctrl('d'));
        assert_eq!(cursor_line(&f), f.scroll() + so);
        press_key(&mut f.s, f.w, Key::ctrl('u'));
        assert_eq!((f.scroll(), cursor_line(&f)), (0, so));
        k(&mut f.s, f.w, "ge");
        press_key(&mut f.s, f.w, Key::ctrl('u'));
        let h = f.s.focused_height_for_test(f.w);
        assert_eq!(cursor_line(&f), f.scroll() + h - 1 - so);
    }
    #[test]
    fn a_appends_after_every_selection() {
        let mut f = with_text("ab cd\nef\n");
        k(&mut f.s, f.w, "%s\\w+");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "aX");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.text(), "abX cdX\nefX\n");
        for (keys, want) in [
            ("CaY", "aYb\ncYd\nef\n"),
            ("CCaY", "aYb\ncYd\neYf\n"),
            ("vjaY", "ab\ncYd\nef\n"),
            ("jvkaY", "ab\ncYd\nef\n"),
            ("xjxaY", "ab\ncd\nYef\n"),
            ("CvlaY", "abY\ncdY\nef\n"),
        ] {
            let mut f = with_text("ab\ncd\nef\n");
            k(&mut f.s, f.w, keys);
            press(&mut f.s, f.w, KeyCode::Esc);
            assert_eq!(f.text(), want, "{keys}");
        }
    }
    #[test]
    fn a_after_undo_still_appends() {
        let mut f = with_text("abc\n");
        k(&mut f.s, f.w, "afoo");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "u");
        assert_eq!(f.sel().primary(), Range::new(0, 1));
        k(&mut f.s, f.w, "aX");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.text(), "aXbc\n");
        // Redo leaves a one-char cursor too, so `a` goes after it.
        k(&mut f.s, f.w, "uuU");
        assert_eq!(f.sel().primary().len(), 1);
        let at = f.sel().primary().to();
        k(&mut f.s, f.w, "aY");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(&f.text()[at..at + 1], "Y");
        // Several cursors.
        let mut f = with_text("ab\ncd\n");
        k(&mut f.s, f.w, "Cafoo");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "uaX");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.text(), "aXb\ncXd\n");
    }
    #[test]
    fn x_grows_the_line_in_steps() {
        for (keys, want) in [
            ("Xd", "a\n  \nb\n"),
            ("XXd", "a\n\nb\n"),
            ("XXXd", "a\nb\n"),
            ("XXXXd", "a\nb\n"),
        ] {
            let mut f = with_text("a\n  foo bar \nb\n");
            k(&mut f.s, f.w, "jl");
            k(&mut f.s, f.w, keys);
            assert_eq!(f.text(), want, "{keys}");
        }
    }
    #[test]
    fn increment_line_bounds_and_insert_deletes_by_key() {
        let mut f = with_text("n = 41\nfoo bar\n");
        k(&mut f.s, f.w, "2");
        press_key(&mut f.s, f.w, Key::ctrl('a'));
        assert_eq!(f.text(), "n = 43\nfoo bar\n");
        press_key(&mut f.s, f.w, Key::ctrl('x'));
        assert_eq!(f.text(), "n = 42\nfoo bar\n");
        k(&mut f.s, f.w, "jX");
        assert_eq!(texts(&f), ["foo bar"]);
        k(&mut f.s, f.w, "A");
        press_key(&mut f.s, f.w, Key::ctrl('w'));
        assert_eq!(f.text(), "n = 42\nfoo \n");
        press_key(&mut f.s, f.w, Key::ctrl('u'));
        assert_eq!(f.text(), "n = 42\n\n");
    }
    #[test]
    fn autopairs_by_key_and_option_off() {
        let mut f = with_text("\n");
        k(&mut f.s, f.w, "if{");
        press(&mut f.s, f.w, KeyCode::Enter);
        k(&mut f.s, f.w, "x [");
        press(&mut f.s, f.w, KeyCode::Backspace);
        k(&mut f.s, f.w, "(");
        assert_eq!(f.text(), "f{\n    x ()\n}\n");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "u");
        assert_eq!(f.text(), "\n");

        f.do_(crate::core::action::Action::SetOption {
            name: "autopairs".into(),
            value: "false".into(),
        });
        k(&mut f.s, f.w, "i(\"");
        assert_eq!(f.text(), "(\"\n");
    }
    #[test]
    fn macros_record_and_replay() {
        let mut f = with_text("x\n");
        k(&mut f.s, f.w, "Q");
        assert_eq!(f.message().unwrap().text, "recording @@");
        k(&mut f.s, f.w, "Ia- +\"");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "Q");
        assert_eq!(f.message().unwrap().text, "recorded @@");
        assert_eq!(f.text(), "a- +\"x\n");
        assert_eq!(f.s.registers().get('@').unwrap(), ["I a - space + \" esc"]);
        k(&mut f.s, f.w, "2q");
        assert_eq!(f.text(), "a- +\"a- +\"a- +\"x\n");
        // Into a named register, and the default stays.
        k(&mut f.s, f.w, "\"bQxdQ");
        k(&mut f.s, f.w, "u\"bq");
        assert_eq!(f.text(), "");
        assert_eq!(f.s.registers().get('@').unwrap(), ["I a - space + \" esc"]);
    }
    #[test]
    fn replaying_an_empty_macro_is_an_error() {
        let mut f = with_text("x");
        k(&mut f.s, f.w, "q");
        assert_eq!(f.message().unwrap().text, "register @@ is empty");
    }
    #[test]
    fn buffers_cycle_and_selections_rotate() {
        let mut f = fx(80, 24);
        let dir = f._tmp.path().to_path_buf();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(dir.join(name), name).unwrap();
            f.s.apply(
                f.w,
                crate::core::action::Action::OpenFile {
                    path: dir.join(name),
                    force: false,
                },
            )
            .unwrap();
        }
        assert_eq!(f.text(), "b.txt");
        k(&mut f.s, f.w, "gn");
        assert_eq!(f.text(), "a.txt");
        k(&mut f.s, f.w, "gp");
        assert_eq!(f.text(), "b.txt");
        press_key(&mut f.s, f.w, Key::ctrl('b'));
        assert_eq!(f.text(), "a.txt");
        // Three cursors; ")" moves the primary on, "(" back.
        k(&mut f.s, f.w, "%s\\w");
        press(&mut f.s, f.w, KeyCode::Enter);
        let first = f.sel().primary_index();
        k(&mut f.s, f.w, ")");
        assert_eq!(f.sel().primary_index(), first + 1);
        k(&mut f.s, f.w, "((");
        assert_eq!(f.sel().primary_index(), (first + 3) % 4);
    }
    #[test]
    fn delete_and_change_without_yank() {
        let mut f = with_text("ab\n");
        k(&mut f.s, f.w, "yl");
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-d").unwrap()[0]);
        assert_eq!(f.text(), "a\n");
        assert_eq!(f.s.registers().get('"').unwrap(), ["a"]);
        f.s.handle_key(f.w, crate::core::keyparse::parse_keys("alt-c").unwrap()[0]);
        assert_eq!(f.mode(), Mode::Insert);
        assert_eq!(f.s.registers().get('"').unwrap(), ["a"]);
    }
    #[test]
    fn dot_repeats_the_last_insert() {
        let mut f = with_text("a\n");
        k(&mut f.s, f.w, "Ax");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, "2.");
        assert_eq!(f.text(), "axxx\n");
        k(&mut f.s, f.w, "oy");
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, ".");
        assert_eq!(f.text(), "axxx\ny\ny\n");
        let mut g = with_text("");
        k(&mut g.s, g.w, ".");
        assert_eq!(g.message().unwrap().text, "nothing to repeat");
    }
    #[test]
    fn dot_repeats_the_last_change_on_the_current_selection() {
        // `d`; motions and selections between don't replace it, nor does a
        // `:` command that edits.
        let mut f = with_text("abcdef\nxyz\n");
        k(&mut f.s, f.w, "d");
        assert_eq!(f.text(), "bcdef\nxyz\n");
        k(&mut f.s, f.w, "l.");
        assert_eq!(f.text(), "bdef\nxyz\n");
        k(&mut f.s, f.w, ":s/b/B/");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.text(), "Bdef\nxyz\n");
        k(&mut f.s, f.w, "jx.");
        assert_eq!(f.text(), "Bdef\n");

        // `r<char>`.
        let mut f = with_text("abc\n");
        k(&mut f.s, f.w, "rxl.");
        assert_eq!(f.text(), "xxc\n");

        // `>`, applied again.
        let mut f = with_text("x\n");
        k(&mut f.s, f.w, ">");
        let indent = f.text().strip_suffix("x\n").unwrap().to_string();
        assert!(!indent.is_empty());
        k(&mut f.s, f.w, ".");
        assert_eq!(f.text(), format!("{indent}{indent}x\n"));
    }

    #[test]
    fn dot_repeats_a_change_with_its_insert_as_one_undo_step() {
        let mut f = with_text("a\nb\n");
        k(&mut f.s, f.w, "cfoo");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.text(), "foo\nb\n");
        k(&mut f.s, f.w, "j.");
        assert_eq!(f.text(), "foo\nfoo\n");
        k(&mut f.s, f.w, "u");
        assert_eq!(f.text(), "foo\nb\n");
        k(&mut f.s, f.w, "u");
        assert_eq!(f.text(), "a\nb\n");
    }

    #[test]
    fn a_count_on_dot_replaces_the_changes_own() {
        let mut f = with_text("a\n");
        k(&mut f.s, f.w, "y2p");
        assert_eq!(f.text(), "aaa\n");
        k(&mut f.s, f.w, "3.");
        assert_eq!(f.text(), "aaaaaa\n");
        // Later repeats keep the new count.
        k(&mut f.s, f.w, ".");
        assert_eq!(f.text(), "aaaaaaaaa\n");
    }

    #[test]
    fn dot_in_a_macro_repeats_the_macros_own_change() {
        let mut f = with_text("abcdef\n");
        k(&mut f.s, f.w, "Qd.Q");
        assert_eq!(f.text(), "cdef\n");
        k(&mut f.s, f.w, "rx");
        assert_eq!(f.text(), "xdef\n");
        // The macro's `d` is the change its `.` repeats, and the last one
        // after it; replaying the macro is not itself a change.
        k(&mut f.s, f.w, "q");
        assert_eq!(f.text(), "ef\n");
        k(&mut f.s, f.w, ".");
        assert_eq!(f.text(), "f\n");
    }

    #[test]
    fn repeat_find_previous_buffer_and_forward() {
        let mut f = with_text("a,b,c,d,e\n");
        k(&mut f.s, f.w, "f,");
        assert_eq!(f.sel().primary().cursor(), 1);
        let alt = |s: &str| crate::core::keyparse::parse_keys(s).unwrap()[0];
        f.s.handle_key(f.w, alt("alt-."));
        assert_eq!(f.sel().primary().cursor(), 3);
        k(&mut f.s, f.w, "2");
        f.s.handle_key(f.w, alt("alt-."));
        assert_eq!(f.sel().primary().cursor(), 7);
        // Backward selections face forward again.
        f.s.handle_key(f.w, alt("alt-;"));
        assert!(f.sel().primary().head < f.sel().primary().anchor);
        f.s.handle_key(f.w, alt("alt-:"));
        assert!(f.sel().primary().head > f.sel().primary().anchor);
        // ga: back to the buffer shown before.
        let other = f._tmp.path().join("o.txt");
        std::fs::write(&other, "o").unwrap();
        let first = f.buffer_of(f.focus());
        f.s.apply(
            f.w,
            crate::core::action::Action::OpenFile {
                path: other,
                force: false,
            },
        )
        .unwrap();
        k(&mut f.s, f.w, "ga");
        assert_eq!(f.buffer_of(f.focus()), first);
        k(&mut f.s, f.w, "ga");
        assert_eq!(f.text(), "o");
    }
    #[test]
    fn command_prompt_executes() {
        let mut f = with_text("x");
        k(&mut f.s, f.w, ":vs");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(panes(&f), 2);
        assert!(f.win().prompt.is_none());
    }
    #[test]
    fn command_error_becomes_message() {
        let mut f = with_text("x");
        k(&mut f.s, f.w, ":frob");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(
            f.message(),
            Some(Message {
                text: "unknown command: frob".into(),
                error: true
            })
        );
    }
    #[test]
    fn search_prompt_and_n() {
        let mut f = with_text("x ab ab");
        k(&mut f.s, f.w, "/ab");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.sel().primary(), Range::new(2, 4));
        k(&mut f.s, f.w, "n");
        assert_eq!(f.sel().primary(), Range::new(5, 7));
    }
    fn bind_local(f: &mut Fx, scope: crate::core::bindings::Scope, keys: &str, name: &str) {
        let b = f.buffer_of(f.focus());
        let keys = crate::core::keyparse::parse_keys(keys).unwrap();
        let binding = crate::core::bindings::binding_by_name(name).unwrap();
        f.s.buffer_mut(b)
            .unwrap()
            .keymaps
            .bind(scope, &keys, Some(binding));
    }

    /// Shows a fresh read-only scratch buffer holding `text`.
    fn show_scratch(f: &mut Fx, text: &str, readonly: bool) -> crate::core::ids::BufferId {
        let b = f.s.create_scratch(Some("list".into()), readonly);
        f.s.buffer_mut(b).unwrap().set_text_untracked(text);
        f.s.show_buffer(f.w, b);
        b
    }

    fn item_list(f: &mut Fx, texts: &[&str]) -> crate::core::ids::BufferId {
        use crate::core::bindings::Scope;
        use crate::core::items::Item;
        let b = show_scratch(f, "", true);
        f.s.set_items(b, texts.iter().map(|t| Item::plain(t)).collect());
        bind_local(f, Scope::Normal, "f", "filter_items");
        b
    }

    #[test]
    fn filter_prompt_filters_live_and_enter_runs_buffer_binding() {
        use crate::core::bindings::Scope;
        let mut f = with_text("x");
        let b = item_list(&mut f, &["foo", "bar", "baz"]);
        bind_local(&mut f, Scope::Normal, "enter", "select_line");
        k(&mut f.s, f.w, "fba");
        assert_eq!(f.text(), "bar\nbaz");
        press_key(&mut f.s, f.w, Key::ctrl('n'));
        assert_eq!(cursor_line(&f), 1);
        press(&mut f.s, f.w, KeyCode::Up);
        assert_eq!(cursor_line(&f), 0);
        press(&mut f.s, f.w, KeyCode::Esc);
        assert!(f.win().prompt.is_none());
        assert_eq!(f.s.buffer(b).unwrap().items.as_ref().unwrap().query(), "ba");
        // `f` reopens with the query; enter confirms through `enter`.
        k(&mut f.s, f.w, "fz");
        assert_eq!(f.text(), "baz");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.win().prompt.is_none());
        assert_eq!(f.sel().primary(), Range::new(0, 3));
    }

    #[test]
    fn filter_items_needs_an_item_buffer() {
        let mut f = with_text("x");
        f.s.apply(f.w, crate::core::action::Action::FilterItems)
            .unwrap_err();
        let e =
            f.s.apply(f.w, crate::core::action::Action::FilterItems)
                .unwrap_err();
        assert_eq!(e.to_string(), "not an item buffer");
    }

    #[test]
    fn appended_items_keep_the_cursor_row() {
        use crate::core::items::Item;
        let mut f = with_text("x");
        let b = item_list(&mut f, &["a", "b", "c"]);
        k(&mut f.s, f.w, "jj");
        f.s.push_items(b, vec![Item::plain("d")]);
        assert_eq!(cursor_line(&f), 2);
        assert_eq!(f.text(), "a\nb\nc\nd");
        assert_eq!(
            f.s.item_under_cursor(f.focus()).unwrap().text,
            "c".to_string()
        );
        k(&mut f.s, f.w, "xJ");
        assert_eq!(f.s.item_rows(f.focus()), vec![2]);
        k(&mut f.s, f.w, "C");
        assert_eq!(f.s.item_rows(f.focus()), vec![2, 3]);
    }

    #[test]
    fn buffer_keymap_wins_in_its_buffer_only() {
        use crate::core::bindings::Scope;
        let mut f = with_text("ab\ncd");
        bind_local(&mut f, Scope::Normal, "q", "select_all");
        bind_local(&mut f, Scope::Normal, "g x", "move_file_end");
        k(&mut f.s, f.w, "q");
        assert_eq!(f.sel().primary(), Range::new(0, 5));
        k(&mut f.s, f.w, "gx");
        assert_eq!(cursor_line(&f), 1);
        k(&mut f.s, f.w, "gg");
        assert_eq!(cursor_line(&f), 0);
        // Another buffer: `q` replays a macro again (nothing recorded).
        show_scratch(&mut f, "zz", false);
        k(&mut f.s, f.w, "q");
        assert_eq!(f.sel().primary(), Range::new(0, 1));
    }

    #[test]
    fn ctrl_question_in_insert_shows_all_keymaps() {
        let mut f = with_text("ab");
        k(&mut f.s, f.w, "i");
        press_key(&mut f.s, f.w, Key::ctrl('?'));
        assert!(f.s.which_key_popup(f.w).is_some());
        assert_eq!(f.mode(), Mode::Insert);
        // The next key closes the popup and still runs.
        k(&mut f.s, f.w, "x");
        assert!(f.s.which_key_popup(f.w).is_none());
        assert_eq!(f.text(), "xab");
    }

    #[test]
    fn which_key_waits_for_the_delay() {
        let mut f = with_text("ab");
        f.s.which_key_delay = std::time::Duration::from_millis(500);
        k(&mut f.s, f.w, "g");
        assert!(f.s.which_key_popup(f.w).is_none(), "not yet");
        let due = f.s.next_wake().expect("wakes to show it");
        assert!(due > std::time::Instant::now());
        f.s.window_mut(f.w).unwrap().last_key_at =
            Some(std::time::Instant::now() - std::time::Duration::from_millis(501));
        assert!(f.s.which_key_popup(f.w).is_some());
        // Asked for explicitly, it shows at once.
        k(&mut f.s, f.w, "esc");
        press_key(&mut f.s, f.w, Key::ctrl('?'));
        assert!(f.s.which_key_popup(f.w).is_some());
    }

    #[test]
    fn ctrl_question_in_command_prompt_shows_prompt_keys() {
        let mut f = with_text("ab");
        k(&mut f.s, f.w, ":se");
        press_key(&mut f.s, f.w, Key::ctrl('?'));
        let p = f.s.which_key_popup(f.w).unwrap();
        assert!(p.rows.iter().any(|(r, t)| *t && r.contains("Prompt")));
        assert_eq!(f.win().prompt.as_ref().unwrap().line, "se");
        k(&mut f.s, f.w, "t");
        assert!(f.s.which_key_popup(f.w).is_none());
        assert_eq!(f.win().prompt.as_ref().unwrap().line, "set");
    }

    #[test]
    fn buffer_keymap_in_insert_mode() {
        use crate::core::bindings::Scope;
        let mut f = with_text("ab");
        bind_local(&mut f, Scope::Insert, "ctrl-n", "insert_newline");
        k(&mut f.s, f.w, "i");
        press_key(&mut f.s, f.w, Key::ctrl('n'));
        assert_eq!(f.text(), "\nab");
    }

    #[test]
    fn read_only_buffer_refuses_edits() {
        let mut f = with_text("x");
        show_scratch(&mut f, "one\ntwo", true);
        for keys in ["d", "ihi", "xp"] {
            k(&mut f.s, f.w, keys);
            press(&mut f.s, f.w, KeyCode::Esc);
        }
        assert_eq!(f.text(), "one\ntwo");
        k(&mut f.s, f.w, "d");
        assert_eq!(
            f.message(),
            Some(Message {
                text: "buffer is read-only".into(),
                error: true
            })
        );
    }

    #[test]
    fn nofile_buffer_never_blocks_quit_and_has_a_name() {
        let mut f = with_text("x");
        f.s.apply(
            f.w,
            crate::core::action::Action::SplitPane(crate::core::layout::Axis::Row),
        )
        .unwrap();
        let b = show_scratch(&mut f, "", false);
        k(&mut f.s, f.w, "ihello");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.s.buffer(b).unwrap().display_name(), "list");
        assert!(!f.s.buffer(b).unwrap().modified());
        k(&mut f.s, f.w, ":q");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(panes(&f), 1);
        assert!(f.s.buffer(b).is_none());
    }

    #[test]
    fn lua_state_replaced_closes_panels_and_clears_keymaps() {
        use crate::core::bindings::Scope;
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};
        let mut f = with_text("ab");
        let origin = f.focus();
        bind_local(&mut f, Scope::Normal, "q", "select_all");
        let list = f.s.create_scratch(None, true);
        let p = f.s.new_pane(list);
        let spec = PanelSpec {
            place: Place::Dock {
                edge: crate::core::layout::Edge::Left,
                size: Dim::Cells(10),
            },
            border: false,
            title: None,
            input: None,
            tree: Tree::Pane(p),
        };
        f.s.open_panel(f.w, spec, p);
        assert_eq!(f.focus(), p);
        f.s.lua_state_replaced();
        assert_eq!(f.focus(), origin);
        assert!(f.win().layout.panels().is_empty());
        // The list buffer went with its only pane.
        assert!(f.s.buffer(list).is_none());
        k(&mut f.s, f.w, "q");
        assert_eq!(f.sel().primary(), Range::new(0, 1));
    }

    #[test]
    fn incsearch_moves_while_typing_and_esc_restores() {
        let mut f = with_text("abc abd abc");
        k(&mut f.s, f.w, "/b");
        assert_eq!(f.sel().primary(), Range::new(1, 2));
        k(&mut f.s, f.w, "d");
        assert_eq!(f.sel().primary(), Range::new(5, 7));
        k(&mut f.s, f.w, "zz");
        assert_eq!(f.sel().primary(), Range::new(0, 1));
        press(&mut f.s, f.w, KeyCode::Backspace);
        press(&mut f.s, f.w, KeyCode::Backspace);
        assert_eq!(f.sel().primary(), Range::new(5, 7));
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.sel().primary(), Range::new(0, 1));
        assert!(f.win().search_origin.is_none());
        assert!(!f.win().hlsearch);
    }
    #[test]
    fn incsearch_restores_scroll_on_esc() {
        let body: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let mut f = with_text(&body);
        k(&mut f.s, f.w, "/line 90");
        let focus = f.win().focus;
        assert!(f.s.pane(focus).unwrap().scroll > 0);
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.s.pane(focus).unwrap().scroll, 0);
    }
    #[test]
    fn incsearch_invalid_regex_keeps_start_quietly() {
        let mut f = with_text("a(b");
        k(&mut f.s, f.w, "/(");
        assert_eq!(f.sel().primary(), Range::new(0, 1));
        assert!(f.message().is_none());
        k(&mut f.s, f.w, "b)");
        press(&mut f.s, f.w, KeyCode::Backspace);
        press(&mut f.s, f.w, KeyCode::Backspace);
        press(&mut f.s, f.w, KeyCode::Backspace);
        k(&mut f.s, f.w, "\\(b");
        assert_eq!(f.sel().primary(), Range::new(1, 3));
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.sel().primary(), Range::new(1, 3));
        assert!(f.win().hlsearch);
    }
    #[test]
    fn esc_and_noh_clear_search_highlight() {
        let mut f = with_text("x ab ab");
        k(&mut f.s, f.w, "/ab");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.win().hlsearch);
        press(&mut f.s, f.w, KeyCode::Esc);
        assert!(!f.win().hlsearch);
        k(&mut f.s, f.w, "n");
        assert!(f.win().hlsearch);
        k(&mut f.s, f.w, ":noh");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(!f.win().hlsearch);
    }
    #[test]
    fn unknown_key_resets_state() {
        let mut f = with_text("ab\ncd");
        k(&mut f.s, f.w, "g");
        k(&mut f.s, f.w, "z");
        k(&mut f.s, f.w, "w");
        assert_eq!(f.sel().primary(), Range::new(0, 2));
    }
    #[test]
    fn message_cleared_by_next_key() {
        let mut f = with_text("x");
        k(&mut f.s, f.w, ":frob");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.message().is_some());
        k(&mut f.s, f.w, "l");
        assert!(f.message().is_none());
    }
    #[test]
    fn ctrl_w_still_splits() {
        let mut f = with_text("x");
        press_key(&mut f.s, f.w, Key::ctrl('w'));
        k(&mut f.s, f.w, "v");
        assert_eq!(panes(&f), 2);
    }
    #[test]
    fn open_resolves_relative_to_space_root() {
        let mut f = with_text("x");
        let root = f._tmp.path().join("proj");
        std::fs::write(root.join("rel.txt"), "hello").unwrap();
        k(&mut f.s, f.w, ":e rel.txt");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.text(), "hello");
    }

    #[test]
    fn command_completion_fuzzy_set_and_bool() {
        let mut f = with_text("x");
        assert!(f.win().options.relativenumber);
        k(&mut f.s, f.w, ":set reln");
        press(&mut f.s, f.w, KeyCode::Tab);
        assert_eq!(f.win().prompt.as_ref().unwrap().line, "set relativenumber");
        k(&mut f.s, f.w, " f");
        press(&mut f.s, f.w, KeyCode::Tab);
        assert_eq!(
            f.win().prompt.as_ref().unwrap().line,
            "set relativenumber false"
        );
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.win().prompt.is_none());
        assert!(!f.win().options.relativenumber);
    }

    #[test]
    fn command_completion_live_filters_navigates_and_accepts() {
        let mut f = with_text("x");
        assert!(!f.win().options.cursorblink);
        k(&mut f.s, f.w, ":set ");
        press(&mut f.s, f.w, KeyCode::Tab);
        // Opening completion leaves the prompt line unchanged.
        assert_eq!(f.win().prompt.as_ref().unwrap().line, "set ");
        assert_eq!(
            f.win()
                .prompt
                .as_ref()
                .unwrap()
                .completion
                .as_ref()
                .unwrap()
                .items
                .len(),
            crate::core::options::OPTION_INFOS.len()
        );
        // Typing live-filters the popup.
        k(&mut f.s, f.w, "cul");
        let c = f
            .win()
            .prompt
            .as_ref()
            .unwrap()
            .completion
            .as_ref()
            .unwrap();
        assert_eq!(c.items.len(), 3);
        assert_eq!(c.items[0].text, "cursorline");
        let second = c.items[1].text.clone();
        assert_eq!(second, "cursorblink");
        // Nothing is picked until ctrl-n; then Down / Up / ctrl-p navigate
        // and Enter accepts.
        press_key(&mut f.s, f.w, Key::ctrl('n'));
        press(&mut f.s, f.w, KeyCode::Down);
        assert_eq!(
            f.win()
                .prompt
                .as_ref()
                .unwrap()
                .completion
                .as_ref()
                .unwrap()
                .selected,
            Some(1)
        );
        press_key(&mut f.s, f.w, Key::ctrl('p'));
        assert_eq!(
            f.win()
                .prompt
                .as_ref()
                .unwrap()
                .completion
                .as_ref()
                .unwrap()
                .selected,
            Some(0)
        );
        press_key(&mut f.s, f.w, Key::ctrl('n'));
        press(&mut f.s, f.w, KeyCode::Enter);
        let p = f.win().prompt.as_ref().unwrap();
        assert_eq!(p.line, "set cursorblink");
        assert!(p.completion.is_none());
        // Second Enter executes the command.
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.win().prompt.is_none());
        assert!(f.win().options.cursorblink);
    }

    #[test]
    fn command_completion_narrowed_to_one_accepts_on_tab_and_recovers_on_backspace() {
        let mut f = with_text("x");
        k(&mut f.s, f.w, ":set ");
        press(&mut f.s, f.w, KeyCode::Tab);
        k(&mut f.s, f.w, "zzz");
        assert!(f.win().prompt.as_ref().unwrap().completion.is_none());
        press(&mut f.s, f.w, KeyCode::Backspace);
        press(&mut f.s, f.w, KeyCode::Backspace);
        press(&mut f.s, f.w, KeyCode::Backspace);
        k(&mut f.s, f.w, "relat");
        assert_eq!(
            f.win()
                .prompt
                .as_ref()
                .unwrap()
                .completion
                .as_ref()
                .unwrap()
                .items
                .len(),
            1
        );
        press(&mut f.s, f.w, KeyCode::Tab);
        let p = f.win().prompt.as_ref().unwrap();
        assert_eq!(p.line, "set relativenumber");
        assert!(p.completion.is_none());

        // ctrl-y accepts too; Esc / ctrl-e close completion without closing the prompt.
        press(&mut f.s, f.w, KeyCode::Esc);
        k(&mut f.s, f.w, ":set ");
        press(&mut f.s, f.w, KeyCode::Tab);
        k(&mut f.s, f.w, "tw");
        press_key(&mut f.s, f.w, Key::ctrl('y'));
        assert_eq!(f.win().prompt.as_ref().unwrap().line, "set tab_width");
        press(&mut f.s, f.w, KeyCode::Esc);

        k(&mut f.s, f.w, ":set ");
        press(&mut f.s, f.w, KeyCode::Tab);
        press(&mut f.s, f.w, KeyCode::Esc);
        let p = f.win().prompt.as_ref().unwrap();
        assert!(p.completion.is_none());
        assert_eq!(p.line, "set ");
        press(&mut f.s, f.w, KeyCode::Tab);
        press_key(&mut f.s, f.w, Key::ctrl('e'));
        let p = f.win().prompt.as_ref().unwrap();
        assert!(p.completion.is_none());
        assert_eq!(p.line, "set ");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert!(f.win().prompt.is_none());
    }

    #[test]
    fn substitute_whole_buffer_and_selection_lines() {
        let mut f = with_text("foo foo\nfoo\nbar foo\n");
        k(&mut f.s, f.w, ":%s/foo/x/g");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.text(), "x x\nx\nbar x\n");
        assert_eq!(f.message().unwrap().text, "4 substitutions on 3 lines");
        assert_eq!(f.s.registers().get('/').unwrap()[0], "foo");
        // One undo step.
        k(&mut f.s, f.w, "u");
        assert_eq!(f.text(), "foo foo\nfoo\nbar foo\n");
        // No `%`: the cursor's line only; first match; `&` and groups.
        k(&mut f.s, f.w, ":s/(f)(o+)/[&\\2\\1]");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert_eq!(f.text(), "[foooof] foo\nfoo\nbar foo\n");
        k(&mut f.s, f.w, ":s/zzz/y/");
        press(&mut f.s, f.w, KeyCode::Enter);
        assert!(f.message().unwrap().error);
    }

    #[test]
    fn freeze_moves_the_primary_alone() {
        let mut f = with_text("one two three four\n");
        let focus = f.focus();
        f.s.pane_mut(focus).unwrap().selection =
            crate::core::selection::Selection::new(vec![Range::new(0, 3), Range::new(4, 7)], 1);
        press(&mut f.s, f.w, KeyCode::Tab);
        assert_eq!(f.sel().ranges(), &[Range::new(4, 7)]);
        assert!(f.s.status_info(f.w, focus).unwrap().frozen);
        // Moves and edits touch only the live selection; frozen ones follow edits.
        k(&mut f.s, f.w, "w");
        assert_eq!(f.sel().ranges().len(), 1);
        k(&mut f.s, f.w, "d");
        assert_eq!(f.text(), "one twothree four\n");
        assert_eq!(f.sel().ranges().len(), 1);
        // tab adds the live selection to the frozen and stays frozen.
        press(&mut f.s, f.w, KeyCode::Tab);
        let frozen = f.focused_pane().frozen().unwrap().clone();
        assert_eq!(frozen.ranges().len(), 3);
        // esc drops the live selection and brings back every frozen one.
        k(&mut f.s, f.w, "b");
        press(&mut f.s, f.w, KeyCode::Esc);
        assert_eq!(f.sel(), frozen);
        assert!(f.focused_pane().frozen().is_none());
        assert!(!f.s.status_info(f.w, focus).unwrap().frozen);
    }

    #[test]
    fn goto_line_with_g() {
        let text: String = (1..=40).map(|i| format!("line {i}\n")).collect();
        let mut f = with_text(&text);
        k(&mut f.s, f.w, "10G");
        assert_eq!(cursor_line(&f), 9);
        k(&mut f.s, f.w, "34G");
        assert_eq!(cursor_line(&f), 33);
        k(&mut f.s, f.w, "1G");
        assert_eq!(cursor_line(&f), 0);
        k(&mut f.s, f.w, "999G");
        assert_eq!(cursor_line(&f), 39);
        k(&mut f.s, f.w, "1G");
        assert_eq!(cursor_line(&f), 0);
        // Bare G goes to the end of the file.
        k(&mut f.s, f.w, "G");
        assert_eq!(f.sel().primary().cursor(), text.len() - 1);
        // Extend mode extends to the target line.
        k(&mut f.s, f.w, "1G");
        k(&mut f.s, f.w, "v10G");
        assert_eq!(f.sel().primary().anchor, 0);
        assert_eq!(cursor_line(&f), 9);
    }
}
