//! Python values as the validation code sees them: schema values (lists,
//! numbers as floats after `normalize_numeric_values`) and data cells (lists
//! as tuples after `make_hashable`), with Python's `==`, `str()` and
//! `repr()`, so messages read as they always have.

use crate::py;
use crate::value::V;

#[derive(Debug, Clone)]
pub enum P {
    None,
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<P>),
    Tuple(Vec<P>),
}

impl P {
    /// A data cell: lists become tuples (`make_hashable`), missing becomes NaN
    /// (as a pandas column holds it).
    pub fn cell(v: &V) -> P {
        match v {
            V::None => P::Float(f64::NAN),
            V::Str(s) => P::Str(s.clone()),
            V::Int(i) => P::Int(*i),
            V::Float(f) => P::Float(*f),
            V::List(l) => P::Tuple(l.iter().map(P::inner).collect()),
            V::Dict(d) => P::Tuple(
                d.iter()
                    .map(|(k, x)| P::Tuple(vec![P::Str(k.clone()), P::inner(x)]))
                    .collect(),
            ),
        }
    }

    /// Inside a tuple None stays None.
    fn inner(v: &V) -> P {
        match v {
            V::None => P::None,
            other => P::cell(other),
        }
    }

    /// A schema value after `normalize_numeric_values` (numbers and booleans
    /// become floats).
    pub fn schema(v: &serde_json::Value) -> P {
        use serde_json::Value as J;
        match v {
            J::Null => P::None,
            J::Bool(b) => P::Float(if *b { 1.0 } else { 0.0 }),
            J::Number(n) => P::Float(n.as_f64().unwrap_or(f64::NAN)),
            J::String(s) => P::Str(s.clone()),
            J::Array(a) => P::List(a.iter().map(P::schema).collect()),
            J::Object(o) => P::List(
                o.iter()
                    .map(|(k, x)| P::Tuple(vec![P::Str(k.clone()), P::schema(x)]))
                    .collect(),
            ),
        }
    }

    pub fn is_num(&self) -> bool {
        matches!(self, P::Int(_) | P::Float(_))
    }

    pub fn is_seq(&self) -> bool {
        matches!(self, P::List(_) | P::Tuple(_))
    }

    pub fn items(&self) -> &[P] {
        match self {
            P::List(l) | P::Tuple(l) => l,
            _ => &[],
        }
    }

    pub fn num(&self) -> f64 {
        match self {
            P::Int(i) => *i as f64,
            P::Float(f) => *f,
            _ => f64::NAN,
        }
    }

    pub fn is_nan(&self) -> bool {
        matches!(self, P::Float(f) if f.is_nan())
    }

    /// Empty for the validator: missing, NaN, blank text or an empty list.
    pub fn is_empty(&self) -> bool {
        match self {
            P::None => true,
            P::Float(f) => f.is_nan(),
            P::Str(s) => py::strip(s).is_empty(),
            P::List(l) | P::Tuple(l) => l.is_empty(),
            P::Int(_) => false,
        }
    }

    /// The value as JSON (`make_json_serializable`: NaN becomes null).
    pub fn json(&self) -> serde_json::Value {
        use serde_json::Value as J;
        match self {
            P::None => J::Null,
            P::Int(i) => {
                if let Ok(x) = i64::try_from(*i) {
                    J::from(x)
                } else {
                    J::from(*i as f64)
                }
            }
            P::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
            P::Str(s) => J::String(s.clone()),
            P::List(l) | P::Tuple(l) => J::Array(l.iter().map(P::json).collect()),
        }
    }
}

/// `str(x)`
pub fn str_of(p: &P) -> String {
    match p {
        P::Str(s) => s.clone(),
        other => repr(other),
    }
}

/// `repr(x)`
pub fn repr(p: &P) -> String {
    match p {
        P::None => "None".into(),
        P::Int(i) => i.to_string(),
        P::Float(f) => py::float_repr(*f),
        P::Str(s) => py::str_repr(s),
        P::List(l) => format!("[{}]", l.iter().map(repr).collect::<Vec<_>>().join(", ")),
        P::Tuple(l) => {
            if l.len() == 1 {
                format!("({},)", repr(&l[0]))
            } else {
                format!("({})", l.iter().map(repr).collect::<Vec<_>>().join(", "))
            }
        }
    }
}

/// `str(list_of_values)`
pub fn list_repr(items: &[P]) -> String {
    repr(&P::List(items.to_vec()))
}

/// Python `a == b`.
pub fn eq(a: &P, b: &P) -> bool {
    match (a, b) {
        (P::None, P::None) => true,
        (P::Int(x), P::Int(y)) => x == y,
        (x, y) if x.is_num() && y.is_num() => x.num() == y.num(),
        (P::Str(x), P::Str(y)) => x == y,
        (P::List(x), P::List(y)) | (P::Tuple(x), P::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| eq(p, q))
        }
        _ => false,
    }
}

/// `x in seq` (identity first, then `==`, as CPython; NaN is in a list
/// holding that same NaN object, which only happens for the same cell).
pub fn contains(seq: &[P], x: &P) -> bool {
    seq.iter().any(|y| eq(y, x))
}
