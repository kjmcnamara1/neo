use std::collections::HashMap;

#[derive(Default)]
pub struct Registers {
    map: HashMap<char, Vec<String>>,
}

impl Registers {
    /// Valid names: `"`, `a`-`z`, `_` (black hole, discards), `%` (the
    /// current file's absolute path, computed on read; writes discard),
    /// `/`, `@` (macros), `+`, `*`, `0` (last yank), `1`-`9` (last deletes),
    /// `=` (the last expression's value).
    pub fn set(&mut self, name: char, values: Vec<String>) -> Result<(), char> {
        match name {
            '_' | '%' => Ok(()),
            '"' | '/' | '@' | '+' | '*' | '=' | 'a'..='z' | '0'..='9' => {
                self.map.insert(name, values);
                Ok(())
            }
            _ => Err(name),
        }
    }

    /// A delete or change: `1`-`8` shift to `2`-`9` and `values` become `1`.
    pub fn push_delete(&mut self, values: Vec<String>) {
        for n in (1..9).rev() {
            let from = char::from(b'0' + n);
            if let Some(v) = self.map.remove(&from) {
                self.map.insert(char::from(b'1' + n), v);
            }
        }
        self.map.insert('1', values);
    }

    /// Every register with a value, by name.
    pub fn iter(&self) -> impl Iterator<Item = (char, &[String])> {
        self.map.iter().map(|(c, v)| (*c, v.as_slice()))
    }

    pub fn get(&self, name: char) -> Option<&[String]> {
        self.map.get(&name).map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_rules() {
        let mut r = Registers::default();
        r.set('a', vec!["x".into()]).unwrap();
        assert_eq!(r.get('a').unwrap(), ["x"]);
        r.set('_', vec!["y".into()]).unwrap();
        assert!(r.get('_').is_none());
        r.set('+', vec!["clip".into()]).unwrap();
        assert_eq!(r.get('+').unwrap(), ["clip"]);
        r.set('*', vec!["prim".into()]).unwrap();
        assert_eq!(r.get('*').unwrap(), ["prim"]);
        assert_eq!(r.set('!', vec![]), Err('!'));
    }

    #[test]
    fn deletes_shift_through_the_numbered_registers() {
        let mut r = Registers::default();
        for i in 0..10 {
            r.push_delete(vec![i.to_string()]);
        }
        assert_eq!(r.get('1').unwrap(), ["9"]);
        assert_eq!(r.get('2').unwrap(), ["8"]);
        assert_eq!(r.get('9').unwrap(), ["1"]);
        assert!(
            r.get('0').is_none(),
            "deletes never touch the yank register"
        );
    }
}
