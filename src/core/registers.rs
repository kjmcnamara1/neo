use std::collections::HashMap;

#[derive(Default)]
pub struct Registers {
    map: HashMap<char, Vec<String>>,
}

impl Registers {
    /// Valid names: `"`, `a`-`z`, `_` (black hole), `/`, `@` (macros), `+`, `*`.
    pub fn set(&mut self, name: char, values: Vec<String>) -> Result<(), char> {
        match name {
            '_' => Ok(()),
            '"' | '/' | '@' | '+' | '*' | 'a'..='z' => {
                self.map.insert(name, values);
                Ok(())
            }
            _ => Err(name),
        }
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
}
