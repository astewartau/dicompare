//! Reading a DICOM file's header the way pydicom 2.4 reads it
//! (`dcmread(..., stop_before_pixels=True)`), and converting element values
//! the way pydicom does when they are accessed.
//!
//! Anything pydicom would handle in a way this reader does not reproduce
//! exactly is reported as [`Stop::Fallback`]: the caller then lets pydicom
//! read that file. [`Stop::NeedMore`] asks for a longer head of the file.

use crate::dict;
use crate::py;

/// Why reading stopped without a dataset.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// The head given is too short; read at least this many bytes.
    NeedMore(usize),
    /// pydicom must read this file (reason for logs).
    Fallback(String),
    /// Not a DICOM file (no DICM prefix): pydicom raises InvalidDicomError.
    NotDicom(String),
}

pub type R<T> = Result<T, Stop>;

pub fn fb<T>(why: impl Into<String>) -> R<T> {
    Err(Stop::Fallback(why.into()))
}

/// Character set of a dataset, as pydicom resolves (0008,0005).
#[derive(Debug, Clone, PartialEq)]
pub enum Charset {
    Latin1,
    Utf8,
    Unsupported(String),
}

#[derive(Debug, Clone)]
pub enum Data<'b> {
    Empty,
    Raw(&'b [u8]),
    /// Undefined-length sequence, read with the file.
    Seq(Vec<Dataset<'b>>),
}

#[derive(Debug, Clone)]
pub struct Elem<'b> {
    pub tag: u32,
    /// The VR written in the file (explicit VR), None for implicit VR.
    pub vr: Option<[u8; 2]>,
    pub length: u32,
    pub data: Data<'b>,
    pub implicit: bool,
    pub little: bool,
}

#[derive(Debug, Clone)]
pub struct Dataset<'b> {
    /// Sorted by tag; a repeated tag keeps the last one read.
    pub elems: Vec<Elem<'b>>,
    pub charset: Charset,
}

impl<'b> Dataset<'b> {
    pub fn get(&self, tag: u32) -> Option<&Elem<'b>> {
        self.elems.binary_search_by_key(&tag, |e| e.tag).ok().map(|i| &self.elems[i])
    }
    pub fn contains(&self, tag: u32) -> bool {
        self.get(tag).is_some()
    }
}

const ITEM: u32 = 0xFFFE_E000;
const ITEM_DELIM: u32 = 0xFFFE_E00D;
const SEQ_DELIM: u32 = 0xFFFE_E0DD;

struct Stream<'b> {
    buf: &'b [u8],
    pos: usize,
    /// False when `buf` is only the head of a longer file.
    complete: bool,
}

impl<'b> Stream<'b> {
    /// Read up to n bytes (short at end of a complete stream, like a file).
    fn read(&mut self, n: usize) -> R<&'b [u8]> {
        let end = self.pos.saturating_add(n);
        if end > self.buf.len() {
            if !self.complete {
                return Err(Stop::NeedMore(end));
            }
            let s = &self.buf[self.pos..];
            self.pos = self.buf.len();
            return Ok(s);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn peek(&self, n: usize) -> R<&'b [u8]> {
        let end = self.pos.saturating_add(n);
        if end > self.buf.len() {
            if !self.complete {
                return Err(Stop::NeedMore(end));
            }
            return Ok(&self.buf[self.pos.min(self.buf.len())..]);
        }
        Ok(&self.buf[self.pos..end])
    }
}

fn u16_at(b: &[u8], little: bool) -> u16 {
    if little { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) }
}
fn u32_at(b: &[u8], little: bool) -> u32 {
    let a = [b[0], b[1], b[2], b[3]];
    if little { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }
}

fn vr_is_len32(vr: &[u8]) -> bool {
    matches!(vr, b"OB" | b"OD" | b"OF" | b"OL" | b"OW" | b"OV" | b"SQ" | b"SV" | b"UC" | b"UN" | b"UR" | b"UT" | b"UV")
}

#[derive(Clone, Copy, PartialEq)]
enum StopWhen {
    Never,
    PixelData,
    NotGroup2,
}

impl StopWhen {
    fn hit(self, tag: u32) -> bool {
        match self {
            StopWhen::Never => false,
            StopWhen::PixelData => matches!(tag, 0x7FE0_0010 | 0x7FE0_0009 | 0x7FE0_0008),
            StopWhen::NotGroup2 => tag >> 16 != 2,
        }
    }
}

