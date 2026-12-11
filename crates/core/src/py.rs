//! Python semantics the reader has to reproduce: number parsing as `int()` and
//! `float()` accept it, `round(x, 5)`, `repr()` of floats, strings and bytes,
//! `str.isspace`, and truthiness.

use crate::value::V;

/// `str.isspace()` for one character (Unicode White_Space plus the ASCII
/// information separators 0x1C-0x1F, which Python also counts).
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `str.rstrip()`.
pub fn rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// Characters matched by Python's `\w` in a str pattern (approximately
/// `str.isalnum()` or underscore).
pub fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// First code point of every run of ten Unicode decimal digits (category Nd),
/// from Python 3.12's `unicodedata` (Unicode 15.0): each run is 0-9.
const DECIMAL_ZEROS: &[u32] = &[0x30, 0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0, 0xF20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10, 0x104A0, 0x10D30, 0x11066, 0x110F0, 0x11136, 0x111D0, 0x112F0, 0x11450, 0x114D0, 0x11650, 0x116C0, 0x11730, 0x118E0, 0x11950, 0x11C50, 0x11D50, 0x11DA0, 0x11F50, 0x16A60, 0x16AC0, 0x16B50, 0x1D7CE, 0x1D7D8, 0x1D7E2, 0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E950, 0x1FBF0];

/// `unicodedata.decimal(c)`: the value of a Unicode decimal digit.
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii() {
        return c.to_digit(10);
    }
    let cp = c as u32;
    let i = DECIMAL_ZEROS.partition_point(|&z| z <= cp);
    if i == 0 {
        return None;
    }
    let d = cp - DECIMAL_ZEROS[i - 1];
    (d < 10).then_some(d)
}

/// Python's `\d` in a str pattern (Unicode decimal digit).
pub fn is_digit(c: char) -> bool {
    decimal_value(c).is_some()
}

/// The text `int()` and `float()` parse (CPython's
/// `_PyUnicode_TransformDecimalAndSpaceToASCII`): decimal digits become ASCII
/// digits, whitespace a space; any other non-ASCII character makes the text
/// invalid (None).
fn to_ascii_number(t: &str) -> Option<std::borrow::Cow<'_, str>> {
    if t.is_ascii() {
        return Some(std::borrow::Cow::Borrowed(t));
    }
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        if c.is_ascii() {
            out.push(c);
        } else if is_space(c) {
            out.push(' ');
        } else if let Some(d) = decimal_value(c) {
            out.push(char::from_digit(d, 10).unwrap());
        } else {
            return None;
        }
    }
    Some(std::borrow::Cow::Owned(out))
}

/// Digits with single underscores between them (PEP 515), ASCII only
/// (callers convert other decimal digits first). Returns the digits without
/// underscores, or None.
fn digit_part(s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(s.len());
    let mut prev_us = true; // no leading underscore
    for c in s.chars() {
        if c == '_' {
            if prev_us {
                return None;
            }
            prev_us = true;
        } else if c.is_ascii_digit() {
            out.push(c);
            prev_us = false;
        } else {
            return None;
        }
    }
    if prev_us {
        return None; // trailing underscore
    }
    Some(out)
}

/// Result of parsing as Python would: a value, a definite ValueError, or a
/// number too large for these types (Python's int has no limit; callers skip
/// the file).
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed<T> {
    Ok(T),
    Invalid,
    Unsure,
}

/// `int(s)` for a str.
pub fn parse_int(s: &str) -> Parsed<i128> {
    let Some(t) = to_ascii_number(strip(s)) else { return Parsed::Invalid };
    let t: &str = &t;
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let Some(d) = digit_part(body) else { return Parsed::Invalid };
    match d.parse::<i128>() {
        Ok(v) => Parsed::Ok(if neg { -v } else { v }),
        Err(_) => Parsed::Unsure, // larger than i128: Python copes, callers skip the file
    }
}

/// `int(s, 16)` for a str (accepts an optional 0x prefix and underscores).
pub fn parse_int16(s: &str) -> Parsed<i128> {
    let Some(t) = to_ascii_number(strip(s)) else { return Parsed::Invalid };
    let t: &str = &t;
    let (neg, mut body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let mut lead_us_ok = false;
    if body.len() >= 2 && (body.starts_with("0x") || body.starts_with("0X")) {
        body = &body[2..];
        lead_us_ok = true; // "0x_1f" is valid
    }
    let body = if lead_us_ok { body.strip_prefix('_').unwrap_or(body) } else { body };
    if body.is_empty() || body.starts_with('_') || body.ends_with('_') || body.contains("__") {
        return Parsed::Invalid;
    }
    let clean: String = body.chars().filter(|&c| c != '_').collect();
    if !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return Parsed::Invalid;
    }
    match i128::from_str_radix(&clean, 16) {
        Ok(v) => Parsed::Ok(if neg { -v } else { v }),
        Err(_) => Parsed::Unsure,
    }
}

