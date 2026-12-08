//! Text decoding as pydicom does it (`pydicom.charset`): DICOM character
//! sets mapped to Python codecs, ISO 2022 escape sequences split into
//! fragments, and Python's codecs reproduced from tables generated from them
//! (`scripts/gen_charsets.py`).

use std::sync::OnceLock;

/// Why a decode did not give a string.
#[derive(Debug)]
pub enum DecErr {
    /// Python raises UnicodeError (pydicom then decodes with replacement characters).
    Invalid,
    /// Not reproduced here (the caller falls back).
    Unsupported(String),
}

/// pydicom's `default_encoding`.
pub const DEFAULT: &str = "iso8859";

/// pydicom's `python_encoding` (DICOM defined term -> Python codec name).
pub fn python_encoding(term: &str) -> Option<&'static str> {
    Some(match term {
        "" | "ISO_IR 6" | "ISO 2022 IR 6" => "iso8859",
        "ISO_IR 13" | "ISO 2022 IR 13" => "shift_jis",
        "ISO_IR 100" | "ISO 2022 IR 100" => "latin_1",
        "ISO_IR 101" | "ISO 2022 IR 101" => "iso8859_2",
        "ISO_IR 109" | "ISO 2022 IR 109" => "iso8859_3",
        "ISO_IR 110" | "ISO 2022 IR 110" => "iso8859_4",
        "ISO_IR 126" | "ISO 2022 IR 126" => "iso_ir_126",
        "ISO_IR 127" | "ISO 2022 IR 127" => "iso_ir_127",
        "ISO_IR 138" | "ISO 2022 IR 138" => "iso_ir_138",
        "ISO_IR 144" | "ISO 2022 IR 144" => "iso_ir_144",
        "ISO_IR 148" | "ISO 2022 IR 148" => "iso_ir_148",
        "ISO_IR 166" | "ISO 2022 IR 166" => "iso_ir_166",
        "ISO 2022 IR 87" => "iso2022_jp",
        "ISO 2022 IR 149" => "euc_kr",
        "ISO 2022 IR 159" => "iso2022_jp_2",
        "ISO 2022 IR 58" => "iso_ir_58",
        "ISO_IR 192" => "UTF8",
        "GB18030" => "GB18030",
        "ISO 2022 GBK" | "GBK" => "GBK",
        "ISO 2022 58" => "GB2312",
        _ => return None,
    })
}

const STAND_ALONE: &[&str] = &["ISO_IR 192", "GBK", "GB18030"];

/// pydicom's `convert_encodings` for the terms of (0008,0005).
pub fn convert_encodings(terms: &[String]) -> Result<Vec<String>, DecErr> {
    let mut terms: Vec<String> = if terms.is_empty() { vec![String::new()] } else { terms.to_vec() };
    if terms.len() > 1 && terms[0].is_empty() {
        terms[0] = "ISO_IR 6".into();
    }
    let mut py: Vec<String> = Vec::new();
    for t in &terms {
        let e = match python_encoding(t) {
            Some(e) => e.to_string(),
            None => corrected(t)?,
        };
        py.push(e);
    }
    if terms.len() > 1 {
        if STAND_ALONE.contains(&terms[0].as_str()) {
            py.truncate(1);
        } else {
            for i in (1..terms.len()).rev() {
                if STAND_ALONE.contains(&terms[i].as_str()) {
                    py.remove(i);
                }
            }
        }
    }
    Ok(py)
}

/// `_python_encoding_for_corrected_encoding`, for the patterns pydicom
/// patches; other unknown names would need Python's codec registry.
fn corrected(term: &str) -> Result<String, DecErr> {
    let b = term.as_bytes();
    let patched = if term.len() >= 6 && term.starts_with("ISO") && b[3] != b'_' && &term[4..6] == "IR" {
        Some(format!("ISO_IR{}", &term[6..]))
    } else if term.len() >= 12
        && term.starts_with("ISO")
        && &term[4..8] == "2022"
        && &term[9..11] == "IR"
        && !term.starts_with("ISO 2022 IR ")
    {
        Some(format!("ISO 2022 IR {}", &term[12..]))
    } else {
        None
    };
    match patched {
        Some(p) => Ok(python_encoding(&p).unwrap_or(DEFAULT).to_string()),
        None => Err(DecErr::Unsupported(format!("character set {term}"))),
    }
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

struct Two {
    lead: (u8, u8),
    trail: (u8, u8),
    cells: Vec<u16>,
}

impl Two {
    fn parse(b: &[u8]) -> Two {
        let cells = b[4..].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        Two { lead: (b[0], b[1]), trail: (b[2], b[3]), cells }
    }
    fn get(&self, a: u8, b: u8) -> Option<char> {
        if a < self.lead.0 || a > self.lead.1 || b < self.trail.0 || b > self.trail.1 {
            return None;
        }
        let w = (self.trail.1 - self.trail.0) as usize + 1;
        let v = self.cells[(a - self.lead.0) as usize * w + (b - self.trail.0) as usize];
        if v == 0xFFFF {
            None
        } else {
            char::from_u32(v as u32)
        }
    }
}

fn one(b: &[u8]) -> Vec<Option<char>> {
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            let v = u32::from_le_bytes(*c);
            if v == u32::MAX {
                None
            } else {
                char::from_u32(v)
            }
        })
        .collect()
}

