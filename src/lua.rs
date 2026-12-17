//! Reading and writing the tables GlyphexOS keeps as Lua files ("return { … }").

use anyhow::{bail, Result};

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Nil,
    Bool(bool),
    Num(f64),
    Str(String),
    Tab(Vec<(Val, Val)>),
}
impl Val {
    pub fn get(&self, k: &str) -> Option<&Val> {
        match self {
            Val::Tab(t) => t.iter().find(|(a, _)| matches!(a, Val::Str(s) if s == k)).map(|x| &x.1),
            _ => None,
        }
    }
    pub fn set(&mut self, k: &str, v: Val) {
        if let Val::Tab(t) = self {
            match t.iter_mut().find(|(a, _)| matches!(a, Val::Str(s) if s == k)) {
                Some(x) => x.1 = v,
                None => t.push((Val::Str(k.into()), v)),
            }
        }
    }
    pub fn str(&self) -> Option<&str> {
        if let Val::Str(s) = self { Some(s) } else { None }
    }
    /// The values of a list, in order.
    pub fn list(&self) -> Vec<&Val> {
        match self {
            Val::Tab(t) => {
                let mut l: Vec<(f64, &Val)> = t.iter().filter_map(|(k, v)| if let Val::Num(n) = k { Some((*n, v)) } else { None }).collect();
                l.sort_by(|a, b| a.0.total_cmp(&b.0));
                l.into_iter().map(|x| x.1).collect()
            }
            _ => vec![],
        }
    }
    pub fn from_list(l: Vec<Val>) -> Val {
        Val::Tab(l.into_iter().enumerate().map(|(i, v)| (Val::Num(i as f64 + 1.0), v)).collect())
    }
    pub fn write(&self, ind: usize, o: &mut String) {
        match self {
            Val::Nil => o.push_str("nil"),
            Val::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            Val::Num(n) => o.push_str(&if n.fract() == 0.0 { format!("{}", *n as i64) } else { format!("{n}") }),
            Val::Str(s) => {
                o.push('"');
                for c in s.chars() {
                    match c {
                        '"' | '\\' => {
                            o.push('\\');
                            o.push(c)
                        }
                        '\n' => o.push_str("\\n"),
                        _ => o.push(c),
                    }
                }
                o.push('"')
            }
            Val::Tab(t) => {
                o.push_str("{\n");
                for (k, v) in t {
                    o.push_str(&"  ".repeat(ind + 1));
                    if !matches!(k, Val::Num(_)) {
                        o.push('[');
                        k.write(0, o);
                        o.push_str("] = ");
                    }
                    v.write(ind + 1, o);
                    o.push_str(",\n");
                }
                o.push_str(&"  ".repeat(ind));
                o.push('}')
            }
        }
    }
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}
pub fn parse(text: &str) -> Result<Val> {
    let mut p = P { s: text.as_bytes(), i: 0 };
    p.ws();
    if p.s[p.i..].starts_with(b"return") {
        p.i += 6
    }
    p.val()
}
impl P<'_> {
    fn ws(&mut self) {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1
            }
            if self.s[self.i..].starts_with(b"--") {
                while self.i < self.s.len() && self.s[self.i] != b'\n' {
                    self.i += 1
                }
            } else {
                return;
            }
        }
    }
    fn peek(&mut self) -> u8 {
        self.ws();
        self.s.get(self.i).copied().unwrap_or(0)
    }
    fn word(&mut self) -> String {
        let a = self.i;
        while self.i < self.s.len() && (self.s[self.i].is_ascii_alphanumeric() || b"_.-+".contains(&self.s[self.i])) {
            self.i += 1
        }
        String::from_utf8_lossy(&self.s[a..self.i]).to_string()
    }
    fn val(&mut self) -> Result<Val> {
        match self.peek() {
            b'{' => {
                self.i += 1;
                let mut t = vec![];
                let mut n = 1.0;
                loop {
                    match self.peek() {
                        b'}' => {
                            self.i += 1;
                            return Ok(Val::Tab(t));
                        }
                        b'[' => {
                            self.i += 1;
                            let k = self.val()?;
                            if self.peek() != b']' {
                                bail!("] expected")
                            }
                            self.i += 1;
                            if self.peek() != b'=' {
                                bail!("= expected")
                            }
                            self.i += 1;
                            let v = self.val()?;
                            t.push((k, v));
                        }
                        0 => bail!("the file ends too early"),
                        _ => {
                            let a = self.i;
                            let w = self.word();
                            if !w.is_empty() && !w.as_bytes()[0].is_ascii_digit() && self.peek() == b'=' {
                                self.i += 1;
                                let v = self.val()?;
                                t.push((Val::Str(w), v));
                            } else {
                                self.i = a;
                                let v = self.val()?;
                                t.push((Val::Num(n), v));
                                n += 1.0;
                            }
                        }
                    }
                    if matches!(self.peek(), b',' | b';') {
                        self.i += 1
                    }
                }
            }
            q @ (b'"' | b'\'') => {
                self.i += 1;
                let mut o = vec![];
                while self.i < self.s.len() && self.s[self.i] != q {
                    let mut c = self.s[self.i];
                    if c == b'\\' {
                        self.i += 1;
                        c = *self.s.get(self.i).unwrap_or(&b'\\');
                        match c {
                            b'n' => c = b'\n',
                            b't' => c = b'\t',
                            b'r' => c = b'\r',
                            b'0'..=b'9' => {
                                let mut v = 0u32;
                                let mut k = 0;
                                while k < 3 && self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                                    v = v * 10 + (self.s[self.i] - b'0') as u32;
                                    self.i += 1;
                                    k += 1;
                                }
                                self.i -= 1;
                                c = v as u8;
                            }
                            _ => {}
                        }
                    }
                    o.push(c);
                    self.i += 1;
                }
                self.i += 1;
                Ok(Val::Str(String::from_utf8_lossy(&o).to_string()))
            }
            _ => {
                let w = self.word();
                Ok(match w.as_str() {
                    "true" => Val::Bool(true),
                    "false" => Val::Bool(false),
                    "nil" => Val::Nil,
                    _ => match w.parse::<f64>() {
                        Ok(n) => Val::Num(n),
                        _ => bail!("unexpected “{w}”"),
                    },
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn library_round_trip() {
        let t = "-- a comment\nreturn {\n  collections = {\n    { items = { \"/home/reader/Books/a \\\"b\\\".epub\", \"series:葬送\" }, name = \"Später\" },\n  },\n  favourites = { [\"/x\"] = true },\n  prefs = { n = 3, f = 1.5, neg = -2 },\n}\n";
        let v = parse(t).unwrap();
        let mut o = String::from("return ");
        v.write(0, &mut o);
        let w = parse(&o).unwrap();
        let mut o2 = String::from("return ");
        w.write(0, &mut o2);
        assert_eq!(o, o2);
        let c = v.get("collections").unwrap().list()[0];
        assert_eq!(c.get("name").unwrap().str(), Some("Später"));
        assert_eq!(c.get("items").unwrap().list()[0].str(), Some("/home/reader/Books/a \"b\".epub"));
    }
}
