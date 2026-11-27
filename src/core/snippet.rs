//! LSP snippets flattened to plain text: neo has no tab stops.

/// The text of snippet `s` and where the cursor goes in it (chars):
/// placeholders become their text, tab stops and variables vanish
/// (a variable's default stays), a choice becomes its first option, and
/// the cursor goes to `$0`, else the end.
pub fn flatten(s: &str) -> (String, usize) {
    let chars: Vec<char> = s.chars().collect();
    let mut p = Parser {
        chars: &chars,
        i: 0,
        out: String::new(),
        len: 0,
        cursor: None,
    };
    p.run(None);
    let cursor = p.cursor.unwrap_or(p.len);
    (p.out, cursor)
}

struct Parser<'a> {
    chars: &'a [char],
    i: usize,
    out: String,
    /// `out`'s length in chars.
    len: usize,
    cursor: Option<usize>,
}

impl Parser<'_> {
    fn peek(&self, off: usize) -> Option<char> {
        self.chars.get(self.i + off).copied()
    }

    fn push(&mut self, c: char) {
        self.out.push(c);
        self.len += 1;
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.i;
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        (self.i > start).then(|| {
            self.chars[start..self.i]
                .iter()
                .collect::<String>()
                .parse()
                .unwrap_or(u32::MAX)
        })
    }

    fn name(&mut self) -> bool {
        let start = self.i;
        while self
            .peek(0)
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.i += 1;
        }
        self.i > start
    }

    fn stop(&mut self, n: u32) {
        if n == 0 && self.cursor.is_none() {
            self.cursor = Some(self.len);
        }
    }

    /// Copies text until `close` (consumed) or the end.
    fn run(&mut self, close: Option<char>) {
        while let Some(c) = self.peek(0) {
            if Some(c) == close {
                self.i += 1;
                return;
            }
            match c {
                '\\' if self
                    .peek(1)
                    .is_some_and(|n| matches!(n, '$' | '}' | '\\' | ',' | '|')) =>
                {
                    let n = self.peek(1).expect("checked");
                    self.i += 2;
                    self.push(n);
                }
                '$' => {
                    self.i += 1;
                    self.dollar();
                }
                c => {
                    self.i += 1;
                    self.push(c);
                }
            }
        }
    }

    /// After a `$`.
    fn dollar(&mut self) {
        if let Some(n) = self.number() {
            self.stop(n);
            return;
        }
        if self.peek(0) != Some('{') {
            if !self.name() {
                self.push('$');
            }
            return;
        }
        self.i += 1;
        match self.number() {
            Some(n) => {
                self.stop(n);
                match self.peek(0) {
                    Some(':') => {
                        self.i += 1;
                        self.run(Some('}'));
                    }
                    Some('|') => {
                        self.i += 1;
                        self.choice();
                    }
                    Some('}') => self.i += 1,
                    _ => self.run(Some('}')),
                }
            }
            None => {
                // `${VAR}` or `${VAR:default}`.
                self.name();
                if self.peek(0) == Some(':') {
                    self.i += 1;
                    self.run(Some('}'));
                } else {
                    while self.peek(0).is_some_and(|c| c != '}') {
                        self.i += 1;
                    }
                    self.i += 1;
                }
            }
        }
    }

    /// `a,b|}` after `${N|`: keeps `a`.
    fn choice(&mut self) {
        let mut first = true;
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                '\\' => {
                    if let Some(n) = self.peek(0) {
                        self.i += 1;
                        if first {
                            self.push(n);
                        }
                    }
                }
                ',' => first = false,
                '|' if self.peek(0) == Some('}') => {
                    self.i += 1;
                    return;
                }
                c if first => self.push(c),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_tab_stops_and_placeholders() {
        assert_eq!(flatten("foo($1)$0"), ("foo()".to_string(), 5));
        assert_eq!(flatten("foo(${1:x}, ${2:y})"), ("foo(x, y)".to_string(), 9));
        assert_eq!(
            flatten("if ${1:cond} {\n\t$0\n}"),
            ("if cond {\n\t\n}".to_string(), 11)
        );
        assert_eq!(flatten("${1|one,two|}"), ("one".to_string(), 3));
        assert_eq!(
            flatten("${1:outer ${2:inner}}"),
            ("outer inner".to_string(), 11)
        );
    }

    #[test]
    fn escapes_variables_and_plain_dollars() {
        assert_eq!(flatten(r"a\$b\}c\\d"), (r"a$b}c\d".to_string(), 7));
        assert_eq!(
            flatten("x${TM_FILENAME:file}y$TM_LINE"),
            ("xfiley".to_string(), 6)
        );
        assert_eq!(flatten("cost $ 5"), ("cost $ 5".to_string(), 8));
        assert_eq!(flatten("é$0é"), ("éé".to_string(), 1));
    }
}
