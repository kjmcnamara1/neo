//! Snippets (LSP / VSCode syntax): parsed into text plus tab stops, the
//! active snippet's stops (mapped through edits like extmarks; edits
//! elsewhere don't end it, leaving Insert mode does), and
//! VSCode-format snippet files (`snippets/*.json`, friendly-snippets'
//! `package.json`).

use std::collections::HashMap;
use std::path::Path;

use crate::core::changeset::{Assoc, ChangeSet};

/// The text of snippet `s` and where the cursor goes in it (chars):
/// placeholders become their text, tab stops and variables vanish
/// (a variable's default stays), a choice becomes its first option, and
/// the cursor goes to `$0`, else the end.
pub fn flatten(s: &str) -> (String, usize) {
    let p = parse(s);
    let cursor = p.stops.last().map_or(p.text.chars().count(), |g| g[0].0);
    (p.text, cursor)
}

/// A parsed snippet: its text and its tab stops in jump order (`$1`,
/// `$2`, … then `$0`, else the end), each a group of mirrored
/// `[start, end)` char ranges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parsed {
    pub text: String,
    pub stops: Vec<Vec<(usize, usize)>>,
}

pub fn parse(s: &str) -> Parsed {
    let chars: Vec<char> = s.chars().collect();
    let mut p = Parser {
        chars: &chars,
        i: 0,
        out: String::new(),
        len: 0,
        stops: Vec::new(),
        texts: HashMap::new(),
    };
    p.run(None);
    let mut by: std::collections::BTreeMap<u32, Vec<(usize, usize)>> = Default::default();
    for (n, a, b) in p.stops {
        by.entry(if n == 0 { u32::MAX } else { n })
            .or_default()
            .push((a, b));
    }
    let has_final = by.contains_key(&u32::MAX);
    let mut stops: Vec<_> = by.into_values().collect();
    if !has_final {
        stops.push(vec![(p.len, p.len)]);
    }
    for g in &mut stops {
        g.sort();
    }
    Parsed { text: p.out, stops }
}

/// The snippet being filled in a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Active {
    pub stops: Vec<Vec<(usize, usize)>>,
    /// The stop the cursors are on.
    pub current: usize,
    /// Set when jumping onto a placeholder: the first typed key replaces it.
    pub armed: bool,
}

impl Active {
    /// Follows an edit: a stop grows with text typed at either edge.
    pub fn map(&mut self, cs: &ChangeSet) {
        for g in &mut self.stops {
            for r in g.iter_mut() {
                let a = cs.map_pos(r.0, Assoc::Before);
                r.1 = cs.map_pos(r.1, Assoc::After).max(a);
                r.0 = a;
            }
        }
    }
}

/// One snippet definition: what triggers it, its body and description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Def {
    pub prefix: String,
    pub body: String,
    pub description: String,
}

/// `lang`'s snippets under the `snippets/` dir of each of `dirs`:
/// `<lang>.json` (VSCode format) and, in each subdirectory with a
/// `package.json` (friendly-snippets), the files it maps to `lang`.
/// Unreadable or malformed files are skipped.
pub fn load(dirs: &[std::path::PathBuf], lang: &str) -> Vec<Def> {
    let mut out = Vec::new();
    for dir in dirs.iter().map(|d| d.join("snippets")) {
        read_file(&dir.join(format!("{lang}.json")), &mut out);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut pkgs: Vec<_> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
        pkgs.sort();
        for pkg in pkgs {
            let Ok(text) = std::fs::read_to_string(pkg.join("package.json")) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            for c in v["contributes"]["snippets"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let langs: Vec<&str> = match &c["language"] {
                    serde_json::Value::String(l) => vec![l.as_str()],
                    serde_json::Value::Array(a) => a.iter().filter_map(|l| l.as_str()).collect(),
                    _ => Vec::new(),
                };
                if let (true, Some(path)) = (langs.contains(&lang), c["path"].as_str()) {
                    read_file(&pkg.join(path), &mut out);
                }
            }
        }
    }
    out
}