/// pydicom's `_is_implicit_vr`.
fn is_implicit_vr(s: &Stream, assumed: bool, is_sequence: bool) -> R<bool> {
    if is_sequence && assumed {
        return Ok(true);
    }
    let head = s.peek(6)?;
    if head.len() < 6 {
        return Ok(assumed);
    }
    let (b0, b1) = (head[4], head[5]);
    Ok(!(0x40 < b0 && b0 < 0x5B && 0x40 < b1 && b1 < 0x5B))
}

/// Read one dataset (pydicom's `read_dataset`).
fn read_dataset<'b>(
    s: &mut Stream<'b>,
    implicit_assumed: bool,
    little: bool,
    bytelength: Option<usize>,
    stop: StopWhen,
    at_top: bool,
    parent_cs: &Charset,
) -> R<Dataset<'b>> {
    let start = s.pos;
    let implicit = is_implicit_vr(s, implicit_assumed, !at_top)?;
    let mut elems: Vec<Elem<'b>> = Vec::new();
    let mut cs = parent_cs.clone();
    while bytelength.is_none_or(|bl| s.pos - start < bl) {
        let Some(e) = next_element(s, implicit, little, stop, &cs)? else { break };
        if e.tag == ITEM_DELIM {
            break;
        }
        if e.tag >> 16 == 0xFFFE {
            return fb("item or delimiter tag inside a dataset");
        }
        if e.tag == 0x0008_0005 {
            cs = charset_of(&e)?;
        }
        elems.push(e);
    }
    // pydicom keeps elements in a dict keyed by tag: last one wins.
    elems.sort_by_key(|e| e.tag); // stable: equal tags keep read order
    let mut dedup: Vec<Elem<'b>> = Vec::with_capacity(elems.len());
    for e in elems {
        if dedup.last().is_some_and(|l| l.tag == e.tag) {
            *dedup.last_mut().unwrap() = e;
        } else {
            dedup.push(e);
        }
    }
    let charset = match dedup.binary_search_by_key(&0x0008_0005, |e| e.tag) {
        Ok(i) => charset_of(&dedup[i])?,
        Err(_) => parent_cs.clone(),
    };
    Ok(Dataset { elems: dedup, charset })
}

/// pydicom's `convert_encodings` for a (0008,0005) element.
fn charset_of(e: &Elem) -> R<Charset> {
    let raw = match &e.data {
        Data::Raw(b) => *b,
        Data::Empty => &[][..],
        Data::Seq(_) => return fb("bad Specific Character Set"),
    };
    let s = latin1(raw);
    let s = s.trim_end_matches([' ', '\0']);
    if s.contains('\\') {
        return Ok(Charset::Unsupported(s.to_string()));
    }
    Ok(match s {
        "" | "ISO_IR 6" | "ISO_IR 100" => Charset::Latin1,
        "ISO_IR 192" => Charset::Utf8,
        other => Charset::Unsupported(other.to_string()),
    })
}