macro_rules! table {
    ($name:ident, $ty:ty, $init:expr) => {
        fn $name() -> &'static $ty {
            static T: OnceLock<$ty> = OnceLock::new();
            T.get_or_init(|| $init)
        }
    };
}

macro_rules! cs {
    ($f:literal) => {
        include_bytes!(concat!("../data/charsets/", $f))
    };
}

table!(t_8859_2, Vec<Option<char>>, one(cs!("iso8859_2.1")));
table!(t_8859_3, Vec<Option<char>>, one(cs!("iso8859_3.1")));
table!(t_8859_4, Vec<Option<char>>, one(cs!("iso8859_4.1")));
table!(t_126, Vec<Option<char>>, one(cs!("iso_ir_126.1")));
table!(t_127, Vec<Option<char>>, one(cs!("iso_ir_127.1")));
table!(t_138, Vec<Option<char>>, one(cs!("iso_ir_138.1")));
table!(t_144, Vec<Option<char>>, one(cs!("iso_ir_144.1")));
table!(t_148, Vec<Option<char>>, one(cs!("iso_ir_148.1")));
table!(t_166, Vec<Option<char>>, one(cs!("iso_ir_166.1")));
table!(t_sjis1, Vec<Option<char>>, one(cs!("shift_jis.1")));
table!(t_sjis2, Two, Two::parse(cs!("shift_jis.2")));
table!(t_euckr1, Vec<Option<char>>, one(cs!("euc_kr.1")));
table!(t_euckr2, Two, Two::parse(cs!("euc_kr.2")));
table!(t_gb2312_1, Vec<Option<char>>, one(cs!("gb2312.1")));
table!(t_gb2312_2, Two, Two::parse(cs!("gb2312.2")));
table!(t_gbk1, Vec<Option<char>>, one(cs!("gbk.1")));
table!(t_gbk2, Two, Two::parse(cs!("gbk.2")));
table!(t_gb18030_1, Vec<Option<char>>, one(cs!("gb18030.1")));
table!(t_gb18030_2, Two, Two::parse(cs!("gb18030.2")));
table!(t_jis0208, Two, Two::parse(cs!("jisx0208.2")));
table!(t_jis0212, Two, Two::parse(cs!("jisx0212.2")));
table!(
    t_gb18030_4,
    Vec<(u32, u32, u32)>,
    cs!("gb18030.4")
        .chunks_exact(12)
        .map(|c| {
            let u = |i: usize| u32::from_le_bytes([c[i], c[i + 1], c[i + 2], c[i + 3]]);
            (u(0), u(4), u(8))
        })
        .collect()
);

fn single_table(codec: &str) -> Option<&'static Vec<Option<char>>> {
    Some(match codec {
        "iso8859_2" => t_8859_2(),
        "iso8859_3" => t_8859_3(),
        "iso8859_4" => t_8859_4(),
        "iso_ir_126" => t_126(),
        "iso_ir_127" => t_127(),
        "iso_ir_138" => t_138(),
        "iso_ir_144" => t_144(),
        "iso_ir_148" => t_148(),
        "iso_ir_166" => t_166(),
        _ => return None,
    })
}

fn multi_tables(codec: &str) -> Option<(&'static Vec<Option<char>>, &'static Two, bool)> {
    Some(match codec {
        "shift_jis" => (t_sjis1(), t_sjis2(), false),
        "euc_kr" => (t_euckr1(), t_euckr2(), false),
        "iso_ir_58" | "GB2312" => (t_gb2312_1(), t_gb2312_2(), false),
        "GBK" => (t_gbk1(), t_gbk2(), false),
        "GB18030" => (t_gb18030_1(), t_gb18030_2(), true),
        _ => return None,
    })
}

