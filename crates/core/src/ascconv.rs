//! Siemens ASCCONV protocol text, parsed as twixtools' `parse_buffer` parses
//! it (the regular expressions are reproduced by hand, with Python's
//! backtracking order), into Python-like values.

use crate::py::{self, Parsed};
use crate::reader::{skip, R};

/// A dict key: twixtools can end up with int keys in a dict.
#[derive(Debug, Clone, PartialEq)]
pub enum K {
    S(String),
    I(usize),
}

#[derive(Debug, Clone, PartialEq)]
pub enum A {
    Dict(Vec<(K, A)>),
    List(Vec<A>),
    Str(String),
    Int(i128),
    Float(f64),
    Bool(bool),
}

impl A {
    pub fn get(&self, key: &str) -> Option<&A> {
        match self {
            A::Dict(d) => d.iter().find(|(k, _)| matches!(k, K::S(s) if s == key)).map(|(_, v)| v),
            _ => None,
        }
    }
    fn dict_get_mut(&mut self, key: &K) -> Option<&mut A> {
        match self {
            A::Dict(d) => d.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn dict_set(&mut self, key: K, val: A) {
        if let A::Dict(d) = self {
            if let Some(slot) = d.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = val;
            } else {
                d.push((key, val));
            }
        }
    }
    pub fn truthy(&self) -> bool {
        match self {
            A::Dict(d) => !d.is_empty(),
            A::List(l) => !l.is_empty(),
            A::Str(s) => !s.is_empty(),
            A::Int(i) => *i != 0,
            A::Float(f) => *f != 0.0,
            A::Bool(b) => *b,
        }
    }
}

/// twixtools' failure: the whole parse returns {} in dicompare.
struct Fail;

fn try_cast(value: &str, key: &str) -> A {
    if key.starts_with('t') {
        return A::Str(value.trim_matches('"').to_string());
    }
    if key.starts_with('b') {
        return A::Bool(!value.is_empty());
    }
    if key.starts_with('l') || key.starts_with("ul") {
        return match py::parse_int(value) {
            Parsed::Ok(i) => A::Int(i),
            _ => A::Str(value.to_string()),
        };
    }
    if key.starts_with("uc") {
        let r = if value.starts_with("0x") { py::parse_int16(value) } else { py::parse_int(value) };
        return match r {
            Parsed::Ok(i) => A::Int(i),
            _ => A::Str(value.to_string()),
        };
    }
    if key != "PatientID" {
        return match py::parse_float(value) {
            Parsed::Ok(f) => A::Float(f),
            _ => A::Str(value.to_string()),
        };
    }
    A::Str(value.to_string())
}

fn py_len(a: &A) -> Result<usize, Fail> {
    match a {
        A::Dict(d) => Ok(d.len()),
        A::List(l) => Ok(l.len()),
        A::Str(s) => Ok(s.chars().count()),
        _ => Err(Fail),
    }
}

fn update(prot: &mut A, key: &[K], value: &str, last: Option<&str>) -> Result<(), Fail> {
    if key.len() > 1 {
        match &key[0] {
            K::I(i) => {
                let need = i + 1;
                if py_len(prot)? < need {
                    let A::List(l) = prot else { return Err(Fail) };
                    while l.len() < need {
                        l.push(if matches!(key[1], K::I(_)) { A::List(vec![]) } else { A::Dict(vec![]) });
                    }
                }
                match prot {
                    A::List(l) => update(&mut l[*i], &key[1..], value, last),
                    _ => Err(Fail),
                }
            }
            K::S(s) => {
                let A::Dict(_) = prot else { return Err(Fail) };
                let k = K::S(s.clone());
                if prot.dict_get_mut(&k).is_none() {
                    prot.dict_set(k.clone(), if matches!(key[1], K::I(_)) { A::List(vec![]) } else { A::Dict(vec![]) });
                }
                update(prot.dict_get_mut(&k).unwrap(), &key[1..], value, Some(s))
            }
        }
    } else {
        let mut last = last.map(|s| s.to_string());
        match &key[0] {
            K::I(i) => {
                let need = i + 1;
                if py_len(prot)? < need {
                    let A::List(l) = prot else { return Err(Fail) };
                    while l.len() < need {
                        l.push(A::List(vec![]));
                    }
                }
            }
            K::S(s) => last = Some(s.clone()),
        }
        let mut ls = last.ok_or(Fail)?;
        if ls.starts_with('a') {
            ls = ls[1..].to_string();
        }
        let v = try_cast(value, &ls);
        match (&key[0], prot) {
            (K::I(i), A::List(l)) => {
                l[*i] = v;
                Ok(())
            }
            (k, p @ A::Dict(_)) => {
                p.dict_set(k.clone(), v);
                Ok(())
            }
            _ => Err(Fail),
        }
    }
}

/// Positions of maximal runs: end of the run of chars satisfying `f` from i.
fn run_end(c: &[char], mut i: usize, f: impl Fn(char) -> bool) -> usize {
    while i < c.len() && f(c[i]) {
        i += 1;
    }
    i
}

/// `re.finditer(r'(?P<name>\S*)\s*=\s*(?P<value>\S*)\n', text)`.
fn assignments(c: &[char]) -> Vec<(String, String)> {
    let ns = |ch: char| !py::is_space(ch);
    let sp = py::is_space;
    let mut out = Vec::new();
    let mut p = 0;
    'outer: while p < c.len() {
        let name_max = run_end(c, p, ns);
        // candidate name ends, longest first
        let mut name_end = name_max;
        loop {
            // \s* then '=' (for a shorter name the next char is \S, so only '=')
            let eq = if name_end == name_max { run_end(c, name_end, sp) } else { name_end };
            if eq < c.len() && c[eq] == '=' {
                let v0 = eq + 1;
                let ws2_max = run_end(c, v0, sp);
                // value is the maximal \S run, then '\n'; try longest \s* first
                let val_end = run_end(c, ws2_max, ns);
                if val_end < c.len() && c[val_end] == '\n' {
                    out.push((c[p..name_end].iter().collect(), c[ws2_max..val_end].iter().collect()));
                    p = val_end + 1;
                    continue 'outer;
                }
                // shorter \s*: value empty, needs '\n' right there
                let mut w = ws2_max;
                while w > v0 {
                    w -= 1;
                    if c[w] == '\n' {
                        out.push((c[p..name_end].iter().collect(), String::new()));
                        p = w + 1;
                        continue 'outer;
                    }
                }
            }
            if name_end == p {
                break;
            }
            name_end -= 1;
        }
        p += 1;
    }
    out
}

