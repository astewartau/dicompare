//! Test DICOMs from schema test data: what dicompare's Python
//! `generate_test_dicoms_from_schema` (`dicompare/io/dicom_generator.py`, on
//! pydicom 2.4) produced, without pydicom.
//!
//! One Explicit VR Little Endian Part-10 file per test-data row, with the
//! elements, values and encoding that pydicom's
//! `save_as(write_like_original=False)` wrote: the same value conversions
//! (DS as `str(float(v))`, IS as `str(int(v))`, numbers packed, lists joined
//! by backslash), the same handling of values pydicom refused (the field is
//! left out, as the Python code caught the exception) and the same failures
//! for values pydicom accepted but could not write (the whole call fails, as
//! it did in Python). Multiband fields go into ImageComments as in
//! `dicompare/io/special_fields.py`. The files are returned in a deflated ZIP.
//!
//! UIDs have pydicom's `generate_uid()` form (its root, then 38 digits);
//! the random seed and the study date and time are arguments so the output
//! is reproducible.

use crate::dict;
use crate::fields;
use crate::py::{self, Parsed};
use indexmap::IndexMap;
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// JSON in, with Python json.loads semantics
// ---------------------------------------------------------------------------

/// A Python value as `json.loads` builds it.
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Int(i128),
    /// An int too large for i128 (decimal digits, with sign).
    BigInt(String),
    Float(f64),
    Str(String),
    List(Vec<J>),
    Dict(IndexMap<String, J>),
}

struct Reader<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("invalid JSON at character {}: {what}", self.i))
    }

    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn eat(&mut self, lit: &str) -> bool {
        if self.s[self.i..].starts_with(lit.as_bytes()) {
            self.i += lit.len();
            true
        } else {
            false
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let h = self.s.get(self.i..self.i + 4).and_then(|b| std::str::from_utf8(b).ok());
        match h.and_then(|h| u32::from_str_radix(h, 16).ok()) {
            Some(v) => {
                self.i += 4;
                Ok(v)
            }
            None => self.err("bad \\u escape"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1; // opening quote
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return self.err("unterminated string");
            };
            self.i += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("unterminated string");
                    };
                    self.i += 1;
                    let ch: char = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let mut u = self.hex4()?;
                            if (0xD800..0xDC00).contains(&u) && self.s[self.i..].starts_with(b"\\u") {
                                let save = self.i;
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    u = 0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00);
                                } else {
                                    self.i = save;
                                }
                            }
                            char::from_u32(u).unwrap_or('\u{FFFD}')
                        }
                        _ => return self.err("bad escape"),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                c if c < 0x20 => return self.err("control character in string"),
                c => out.push(c),
            }
        }
        String::from_utf8(out).map_err(|e| e.to_string())
    }

    fn number(&mut self) -> Result<J, String> {
        let start = self.i;
        if self.s.get(self.i) == Some(&b'-') {
            self.i += 1;
        }
        let digits = |r: &mut Self| {
            let s = r.i;
            while r.i < r.s.len() && r.s[r.i].is_ascii_digit() {
                r.i += 1;
            }
            r.i - s
        };
        let int_start = self.i;
        let n = digits(self);
        if n == 0 || (n > 1 && self.s[int_start] == b'0') {
            return self.err("bad number");
        }
        let mut float = false;
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            if digits(self) == 0 {
                return self.err("bad number");
            }
            float = true;
        }
        if matches!(self.s.get(self.i), Some(b'e') | Some(b'E')) {
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            if digits(self) == 0 {
                return self.err("bad number");
            }
            float = true;
        }
        let t = std::str::from_utf8(&self.s[start..self.i]).unwrap();
        if float {
            t.parse::<f64>().map(J::Float).map_err(|e| e.to_string())
        } else {
            Ok(match t.parse::<i128>() {
                Ok(v) => J::Int(v),
                Err(_) => J::BigInt(t.to_string()),
            })
        }
    }

    fn value(&mut self, depth: usize) -> Result<J, String> {
        if depth > 500 {
            return self.err("nested too deeply");
        }
        self.ws();
        let Some(&c) = self.s.get(self.i) else {
            return self.err("unexpected end");
        };
        match c {
            b'"' => Ok(J::Str(self.string()?)),
            b'[' => {
                self.i += 1;
                let mut l = Vec::new();
                self.ws();
                if self.s.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(J::List(l));
                }
                loop {
                    l.push(self.value(depth + 1)?);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(J::List(l));
                        }
                        _ => return self.err("expected , or ]"),
                    }
                }
            }
            b'{' => {
                self.i += 1;
                let mut m = IndexMap::new();
                self.ws();
                if self.s.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(J::Dict(m));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&b'"') {
                        return self.err("expected a key");
                    }
                    let k = self.string()?;
                    self.ws();
                    if self.s.get(self.i) != Some(&b':') {
                        return self.err("expected :");
                    }
                    self.i += 1;
                    let v = self.value(depth + 1)?;
                    // dict[k] = v keeps the first position of a repeated key
                    m.insert(k, v);
                    self.ws();
                    match self.s.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(J::Dict(m));
                        }
                        _ => return self.err("expected , or }"),
                    }
                }
            }
            _ if self.eat("null") => Ok(J::Null),
            _ if self.eat("true") => Ok(J::Bool(true)),
            _ if self.eat("false") => Ok(J::Bool(false)),
            _ if self.eat("NaN") => Ok(J::Float(f64::NAN)),
            _ if self.eat("Infinity") => Ok(J::Float(f64::INFINITY)),
            _ if self.eat("-Infinity") => Ok(J::Float(f64::NEG_INFINITY)),
            _ => self.number(),
        }
    }
}

/// `json.loads(text)`.
pub fn parse_json(text: &str) -> Result<J, String> {
    let mut r = Reader { s: text.as_bytes(), i: 0 };
    let v = r.value(0)?;
    r.ws();
    if r.i != r.s.len() {
        return r.err("extra data");
    }
    Ok(v)
}

impl J {
    fn truthy(&self) -> bool {
        match self {
            J::Null => false,
            J::Bool(b) => *b,
            J::Int(i) => *i != 0,
            J::BigInt(_) => true,
            J::Float(f) => *f != 0.0,
            J::Str(s) => !s.is_empty(),
            J::List(l) => !l.is_empty(),
            J::Dict(d) => !d.is_empty(),
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            J::Null => "NoneType",
            J::Bool(_) => "bool",
            J::Int(_) | J::BigInt(_) => "int",
            J::Float(_) => "float",
            J::Str(_) => "str",
            J::List(_) => "list",
            J::Dict(_) => "dict",
        }
    }

    /// The value as serde_json (for the field categories, which take it).
    fn to_serde(&self) -> serde_json::Value {
        use serde_json::Value as V;
        match self {
            J::Null => V::Null,
            J::Bool(b) => V::Bool(*b),
            J::Int(i) => i64::try_from(*i).map(V::from).unwrap_or_else(|_| V::from(*i as f64)),
            J::BigInt(s) => s.parse::<f64>().map(V::from).unwrap_or(V::Null),
            J::Float(f) => serde_json::Number::from_f64(*f).map(V::Number).unwrap_or(V::Null),
            J::Str(s) => V::String(s.clone()),
            J::List(l) => V::Array(l.iter().map(J::to_serde).collect()),
            J::Dict(d) => V::Object(d.iter().map(|(k, v)| (k.clone(), v.to_serde())).collect()),
        }
    }
}