/// Adds the snippets of one VSCode snippet file (`{ name: { prefix,
/// body, description } }`; prefix and body may be lists).
fn read_file(path: &Path, out: &mut Vec<Def>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(serde_json::Value::Object(all)) = serde_json::from_str(&text) else {
        return;
    };
    let strings = |v: &serde_json::Value| -> Vec<String> {
        match v {
            serde_json::Value::String(s) => vec![s.clone()],
            serde_json::Value::Array(a) => a
                .iter()
                .filter_map(|x| Some(x.as_str()?.to_string()))
                .collect(),
            _ => Vec::new(),
        }
    };
    for (name, s) in all {
        let body = strings(&s["body"]).join("\n");
        let description = s["description"].as_str().unwrap_or(&name).to_string();
        for prefix in strings(&s["prefix"]) {
            out.push(Def {
                prefix,
                body: body.clone(),
                description: description.clone(),
            });
        }
    }
}

struct Parser<'a> {
    chars: &'a [char],
    i: usize,
    out: String,
    /// `out`'s length in chars.
    len: usize,
    /// `(index, start, end)` of every tab stop, in text order.
    stops: Vec<(u32, usize, usize)>,
    /// Each placeholder's text, for later mirrors (`${1:x} $1`).
    texts: HashMap<u32, String>,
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

    /// A bare `$N`: a mirror of an earlier placeholder, else empty.
    fn stop(&mut self, n: u32) {
        let start = self.len;
        if let Some(t) = self.texts.get(&n).cloned() {
            t.chars().for_each(|c| self.push(c));
        }
        self.stops.push((n, start, self.len));
    }

    /// Records stop `n`, whose text runs from `start` (chars; `byte` in
    /// `out`) to here.
    fn placeholder(&mut self, n: u32, start: usize, byte: usize) {
        let text = self.out[byte..].to_string();
        self.texts.entry(n).or_insert(text);
        self.stops.push((n, start, self.len));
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
                let (start, byte) = (self.len, self.out.len());
                match self.peek(0) {
                    Some(':') => {
                        self.i += 1;
                        self.run(Some('}'));
                        self.placeholder(n, start, byte);
                    }
                    Some('|') => {
                        self.i += 1;
                        self.choice();
                        self.placeholder(n, start, byte);
                    }
                    Some('}') => {
                        self.i += 1;
                        self.stop(n);
                    }
                    _ => {
                        self.run(Some('}'));
                        self.placeholder(n, start, byte);
                    }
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

    #[test]
    fn parses_stops_in_jump_order_with_mirrors() {
        let p = parse("fn ${1:name}($2) -> $1 {$0}");
        assert_eq!(p.text, "fn name() -> name {}");
        assert_eq!(
            p.stops,
            [vec![(3, 7), (13, 17)], vec![(8, 8)], vec![(19, 19)]]
        );
        // Without `$0` the end is the last stop.
        assert_eq!(parse("a${1:b}").stops, [vec![(1, 2)], vec![(2, 2)]]);
        let mut a = Active {
            stops: p.stops,
            current: 0,
            armed: false,
        };
        // Typing at a zero-width stop grows it.
        let cs = ChangeSet::from_changes(20, [(8, 8, Some("x: u8".to_string()))]);
        a.map(&cs);
        assert_eq!(a.stops[1], [(8, 13)]);
        assert_eq!(a.stops[0], [(3, 7), (18, 22)]);
    }

    #[test]
    fn loads_vscode_and_friendly_snippets() {
        let tmp = tempfile::tempdir().unwrap();
        let s = tmp.path().join("snippets");
        std::fs::create_dir_all(s.join("friendly/snippets")).unwrap();
        std::fs::write(
            s.join("rust.json"),
            r#"{"fn": {"prefix": "fn", "body": ["fn $1() {", "}"]}}"#,
        )
        .unwrap();
        std::fs::write(
            s.join("friendly/package.json"),
            r#"{"contributes": {"snippets": [{"language": ["rust"], "path": "./snippets/r.json"}]}}"#,
        )
        .unwrap();
        std::fs::write(
            s.join("friendly/snippets/r.json"),
            r##"{"Test": {"prefix": ["test", "tst"], "body": "#[test]", "description": "a test"}}"##,
        )
        .unwrap();
        let defs = load(&[tmp.path().to_path_buf()], "rust");
        let got: Vec<(&str, &str)> = defs
            .iter()
            .map(|d| (d.prefix.as_str(), d.body.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("fn", "fn $1() {\n}"),
                ("test", "#[test]"),
                ("tst", "#[test]")
            ]
        );
        assert!(load(&[tmp.path().to_path_buf()], "python").is_empty());
    }
}