/// `float(s)` for a str.
pub fn parse_float(s: &str) -> Parsed<f64> {
    let Some(t) = to_ascii_number(strip(s)) else { return Parsed::Invalid };
    let t: &str = &t;
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let lower = body.to_ascii_lowercase();
    let special = match lower.as_str() {
        "inf" | "infinity" => Some(f64::INFINITY),
        "nan" => Some(f64::NAN),
        _ => None,
    };
    if let Some(v) = special {
        return Parsed::Ok(if neg { -v } else { v });
    }
    // mantissa [e exponent]
    let (mant, exp) = match lower.find('e') {
        Some(i) => (&lower[..i], Some(&lower[i + 1..])),
        None => (lower.as_str(), None),
    };
    let mut clean = String::with_capacity(t.len());
    if neg {
        clean.push('-');
    }
    let (ip, fp) = match mant.find('.') {
        Some(i) => (&mant[..i], Some(&mant[i + 1..])),
        None => (mant, None),
    };
    let ipd = if ip.is_empty() { Some(String::new()) } else { digit_part(ip) };
    let Some(ipd) = ipd else { return Parsed::Invalid };
    let fpd = match fp {
        None => None,
        Some("") => Some(String::new()),
        Some(f) => match digit_part(f) {
            Some(d) => Some(d),
            None => return Parsed::Invalid,
        },
    };
    if ipd.is_empty() && fpd.as_deref().is_none_or(|f| f.is_empty()) {
        return Parsed::Invalid;
    }
    clean.push_str(if ipd.is_empty() { "0" } else { &ipd });
    if let Some(f) = &fpd {
        clean.push('.');
        clean.push_str(if f.is_empty() { "0" } else { f });
    }
    if let Some(e) = exp {
        let (eneg, eb) = match e.as_bytes().first() {
            Some(b'-') => (true, &e[1..]),
            Some(b'+') => (false, &e[1..]),
            _ => (false, e),
        };
        let Some(ed) = digit_part(eb) else { return Parsed::Invalid };
        clean.push('e');
        if eneg {
            clean.push('-');
        }
        clean.push_str(&ed);
    }
    match clean.parse::<f64>() {
        Ok(v) => Parsed::Ok(v),
        Err(_) => Parsed::Unsure,
    }
}

/// `round(x, 5)`: correctly rounded to 5 decimals, ties to even, like CPython.
pub fn round5(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= 1e17 {
        return x;
    }
    let s = format!("{:.5}", x);
    let r: f64 = s.parse().unwrap_or(x);
    if r == 0.0 {
        // keep the sign of zero, as CPython does
        return if x.is_sign_negative() { -0.0 } else { 0.0 };
    }
    r
}

/// `repr(float)` (also `str(float)` and what `json.dumps` writes, apart from
/// NaN/Infinity).
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // Shortest round-trip digits from Rust's {:e}: "d.ddde<exp>"
    let e = format!("{:e}", x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    if (-4..16).contains(&exp) {
        let point = exp + 1; // digits before the decimal point
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(&digits);
        } else if (point as usize) >= digits.len() {
            out.push_str(&digits);
            for _ in 0..(point as usize - digits.len()) {
                out.push('0');
            }
            out.push_str(".0");
        } else {
            out.push_str(&digits[..point as usize]);
            out.push('.');
            out.push_str(&digits[point as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exp.abs()));
    }
    out
}

/// `repr(str)`.
pub fn str_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f || ((c as u32) >= 0x80 && (c as u32) < 0xa1) || c as u32 == 0xad => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// `repr(bytes)` (which is also `str(bytes)`).
pub fn bytes_repr(b: &[u8]) -> String {
    let quote = if b.contains(&b'\'') && !b.contains(&b'"') { b'"' } else { b'\'' };
    let mut out = String::from("b");
    out.push(quote as char);
    for &c in b {
        match c {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c as char);
            }
            0x20..=0x7e => out.push(c as char),
            c => out.push_str(&format!("\\x{:02x}", c)),
        }
    }
    out.push(quote as char);
    out
}

/// `str(value)` for the value kinds rows hold.
pub fn str_of(v: &V) -> String {
    match v {
        V::None => "None".into(),
        V::Str(s) => s.clone(),
        V::Int(i) => i.to_string(),
        V::Float(f) => float_repr(*f),
        V::List(_) | V::Dict(_) => repr_of(v),
    }
}

/// `repr(value)`.
pub fn repr_of(v: &V) -> String {
    match v {
        V::Str(s) => str_repr(s),
        V::List(items) => {
            let parts: Vec<String> = items.iter().map(repr_of).collect();
            format!("[{}]", parts.join(", "))
        }
        V::Dict(m) => {
            let parts: Vec<String> = m.iter().map(|(k, v)| format!("{}: {}", str_repr(k), repr_of(v))).collect();
            format!("{{{}}}", parts.join(", "))
        }
        other => str_of(other),
    }
}

/// Python truthiness.
pub fn truthy(v: &V) -> bool {
    match v {
        V::None => false,
        V::Str(s) => !s.is_empty(),
        V::Int(i) => *i != 0,
        V::Float(f) => *f != 0.0,
        V::List(l) => !l.is_empty(),
        V::Dict(m) => !m.is_empty(),
    }
}

/// `float(v)`: Ok, ValueError/TypeError (Invalid), or unsure.
pub fn to_float(v: &V) -> Parsed<f64> {
    match v {
        V::Int(i) => Parsed::Ok(*i as f64),
        V::Float(f) => Parsed::Ok(*f),
        V::Str(s) => parse_float(s),
        _ => Parsed::Invalid,
    }
}

/// `int(v)`: Ok, ValueError/TypeError (Invalid), OverflowError (Unsure).
pub fn to_int(v: &V) -> Parsed<i128> {
    match v {
        V::Int(i) => Parsed::Ok(*i),
        V::Float(f) => {
            if f.is_nan() {
                Parsed::Invalid
            } else if f.is_infinite() || f.abs() >= 1.0e38 {
                Parsed::Unsure
            } else {
                Parsed::Ok(f.trunc() as i128)
            }
        }
        V::Str(s) => parse_int(s),
        _ => Parsed::Invalid,
    }
}

/// `str.upper()` / `str.lower()` (full Unicode case mapping, as Python).
pub fn upper(s: &str) -> String {
    s.to_uppercase()
}
pub fn lower(s: &str) -> String {
    s.to_lowercase()
}