/// `repr(x)`.
fn repr(x: &J) -> String {
    match x {
        J::Null => "None".into(),
        J::Bool(b) => (if *b { "True" } else { "False" }).into(),
        J::Int(i) => i.to_string(),
        J::BigInt(s) => s.clone(),
        J::Float(f) => py::float_repr(*f),
        J::Str(s) => py::str_repr(s),
        J::List(l) => format!("[{}]", l.iter().map(repr).collect::<Vec<_>>().join(", ")),
        J::Dict(d) => format!(
            "{{{}}}",
            d.iter().map(|(k, v)| format!("{}: {}", py::str_repr(k), repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// `str(x)`.
fn str_of(x: &J) -> String {
    match x {
        J::Str(s) => s.clone(),
        other => repr(other),
    }
}

// ---------------------------------------------------------------------------
// Failures
// ---------------------------------------------------------------------------

/// Why a value could not be used.
#[derive(Debug, Clone)]
enum Fail {
    /// The exception Python raised (caught for schema fields: the field is
    /// left out).
    Py(String),
    /// A case this port does not reproduce: the call fails.
    Unsupported(String),
}

type R<T> = Result<T, Fail>;

fn py_err<T>(msg: impl Into<String>) -> R<T> {
    Err(Fail::Py(msg.into()))
}

fn fail_text(f: Fail) -> String {
    match f {
        Fail::Py(m) | Fail::Unsupported(m) => m,
    }
}

// ---------------------------------------------------------------------------
// Python int() / float()
// ---------------------------------------------------------------------------

/// Python int: small, or its decimal digits when beyond i128.
enum PyInt {
    Small(i128),
    Big(String),
}

impl PyInt {
    fn to_j(&self) -> J {
        match self {
            PyInt::Small(i) => J::Int(*i),
            PyInt::Big(s) => J::BigInt(s.clone()),
        }
    }
    fn text(&self) -> String {
        match self {
            PyInt::Small(i) => i.to_string(),
            PyInt::Big(s) => s.clone(),
        }
    }
}

/// The decimal digits of a float's integer part (exact, as `int(f)`).
fn float_int(f: f64) -> PyInt {
    let t = f.trunc();
    if t.abs() < 1e37 {
        PyInt::Small(t as i128)
    } else {
        PyInt::Big(format!("{t:.0}"))
    }
}

/// `int(x)`.
fn py_int(x: &J) -> R<PyInt> {
    match x {
        J::Bool(b) => Ok(PyInt::Small(*b as i128)),
        J::Int(i) => Ok(PyInt::Small(*i)),
        J::BigInt(s) => Ok(PyInt::Big(s.clone())),
        J::Float(f) if f.is_nan() => py_err("ValueError: cannot convert float NaN to integer"),
        J::Float(f) if f.is_infinite() => py_err("OverflowError: cannot convert float infinity to integer"),
        J::Float(f) => Ok(float_int(*f)),
        J::Str(s) => match py::parse_int(s) {
            Parsed::Ok(v) => Ok(PyInt::Small(v)),
            Parsed::Invalid => {
                py_err(format!("ValueError: invalid literal for int() with base 10: {}", py::str_repr(s)))
            }
            Parsed::Unsure => {
                let t = py::strip(s);
                let (neg, body) = match t.as_bytes().first() {
                    Some(b'-') => (true, &t[1..]),
                    Some(b'+') => (false, &t[1..]),
                    _ => (false, t),
                };
                if body.bytes().all(|c| c.is_ascii_digit() || c == b'_') && body.is_ascii() {
                    let d: String = body.chars().filter(|c| *c != '_').collect();
                    let d = d.trim_start_matches('0');
                    Ok(PyInt::Big(format!("{}{}", if neg { "-" } else { "" }, if d.is_empty() { "0" } else { d })))
                } else {
                    Err(Fail::Unsupported(format!("the value {} (int() of non-ASCII digits)", py::str_repr(s))))
                }
            }
        },
        other => py_err(format!(
            "TypeError: int() argument must be a string, a bytes-like object or a real number, not '{}'",
            other.type_name()
        )),
    }
}

/// `float(x)`.
fn py_float(x: &J) -> R<f64> {
    match x {
        J::Bool(b) => Ok(*b as i32 as f64),
        J::Int(i) => Ok(*i as f64),
        J::BigInt(s) => match s.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(f),
            _ => py_err("OverflowError: int too large to convert to float"),
        },
        J::Float(f) => Ok(*f),
        J::Str(s) => match py::parse_float(s) {
            Parsed::Ok(v) => Ok(v),
            Parsed::Invalid => py_err(format!("ValueError: could not convert string to float: {}", py::str_repr(s))),
            Parsed::Unsure => {
                Err(Fail::Unsupported(format!("the value {} (float() of non-ASCII digits)", py::str_repr(s))))
            }
        },
        other => py_err(format!(
            "TypeError: float() argument must be a string or a real number, not '{}'",
            other.type_name()
        )),
    }
}

// ---------------------------------------------------------------------------
// The generator's value conversion
// ---------------------------------------------------------------------------

const INT_VRS: [&str; 6] = ["SL", "SS", "UL", "US", "SV", "UV"];

/// What `generate_test_dicoms_from_schema` hands pydicom for a value, given
/// the VR it found (pydicom's dictionary, else the field definition's `vr`).
fn convert_for_vr(vr: Option<&str>, v: &J) -> R<J> {
    let vr = vr.unwrap_or("");
    let is_int_vr = INT_VRS.contains(&vr);
    match v {
        J::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                out.push(match vr {
                    "DS" => J::Str(py::float_repr(py_float(x)?)),
                    "IS" => J::Str(py_int(x)?.text()),
                    "FL" | "FD" => J::Float(py_float(x)?),
                    _ if is_int_vr => py_int(x)?.to_j(),
                    _ => J::Str(str_of(x)),
                });
            }
            Ok(J::List(out))
        }
        J::Bool(_) | J::Int(_) | J::BigInt(_) | J::Float(_) => Ok(match vr {
            "DS" => J::Str(py::float_repr(py_float(v)?)),
            "IS" => J::Str(py_int(v)?.text()),
            "FL" | "FD" => J::Float(py_float(v)?),
            _ if is_int_vr => py_int(v)?.to_j(),
            _ => v.clone(),
        }),
        J::Null => Ok(J::Str(String::new())),
        _ => Ok(J::Str(str_of(v))),
    }
}

// ---------------------------------------------------------------------------
// Element values as pydicom's DataElement stores them
// ---------------------------------------------------------------------------

/// A stored element value.
#[derive(Debug, Clone, PartialEq)]
enum SV {
    None,
    /// str (and DS/IS/UI values, which are written as this text).
    Str(String),
    Int(i128),
    /// An int too large for any binary VR.
    Big,
    Float(f64),
    Bool(bool),
    /// A PersonName made from this str.
    PN(String),
    Tag(u32),
    Bytes(Vec<u8>),
    /// An empty Sequence.
    Seq,
    /// Something no writer takes (a list or dict item); its len.
    Other(usize),
    Multi(Vec<SV>),
}

/// VRs whose str values are not split at backslashes (ALLOW_BACKSLASH).
fn allow_backslash(vr: &str) -> bool {
    matches!(
        vr,
        "LT" | "ST"
            | "UT"
            | "US or SS or OW"
            | "US or OW"
            | "OB or OW"
            | "OB"
            | "OD"
            | "OF"
            | "OL"
            | "OV"
            | "OW"
            | "UN"
    )
}

/// `Tag(x)` for an AT value.
fn at_tag(x: &J) -> R<SV> {
    let long: i128 = match x {
        J::Bool(b) => *b as i128,
        J::Int(i) => *i,
        J::BigInt(_) => return py_err("OverflowError: tag too large"),
        J::Float(f) => {
            if f.is_nan() {
                return py_err("ValueError: cannot convert float NaN to integer");
            }
            if *f > 4294967295.0 {
                return py_err("OverflowError: tag too large");
            }
            if *f < 0.0 {
                return py_err("ValueError: tags must be positive");
            }
            f.trunc() as i128
        }
        J::Str(s) => match py::parse_int16(s) {
            Parsed::Ok(v) => {
                if v > 0xFFFF_FFFF {
                    return py_err("OverflowError: tag too large");
                }
                v
            }
            Parsed::Invalid => match dict::tag_for_keyword(s) {
                Some(t) => t as i128,
                None => return py_err(format!("ValueError: Unable to create an element tag from '{s}'")),
            },
            Parsed::Unsure if !s.chars().any(|c| !c.is_ascii() && c.is_numeric()) => match dict::tag_for_keyword(s) {
                Some(t) => t as i128,
                None => return py_err(format!("ValueError: Unable to create an element tag from '{s}'")),
            },
            Parsed::Unsure => return Err(Fail::Unsupported(format!("the AT value {}", py::str_repr(s)))),
        },
        other => return py_err(format!("TypeError: cannot make a tag from '{}'", other.type_name())),
    };
    if long > 0xFFFF_FFFF {
        return py_err("OverflowError: tag too large");
    }
    if long < 0 {
        return py_err("ValueError: tags must be positive");
    }
    Ok(SV::Tag(long as u32))
}

/// `DataElement._convert(val)` for one value.
fn convert_item(vr: &str, x: &J) -> R<SV> {
    if *x == J::Null {
        return Ok(SV::None);
    }
    match vr {
        "IS" => match x {
            J::Str(s) => {
                let t = py::strip(s);
                if t.is_empty() {
                    return Ok(SV::Str(s.clone()));
                }
                match py::parse_int(s) {
                    Parsed::Ok(_) => Ok(SV::Str(t.to_string())),
                    Parsed::Unsure if t.is_ascii() => Ok(SV::Str(t.to_string())),
                    Parsed::Unsure => Err(Fail::Unsupported(format!("the IS value {}", py::str_repr(s)))),
                    Parsed::Invalid => match py::parse_float(s) {
                        Parsed::Ok(f) if f.is_finite() => Ok(SV::Str(t.to_string())),
                        Parsed::Ok(f) if f.is_nan() => py_err("ValueError: cannot convert float NaN to integer"),
                        Parsed::Ok(_) => py_err("OverflowError: cannot convert float infinity to integer"),
                        Parsed::Invalid => {
                            py_err(format!("ValueError: could not convert string to float: {}", py::str_repr(s)))
                        }
                        Parsed::Unsure => Err(Fail::Unsupported(format!("the IS value {}", py::str_repr(s)))),
                    },
                }
            }
            J::Bool(b) => Ok(SV::Str((*b as i32).to_string())),
            J::Int(i) => Ok(SV::Str(i.to_string())),
            J::BigInt(s) => Ok(SV::Str(s.clone())),
            J::Float(f) => {
                let i = py_int(x)?;
                if f.trunc() == *f {
                    Ok(SV::Str(i.text()))
                } else {
                    Ok(SV::Str(py::float_repr(*f)))
                }
            }
            other => py_err(format!("TypeError: IS from '{}'", other.type_name())),
        },
        "DS" => match x {
            J::Str(s) => {
                let t = py::strip(s);
                if t.is_empty() {
                    return Ok(SV::Str(s.clone()));
                }
                py_float(x)?;
                Ok(SV::Str(t.to_string()))
            }
            J::Bool(_) | J::Int(_) | J::BigInt(_) | J::Float(_) => Ok(SV::Str(py::float_repr(py_float(x)?))),
            other => py_err(format!("TypeError: DS from '{}'", other.type_name())),
        },
        "UI" => match x {
            J::Str(s) => Ok(SV::Str(py::strip(s).to_string())),
            _ => py_err("TypeError: A UID must be created from a string"),
        },
        "PN" => match x {
            J::Str(s) => Ok(SV::PN(s.clone())),
            other => py_err(format!("AttributeError: '{}' object has no attribute 'split'", other.type_name())),
        },
        "AT" => {
            if x.truthy() || matches!(x, J::Int(0) | J::Bool(false)) || *x == J::Float(0.0) {
                at_tag(x)
            } else {
                Ok(raw(x))
            }
        }
        _ => Ok(raw(x)),
    }
}

/// A value stored as given.
fn raw(x: &J) -> SV {
    match x {
        J::Null => SV::None,
        J::Bool(b) => SV::Bool(*b),
        J::Int(i) => SV::Int(*i),
        J::BigInt(_) => SV::Big,
        J::Float(f) => SV::Float(*f),
        J::Str(s) => SV::Str(s.clone()),
        J::List(l) => SV::Other(l.len()),
        J::Dict(d) => SV::Other(d.len()),
    }
}

/// `DataElement.value = val` for an element of this VR.
fn set_value(vr: &str, v: &J) -> R<SV> {
    let split;
    let v = match v {
        J::Str(s) if !allow_backslash(vr) && s.contains('\\') => {
            split = J::List(s.split('\\').map(|p| J::Str(p.to_string())).collect());
            &split
        }
        other => other,
    };
    if vr == "SQ" {
        // Sequence(val): only an empty value makes one
        return if v.truthy() { py_err("TypeError: Sequence items must be Dataset objects") } else { Ok(SV::Seq) };
    }
    match v {
        J::List(items) if items.len() == 1 => convert_item(vr, &items[0]),
        J::List(items) => Ok(SV::Multi(items.iter().map(|x| convert_item(vr, x)).collect::<R<Vec<_>>>()?)),
        other => convert_item(vr, other),
    }
}

impl SV {
    /// `DataElement.is_empty` (VM 0).
    fn is_empty(&self) -> bool {
        match self {
            SV::None | SV::Seq => true,
            SV::Str(s) => s.is_empty(),
            SV::PN(s) => !s.split('=').any(|c| !c.is_empty()),
            SV::Bytes(b) => b.is_empty(),
            SV::Other(n) => *n == 0,
            SV::Multi(l) => l.is_empty(),
            SV::Int(_) | SV::Big | SV::Float(_) | SV::Bool(_) | SV::Tag(_) => false,
        }
    }

    /// The first value (a single value, or the first of several).
    fn first(&self) -> Option<&SV> {
        match self {
            SV::Multi(l) => l.first(),
            other => Some(other),
        }
    }
}

// ---------------------------------------------------------------------------
// Writing (pydicom's filewriter, Explicit VR Little Endian)
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum Charset {
    /// pydicom's default (iso8859) and ISO_IR 100: latin-1.
    Latin1,
    Utf8,
    /// Another Specific Character Set: ASCII text only.
    Other(String),
}

struct Elem {
    vr: &'static str,
    value: SV,
}

type Dataset = BTreeMap<u32, Elem>;

fn tag_text(tag: u32) -> String {
    format!("({:04X},{:04X})", tag >> 16, tag & 0xFFFF)
}

/// `str.encode('iso8859')` (strict).
fn latin1_strict(s: &str) -> Result<Vec<u8>, String> {
    s.chars()
        .map(|c| {
            u8::try_from(c as u32)
                .map_err(|_| format!("UnicodeEncodeError: 'latin-1' codec can't encode character {:?}", c))
        })
        .collect()
}

/// `encode_string(value, encodings)` (unencodable characters become '?').
fn encode_text(s: &str, cs: &Charset) -> Result<Vec<u8>, String> {
    Ok(match cs {
        Charset::Utf8 => s.as_bytes().to_vec(),
        Charset::Latin1 => s.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect(),
        Charset::Other(_) if s.is_ascii() => s.as_bytes().to_vec(),
        Charset::Other(name) => {
            return Err(format!(
                "text that is not ASCII in Specific Character Set '{name}' is not supported by the test-DICOM generator (use ISO_IR 100 or ISO_IR 192)"
            ))
        }
    })
}

/// `write_string`: one str or several joined by backslash, padded to even
/// length (counted in characters), encoded as latin-1.
fn write_string(v: &SV, pad: char) -> Result<Vec<u8>, String> {
    let mut s = match v {
        SV::Str(s) => s.clone(),
        SV::Multi(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for x in items {
                match x {
                    SV::Str(s) => parts.push(s.as_str()),
                    _ => return Err("TypeError: sequence item: expected str instance".into()),
                }
            }
            parts.join("\\")
        }
        _ => return Err("TypeError: the value is not a str".into()),
    };
    if s.chars().count() % 2 == 1 {
        s.push(pad);
    }
    latin1_strict(&s)
}

/// `write_text` (LO, LT, SH, ST, UC, UT).
fn write_text(v: &SV, cs: &Charset) -> Result<Vec<u8>, String> {
    let mut b = match v {
        SV::Str(s) => encode_text(s, cs)?,
        SV::Multi(items) => {
            if !matches!(items.first(), Some(SV::Str(_))) {
                return Err("TypeError: sequence item: expected a bytes-like object".into());
            }
            let mut parts = Vec::with_capacity(items.len());
            for x in items {
                match x {
                    SV::Str(s) => parts.push(encode_text(s, cs)?),
                    _ => return Err("AttributeError: the value has no attribute 'encode'".into()),
                }
            }
            parts.join(&b'\\')
        }
        _ => return Err("TypeError: the value is not a str".into()),
    };
    if b.len() % 2 == 1 {
        b.push(b' ');
    }
    Ok(b)
}

/// `PersonName(s).encode(encodings)`.
fn encode_pn(s: &str, cs: &Charset) -> Result<Vec<u8>, String> {
    let mut comps: Vec<&str> = s.split('=').collect();
    while comps.last().is_some_and(|c| c.is_empty()) {
        comps.pop();
    }
    let mut enc: Vec<Vec<u8>> = Vec::with_capacity(comps.len());
    for c in comps {
        let groups = c.split('^').map(|g| encode_text(g, cs)).collect::<Result<Vec<_>, _>>()?;
        enc.push(groups.join(&b'^'));
    }
    while enc.last().is_some_and(|c| c.is_empty()) {
        enc.pop();
    }
    Ok(enc.join(&b'='))
}

fn write_pn(v: &SV, cs: &Charset) -> Result<Vec<u8>, String> {
    let items: Vec<&SV> = match v {
        SV::Multi(l) => l.iter().collect(),
        other => vec![other],
    };
    let mut parts = Vec::with_capacity(items.len());
    for x in items {
        match x {
            SV::PN(s) => parts.push(encode_pn(s, cs)?),
            _ => return Err("AttributeError: the value has no attribute 'encode'".into()),
        }
    }
    let mut b = parts.join(&b'\\');
    if b.len() % 2 == 1 {
        b.push(b' ');
    }
    Ok(b)
}

/// `struct.pack('<' + fmt, x)`.
fn pack(fmt: char, x: &SV, out: &mut Vec<u8>) -> Result<(), String> {
    let not_int = || Err::<(), String>("struct.error: required argument is not an integer".into());
    let range = || Err::<(), String>(format!("struct.error: argument out of range for format '{fmt}'"));
    match fmt {
        'f' | 'd' => {
            let f = match x {
                SV::Int(i) => *i as f64,
                SV::Bool(b) => *b as i32 as f64,
                SV::Float(f) => *f,
                SV::Big => return Err("OverflowError: int too large to convert to float".into()),
                _ => return Err("struct.error: required argument is not a float".into()),
            };
            if fmt == 'f' {
                let g = f as f32;
                if g.is_infinite() && !f.is_infinite() {
                    return Err("OverflowError: float too large to pack with f format".into());
                }
                out.extend_from_slice(&g.to_le_bytes());
            } else {
                out.extend_from_slice(&f.to_le_bytes());
            }
            Ok(())
        }
        _ => {
            let i = match x {
                SV::Int(i) => *i,
                SV::Bool(b) => *b as i128,
                SV::Big => return range(),
                _ => return not_int(),
            };
            let (lo, hi, n): (i128, i128, usize) = match fmt {
                'H' => (0, u16::MAX as i128, 2),
                'h' => (i16::MIN as i128, i16::MAX as i128, 2),
                'L' => (0, u32::MAX as i128, 4),
                'l' => (i32::MIN as i128, i32::MAX as i128, 4),
                'Q' => (0, u64::MAX as i128, 8),
                _ => (i64::MIN as i128, i64::MAX as i128, 8), // 'q'
            };
            if i < lo || i > hi {
                return range();
            }
            out.extend_from_slice(&i.to_le_bytes()[..n]);
            Ok(())
        }
    }
}

fn write_numbers(v: &SV, fmt: char) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match v {
        SV::Multi(items) => {
            for x in items {
                pack(fmt, x, &mut out)?;
            }
        }
        other => pack(fmt, other, &mut out)?,
    }
    Ok(out)
}

/// The value bytes of an element.
fn encode_value(vr: &str, v: &SV, cs: &Charset) -> Result<Vec<u8>, String> {
    if v.is_empty() {
        return Ok(Vec::new());
    }
    match vr {
        "AE" | "AS" | "CS" | "DA" | "DT" | "TM" | "UR" | "DS" | "IS" => write_string(v, ' '),
        "UI" => write_string(v, '\0'),
        "LO" | "LT" | "SH" | "ST" | "UC" | "UT" => write_text(v, cs),
        "PN" => write_pn(v, cs),
        "FL" => write_numbers(v, 'f'),
        "FD" => write_numbers(v, 'd'),
        "SL" => write_numbers(v, 'l'),
        "SS" => write_numbers(v, 'h'),
        "SV" => write_numbers(v, 'q'),
        "UL" => write_numbers(v, 'L'),
        "US" => write_numbers(v, 'H'),
        "UV" => write_numbers(v, 'Q'),
        "OB" | "OD" | "OF" | "OL" | "OV" | "OW" | "UN" => match v {
            SV::Bytes(b) => {
                let mut b = b.clone();
                if vr == "OB" && b.len() % 2 == 1 {
                    b.push(0);
                }
                Ok(b)
            }
            _ => Err("TypeError: a bytes-like object is required".into()),
        },
        "AT" => {
            let items: Vec<&SV> = match v {
                SV::Multi(l) => l.iter().collect(),
                other => vec![other],
            };
            let mut out = Vec::new();
            for x in items {
                match x {
                    SV::Tag(t) => {
                        out.extend_from_slice(&((t >> 16) as u16).to_le_bytes());
                        out.extend_from_slice(&((t & 0xFFFF) as u16).to_le_bytes());
                    }
                    _ => return Err("TypeError: AT values must be tags".into()),
                }
            }
            Ok(out)
        }
        "SQ" => Ok(Vec::new()),
        _ => Err(format!("NotImplementedError: unknown Value Representation '{vr}'")),
    }
}

/// VRs with a 2-byte length in Explicit VR.
fn short_length(vr: &str) -> bool {
    matches!(
        vr,
        "AE" | "AS"
            | "AT"
            | "CS"
            | "DA"
            | "DS"
            | "DT"
            | "FL"
            | "FD"
            | "IS"
            | "LO"
            | "LT"
            | "PN"
            | "SH"
            | "SL"
            | "SS"
            | "ST"
            | "TM"
            | "UI"
            | "UL"
            | "US"
    )
}

/// `write_data_element` for Explicit VR Little Endian.
fn write_element(out: &mut Vec<u8>, tag: u32, vr: &str, v: &SV, cs: &Charset) -> Result<(), String> {
    if vr.len() != 2 {
        return Err(format!(
            "ValueError: Cannot write ambiguous VR of '{vr}' for data element with tag {}",
            tag_text(tag)
        ));
    }
    let value = encode_value(vr, v, cs)?;
    let mut vr = vr;
    if short_length(vr) && value.len() > 0xFFFF {
        vr = "UN"; // pydicom warns and writes the value as UN
    }
    out.extend_from_slice(&((tag >> 16) as u16).to_le_bytes());
    out.extend_from_slice(&((tag & 0xFFFF) as u16).to_le_bytes());
    out.extend_from_slice(vr.as_bytes());
    if short_length(vr) {
        out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    } else {
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    }
    out.extend_from_slice(&value);
    Ok(())
}

/// `(0028,0103) == 0`.
fn py_eq_zero(v: &SV) -> bool {
    match v {
        SV::Int(i) => *i == 0,
        SV::Bool(b) => !*b,
        SV::Float(f) => *f == 0.0,
        _ => false,
    }
}

/// `value > 8` for BitsAllocated-like values.
fn py_gt8(v: &SV, what: &str) -> Result<bool, String> {
    match v {
        SV::Int(i) => Ok(*i > 8),
        SV::Bool(_) => Ok(false),
        SV::Float(f) => Ok(*f > 8.0),
        _ => Err(format!("TypeError: '>' not supported for {what}")),
    }
}

const US_SS_TAGS: [u32; 20] = [
    0x00189810, 0x00221452, 0x00280104, 0x00280105, 0x00280106, 0x00280107, 0x00280108, 0x00280109, 0x00280110,
    0x00280111, 0x00280120, 0x00280121, 0x00281101, 0x00281102, 0x00281103, 0x00283002, 0x00409211, 0x00409216,
    0x00603004, 0x00603006,
];
const OB_OW_TAGS: [u32; 4] = [0x54000110, 0x54000112, 0x5400100A, 0x54001010];

/// `correct_ambiguous_vr` for the main data set.
fn correct_ambiguous(ds: &mut Dataset) -> Result<(), String> {
    let tags: Vec<u32> = ds.keys().copied().collect();
    for tag in tags {
        let vr = ds[&tag].vr;
        if !matches!(vr, "US or SS or OW" | "US or SS" | "US or OW" | "OB or OW") {
            continue;
        }
        let fail = |e: &str| format!("AttributeError: Failed to resolve ambiguous VR for tag {}: {e}", tag_text(tag));
        let new_vr: &'static str = if tag == 0x7FE00010 {
            let bits = ds.get(&0x00280100).map(|e| &e.value);
            match bits {
                Some(b) => {
                    if py_gt8(b, "BitsAllocated")? {
                        "OW"
                    } else {
                        "OB"
                    }
                }
                None => return Err(fail("'Dataset' object has no attribute 'BitsAllocated'")),
            }
        } else if US_SS_TAGS.contains(&tag) {
            let us = ds.get(&0x00280103).is_some_and(|e| py_eq_zero(&e.value));
            let elem = &ds[&tag];
            if !elem.value.is_empty() && !matches!(elem.value.first(), Some(SV::Int(_)) | Some(SV::Bool(_))) {
                return Err(format!(
                    "TypeError: the value of {} cannot be read as numbers (convert_numbers)",
                    tag_text(tag)
                ));
            }
            if us {
                "US"
            } else {
                "SS"
            }
        } else if OB_OW_TAGS.contains(&tag) {
            match ds.get(&0x54001004).map(|e| &e.value) {
                Some(b) => {
                    if py_gt8(b, "WaveformBitsAllocated")? {
                        "OW"
                    } else {
                        "OB"
                    }
                }
                None => return Err(fail("'Dataset' object has no attribute 'WaveformBitsAllocated'")),
            }
        } else if tag == 0x00283006 {
            let first = match ds.get(&0x00283002).map(|e| &e.value) {
                None => return Err(fail("'Dataset' object has no attribute 'LUTDescriptor'")),
                Some(SV::Multi(l)) => l.first().cloned(),
                Some(SV::Str(s)) if !s.is_empty() => Some(SV::Str(String::new())),
                Some(_) => return Err(format!("TypeError: LUTDescriptor of {} is not subscriptable", tag_text(tag))),
            };
            let is_one = match first {
                Some(SV::Int(i)) => i == 1,
                Some(SV::Bool(b)) => b,
                Some(SV::Float(f)) => f == 1.0,
                None => return Err("IndexError: list index out of range".into()),
                _ => false,
            };
            if is_one {
                let elem = &ds[&tag];
                if !elem.value.is_empty() && !matches!(elem.value.first(), Some(SV::Int(_)) | Some(SV::Bool(_))) {
                    return Err(format!("TypeError: the value of {} cannot be read as numbers", tag_text(tag)));
                }
                "US"
            } else {
                "OW"
            }
        } else if (0x6000..0x601F).contains(&(tag >> 16)) && (tag >> 16) % 2 == 0 && tag & 0xFFFF == 0x3000 {
            "OW"
        } else {
            continue; // left ambiguous: writing it fails
        };
        ds.get_mut(&tag).unwrap().vr = new_vr;
    }
    Ok(())
}

