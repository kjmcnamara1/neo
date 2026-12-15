use std::collections::HashMap;

use crate::core::action::Action;
use crate::core::key::Key;
use crate::core::motion::FindKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharAction {
    Find {
        kind: FindKind,
        forward: bool,
    },
    Replace,
    SelectRegister,
    /// `` ` ``: saves the selections as the mark named by the next key.
    SetMark,
    /// `'`: restores the mark named by the next key (`'` alternates).
    GotoMark,
    /// A Lua function (id in `neo.pending`) waiting for the next key.
    Lua(u32),
}

#[derive(Clone, Debug)]
pub enum Binding {
    Action(Action),
    Prefix(Keymap),
    Char(CharAction),
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    map: HashMap<Key, Binding>,
    /// Which-key descriptions (`desc`, or a prefix's group name) by key.
    labels: HashMap<Key, String>,
}

impl Keymap {
    /// Binds `keys` (a sequence), creating intermediate prefixes as needed.
    pub fn bind(&mut self, keys: &[Key], b: Binding) {
        let Some((first, rest)) = keys.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.map.insert(*first, b);
            return;
        }
        let entry = self
            .map
            .entry(*first)
            .or_insert_with(|| Binding::Prefix(Keymap::default()));
        if !matches!(entry, Binding::Prefix(_)) {
            *entry = Binding::Prefix(Keymap::default());
        }
        if let Binding::Prefix(inner) = entry {
            inner.bind(rest, b);
        }
    }

    /// Removes the leaf at `keys`. Unbound keys, or paths through a non-prefix, are a no-op.
    /// Prefixes emptied by the removal are pruned.
    pub fn unbind(&mut self, keys: &[Key]) {
        let Some((first, rest)) = keys.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.map.remove(first);
        } else if let Some(Binding::Prefix(inner)) = self.map.get_mut(first) {
            inner.unbind(rest);
            if inner.map.is_empty() {
                self.map.remove(first);
            }
        }
    }

    pub fn get(&self, key: &Key) -> Option<&Binding> {
        self.map.get(key)
    }

    /// Sets (or with `None`, clears) the label of `keys`; a no-op when a
    /// key before the last is not a prefix.
    pub fn set_label(&mut self, keys: &[Key], label: Option<String>) {
        let Some((first, rest)) = keys.split_first() else {
            return;
        };
        if rest.is_empty() {
            match label {
                Some(l) => self.labels.insert(*first, l),
                None => self.labels.remove(first),
            };
        } else if let Some(Binding::Prefix(inner)) = self.map.get_mut(first) {
            inner.set_label(rest, label);
        }
    }

    pub fn label(&self, key: &Key) -> Option<&str> {
        self.labels.get(key).map(String::as_str)
    }

    /// The label of sequence `keys`, followed through prefixes.
    pub fn label_at(&self, keys: &[Key]) -> Option<&str> {
        let (last, init) = keys.split_last()?;
        let mut m = self;
        for k in init {
            match m.get(k)? {
                Binding::Prefix(inner) => m = inner,
                _ => return None,
            }
        }
        m.label(last)
    }

    /// Follows `keys` through prefixes; `None` if unbound or empty.
    pub fn lookup(&self, keys: &[Key]) -> Option<&Binding> {
        let (first, rest) = keys.split_first()?;
        rest.iter().try_fold(self.get(first)?, |b, k| match b {
            Binding::Prefix(inner) => inner.get(k),
            _ => None,
        })
    }

    pub fn entries(&self) -> impl Iterator<Item = (&Key, &Binding)> {
        self.map.iter()
    }

    /// Every bound sequence (prefixes followed down), in key-name order.
    pub fn leaves(&self) -> Vec<(Vec<Key>, &Binding)> {
        let mut out = Vec::new();
        for (k, b) in &self.map {
            match b {
                Binding::Prefix(inner) => {
                    out.extend(inner.leaves().into_iter().map(|(mut ks, b)| {
                        ks.insert(0, *k);
                        (ks, b)
                    }))
                }
                _ => out.push((vec![*k], b)),
            }
        }
        let name = |ks: &[Key]| {
            ks.iter()
                .map(crate::core::keyparse::key_name)
                .collect::<Vec<_>>()
        };
        out.sort_by_cached_key(|(ks, _)| name(ks));
        out
    }
}