fn gb18030_four(b: &[u8]) -> Option<char> {
    let (b1, b2, b3, b4) = (b[0] as u32, b[1] as u32, b[2] as u32, b[3] as u32);
    if !(0x30..=0x39).contains(&b2) || !(0x81..=0xFE).contains(&b3) || !(0x30..=0x39).contains(&b4) {
        return None;
    }
    if (0x81..=0x84).contains(&b1) {
        let idx = (((b1 - 0x81) * 10 + (b2 - 0x30)) * 126 + (b3 - 0x81)) * 10 + (b4 - 0x30);
        for &(start, cp, len) in t_gb18030_4() {
            if idx >= start && idx < start + len {
                return char::from_u32(cp + idx - start);
            }
        }
        return None;
    }
    if (0x90..=0xE3).contains(&b1) {
        let lin = (((b1 - 0x90) * 10 + (b2 - 0x30)) * 126 + (b3 - 0x81)) * 10 + (b4 - 0x30);
        let cp = 0x10000 + lin;
        return if cp <= 0x10FFFF { char::from_u32(cp) } else { None };
    }
    None
}

fn decode_multi(b: &[u8], one: &[Option<char>], two: &Two, four: bool) -> Result<String, DecErr> {
    let mut s = String::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if let Some(c) = one[b[i] as usize] {
            s.push(c);
            i += 1;
            continue;
        }
        if i + 1 < b.len() {
            if let Some(c) = two.get(b[i], b[i + 1]) {
                s.push(c);
                i += 2;
                continue;
            }
            if four && i + 3 < b.len() {
                if let Some(c) = gb18030_four(&b[i..i + 4]) {
                    s.push(c);
                    i += 4;
                    continue;
                }
            }
        }
        return Err(DecErr::Invalid);
    }
    Ok(s)
}

/// Python's iso2022_jp / iso2022_jp_2 decoder for the designations pydicom
/// uses (ASCII, JIS X 0201 Roman, JIS X 0208, and JIS X 0212 for jp_2).
fn decode_iso2022(b: &[u8], jp2: bool) -> Result<String, DecErr> {
    #[derive(Clone, Copy, PartialEq)]
    enum M {
        Ascii,
        Roman,
        J208,
        J212,
    }
    let mut m = M::Ascii;
    let mut s = String::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == 0x1b {
            let rest = &b[i..];
            let (nm, n) = if rest.starts_with(b"\x1b(B") {
                (M::Ascii, 3)
            } else if rest.starts_with(b"\x1b(J") {
                (M::Roman, 3)
            } else if rest.starts_with(b"\x1b$B") || rest.starts_with(b"\x1b$@") {
                (M::J208, 3)
            } else if jp2 && rest.starts_with(b"\x1b$(D") {
                (M::J212, 4)
            } else {
                return Err(DecErr::Unsupported("ISO 2022 escape sequence".into()));
            };
            m = nm;
            i += n;
            continue;
        }
        if c >= 0x80 {
            return Err(DecErr::Invalid);
        }
        match m {
            M::Ascii => {
                s.push(c as char);
                i += 1;
            }
            M::Roman => {
                s.push(match c {
                    0x5c => '\u{a5}',
                    0x7e => '\u{203e}',
                    _ => c as char,
                });
                i += 1;
            }
            M::J208 | M::J212 => {
                if !(0x21..=0x7e).contains(&c) {
                    return Err(DecErr::Unsupported("control byte in ISO 2022 two-byte mode".into()));
                }
                if i + 1 >= b.len() {
                    return Err(DecErr::Invalid);
                }
                let t = if m == M::J208 { t_jis0208() } else { t_jis0212() };
                match t.get(c, b[i + 1]) {
                    Some(ch) => s.push(ch),
                    None => return Err(DecErr::Invalid),
                }
                i += 2;
            }
        }
    }
    Ok(s)
}