/// Specific Character Set terms pydicom knows that are neither latin-1 nor
/// UTF-8 (text in them must be ASCII here).
const OTHER_CHARSETS: [&str; 28] = [
    "ISO_IR 13",
    "ISO_IR 101",
    "ISO_IR 109",
    "ISO_IR 110",
    "ISO_IR 126",
    "ISO_IR 127",
    "ISO_IR 138",
    "ISO_IR 144",
    "ISO_IR 148",
    "ISO_IR 166",
    "ISO 2022 IR 13",
    "ISO 2022 IR 87",
    "ISO 2022 IR 101",
    "ISO 2022 IR 109",
    "ISO 2022 IR 110",
    "ISO 2022 IR 126",
    "ISO 2022 IR 127",
    "ISO 2022 IR 138",
    "ISO 2022 IR 144",
    "ISO 2022 IR 148",
    "ISO 2022 IR 149",
    "ISO 2022 IR 159",
    "ISO 2022 IR 166",
    "ISO 2022 IR 58",
    "GB18030",
    "ISO 2022 GBK",
    "ISO 2022 58",
    "GBK",
];

/// `convert_encodings([term])[0]` as a [`Charset`].
fn term_charset(term: &str) -> Charset {
    match term {
        "" | "ISO_IR 6" | "ISO 2022 IR 6" | "ISO_IR 100" | "ISO 2022 IR 100" => return Charset::Latin1,
        "ISO_IR 192" => return Charset::Utf8,
        t if OTHER_CHARSETS.contains(&t) => return Charset::Other(t.to_string()),
        _ => {}
    }
    // pydicom's corrections for common misspellings
    let b = term.as_bytes();
    let patched = if b.len() >= 6 && term.starts_with("ISO") && b[3] != b'_' && &b[4..6] == b"IR" {
        Some(format!("ISO_IR{}", &term[6..]))
    } else if b.len() >= 12
        && term.starts_with("ISO")
        && &b[4..8] == b"2022"
        && &b[9..11] == b"IR"
        && !term.starts_with("ISO 2022 IR ")
    {
        Some(format!("ISO 2022 IR {}", &term[12..]))
    } else {
        None
    };
    match patched {
        Some(p) if p != term => term_charset(&p),
        // an unknown term: pydicom assumes its default (unless the term is
        // a Python codec name, which is not followed here)
        _ => Charset::Latin1,
    }
}