#[derive(Clone, Debug, Default)]
pub struct KeyState {
    pub pending: Vec<Key>,
    pub count: Option<usize>,
    pub register: Option<char>,
    pub awaiting: Option<CharAction>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::bindings::{Keymaps, Scope};
    use crate::core::key::KeyCode;
    use crate::core::keyparse::parse_keys;
    use crate::core::mode::Mode;
    use crate::core::motion::Motion;

    fn keys(s: &str) -> Vec<Key> {
        parse_keys(s).unwrap()
    }

    fn resolve<'a>(m: &'a Keymap, s: &str) -> Option<&'a Binding> {
        let ks = keys(s);
        let mut b = m.get(&ks[0]);
        for k in &ks[1..] {
            b = match b {
                Some(Binding::Prefix(inner)) => inner.get(k),
                _ => None,
            };
        }
        b
    }

    #[test]
    fn bind_creates_prefixes_and_tables_differ() {
        let mut m = Keymap::default();
        m.bind(
            &[Key::char('g'), Key::char('g')],
            Binding::Action(Action::Undo),
        );
        assert!(matches!(m.get(&Key::char('g')), Some(Binding::Prefix(_))));
        let ks = Keymaps::defaults();
        let normal = ks.mode(Mode::Normal);
        assert!(matches!(
            normal.get(&Key::char('h')),
            Some(Binding::Action(Action::Move(Motion::CharLeft)))
        ));
        assert!(normal.get(&Key::char('x')).is_some());
        let esc = Key {
            code: KeyCode::Esc,
            mods: Default::default(),
        };
        assert!(matches!(
            normal.get(&esc),
            Some(Binding::Action(Action::NormalEscape))
        ));
        assert!(matches!(
            ks.mode(Mode::Extend).get(&esc),
            Some(Binding::Action(Action::ToggleExtend))
        ));
    }

    #[test]
    fn binding_prefix_key_replaces_default_prefix() {
        let mut ks = Keymaps::defaults();
        ks.bind(
            Scope::Normal,
            &keys("g"),
            Some(Binding::Action(Action::Undo)),
        );
        assert!(resolve(ks.mode(Mode::Normal), "g g").is_none());
        assert!(matches!(
            resolve(ks.mode(Mode::Normal), "g"),
            Some(Binding::Action(Action::Undo))
        ));
    }

    #[test]
    fn binding_longer_sequence_turns_leaf_into_prefix() {
        let mut m = Keymap::default();
        m.bind(&keys("g g"), Binding::Action(Action::Undo));
        m.bind(&keys("g g x"), Binding::Action(Action::Redo));
        assert!(matches!(resolve(&m, "g g"), Some(Binding::Prefix(_))));
        assert!(matches!(
            resolve(&m, "g g x"),
            Some(Binding::Action(Action::Redo))
        ));
    }

    #[test]
    fn unbind_prunes_emptied_prefixes() {
        let mut ks = Keymaps::defaults();
        let g_keys: Vec<Vec<Key>> = crate::core::bindings::DEFAULT_KEYS
            .iter()
            .filter(|(s, k, _)| *s == Scope::Normal && k.starts_with("g "))
            .map(|(_, k, _)| keys(k))
            .collect();
        assert!(!g_keys.is_empty());
        for k in &g_keys {
            ks.bind(Scope::Normal, k, None);
        }
        assert!(ks.mode(Mode::Normal).get(&Key::char('g')).is_none());
    }

    #[test]
    fn normal_scope_reaches_extend_and_none_unbinds() {
        let mut ks = Keymaps::defaults();
        ks.bind(
            Scope::Normal,
            &keys("ctrl-s"),
            Some(Binding::Action(Action::Undo)),
        );
        assert!(resolve(ks.mode(Mode::Extend), "ctrl-s").is_some());
        assert!(resolve(ks.mode(Mode::Insert), "ctrl-s").is_none());
        ks.bind(Scope::Normal, &keys("x"), None);
        assert!(resolve(ks.mode(Mode::Normal), "x").is_none());
        assert!(resolve(ks.mode(Mode::Extend), "x").is_none());
        // no-ops
        ks.bind(Scope::Normal, &keys("x"), None);
        ks.bind(Scope::Normal, &keys("h z"), None);
        assert!(resolve(ks.mode(Mode::Normal), "h").is_some());
    }
}
