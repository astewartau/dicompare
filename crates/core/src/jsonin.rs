//! Reading the header reader's JSON back (what dicompare-web's parse workers
//! produce, see [`crate::json`]) with Python `json.loads` semantics: integers
//! stay integers, numbers with a point or exponent are floats, NaN and
//! Infinity tokens are accepted. Row fields not in `keep` are skipped.

use crate::value::{set, Row, V};
use std::collections::HashSet;

pub struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

type R<T> = Result<T, String>;

/// One file's entry: its name and `[status, payload]`.
pub enum Entry {
    Rows(Vec<Row>),
    Skip(String),
    Fallback(String),
}

impl<'a> Parser<'a> {
    pub fn new(s: &'a str) -> Self {
        Parser { s: s.as_bytes(), i: 0 }
    }

    fn err<T>(&self, what: &str) -> R<T> {
        Err(format!("bad JSON at {}: {what}", self.i))
    }

    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn expect(&mut self, c: u8) -> R<()> {
        if self.peek() == Some(c) {
            self.i += 1;
            Ok(())
        } else {
            self.err(&format!("expected {}", c as char))
        }
    }

    /// After a value in a list/object: true if another follows.
    fn more(&mut self, close: u8) -> R<bool> {
        match self.peek() {
            Some(b',') => {
                self.i += 1;
                Ok(true)
            }
            Some(c) if c == close => {
                self.i += 1;
                Ok(false)
            }
            _ => self.err("expected , or end"),
        }
    }

    fn hex4(&mut self) -> R<u32> {
        if self.i + 4 > self.s.len() {
            return self.err("short \\u escape");
        }
        let h = std::str::from_utf8(&self.s[self.i..self.i + 4]).map_err(|e| e.to_string())?;
        let v = u32::from_str_radix(h, 16).map_err(|e| e.to_string())?;
        self.i += 4;
        Ok(v)
    }

    pub fn string(&mut self) -> R<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        let mut start = self.i;
        loop {
            let Some(&c) = self.s.get(self.i) else { return self.err("unterminated string") };
            match c {
                b'"' => {
                    out.push_str(std::str::from_utf8(&self.s[start..self.i]).map_err(|e| e.to_string())?);
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(std::str::from_utf8(&self.s[start..self.i]).map_err(|e| e.to_string())?);
                    self.i += 1;
                    let Some(&e) = self.s.get(self.i) else { return self.err("bad escape") };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let u = self.hex4()?;
                            let cp = if (0xd800..0xdc00).contains(&u) && self.s.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xdc00..0xe000).contains(&lo) {
                                    return self.err("lone surrogate");
                                }
                                0x10000 + ((u - 0xd800) << 10) + (lo - 0xdc00)
                            } else {
                                u
                            };
                            match char::from_u32(cp) {
                                Some(ch) => out.push(ch),
                                None => return self.err("lone surrogate"),
                            }
                        }
                        _ => return self.err("bad escape"),
                    }
                    start = self.i;
                }
                _ => self.i += 1,
            }
        }
    }

    fn number(&mut self) -> R<V> {
        self.ws();
        let st = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        if self.s[self.i..].starts_with(b"Infinity") {
            self.i += 8;
            return Ok(V::Float(if st == self.i - 9 { f64::NEG_INFINITY } else { f64::INFINITY }));
        }
        let mut float = false;
        while let Some(&c) = self.s.get(self.i) {
            match c {
                b'0'..=b'9' | b'+' | b'-' => {}
                b'.' | b'e' | b'E' => float = true,
                _ => break,
            }
            self.i += 1;
        }
        let t = std::str::from_utf8(&self.s[st..self.i]).unwrap();
        if float {
            t.parse::<f64>().map(V::Float).map_err(|e| format!("{t}: {e}"))
        } else {
            t.parse::<i128>().map(V::Int).map_err(|_| format!("integer too large: {t}"))
        }
    }

    pub fn value(&mut self) -> R<V> {
        match self.peek() {
            Some(b'"') => Ok(V::Str(self.string()?)),
            Some(b'[') => {
                self.i += 1;
                let mut l = Vec::new();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Ok(V::List(l));
                }
                loop {
                    l.push(self.value()?);
                    if !self.more(b']')? {
                        return Ok(V::List(l));
                    }
                }
            }
            Some(b'{') => Ok(V::Dict(self.object(None)?)),
            Some(b'n') if self.s[self.i..].starts_with(b"null") => {
                self.i += 4;
                Ok(V::None)
            }
            Some(b'N') if self.s[self.i..].starts_with(b"NaN") => {
                self.i += 3;
                Ok(V::Float(f64::NAN))
            }
            Some(b't') | Some(b'f') => self.err("booleans are not expected in rows"),
            Some(_) => self.number(),
            None => self.err("unexpected end"),
        }
    }

    /// Skip a value without building it.
    fn skip(&mut self) -> R<()> {
        match self.peek() {
            Some(b'"') => {
                self.i += 1;
                while let Some(&c) = self.s.get(self.i) {
                    self.i += 1;
                    if c == b'\\' {
                        self.i += 1;
                    } else if c == b'"' {
                        return Ok(());
                    }
                }
                self.err("unterminated string")
            }
            Some(b'[') | Some(b'{') => {
                let mut depth = 0usize;
                while let Some(&c) = self.s.get(self.i) {
                    self.i += 1;
                    match c {
                        b'[' | b'{' => depth += 1,
                        b']' | b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                return Ok(());
                            }
                        }
                        b'"' => {
                            while let Some(&c) = self.s.get(self.i) {
                                self.i += 1;
                                if c == b'\\' {
                                    self.i += 1;
                                } else if c == b'"' {
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.err("unterminated container")
            }
            _ => self.value().map(|_| ()),
        }
    }

    fn object(&mut self, keep: Option<&HashSet<&str>>) -> R<Row> {
        self.expect(b'{')?;
        let mut row = Row::new();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(row);
        }
        loop {
            let k = self.string()?;
            self.expect(b':')?;
            if keep.map_or(true, |s| s.contains(k.as_str())) {
                let v = self.value()?;
                set(&mut row, &k, v);
            } else {
                self.skip()?;
            }
            if !self.more(b'}')? {
                return Ok(row);
            }
        }
    }

    /// `[[name, status, payload], ...]` as dicompare-web builds it.
    pub fn records(&mut self, keep: Option<&HashSet<&str>>) -> R<Vec<(String, Entry)>> {
        let mut out = Vec::new();
        self.expect(b'[')?;
        if self.peek() == Some(b']') {
            return Ok(out);
        }
        loop {
            self.expect(b'[')?;
            let name = self.string()?;
            self.expect(b',')?;
            let status = match self.number()? {
                V::Int(i) => i,
                _ => return self.err("status"),
            };
            self.expect(b',')?;
            let entry = match status {
                0 => {
                    self.expect(b'[')?;
                    let mut rows = Vec::new();
                    if self.peek() == Some(b']') {
                        self.i += 1;
                    } else {
                        loop {
                            rows.push(self.object(keep)?);
                            if !self.more(b']')? {
                                break;
                            }
                        }
                    }
                    Entry::Rows(rows)
                }
                1 => Entry::Skip(self.string()?),
                _ => Entry::Fallback(match self.value()? {
                    V::Str(s) => s,
                    other => format!("{other:?}"),
                }),
            };
            self.expect(b']')?;
            out.push((name, entry));
            if !self.more(b']')? {
                return Ok(out);
            }
        }
    }
}