/// The character set of text values from (0008,0005).
fn charset(ds: &Dataset) -> Charset {
    match ds.get(&0x00080005).map(|e| &e.value) {
        None | Some(SV::None) => Charset::Latin1,
        Some(SV::Str(s)) => term_charset(s),
        Some(SV::Multi(l)) => match l.first() {
            Some(SV::Str(first)) => match term_charset(first) {
                // code extensions: ASCII only
                Charset::Latin1 | Charset::Utf8 => Charset::Other(format!("{first}\\...")),
                other => other,
            },
            _ => Charset::Other("(several values)".into()),
        },
        Some(_) => Charset::Other("(not text)".into()),
    }
}

// ---------------------------------------------------------------------------
// UIDs
// ---------------------------------------------------------------------------

const UID_ROOT: &str = "1.2.826.0.1.3680043.8.498.";

/// pydicom's `generate_uid()` form: its root and 38 digits (64 characters).
pub struct UidSource {
    state: u64,
}

impl UidSource {
    pub fn new(seed: u64) -> Self {
        UidSource { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_uid(&mut self) -> String {
        let r = ((self.next_u64() as u128) << 64) | self.next_u64() as u128;
        let lo = 10u128.pow(37);
        format!("{UID_ROOT}{}", lo + r % (9 * lo))
    }
}

// ---------------------------------------------------------------------------
// The generator
// ---------------------------------------------------------------------------

/// The generated files, and notes on fields that were left out.
pub struct Generated {
    pub files: Vec<(String, Vec<u8>)>,
    pub notes: Vec<String>,
}

fn set_keyword(ds: &mut Dataset, keyword: &str, v: &J) -> R<()> {
    let Some(tag) = dict::tag_for_keyword(keyword) else {
        return py_err(format!(
            "ValueError: '{keyword}' is a DICOM repeating group element and must be added using the add() or add_new() methods."
        ));
    };
    let vr = match ds.get(&tag) {
        Some(e) => e.vr,
        None => {
            let vr = dict::dictionary_vr(tag).unwrap_or("UN");
            // DataElement(tag, 'UN', value) takes len(value)
            if vr == "UN" && matches!(v, J::Bool(_) | J::Int(_) | J::BigInt(_) | J::Float(_)) {
                return py_err(format!("TypeError: object of type '{}' has no len()", v.type_name()));
            }
            vr
        }
    };
    let value = set_value(vr, v)?;
    ds.insert(tag, Elem { vr, value });
    Ok(())
}

fn base(ds: &mut Dataset, keyword: &str, v: J) -> Result<(), String> {
    set_keyword(ds, keyword, &v).map_err(|f| format!("{keyword}: {}", fail_text(f)))
}

/// Python dict key equality for `_seriesIndex` values (1 == 1.0 == True).
#[derive(PartialEq, Debug)]
enum Key {
    Int(i128),
    Float(u64),
    Nan,
    Str(String),
    Big(String),
}

fn series_key(v: &J) -> Result<Key, String> {
    Ok(match v {
        J::Bool(b) => Key::Int(*b as i128),
        J::Int(i) => Key::Int(*i),
        J::BigInt(s) => Key::Big(s.clone()),
        J::Float(f) if f.is_nan() => Key::Nan,
        J::Float(f) if f.trunc() == *f && f.abs() < 1e37 => Key::Int(*f as i128),
        J::Float(f) => Key::Float(f.to_bits()),
        J::Str(s) => Key::Str(s.clone()),
        J::List(_) => return Err("TypeError: unhashable type: 'list' (_seriesIndex)".into()),
        J::Dict(_) => return Err("TypeError: unhashable type: 'dict' (_seriesIndex)".into()),
        J::Null => unreachable!(),
    })
}

/// `str(series_idx + 1)`.
fn series_number(v: &J) -> Result<String, String> {
    match v {
        J::Bool(b) => Ok((*b as i128 + 1).to_string()),
        J::Int(i) => Ok((i + 1).to_string()),
        J::Float(f) => Ok(py::float_repr(f + 1.0)),
        J::BigInt(s) => Ok(big_plus_one(s)),
        other => Err(format!(
            "TypeError: can only concatenate {} (not \"int\") to {} (_seriesIndex + 1)",
            other.type_name(),
            other.type_name()
        )),
    }
}

/// `n + 1` for an int's decimal digits.
fn big_plus_one(s: &str) -> String {
    let (neg, digits) = match s.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, s),
    };
    let mut d: Vec<u8> = digits.bytes().collect();
    if !neg {
        let mut i = d.len();
        loop {
            if i == 0 {
                d.insert(0, b'1');
                break;
            }
            i -= 1;
            if d[i] == b'9' {
                d[i] = b'0';
            } else {
                d[i] += 1;
                break;
            }
        }
        String::from_utf8(d).unwrap()
    } else {
        // -(m - 1) for m >= 2 (a big int is far from zero)
        let mut i = d.len();
        while i > 0 {
            i -= 1;
            if d[i] == b'0' {
                d[i] = b'9';
            } else {
                d[i] -= 1;
                break;
            }
        }
        let t = String::from_utf8(d).unwrap();
        format!("-{}", t.trim_start_matches('0'))
    }
}