/// `bytes.decode(codec)` (strict).
pub fn decode(b: &[u8], codec: &str) -> Result<String, DecErr> {
    match codec {
        "iso8859" | "latin_1" => Ok(b.iter().map(|&c| c as char).collect()),
        "UTF8" => String::from_utf8(b.to_vec()).map_err(|_| DecErr::Invalid),
        "iso2022_jp" => decode_iso2022(b, false),
        "iso2022_jp_2" => decode_iso2022(b, true),
        _ => {
            if let Some(t) = single_table(codec) {
                let mut s = String::with_capacity(b.len());
                for &c in b {
                    s.push(t[c as usize].ok_or(DecErr::Invalid)?);
                }
                return Ok(s);
            }
            if let Some((o, t, f)) = multi_tables(codec) {
                return decode_multi(b, o, t, f);
            }
            Err(DecErr::Unsupported(format!("codec {codec}")))
        }
    }
}

/// `bytes.decode(codec, errors='replace')`, for the codecs where Python's
/// replacement is simple to reproduce.
pub fn decode_replace(b: &[u8], codec: &str) -> Result<String, DecErr> {
    match codec {
        "iso8859" | "latin_1" => Ok(b.iter().map(|&c| c as char).collect()),
        "UTF8" => Ok(String::from_utf8_lossy(b).into_owned()),
        _ => match single_table(codec) {
            Some(t) => Ok(b.iter().map(|&c| t[c as usize].unwrap_or('\u{fffd}')).collect()),
            None => Err(DecErr::Unsupported(format!("replacement decoding with {codec}"))),
        },
    }
}

const ESC: u8 = 0x1b;
const HANDLED: &[&str] = &["iso2022_jp", "iso2022_jp_2", "iso_ir_58"];

fn code_to_encoding(seq: &[u8]) -> &'static str {
    match seq {
        b"\x1b(B" => DEFAULT,
        b"\x1b-A" => "latin_1",
        b"\x1b)I" | b"\x1b(J" => "shift_jis",
        b"\x1b$B" => "iso2022_jp",
        b"\x1b-B" => "iso8859_2",
        b"\x1b-C" => "iso8859_3",
        b"\x1b-D" => "iso8859_4",
        b"\x1b-F" => "iso_ir_126",
        b"\x1b-G" => "iso_ir_127",
        b"\x1b-H" => "iso_ir_138",
        b"\x1b-L" => "iso_ir_144",
        b"\x1b-M" => "iso_ir_148",
        b"\x1b-T" => "iso_ir_166",
        b"\x1b$)C" => "euc_kr",
        b"\x1b$(D" => "iso2022_jp_2",
        b"\x1b$)A" => "iso_ir_58",
        _ => "",
    }
}

fn decode_or_replace(b: &[u8], codec: &str, enc0: &str) -> Result<String, DecErr> {
    match decode(b, codec) {
        Ok(s) => Ok(s),
        Err(DecErr::Invalid) => decode_replace(b, enc0),
        Err(e) => Err(e),
    }
}

fn escaped_fragment(f: &[u8], encodings: &[String], delims: &[u8]) -> Result<String, DecErr> {
    let n = if f.starts_with(b"\x1b$(") || f.starts_with(b"\x1b$)") { 4 } else { 3 };
    let enc = code_to_encoding(&f[..n.min(f.len())]);
    if (!enc.is_empty() && encodings.iter().any(|e| e == enc)) || enc == DEFAULT {
        if HANDLED.contains(&enc) {
            return decode(f, enc);
        }
        let body = &f[n.min(f.len())..];
        return match body.iter().position(|c| delims.contains(c)) {
            Some(i) => Ok(decode(&body[..i], enc)? + &decode(&body[i..], &encodings[0])?),
            None => decode(body, enc),
        };
    }
    decode_replace(f, &encodings[0])
}

/// pydicom's `decode_bytes(value, encodings, delimiters)`.
pub fn decode_bytes(value: &[u8], encodings: &[String], delims: &[u8]) -> Result<String, DecErr> {
    let enc0 = encodings[0].as_str();
    if !value.contains(&ESC) {
        return decode_or_replace(value, enc0, enc0);
    }
    let mut out = String::new();
    let mut i = 0;
    while i < value.len() {
        let start = i;
        i += 1;
        while i < value.len() && value[i] != ESC {
            i += 1;
        }
        let frag = &value[start..i];
        let r = if frag[0] == ESC {
            match escaped_fragment(frag, encodings, delims) {
                Err(DecErr::Invalid) => decode_replace(frag, enc0),
                other => other,
            }
        } else {
            decode_or_replace(frag, enc0, enc0)
        }?;
        out.push_str(&r);
    }
    Ok(out)
}