/// pydicom's `data_element_generator`, one element. None at the end of the
/// data (or where `stop` says to stop).
fn next_element<'b>(s: &mut Stream<'b>, implicit: bool, little: bool, stop: StopWhen, cs: &Charset) -> R<Option<Elem<'b>>> {
    let at = s.pos;
    let hdr = s.read(8)?;
    if hdr.len() < 8 {
        return Ok(None);
    }
    let group = u16_at(&hdr[0..2], little) as u32;
    let element = u16_at(&hdr[2..4], little) as u32;
    let tag = group << 16 | element;
    let mut vr: Option<[u8; 2]> = None;
    let mut elem_implicit = implicit;
    let length: u32;
    if implicit {
        length = u32_at(&hdr[4..8], little);
    } else {
        let v = [hdr[4], hdr[5]];
        if !(v[..] >= b"AA"[..] && v[..] <= b"ZZ"[..]) {
            // pydicom switches to implicit VR for this element
            length = u32_at(&hdr[4..8], little);
            elem_implicit = true;
        } else if vr_is_len32(&v) {
            let ext = s.read(4)?;
            if ext.len() < 4 {
                return fb("truncated element header");
            }
            length = u32_at(ext, little);
            vr = Some(v);
        } else {
            length = u16_at(&hdr[6..8], little) as u32;
            vr = Some(v);
        }
    }
    let _ = elem_implicit;
    if stop.hit(tag) {
        s.pos = at;
        return Ok(None);
    }
    if length != 0xFFFF_FFFF {
        let data = if length == 0 {
            Data::Empty
        } else {
            let v = s.read(length as usize)?;
            if v.len() < length as usize {
                return fb("truncated element value");
            }
            Data::Raw(v)
        };
        return Ok(Some(Elem { tag, vr, length, data, implicit, little }));
    }
    // Undefined length: a sequence, or a value read up to a delimiter.
    let mut vr_s: Option<String> = vr.map(|v| String::from_utf8_lossy(&v).into_owned());
    if vr_s.as_deref() == Some("UN") {
        vr_s = Some("SQ".into());
    }
    if vr_s.is_none() {
        if let Some(d) = dict::dictionary_vr(tag) {
            vr_s = Some(d.to_string());
        } else {
            let next = s.peek(4)?;
            if next.len() == 4 && (u16_at(&next[0..2], little) as u32) << 16 | u16_at(&next[2..4], little) as u32 == ITEM {
                vr_s = Some("SQ".into());
            }
        }
    }
    if vr_s.as_deref() != Some("SQ") {
        return fb("undefined-length value");
    }
    let items = read_sequence(s, implicit, little, 0xFFFF_FFFF, cs)?;
    Ok(Some(Elem { tag, vr: Some(*b"SQ"), length, data: Data::Seq(items), implicit, little }))
}

fn read_sequence<'b>(s: &mut Stream<'b>, implicit: bool, little: bool, bytelength: u32, cs: &Charset) -> R<Vec<Dataset<'b>>> {
    let mut items = Vec::new();
    if bytelength == 0 {
        return Ok(items);
    }
    let undefined = bytelength == 0xFFFF_FFFF;
    let start = s.pos;
    while undefined || s.pos - start < bytelength as usize {
        let hdr = s.read(8)?;
        if hdr.len() < 8 {
            return fb("truncated sequence");
        }
        let tag = (u16_at(&hdr[0..2], little) as u32) << 16 | u16_at(&hdr[2..4], little) as u32;
        let length = u32_at(&hdr[4..8], little);
        if tag == SEQ_DELIM {
            break;
        }
        if tag != ITEM {
            return fb("expected a sequence item");
        }
        let bl = if length == 0xFFFF_FFFF { None } else { Some(length as usize) };
        let ds = read_dataset(s, implicit, little, bl, StopWhen::Never, false, cs)?;
        items.push(ds);
    }
    Ok(items)
}

/// The top-level dataset of a file and how it is encoded.
pub struct File<'b> {
    pub ds: Dataset<'b>,
}

/// Read a file (or the head of one: `complete` false) like
/// `pydicom.dcmread(f, stop_before_pixels=True)`.
pub fn read_file(buf: &[u8], complete: bool) -> R<File<'_>> {
    let mut s = Stream { buf, pos: 0, complete };
    let pre = s.read(132)?;
    if pre.len() < 132 || &pre[128..132] != b"DICM" {
        return Err(Stop::NotDicom("File is missing DICOM File Meta Information header or the 'DICM' prefix is missing from the header.".into()));
    }
    // File meta information: explicit VR little endian, group 2.
    if !is_implicit_vr(&s, false, false)? {
        // ok, explicit as expected
    } else {
        let p = s.peek(4)?;
        if p.len() == 4 && u16_at(&p[0..2], true) == 2 {
            return fb("implicit VR file meta");
        }
    }
    let meta = read_dataset(&mut s, false, true, None, StopWhen::NotGroup2, true, &Charset::Latin1)?;
    if let Some(first) = meta.elems.first() {
        if let Some(v) = first.vr {
            if vr_conv_kind(std::str::from_utf8(&v).unwrap_or("??")).is_none() {
                return fb("unknown VR in file meta");
            }
        }
    }
    // Command set (group 0000) elements after the meta: rare, not handled.
    let p = s.peek(4)?;
    if p.len() >= 2 && u16_at(&p[0..2], true) == 0 && p.len() == 4 {
        return fb("command set elements");
    }
    let peek1 = s.peek(1)?;
    let mut implicit = true;
    let mut little = true;
    if !peek1.is_empty() {
        let ts = match meta.get(0x0002_0010) {
            Some(e) => match &e.data {
                Data::Raw(b) => {
                    let t = latin1(b);
                    let t = t.trim_end_matches([' ', '\0']).to_string();
                    if t.contains('\\') {
                        return fb("multi-valued transfer syntax");
                    }
                    t
                }
                Data::Empty => String::new(),
                Data::Seq(_) => return fb("bad transfer syntax"),
            },
            None => return fb("no transfer syntax"),
        };
        match ts.as_str() {
            "1.2.840.10008.1.2" => {}
            "1.2.840.10008.1.2.1" => implicit = false,
            "1.2.840.10008.1.2.2" => {
                implicit = false;
                little = false;
            }
            "1.2.840.10008.1.2.1.99" => return fb("deflated transfer syntax"),
            _ => implicit = false,
        }
    }
    let ds = read_dataset(&mut s, implicit, little, None, StopWhen::PixelData, true, &Charset::Latin1)?;
    Ok(File { ds })
}

