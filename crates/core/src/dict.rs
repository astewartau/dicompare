//! pydicom's data dictionaries (generated from pydicom by
//! `scripts/gen_dicom_dict.py`), with pydicom's lookup rules.

use std::collections::HashMap;
use std::sync::OnceLock;

static PUBLIC_TXT: &str = include_str!("../data/public.txt");
static REPEATERS_TXT: &str = include_str!("../data/repeaters.txt");
static PRIVATE_TXT: &str = include_str!("../data/private.txt");

/// One dictionary entry as pydicom holds it: (VR, VM, name, retired, keyword).
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub vr: &'static str,
    pub vm: &'static str,
    pub name: &'static str,
    pub retired: &'static str,
    pub keyword: &'static str,
}

fn parse_entry(mut it: std::str::Split<'static, char>) -> Entry {
    let vr = it.next().unwrap();
    let keyword = it.next().unwrap_or("");
    let vm = it.next().unwrap_or("");
    let retired = it.next().unwrap_or("");
    let name = it.next().unwrap_or("");
    Entry { vr, vm, name, retired, keyword }
}

struct Tables {
    public: HashMap<u32, (&'static str, &'static str)>,
    /// The public dictionary in pydicom's order (by tag).
    public_list: Vec<(u32, Entry)>,
    public_full: HashMap<u32, Entry>,
    repeaters: Vec<(u32, u32, &'static str, &'static str)>,
    repeaters_full: Vec<Entry>,
    private: HashMap<&'static str, HashMap<&'static str, &'static str>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut public = HashMap::with_capacity(5100);
        let mut public_list = Vec::with_capacity(5100);
        let mut public_full = HashMap::with_capacity(5100);
        for line in PUBLIC_TXT.lines().filter(|l| !l.starts_with('#')) {
            let mut it = line.split('\t');
            let tag = u32::from_str_radix(it.next().unwrap(), 16).unwrap();
            let e = parse_entry(it);
            public.insert(tag, (e.vr, e.keyword));
            public_list.push((tag, e));
            public_full.insert(tag, e);
        }
        let mut repeaters = Vec::new();
        let mut repeaters_full = Vec::new();
        for line in REPEATERS_TXT.lines().filter(|l| !l.starts_with('#')) {
            let mut it = line.split('\t');
            let mask = it.next().unwrap();
            let e = parse_entry(it);
            let m1 = u32::from_str_radix(&mask.replace('x', "0"), 16).unwrap();
            let m2s: String = mask.chars().map(|c| if c == 'x' { '0' } else { 'F' }).collect();
            let m2 = u32::from_str_radix(&m2s, 16).unwrap();
            repeaters.push((m1, m2, e.vr, e.keyword));
            repeaters_full.push(e);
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
        Tables { public, public_list, public_full, repeaters, repeaters_full, private }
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

/// `tag_for_keyword(keyword)`: pydicom's keyword table, built from the
/// public dictionary in its order (a keyword used twice, as the empty one is,
/// maps to its last tag).
pub fn tag_for_keyword(kw: &str) -> Option<u32> {
    static K: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    K.get_or_init(|| tables().public_list.iter().map(|(t, e)| (e.keyword, *t)).collect())
        .get(kw)
        .copied()
}

/// `get_entry(tag)`: the full entry from the public dictionary, else (for
/// non-private tags) the first matching repeating-group entry.
pub fn get_entry(tag: u32) -> Option<Entry> {
    let t = tables();
    if let Some(e) = t.public_full.get(&tag) {
        return Some(*e);
    }
    if !is_private(tag) {
        for (i, (m1, m2, _, _)) in t.repeaters.iter().enumerate() {
            if (tag ^ m1) & m2 == 0 {
                return Some(t.repeaters_full[i]);
            }
        }
    }
    None
}

/// The public dictionary in pydicom's iteration order.
pub fn public_entries() -> &'static [(u32, Entry)] {
    &tables().public_list
}

/// Why pydicom's `Tag((group, element))` refuses a pair.
#[derive(Debug, Clone, PartialEq)]
pub enum TagError {
    /// OverflowError: a part above 0xFFFF.
    Overflow(String),
    /// ValueError: a negative part.
    Negative(String),
}

/// `Tag((group, element))` as pydicom 2.4 builds it from two ints.
pub fn tag_from_pair(group: i128, element: i128) -> Result<u32, TagError> {
    if group > 0xFFFF || element > 0xFFFF {
        return Err(TagError::Overflow(format!(
            "Unable to create an element tag from '({group}, {element})': the group and element values are limited to a maximum of 2-bytes each"
        )));
    }
    let long = (group << 16) | element;
    if long < 0 {
        return Err(TagError::Negative(format!("Unable to create an element tag from '{long}': tags must be positive")));
    }
    Ok(long as u32)
}