/// `re.finditer(r'(?P<name>\w+)(\[(?P<ix>[0-9]+)\])?', name)` → key list.
fn key_parts(name: &str) -> Option<Vec<K>> {
    let c: Vec<char> = name.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if !py::is_word(c[i]) {
            i += 1;
            continue;
        }
        let e = run_end(&c, i, py::is_word);
        out.push(K::S(c[i..e].iter().collect()));
        i = e;
        if i < c.len() && c[i] == '[' {
            let d = run_end(&c, i + 1, |ch| ch.is_ascii_digit());
            if d > i + 1 && d < c.len() && c[d] == ']' {
                let n: String = c[i + 1..d].iter().collect();
                out.push(K::I(n.parse().ok()?));
                i = d + 1;
            }
        }
    }
    Some(out)
}

const BEGIN: &str = "### ASCCONV BEGIN";
const END: &str = "### ASCCONV END ###";

/// twixtools `parse_buffer` on the ASCCONV text dicompare extracts. Errors in
/// twixtools give an empty dict (as dicompare catches them); cases this does
/// not reproduce skip the file.
pub fn parse_buffer(text: &str) -> R<A> {
    if text.contains("<Param") {
        return skip("not supported: XProtocol parameters inside the ASCCONV text");
    }
    // r'### ASCCONV BEGIN[^\n]*\n(.*)\s### ASCCONV END ###' (DOTALL), search
    let mut group0: Option<&str> = None;
    let mut from = 0;
    while let Some(b) = text[from..].find(BEGIN).map(|i| i + from) {
        if let Some(nl) = text[b + BEGIN.len()..].find('\n').map(|i| i + b + BEGIN.len()) {
            // last END preceded by whitespace, at least one char after the newline
            let mut found = None;
            let mut search_end = text.len();
            while let Some(e) = text[..search_end].rfind(END) {
                if e >= nl + 2 {
                    let prev = text[..e].chars().next_back().unwrap();
                    if py::is_space(prev) && e - prev.len_utf8() > nl {
                        found = Some(e + END.len());
                        break;
                    }
                }
                if e == 0 {
                    break;
                }
                search_end = e + END.len() - 1;
            }
            if let Some(end) = found {
                group0 = Some(&text[b..end]);
                break;
            }
        }
        from = b + 1;
    }
    let Some(g) = group0 else { return Ok(A::Dict(vec![])) };
    let chars: Vec<char> = g.chars().collect();
    let mut prot = A::Dict(vec![]);
    for (name, value) in assignments(&chars) {
        let Some(key) = key_parts(&name) else { return skip("not supported: ASCCONV array index too large") };
        if key.is_empty() {
            continue;
        }
        if key.iter().any(|k| matches!(k, K::S(s) if s == "__attribute__")) {
            continue;
        }
        if update(&mut prot, &key, &value, None).is_err() {
            return Ok(A::Dict(vec![]));
        }
    }
    Ok(prot)
}

/// dicompare's `_get_ascconv_value` (dot paths, digit parts index lists).
pub fn lookup<'a>(a: &'a A, key: &str) -> Option<&'a A> {
    if !key.contains('.') {
        return a.get(key);
    }
    let mut cur = a;
    for k in key.split('.') {
        if !k.is_empty() && k.chars().all(|c| c.is_ascii_digit()) {
            let i: usize = k.parse().ok()?;
            match cur {
                A::List(l) if i < l.len() => cur = &l[i],
                _ => return None,
            }
        } else {
            cur = cur.get(k)?;
        }
    }
    Some(cur)
}

/// `float(x)` for an ASCCONV value.
pub fn to_float(a: &A) -> Parsed<f64> {
    match a {
        A::Int(i) => Parsed::Ok(*i as f64),
        A::Float(f) => Parsed::Ok(*f),
        A::Bool(b) => Parsed::Ok(if *b { 1.0 } else { 0.0 }),
        A::Str(s) => py::parse_float(s),
        _ => Parsed::Invalid,
    }
}

/// `x == n` for an int n.
pub fn eq_int(a: Option<&A>, n: i128) -> bool {
    match a {
        Some(A::Int(i)) => *i == n,
        Some(A::Float(f)) => *f == n as f64,
        Some(A::Bool(b)) => (*b as i128) == n,
        _ => false,
    }
}