pub fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// A value as pydicom hands it out (`elem.value`).
#[derive(Debug, Clone)]
pub enum PV<'a, 'b> {
    None,
    /// str (also UID, and blank DS/IS pieces kept as str)
    Str(String),
    /// PersonName
    PN(String),
    Int(i128),
    Float(f64),
    Bytes(&'b [u8]),
    /// MultiValue or list
    Multi(Vec<PV<'a, 'b>>),
    Seq(SeqVal<'a, 'b>),
}

#[derive(Debug, Clone)]
pub enum SeqVal<'a, 'b> {
    Borrowed(&'a [Dataset<'b>]),
    Owned(Vec<Dataset<'b>>),
}

impl<'a, 'b> SeqVal<'a, 'b> {
    pub fn items(&self) -> &[Dataset<'b>] {
        match self {
            SeqVal::Borrowed(s) => s,
            SeqVal::Owned(v) => v,
        }
    }
}

/// A dataset and the datasets that contain it (for PixelRepresentation).
#[derive(Clone, Copy)]
pub struct Ctx<'a, 'b> {
    pub ds: &'a Dataset<'b>,
    pub parent: Option<&'a Ctx<'a, 'b>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    AE,
    Str,
    DS,
    IS,
    Num(u8, char),
    Text,
    SingleText,
    Bytes,
    PN,
    SQ,
    UI,
    UR,
    AT,
}

fn vr_conv_kind(vr: &str) -> Option<Kind> {
    Some(match vr {
        "AE" => Kind::AE,
        "AS" | "CS" | "DA" | "DT" | "TM" => Kind::Str,
        "DS" => Kind::DS,
        "IS" => Kind::IS,
        "FD" => Kind::Num(8, 'd'),
        "FL" => Kind::Num(4, 'f'),
        "SL" => Kind::Num(4, 'l'),
        "SS" => Kind::Num(2, 'h'),
        "SV" => Kind::Num(8, 'q'),
        "UL" => Kind::Num(4, 'L'),
        "US" => Kind::Num(2, 'H'),
        "UV" => Kind::Num(8, 'Q'),
        "LO" | "SH" | "UC" => Kind::Text,
        "LT" | "ST" | "UT" => Kind::SingleText,
        "OB" | "OD" | "OF" | "OL" | "OW" | "OV" | "UN" | "OB or OW" | "US or SS" | "US or OW" | "US or SS or OW" => Kind::Bytes,
        "PN" => Kind::PN,
        "SQ" => Kind::SQ,
        "UI" => Kind::UI,
        "UR" => Kind::UR,
        "AT" => Kind::AT,
        _ => return None,
    })
}

const US_SS_TAGS: &[u32] = &[
    0x00189810, 0x00221452, 0x00280104, 0x00280105, 0x00280106, 0x00280107, 0x00280108, 0x00280109, 0x00280110, 0x00280111,
    0x00280120, 0x00280121, 0x00281101, 0x00281102, 0x00281103, 0x00283002, 0x00409211, 0x00409216, 0x00603004, 0x00603006,
];
const LUT_DESCRIPTOR_TAGS: &[u32] = &[0x00281101, 0x00281102, 0x00281103, 0x00283002];

/// The VR pydicom ends up with for an element (before ambiguous-VR fixes).
pub fn resolved_vr(ctx: Ctx, e: &Elem) -> R<String> {
    if let Data::Seq(_) = e.data {
        return Ok("SQ".into());
    }
    match e.vr {
        None => {
            if let Some(v) = dict::dictionary_vr(e.tag) {
                Ok(v.to_string())
            } else if dict::is_private(e.tag) {
                private_vr_for_tag(ctx, e.tag)
            } else if e.tag & 0xffff == 0 {
                Ok("UL".into())
            } else {
                Ok("UN".into())
            }
        }
        Some(v) => {
            let s = String::from_utf8_lossy(&v).into_owned();
            if s == "UN" {
                if dict::is_private(e.tag) {
                    return private_vr_for_tag(ctx, e.tag);
                }
                if e.length < 0xffff {
                    if let Some(d) = dict::dictionary_vr(e.tag) {
                        return Ok(d.to_string());
                    }
                }
            }
            Ok(s)
        }
    }
}

fn private_vr_for_tag(ctx: Ctx, tag: u32) -> R<String> {
    if dict::is_private_creator(tag) {
        return Ok("LO".into());
    }
    if tag & 0xff00 != 0 {
        let ctag = (tag & 0xffff_0000) | ((tag & 0xffff) >> 8);
        if let Some(ce) = ctx.ds.get(ctag) {
            if let PV::Str(c) = value(ctx, ce)? {
                if let Some(vr) = dict::private_vr(tag, &c) {
                    return Ok(vr.to_string());
                }
            }
        }
    }
    Ok("UN".into())
}

/// `elem.value` as pydicom gives it.
pub fn value<'a, 'b>(ctx: Ctx<'a, 'b>, e: &'a Elem<'b>) -> R<PV<'a, 'b>> {
    if let Data::Seq(items) = &e.data {
        return Ok(PV::Seq(SeqVal::Borrowed(items)));
    }
    let vr = resolved_vr(ctx, e)?;
    let Some(kind) = vr_conv_kind(&vr) else {
        return fb(format!("unknown VR {vr}"));
    };
    let mut v = match &e.data {
        Data::Empty | Data::Seq(_) => empty_value(&vr, kind),
        Data::Raw(b) => convert(ctx, e, kind, b)?,
    };
    if LUT_DESCRIPTOR_TAGS.contains(&e.tag) {
        if let PV::Multi(items) = &mut v {
            if let Some(PV::Int(i)) = items.first_mut() {
                if *i < 0 {
                    *i += 65536;
                }
            }
        }
    }
    if matches!(vr.as_str(), "OB or OW" | "US or SS" | "US or OW" | "US or SS or OW") {
        if US_SS_TAGS.contains(&e.tag) {
            let signed = !pixel_rep_is_unsigned(ctx)?;
            return match v {
                PV::Bytes(b) => numbers(b, e.little, if signed { (2, 'h') } else { (2, 'H') }),
                other => Ok(other),
            };
        }
        if e.tag == 0x0028_3006 {
            return fb("LUT data");
        }
    }
    Ok(v)
}

fn pixel_rep_is_unsigned(ctx: Ctx) -> R<bool> {
    let mut c = ctx;
    while !c.ds.contains(0x0028_0103) {
        match c.parent {
            Some(p) => c = *p,
            None => break,
        }
    }
    match c.ds.get(0x0028_0103) {
        None => Ok(true),
        Some(e) => Ok(matches!(value(c, e)?, PV::Int(0))),
    }
}

fn empty_value<'a, 'b>(vr: &str, kind: Kind) -> PV<'a, 'b> {
    match kind {
        Kind::SQ => PV::Seq(SeqVal::Owned(Vec::new())),
        Kind::PN => PV::PN(String::new()),
        _ => {
            if matches!(vr, "AE" | "AS" | "CS" | "DA" | "DT" | "TM" | "UI" | "UR" | "LO" | "LT" | "SH" | "ST" | "UC" | "UT") {
                PV::Str(String::new())
            } else {
                PV::None
            }
        }
    }
}

fn decode(ctx: Ctx, b: &[u8]) -> R<String> {
    if b.contains(&0x1b) {
        return fb("escape sequences in text");
    }
    match &ctx.ds.charset {
        Charset::Latin1 => Ok(latin1(b)),
        Charset::Utf8 => Ok(String::from_utf8_lossy(b).into_owned()),
        Charset::Unsupported(c) => fb(format!("character set {c}")),
    }
}

fn multi<'a, 'b>(mut parts: Vec<PV<'a, 'b>>) -> PV<'a, 'b> {
    if parts.len() == 1 {
        parts.pop().unwrap()
    } else {
        PV::Multi(parts)
    }
}

/// pydicom's `MultiString`: strip trailing blanks and NULs, split on backslash.
fn multistring<'a, 'b>(val: &str, mut f: impl FnMut(&str) -> R<PV<'a, 'b>>) -> R<PV<'a, 'b>> {
    let v = val.trim_end_matches([' ', '\0']);
    let parts: R<Vec<PV>> = v.split('\\').map(&mut f).collect();
    Ok(multi(parts?))
}

/// Why a DS/IS piece did not convert.
enum Bad {
    /// pydicom raises ValueError and retries the element as SH.
    Retry,
    /// Not reproduced here.
    Unsure,
}

fn ds_piece<'a, 'b>(p: &str) -> Result<PV<'a, 'b>, Bad> {
    if py::strip(p).is_empty() {
        return Ok(PV::Str(p.to_string()));
    }
    match py::parse_float(p) {
        py::Parsed::Ok(f) => Ok(PV::Float(f)),
        py::Parsed::Invalid => Err(Bad::Retry),
        py::Parsed::Unsure => Err(Bad::Unsure),
    }
}

fn is_piece<'a, 'b>(p: &str) -> Result<PV<'a, 'b>, Bad> {
    if py::strip(p).is_empty() {
        return Ok(PV::Str(p.to_string()));
    }
    match py::parse_int(p) {
        py::Parsed::Ok(i) => {
            if (i as f64) as i128 != i || i.abs() > (1i128 << 53) {
                return Err(Bad::Unsure);
            }
            Ok(PV::Int(i))
        }
        py::Parsed::Unsure => Err(Bad::Unsure),
        py::Parsed::Invalid => match py::parse_float(p) {
            py::Parsed::Ok(f) if f.is_finite() && f.abs() < 1e18 => {
                let t = f.trunc();
                if t == f {
                    Ok(PV::Int(t as i128))
                } else {
                    Ok(PV::Float(f))
                }
            }
            py::Parsed::Ok(f) if f.is_nan() => Err(Bad::Retry),
            py::Parsed::Invalid => Err(Bad::Retry),
            _ => Err(Bad::Unsure),
        },
    }
}

/// DS/IS conversion; a value pydicom cannot convert is retried as SH, the
/// first VR in pydicom's retry order (which always converts text).
fn numeric_string<'a, 'b>(ctx: Ctx<'a, 'b>, val: &str, b: &'b [u8], f: fn(&str) -> Result<PV<'a, 'b>, Bad>) -> R<PV<'a, 'b>> {
    let v = val.trim_end_matches([' ', '\0']);
    let mut parts = Vec::new();
    for p in v.split('\\') {
        match f(p) {
            Ok(x) => parts.push(x),
            Err(Bad::Unsure) => return fb("DS/IS value"),
            Err(Bad::Retry) => return text(ctx, b),
        }
    }
    Ok(multi(parts))
}

fn text<'a, 'b>(ctx: Ctx<'a, 'b>, b: &'b [u8]) -> R<PV<'a, 'b>> {
    let s = decode(ctx, b)?;
    Ok(multi(s.split('\\').map(|p| PV::Str(rstrip_nul_sp(p).to_string())).collect()))
}

fn numbers<'a, 'b>(b: &[u8], little: bool, (size, fmt): (usize, char)) -> R<PV<'a, 'b>> {
    if !b.len().is_multiple_of(size) {
        return fb("value length not a multiple of the VR size");
    }
    let mut out = Vec::with_capacity(b.len() / size);
    for c in b.chunks_exact(size) {
        let v = match fmt {
            'H' => PV::Int(u16_at(c, little) as i128),
            'h' => PV::Int(u16_at(c, little) as i16 as i128),
            'L' => PV::Int(u32_at(c, little) as i128),
            'l' => PV::Int(u32_at(c, little) as i32 as i128),
            'f' => PV::Float(f32::from_bits(u32_at(c, little)) as f64),
            'd' | 'q' | 'Q' => {
                let a: [u8; 8] = c.try_into().unwrap();
                let bits = if little { u64::from_le_bytes(a) } else { u64::from_be_bytes(a) };
                match fmt {
                    'd' => PV::Float(f64::from_bits(bits)),
                    'q' => PV::Int(bits as i64 as i128),
                    _ => PV::Int(bits as i128),
                }
            }
            _ => unreachable!(),
        };
        out.push(v);
    }
    Ok(multi(out))
}

/// Strip trailing NULs and blanks (`rstrip('\0 ')`).
fn rstrip_nul_sp(s: &str) -> &str {
    s.trim_end_matches(['\0', ' '])
}

fn person_name(s: &str) -> String {
    // PersonName(...).encode().decode() drops empty trailing components.
    s.trim_end_matches('=').to_string()
}

fn convert<'a, 'b>(ctx: Ctx<'a, 'b>, e: &'a Elem<'b>, kind: Kind, b: &'b [u8]) -> R<PV<'a, 'b>> {
    Ok(match kind {
        Kind::AE => {
            let s = latin1(b);
            multi(s.split('\\').map(|p| PV::Str(py::strip(p).to_string())).collect())
        }
        Kind::Str => multistring(&latin1(b), |p| Ok(PV::Str(p.to_string())))?,
        Kind::DS => {
            let s = latin1(b);
            numeric_string(ctx, py::strip(&s), b, ds_piece)?
        }
        Kind::IS => numeric_string(ctx, &latin1(b), b, is_piece)?,
        Kind::Num(size, fmt) => numbers(b, e.little, (size as usize, fmt))?,
        Kind::Text => text(ctx, b)?,
        Kind::SingleText => PV::Str(rstrip_nul_sp(&decode(ctx, b)?).to_string()),
        Kind::Bytes => PV::Bytes(b),
        Kind::PN => {
            let mut end = b.len();
            while end > 0 && (b[end - 1] == 0 || b[end - 1] == b' ') {
                end -= 1;
            }
            let s = decode(ctx, &b[..end])?;
            multi(s.split('\\').map(|p| PV::PN(person_name(p))).collect())
        }
        Kind::SQ => {
            let mut s = Stream { buf: b, pos: 0, complete: true };
            let items = read_sequence(&mut s, e.implicit, e.little, b.len() as u32, &ctx.ds.charset)?;
            PV::Seq(SeqVal::Owned(items))
        }
        Kind::UI => {
            let s = latin1(b);
            multistring(rstrip_nul_sp(&s), |p| Ok(PV::Str(p.to_string())))?
        }
        Kind::UR => PV::Str(py::rstrip(&latin1(b)).to_string()),
        Kind::AT => {
            if b.len() == 4 {
                PV::Int(((u16_at(&b[0..2], e.little) as i128) << 16) | u16_at(&b[2..4], e.little) as i128)
            } else if !b.len().is_multiple_of(4) {
                return fb("AT value length");
            } else {
                PV::Multi(
                    b.as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| PV::Int(((u16_at(&c[0..2], e.little) as i128) << 16) | u16_at(&c[2..4], e.little) as i128))
                        .collect(),
                )
            }
        }
    })
}

