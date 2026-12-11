//! Siemens CSA image header, read as nibabel's `csareader.read` reads it.

use crate::py;
use crate::reader::{skip, R};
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
        return skip("CSA header truncated");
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
    let csa2 = n >= 4 && &b[..4] == b"SV10";
    let mut ptr = if csa2 { 8usize } else { 0 };
    let n_tags = i32_at(b, ptr)? as u32;
    i32_at(b, ptr + 4)?;
    ptr += 8; // n_tags, check
    if !(n_tags > 0 && n_tags <= 1000) {
        return skip("CSA header tag count");
    }
    // CSA1 item lengths are offset by the item count of tag 1 (nibabel; its
    // tag 0 cannot have items, as the count is only set at tag 1).
    let mut tag0_n_items: Option<i32> = None;
    let mut out = Csa::new();
    for tag_no in 0..n_tags {
        if ptr + 84 > n {
            return skip("CSA header truncated");
        }
        let name = nt_str(&b[ptr..ptr + 64]);
        let vm = i32_at(b, ptr + 64)?;
        let vr = nt_str(&b[ptr + 68..ptr + 72]);
        let n_items = i32_at(b, ptr + 76)?;
        ptr += 84;
        let mut n_values = if vm == 0 { n_items } else { vm };
        if tag_no == 1 {
            tag0_n_items = Some(n_items);
        }
        let conv = match vr.as_deref() {
            Some("FL") | Some("FD") | Some("DS") => Some('f'),
            Some("SS") | Some("US") | Some("SL") | Some("UL") | Some("IS") => Some('i'),
            _ => None,
        };
        if n_items > 1000 {
            return skip("CSA header item count");
        }
        let mut items = Vec::new();
        for item_no in 0..n_items.max(0) {
            let x1 = i32_at(b, ptr + 4)?;
            if ptr + 16 > n {
                return skip("CSA header truncated");
            }
            ptr += 16;
            let item_len = if csa2 {
                if (ptr as i64 + x1 as i64) > n as i64 {
                    return skip("Item is too long, aborting read");
                }
                x1
            } else {
                let Some(t0) = tag0_n_items else {
                    return skip("cannot access local variable 'tag0_n_items'");
                };
                let x0 = i32_at(b, ptr - 16)?;
                let len = x0 - t0;
                if len < 0 || (ptr as i64 + len as i64) > n as i64 {
                    if item_no < vm {
                        items.push(Item::Str(String::new()));
                    }
                    break;
                }
                len
            };
            if item_no >= n_values {
                if item_len != 0 {
                    return skip("CSA assertion");
                }
                continue;
            }
            if item_len < 0 {
                return skip("not supported: negative item length in the Siemens CSA header");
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
                        None => return skip("CSA numeric item"),
                    };
                    if k == 'f' {
                        match py::parse_float(&t) {
                            py::Parsed::Ok(f) => Item::Float(f),
                            _ => return skip("CSA float item"),
                        }
                    } else {
                        match py::parse_int(&t) {
                            py::Parsed::Ok(i) => Item::Int(i),
                            _ => return skip("CSA int item"),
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