/// `int(value)` for a multiband field (not caught in Python: an error fails
/// the call).
fn special_int(name: &str, v: &J) -> Result<i128, String> {
    match py_int(v) {
        Ok(PyInt::Small(i)) => Ok(i),
        Ok(PyInt::Big(_)) => Err(format!("{name}: the value is too large")),
        Err(f) => Err(format!("{name}: {}", fail_text(f))),
    }
}

fn pixel_data() -> Vec<u8> {
    let mut b = vec![0u8; 64 * 64 * 2];
    for r in 20..44 {
        for c in 20..44 {
            let i = (r * 64 + c) * 2;
            b[i..i + 2].copy_from_slice(&1000u16.to_le_bytes());
        }
    }
    b
}

/// A tag string as the Python code parses it: `(group, element)` or None.
fn parse_tag(tag_str: &str) -> Option<(i128, i128)> {
    let parts: Vec<&str> = tag_str.split(',').collect();
    match (py::parse_int16(parts[0]), py::parse_int16(parts[1])) {
        (Parsed::Ok(g), Parsed::Ok(e)) => Some((g, e)),
        _ => None,
    }
}

/// `generate_test_dicoms_from_schema(test_data, field_definitions,
/// acquisition_info)` up to the ZIP: the files and the notes.
pub fn generate_files(
    test_data: &J,
    fields: &J,
    acquisition_info: &J,
    seed: u64,
    study_date: &str,
    study_time: &str,
) -> Result<Generated, String> {
    let empty_info = IndexMap::new();
    let info = match acquisition_info {
        J::Null => &empty_info,
        J::Dict(d) => d,
        other => return Err(format!("acquisition info must be an object, not '{}'", other.type_name())),
    };
    let no_rows = Vec::new();
    let rows: &Vec<J> = match test_data {
        J::List(l) => l,
        J::Dict(d) if d.is_empty() => &no_rows,
        J::Str(s) if s.is_empty() => &no_rows,
        other => return Err(format!("test data must be a list of rows, not '{}'", other.type_name())),
    };
    let defs: &Vec<J> = match fields {
        J::List(l) => l,
        other => return Err(format!("field definitions must be a list, not '{}'", other.type_name())),
    };
    let mut def_maps = Vec::with_capacity(defs.len());
    for d in defs {
        match d {
            J::Dict(m) => def_maps.push(m),
            other => {
                return Err(format!("AttributeError: a field definition is a '{}', not an object", other.type_name()))
            }
        }
    }
    for r in rows {
        if !matches!(r, J::Dict(_)) {
            return Err(format!("AttributeError: a test-data row is a '{}', not an object", r.type_name()));
        }
    }

    let mut notes: Vec<String> = Vec::new();

    // categorize_fields / get_unhandled_field_warnings (they raise for the
    // same malformed definitions Python's did)
    let summary = fields::categorize_summary(&fields.to_serde(), &test_data.to_serde())?;
    if let Some(serde_json::Value::Array(w)) = summary.get("unhandledFieldWarnings") {
        notes.extend(w.iter().filter_map(|x| x.as_str().map(str::to_string)));
    }
    let empty = serde_json::Value::String(String::new());
    let mut handled: Vec<String> = Vec::new();
    for m in &def_maps {
        let name = m.get("name").map(J::to_serde).unwrap_or_else(|| empty.clone());
        let tag = m.get("tag").map(J::to_serde).unwrap_or_else(|| empty.clone());
        if fields::categorize_field(&name, &tag)?.0 == "handled" {
            if let serde_json::Value::String(n) = name {
                handled.push(n);
            }
        }
    }

    // field name -> (group, element) and the definition's VR
    let mut tag_map: IndexMap<String, ((i128, i128), J)> = IndexMap::new();
    for m in &def_maps {
        let tag_str = match m.get("tag") {
            Some(t) if t.truthy() => match t {
                J::Str(s) => s.trim_matches(|c| c == '(' || c == ')').to_string(),
                other => {
                    return Err(format!(
                        "AttributeError: '{}' object has no attribute 'strip' (a field's tag)",
                        other.type_name()
                    ))
                }
            },
            _ => String::new(),
        };
        // a name that is not text never matches a row's field
        let name = match m.get("name") {
            None => String::new(),
            Some(J::Str(s)) => s.clone(),
            Some(_) => continue,
        };
        let vr = m.get("vr").cloned().unwrap_or(J::Str("UN".into()));
        if !tag_str.is_empty() && tag_str.contains(',') {
            match parse_tag(&tag_str) {
                Some(t) => {
                    tag_map.insert(name, (t, vr));
                }
                None => notes.push(format!("Skipping invalid tag: {name} -> {tag_str}")),
            }
        }
    }

    // SeriesInstanceUIDs shared by rows of a series
    let mut uids = UidSource::new(seed);
    let mut series_uids: Vec<(Key, String)> = Vec::new();
    for r in rows {
        let J::Dict(r) = r else { unreachable!() };
        if let Some(s) = r.get("_seriesIndex").filter(|s| **s != J::Null) {
            let k = series_key(s)?;
            if !series_uids.iter().any(|(x, _)| *x == k) {
                series_uids.push((k, uids.next_uid()));
            }
        }
    }

    let pixels = pixel_data();
    let mut files = Vec::with_capacity(rows.len());
    for (idx, r) in rows.iter().enumerate() {
        let J::Dict(row) = r else { unreachable!() };
        let mut ds: Dataset = BTreeMap::new();
        let _media_instance_uid = uids.next_uid(); // replaced by SOPInstanceUID when written
        let implementation_uid = uids.next_uid();

        let series_idx = row.get("_seriesIndex").filter(|s| **s != J::Null);
        let series_name = row.get("_seriesName").cloned().unwrap_or(J::Str(String::new()));

        base(&mut ds, "SOPClassUID", J::Str("1.2.840.10008.5.1.4.1.1.4".into()))?;
        base(&mut ds, "SOPInstanceUID", J::Str(uids.next_uid()))?;
        base(&mut ds, "StudyInstanceUID", J::Str(uids.next_uid()))?;
        let series_uid = match series_idx {
            Some(s) => {
                let k = series_key(s)?;
                series_uids.iter().find(|(x, _)| *x == k).map(|(_, u)| u.clone()).unwrap()
            }
            None => uids.next_uid(),
        };
        base(&mut ds, "SeriesInstanceUID", J::Str(series_uid))?;
        base(&mut ds, "FrameOfReferenceUID", J::Str(uids.next_uid()))?;
        base(&mut ds, "PatientName", J::Str("TEST^PATIENT".into()))?;
        base(&mut ds, "PatientID", J::Str("TEST_PATIENT_001".into()))?;
        base(&mut ds, "StudyDate", J::Str(study_date.into()))?;
        base(&mut ds, "StudyTime", J::Str(study_time.into()))?;
        base(&mut ds, "AccessionNumber", J::Str(format!("TEST_ACC_{idx:03}")))?;
        base(&mut ds, "StudyDescription", J::Str("Test Study from Schema".into()))?;
        base(&mut ds, "Modality", J::Str("MR".into()))?;
        base(&mut ds, "SeriesDate", J::Str(study_date.into()))?;
        base(&mut ds, "SeriesTime", J::Str(study_time.into()))?;
        let description = if series_name.truthy() {
            series_name
        } else {
            info.get("seriesDescription").cloned().unwrap_or(J::Str("Test Series".into()))
        };
        base(&mut ds, "SeriesDescription", description)?;
        let number = match series_idx {
            Some(s) => series_number(s)?,
            None => (idx + 1).to_string(),
        };
        base(&mut ds, "SeriesNumber", J::Str(number))?;
        base(&mut ds, "InstanceNumber", J::Str((idx + 1).to_string()))?;
        base(
            &mut ds,
            "ImageType",
            J::List(["ORIGINAL", "PRIMARY", "OTHER"].iter().map(|s| J::Str(s.to_string())).collect()),
        )?;
        base(&mut ds, "SamplesPerPixel", J::Int(1))?;
        base(&mut ds, "PhotometricInterpretation", J::Str("MONOCHROME2".into()))?;
        base(&mut ds, "Rows", J::Int(64))?;
        base(&mut ds, "Columns", J::Int(64))?;
        base(&mut ds, "BitsAllocated", J::Int(16))?;
        base(&mut ds, "BitsStored", J::Int(16))?;
        base(&mut ds, "HighBit", J::Int(15))?;
        base(&mut ds, "PixelRepresentation", J::Int(0))?;
        ds.insert(0x7FE00010, Elem { vr: "OB or OW", value: SV::Bytes(pixels.clone()) });

        // the row's fields: standard ones, then the special ones
        let mut special: Vec<(&str, &J)> = Vec::new();
        for (name, value) in row {
            if name.starts_with('_') {
                continue;
            }
            if let Some(((g, e), def_vr)) = tag_map.get(name) {
                let tag = match dict::tag_from_pair(*g, *e) {
                    Ok(t) => t,
                    Err(dict::TagError::Overflow(m)) | Err(dict::TagError::Negative(m)) => {
                        notes.push(format!("Could not set {name}: {m}"));
                        continue;
                    }
                };
                let vr: Option<&str> = match dict::dictionary_vr(tag) {
                    Some(v) => Some(v),
                    None => match def_vr {
                        J::Str(s) => Some(s.as_str()),
                        _ => None,
                    },
                };
                let keyword = dict::keyword_for_tag(tag);
                if keyword.is_empty() {
                    // Python's setattr(ds, "", value) set (300A,0782), the
                    // last tag with an empty keyword; that is not followed.
                    notes.push(format!(
                        "{name}: {} is not in pydicom's dictionary, so it is not written",
                        tag_text(tag)
                    ));
                    continue;
                }
                let result = convert_for_vr(vr, value).and_then(|v| set_keyword(&mut ds, keyword, &v));
                match result {
                    Ok(()) => {}
                    Err(Fail::Py(m)) => notes.push(format!("Could not set {name}: {m}")),
                    Err(Fail::Unsupported(m)) => {
                        return Err(format!("{name}: {m} is not supported by the test-DICOM generator"))
                    }
                }
            } else if handled.iter().any(|h| h == name) {
                special.push((name.as_str(), value));
            }
        }

        if !special.is_empty() {
            let mut mb: Option<i128> = None;
            let mut pe: Option<i128> = None;
            for (name, v) in &special {
                match *name {
                    "MultibandFactor" | "MultibandAccelerationFactor" | "ParallelReductionFactorOutOfPlane" => {
                        mb = Some(special_int(name, v)?)
                    }
                    "PhaseEncodingShift" => pe = Some(special_int(name, v)?),
                    _ => {}
                }
            }
            if let Some(m) = mb {
                let comment = if m <= 1 {
                    format!("Single-band reference SENSE{m}")
                } else {
                    format!("Unaliased MB{m}/PE{}", pe.unwrap_or(m - 1))
                };
                base(&mut ds, "ImageComments", J::Str(comment))?;
            }
            if special.iter().any(|(n, _)| *n == "MultibandFactor" || *n == "MultibandAccelerationFactor")
                && !ds.contains_key(&0x00080070)
            {
                base(&mut ds, "Manufacturer", J::Str("SIEMENS".into()))?;
            }
        }

        let bytes = write_file(ds, &implementation_uid).map_err(|e| format!("test_dicom_{idx:03}.dcm: {e}"))?;
        files.push((format!("test_dicom_{idx:03}.dcm"), bytes));
    }
    Ok(Generated { files, notes })
}