/// `getattr(ds, keyword)` for a keyword listed by `ds.dir()`: the value, or
/// None for repeating-group keywords (pydicom cannot look those up).
pub fn get_by_tag<'a, 'b>(ctx: Ctx<'a, 'b>, e: &'a Elem<'b>) -> R<PV<'a, 'b>> {
    if !dict::keyword_is_public(e.tag) {
        return Ok(PV::None);
    }
    value(ctx, e)
}

/// `ds.dir()`: (keyword, element) sorted by keyword.
pub fn dir<'a, 'b>(ds: &'a Dataset<'b>) -> Vec<(&'static str, &'a Elem<'b>)> {
    let mut v: Vec<(&'static str, &Elem)> =
        ds.elems.iter().map(|e| (dict::keyword_for_tag(e.tag), e)).filter(|(k, _)| !k.is_empty()).collect();
    v.sort_by(|a, b| a.0.cmp(b.0));
    v
}

/// `ds.get(keyword)` / `getattr(ds, keyword, None)`.
pub fn get_kw<'a, 'b>(ctx: Ctx<'a, 'b>, kw: &str) -> R<Option<PV<'a, 'b>>> {
    let Some(tag) = dict::tag_for_keyword(kw) else { return Ok(None) };
    match ctx.ds.get(tag) {
        Some(e) => Ok(Some(value(ctx, e)?)),
        None => Ok(None),
    }
}
