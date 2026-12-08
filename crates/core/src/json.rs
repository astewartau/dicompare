//! Rows as JSON text that Python's `json.loads` turns back into exactly the
//! same values: floats always carry a decimal point or exponent (so they stay
//! floats), NaN and infinities use Python's NaN/Infinity tokens.

use crate::py;
use crate::value::{Row, V};

pub fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn write_value(out: &mut String, v: &V) {
    match v {
        V::None => out.push_str("null"),
        V::Str(s) => write_str(out, s),
        V::Int(i) => out.push_str(&i.to_string()),
        V::Float(f) => {
            if f.is_nan() {
                out.push_str("NaN");
            } else if f.is_infinite() {
                out.push_str(if *f > 0.0 { "Infinity" } else { "-Infinity" });
            } else {
                out.push_str(&py::float_repr(*f));
            }
        }
        V::List(l) => {
            out.push('[');
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, x);
            }
            out.push(']');
        }
        V::Dict(d) => write_row(out, d),
    }
}

pub fn write_row(out: &mut String, r: &Row) {
    out.push('{');
    for (i, (k, v)) in r.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_str(out, k);
        out.push(':');
        write_value(out, v);
    }
    out.push('}');
}