/// `ds.save_as(buffer, write_like_original=False)`.
fn write_file(mut ds: Dataset, implementation_uid: &str) -> Result<Vec<u8>, String> {
    if ds.keys().any(|t| t >> 16 == 2) {
        return Err("ValueError: File Meta Information Group Elements (0002,eeee) should be in their own Dataset object in the 'Dataset.file_meta' attribute.".into());
    }
    // file meta (fix_meta_info copies the SOP class and instance UIDs)
    let mut meta: Dataset = BTreeMap::new();
    meta.insert(0x00020000, Elem { vr: "UL", value: SV::Int(0) });
    meta.insert(0x00020001, Elem { vr: "OB", value: SV::Bytes(vec![0, 1]) });
    meta.insert(0x00020002, Elem { vr: "UI", value: ds[&0x00080016].value.clone() });
    meta.insert(0x00020003, Elem { vr: "UI", value: ds[&0x00080018].value.clone() });
    meta.insert(0x00020010, Elem { vr: "UI", value: SV::Str("1.2.840.10008.1.2.1".into()) });
    meta.insert(0x00020012, Elem { vr: "UI", value: SV::Str(implementation_uid.into()) });
    meta.insert(0x00020013, Elem { vr: "SH", value: SV::Str("DICOMPARE_TEST_GEN_1.0".into()) });
    let mut meta_bytes = Vec::new();
    for (tag, e) in meta.iter().skip(1) {
        write_element(&mut meta_bytes, *tag, e.vr, &e.value, &Charset::Latin1)?;
    }

    correct_ambiguous(&mut ds)?;
    let cs = charset(&ds);
    let mut body = Vec::new();
    for (tag, e) in ds.range(0x00010000..) {
        if tag & 0xFFFF == 0 && tag >> 16 > 6 {
            continue;
        }
        write_element(&mut body, *tag, e.vr, &e.value, &cs)
            .map_err(|m| format!("{} {}: {m}", tag_text(*tag), dict::keyword_for_tag(*tag)))?;
    }

    let mut out = Vec::with_capacity(132 + 12 + meta_bytes.len() + body.len());
    out.extend_from_slice(&[0u8; 128]);
    out.extend_from_slice(b"DICM");
    write_element(&mut out, 0x00020000, "UL", &SV::Int(meta_bytes.len() as i128), &Charset::Latin1)?;
    out.extend_from_slice(&meta_bytes);
    out.extend_from_slice(&body);
    Ok(out)
}

