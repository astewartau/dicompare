//! Siemens CSA image header, read as nibabel's `csareader.read` reads it.

use crate::py;
use crate::reader::{fb, R};
use std::collections::HashMap;

#[derive(Debug, Clone)]
pub enum Item {
    Str(String),
    Int(i128),
    Float(f64),
    /// nibabel keeps an item without a NUL as bytes
    Bytes(Vec<u8>),
}

/// Tag name to items (names nibabel keys as bytes are left out: dicompare
/// never finds them).
pub type Csa = HashMap<String, Vec<Item>>;

fn i32_at(b: &[u8], p: usize) -> R<i32> {
    if p + 4 > b.len() {
        return fb("CSA header truncated");
    }
    Ok(i32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]))
}

/// nibabel's `nt_str`: up to the first NUL as latin-1 text, or None when there
/// is no NUL (nibabel then keeps bytes).
fn nt_str(b: &[u8]) -> Option<String> {
    b.iter().position(|&c| c == 0).map(|z| b[..z].iter().map(|&c| c as char).collect())
}

pub fn read(b: &[u8]) -> R<Csa> {
    let n = b.len();
    if n < 4 || &b[..4] != b"SV10" {
        return fb("CSA1 header");
    }
    let mut ptr = 8usize;
    let n_tags = i32_at(b, ptr)? as u32;
    ptr += 8; // n_tags, check
    if !(n_tags > 0 && n_tags <= 1000) {
        return fb("CSA header tag count");
    }
    let mut out = Csa::new();
    for _ in 0..n_tags {
        if ptr + 84 > n {
            return fb("CSA header truncated");
        }
        let name = nt_str(&b[ptr..ptr + 64]);
        let vm = i32_at(b, ptr + 64)?;
        let vr = nt_str(&b[ptr + 68..ptr + 72]);
        let n_items = i32_at(b, ptr + 76)?;
        ptr += 84;
        let mut n_values = if vm == 0 { n_items } else { vm };
        let conv = match vr.as_deref() {
            Some("FL") | Some("FD") | Some("DS") => Some('f'),
            Some("SS") | Some("US") | Some("SL") | Some("UL") | Some("IS") => Some('i'),
            _ => None,
        };
        if n_items > 1000 {
            return fb("CSA header item count");
        }
        let mut items = Vec::new();
        for item_no in 0..n_items.max(0) {
            let x1 = i32_at(b, ptr + 4)?;
            if ptr + 16 > n {
                return fb("CSA header truncated");
            }
            ptr += 16;
            let item_len = x1;
            if (ptr as i64 + item_len as i64) > n as i64 {
                return fb("CSA item too long");
            }
            if item_no >= n_values {
                if item_len != 0 {
                    return fb("CSA assertion");
                }
                continue;
            }
            if item_len < 0 {
                return fb("CSA negative item length");
            }
            let raw = &b[ptr..ptr + item_len as usize];
            ptr += item_len as usize;
            let text = nt_str(raw);
            let item = match conv {
                Some(_) if item_len == 0 => {
                    n_values = item_no;
                    continue;
                }
                Some(k) => {
                    // float()/int() of the str, or of the bytes when there is no NUL
                    let t = match &text {
                        Some(t) => t.clone(),
                        None if raw.is_ascii() => raw.iter().map(|&c| c as char).collect(),
                        None => return fb("CSA numeric item"),
                    };
                    if k == 'f' {
                        match py::parse_float(&t) {
                            py::Parsed::Ok(f) => Item::Float(f),
                            _ => return fb("CSA float item"),
                        }
                    } else {
                        match py::parse_int(&t) {
                            py::Parsed::Ok(i) => Item::Int(i),
                            _ => return fb("CSA int item"),
                        }
                    }
                }
                None => match text {
                    Some(t) => Item::Str(t),
                    None => Item::Bytes(raw.to_vec()),
                },
            };
            items.push(item);
            let plus4 = item_len % 4;
            if plus4 != 0 {
                ptr += (4 - plus4) as usize;
            }
        }
        if let Some(name) = name {
            out.insert(name, items);
        }
    }
    Ok(out)
}
