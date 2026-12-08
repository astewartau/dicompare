//! pydicom's data dictionaries (generated from pydicom by
//! `scripts/gen_dicom_dict.py`), with pydicom's lookup rules.

use std::collections::HashMap;
use std::sync::OnceLock;

static PUBLIC_TXT: &str = include_str!("../data/public.txt");
static REPEATERS_TXT: &str = include_str!("../data/repeaters.txt");
static PRIVATE_TXT: &str = include_str!("../data/private.txt");

struct Tables {
    public: HashMap<u32, (&'static str, &'static str)>,
    repeaters: Vec<(u32, u32, &'static str, &'static str)>,
    private: HashMap<&'static str, HashMap<&'static str, &'static str>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut public = HashMap::with_capacity(5100);
        for line in PUBLIC_TXT.lines().filter(|l| !l.starts_with('#')) {
            let mut it = line.split('\t');
            let tag = u32::from_str_radix(it.next().unwrap(), 16).unwrap();
            let vr = it.next().unwrap();
            let kw = it.next().unwrap_or("");
            public.insert(tag, (vr, kw));
        }
        let mut repeaters = Vec::new();
        for line in REPEATERS_TXT.lines().filter(|l| !l.starts_with('#')) {
            let mut it = line.split('\t');
            let mask = it.next().unwrap();
            let vr = it.next().unwrap();
            let kw = it.next().unwrap_or("");
            let m1 = u32::from_str_radix(&mask.replace('x', "0"), 16).unwrap();
            let m2s: String = mask.chars().map(|c| if c == 'x' { '0' } else { 'F' }).collect();
            let m2 = u32::from_str_radix(&m2s, 16).unwrap();
            repeaters.push((m1, m2, vr, kw));
        }
        let mut private: HashMap<&'static str, HashMap<&'static str, &'static str>> = HashMap::new();
        let mut current: Option<&'static str> = None;
        for line in PRIVATE_TXT.lines().filter(|l| !l.starts_with('#')) {
            if let Some(c) = line.strip_prefix('@') {
                current = Some(c);
                private.entry(c).or_default();
            } else if let Some(c) = current {
                let (k, vr) = line.split_once('\t').unwrap();
                private.get_mut(c).unwrap().insert(k, vr);
            }
        }
        Tables { public, repeaters, private }
    })
}

pub fn is_private(tag: u32) -> bool {
    (tag >> 16) % 2 == 1
}

pub fn is_private_creator(tag: u32) -> bool {
    is_private(tag) && (0x10..0x100).contains(&(tag & 0xffff))
}

/// `get_entry(tag)` → (VR, keyword): public dictionary, then repeaters for
/// non-private tags.
pub fn entry(tag: u32) -> Option<(&'static str, &'static str)> {
    let t = tables();
    if let Some(e) = t.public.get(&tag) {
        return Some(*e);
    }
    if !is_private(tag) {
        for (m1, m2, vr, kw) in &t.repeaters {
            if (tag ^ m1) & m2 == 0 {
                return Some((vr, kw));
            }
        }
    }
    None
}

/// `dictionary_VR(tag)`.
pub fn dictionary_vr(tag: u32) -> Option<&'static str> {
    entry(tag).map(|e| e.0)
}

/// `DataElement.keyword`: the public dictionary only (no repeaters).
pub fn element_keyword(tag: u32) -> Option<&'static str> {
    tables().public.get(&tag).map(|e| e.1)
}

/// `keyword_for_tag(tag)` (used by `Dataset.dir()`): public or repeaters.
pub fn keyword_for_tag(tag: u32) -> &'static str {
    entry(tag).map(|e| e.1).unwrap_or("")
}

/// Whether `getattr(ds, keyword)` can find a tag (pydicom's keyword table
/// holds public keywords only, so repeater keywords are not found).
pub fn keyword_is_public(tag: u32) -> bool {
    tables().public.contains_key(&tag)
}

/// `private_dictionary_VR(tag, creator)`.
pub fn private_vr(tag: u32, creator: &str) -> Option<&'static str> {
    let d = tables().private.get(creator)?;
    let g = format!("{:04x}", tag >> 16);
    let e = format!("{:04x}", tag & 0xffff);
    let keys = [format!("{g}{e}"), format!("{g}xx{}", &e[2..]), format!("{}xxxx{}", &g[..2], &e[2..])];
    keys.iter().find_map(|k| d.get(k.as_str()).copied())
}

/// The tag for a public keyword (only used for a few fixed keywords).
pub fn tag_for_keyword(kw: &str) -> Option<u32> {
    static K: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    K.get_or_init(|| tables().public.iter().map(|(t, (_, k))| (*k, *t)).collect())
        .get(kw)
        .copied()
}