// ---------------------------------------------------------------------------
// ZIP
// ---------------------------------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *slot = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

/// MS-DOS time and date from "%Y%m%d" and "%H%M%S".
fn dos_time(date: &str, time: &str) -> (u16, u16) {
    let num = |s: &str, a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<u16>().ok());
    let (y, mo, d) = (num(date, 0, 4), num(date, 4, 6), num(date, 6, 8));
    let (h, mi, s) = (num(time, 0, 2), num(time, 2, 4), num(time, 4, 6));
    let dd = match (y, mo, d) {
        (Some(y), Some(mo), Some(d)) if y >= 1980 => ((y - 1980) << 9) | (mo << 5) | d,
        _ => (1 << 5) | 1,
    };
    let tt = match (h, mi, s) {
        (Some(h), Some(mi), Some(s)) => (h << 11) | (mi << 5) | (s / 2),
        _ => 0,
    };
    (tt, dd)
}

/// A deflated ZIP of the files.
pub fn zip(files: &[(String, Vec<u8>)], date: &str, time: &str) -> Result<Vec<u8>, String> {
    if files.len() > 0xFFFF {
        return Err(format!("{} files are more than a ZIP without ZIP64 can hold", files.len()));
    }
    let (tt, dd) = dos_time(date, time);
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let crc = crc32(data);
        let offset = out.len();
        if offset > u32::MAX as usize || packed.len() > u32::MAX as usize || data.len() > u32::MAX as usize {
            return Err("the ZIP would be larger than 4 GB".into());
        }
        let header = |sig: u32, central: bool| {
            let mut h = Vec::with_capacity(46 + name.len());
            h.extend_from_slice(&sig.to_le_bytes());
            if central {
                h.extend_from_slice(&20u16.to_le_bytes()); // made by
            }
            h.extend_from_slice(&20u16.to_le_bytes()); // needed
            h.extend_from_slice(&0u16.to_le_bytes()); // flags
            h.extend_from_slice(&8u16.to_le_bytes()); // deflate
            h.extend_from_slice(&tt.to_le_bytes());
            h.extend_from_slice(&dd.to_le_bytes());
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            if central {
                h.extend_from_slice(&0u16.to_le_bytes()); // comment
                h.extend_from_slice(&0u16.to_le_bytes()); // disk
                h.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
                h.extend_from_slice(&(0o100644u32 << 16).to_le_bytes()); // external attributes
                h.extend_from_slice(&(offset as u32).to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&header(0x0403_4B50, false));
        out.extend_from_slice(&packed);
        central.extend_from_slice(&header(0x0201_4B50, true));
    }
    let cd_offset = out.len();
    if cd_offset > u32::MAX as usize {
        return Err("the ZIP would be larger than 4 GB".into());
    }
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

/// The whole call from JSON text: the ZIP bytes and the notes.
pub fn generate_json(
    test_data_json: &str,
    fields_json: &str,
    acquisition_info_json: &str,
    seed: u64,
    study_date: &str,
    study_time: &str,
) -> Result<(Vec<u8>, Vec<String>), String> {
    let test_data = parse_json(test_data_json).map_err(|e| format!("test data: {e}"))?;
    let fields = parse_json(fields_json).map_err(|e| format!("field definitions: {e}"))?;
    let info = if acquisition_info_json.trim().is_empty() {
        J::Null
    } else {
        parse_json(acquisition_info_json).map_err(|e| format!("acquisition info: {e}"))?
    };
    let g = generate_files(&test_data, &fields, &info, seed, study_date, study_time)?;
    Ok((zip(&g.files, study_date, study_time)?, g.notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn uid_form() {
        let mut u = UidSource::new(1);
        let a = u.next_uid();
        assert_eq!(a.len(), 64);
        assert!(a.starts_with(UID_ROOT));
        assert_ne!(a, u.next_uid());
    }

    #[test]
    fn conversions() {
        assert_eq!(convert_for_vr(Some("DS"), &J::Int(2000)).unwrap(), J::Str("2000.0".into()));
        assert_eq!(convert_for_vr(Some("IS"), &J::Float(2.7)).unwrap(), J::Str("2".into()));
        assert!(matches!(convert_for_vr(Some("DS"), &J::List(vec![J::Str("x".into())])), Err(Fail::Py(_))));
    }

    #[test]
    fn one_file() {
        let (zip, notes) = generate_json(
            r#"[{"RepetitionTime": 2000, "MultibandFactor": 3}]"#,
            r#"[{"name": "RepetitionTime", "tag": "0018,0080", "vr": "DS"}, {"name": "MultibandFactor", "tag": ""}]"#,
            "null",
            7,
            "20261211",
            "101500",
        )
        .unwrap();
        assert!(notes.is_empty());
        assert_eq!(&zip[..4], b"PK\x03\x04");
    }
}
