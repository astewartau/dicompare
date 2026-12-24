//! dicompare's per-file metadata (`dicompare/io/dicom.py`: `get_dicom_values`,
//! `_metadata_from_dataset`, `_load_one_dicom`) on a dataset read by
//! [`crate::reader`]. Each step follows the Python code it stands in for;
//! where the Python code would raise, this returns a fallback so the Python
//! code runs (and raises) instead.

use crate::ascconv::{self, A};
use crate::csa::{self, Csa, Item};
use crate::dict;
use crate::py::{self, Parsed};
use crate::reader::{self, skip, Ctx, Dataset, PV, R};
use crate::value::{pop, set, Row, V};

/// dicompare.config.NONZERO_FIELDS
pub const NONZERO_FIELDS: &[&str] = &[
    "EchoTime",
    "FlipAngle",
    "SliceThickness",
    "RepetitionTime",
    "InversionTime",
    "NumberOfAverages",
    "ImagingFrequency",
    "MagneticFieldStrength",
    "NumberOfPhaseEncodingSteps",
    "EchoTrainLength",
    "PercentSampling",
    "PercentPhaseFieldOfView",
    "PixelBandwidth",
    "PostLabelDelay",
    "LabelingDuration",
    "BolusDuration",
    "TagDuration",
    "TagPlaneDThickness",
];

/// dicompare.config.ENHANCED_TO_REGULAR_MAPPING
pub const ENHANCED_TO_REGULAR_MAPPING: &[(&str, &str)] = &[
    ("EffectiveEchoTime", "EchoTime"),
    ("FrameType", "ImageType"),
    ("FrameAcquisitionNumber", "AcquisitionNumber"),
    ("FrameAcquisitionDateTime", "AcquisitionDateTime"),
    ("FrameAcquisitionDuration", "AcquisitionDuration"),
    ("FrameReferenceDateTime", "ReferenceDateTime"),
];

fn tag_key(tag: u32) -> String {
    format!("({:04X},{:04X})", tag >> 16, tag & 0xffff)
}

fn element_key(tag: u32) -> String {
    match dict::element_keyword(tag) {
        Some(k) if !k.is_empty() => k.to_string(),
        _ => tag_key(tag),
    }
}

// ---------------------------------------------------------------------------
// _process_dicom_element / convert_value
// ---------------------------------------------------------------------------

fn convert_value(ctx: Ctx, v: &PV, keyword: &str, depth: u32) -> R<Option<V>> {
    if depth > 30 {
        return Ok(None);
    }
    Ok(match v {
        PV::Seq(s) => {
            let mut out = Vec::new();
            for item in s.items() {
                let child = Ctx { ds: item, parent: Some(&ctx) };
                if depth + 1 > 30 {
                    continue;
                }
                out.push(V::Dict(dataset_dict(child, keyword, depth + 1)?));
            }
            Some(V::List(out))
        }
        PV::Multi(items) => {
            let mut out = Vec::new();
            for it in items {
                if let Some(c) = convert_value(ctx, it, keyword, depth + 1)? {
                    out.push(c);
                }
            }
            Some(V::List(out))
        }
        PV::Int(i) => {
            if *i == 0 && NONZERO_FIELDS.contains(&keyword) {
                None
            } else {
                Some(V::Int(*i))
            }
        }
        PV::Float(f) => {
            if *f == 0.0 && NONZERO_FIELDS.contains(&keyword) {
                None
            } else {
                Some(V::Float(*f))
            }
        }
        PV::Str(s) | PV::PN(s) => {
            if s.is_empty() {
                None
            } else {
                Some(V::Str(s.clone()))
            }
        }
        PV::None => Some(V::Str("None".into())),
        PV::Bytes(b) => Some(V::Str(py::bytes_repr(b))),
    })
}

/// A sequence item as a dict: `for key in v.dir(): v.get(key)`.
fn dataset_dict(ctx: Ctx, keyword: &str, depth: u32) -> R<Row> {
    let mut out = Row::new();
    for (kw, e) in reader::dir(ctx.ds) {
        let sub = reader::get_by_tag(ctx, e)?;
        if let Some(c) = convert_value(ctx, &sub, keyword, depth + 1)? {
            set(&mut out, kw, c);
        }
    }
    Ok(out)
}

/// `_process_dicom_element`: None for bytes values.
fn process_element(ctx: Ctx, e: &reader::Elem) -> R<Option<V>> {
    let v = reader::value(ctx, e)?;
    if let PV::Bytes(_) = v {
        return Ok(None);
    }
    let kw = dict::element_keyword(e.tag).unwrap_or("");
    convert_value(ctx, &v, kw, 0)
}

// ---------------------------------------------------------------------------
// _process_dicom_metadata
// ---------------------------------------------------------------------------

fn flatten(data: &Row, parent: &str, out: &mut Row) {
    for (k, v) in data {
        let nk = if parent.is_empty() { k.clone() } else { format!("{parent}_{k}") };
        flatten_value(v, nk, out);
    }
}

fn flatten_value(v: &V, nk: String, out: &mut Row) {
    match v {
        V::Dict(d) => flatten(d, &nk, out),
        V::List(items) if items.iter().any(|i| matches!(i, V::Dict(_))) => {
            for (idx, item) in items.iter().enumerate() {
                let ik = format!("{nk}_{idx}");
                match item {
                    V::Dict(d) => flatten(d, &ik, out),
                    other => set(out, &ik, other.clone()),
                }
            }
        }
        other => set(out, &nk, other.clone()),
    }
}

fn plain(v: V) -> V {
    match v {
        V::List(l) => V::List(l.into_iter().map(plain).collect()),
        V::Dict(d) => V::Dict(d.into_iter().map(|(k, v)| (k, plain(v))).collect()),
        V::Float(f) => V::Float(py::round5(f)),
        other => other,
    }
}

fn is_empty_like(v: Option<&V>) -> bool {
    match v {
        None | Some(V::None) => true,
        Some(V::List(l)) => l.is_empty(),
        Some(V::Str(s)) => s.is_empty(),
        _ => false,
    }
}

/// `_reduce_flattened_keys` of the plain-typed `_flatten_nested_dict`.
fn flatten_reduce(md: &Row) -> R<Row> {
    let mut flat = Row::new();
    flatten(md, "", &mut flat);
    let mut reduced = Row::new();
    for (k, v) in flat {
        let v = plain(v);
        if let V::Dict(_) = v {
            return skip("not supported: nested value left after flattening");
        }
        let nk = k.rsplit('_').next().unwrap().to_string();
        match reduced.get_mut(&nk) {
            Some(slot) => {
                if slot.is_none() && !v.is_none() {
                    *slot = v;
                }
            }
            None => {
                reduced.insert(nk, v);
            }
        }
    }
    Ok(reduced)
}

fn process_metadata(md: &Row) -> R<Row> {
    let mut reduced = flatten_reduce(md)?;
    for (src, tgt) in ENHANCED_TO_REGULAR_MAPPING {
        if reduced.contains_key(*src) {
            let src_has = !is_empty_like(reduced.get(*src));
            let tgt_empty = is_empty_like(reduced.get(*tgt));
            let v = pop(&mut reduced, src).unwrap();
            if src_has || tgt_empty {
                set(&mut reduced, tgt, v);
            }
        }
    }
    if let Some(V::Str(dt)) = reduced.get("AcquisitionDateTime").cloned() {
        let chars: Vec<char> = dt.chars().collect();
        if chars.len() >= 8 {
            if !reduced.get("AcquisitionDate").is_some_and(py::truthy) {
                set(&mut reduced, "AcquisitionDate", V::Str(chars[..8].iter().collect()));
            }
            if !reduced.get("AcquisitionTime").is_some_and(py::truthy) {
                let t = if chars.len() > 8 { V::Str(chars[8..].iter().collect()) } else { V::None };
                set(&mut reduced, "AcquisitionTime", t);
            }
        }
    }
    Ok(reduced)
}

// ---------------------------------------------------------------------------
// get_dicom_values
// ---------------------------------------------------------------------------

const PER_FRAME: u32 = 0x5200_9230;
const SHARED: u32 = 0x5200_9229;

/// `str(value)` of a pydicom value.
fn pv_str(v: &PV) -> R<String> {
    Ok(match v {
        PV::None => "None".into(),
        PV::Str(s) | PV::PN(s) => s.clone(),
        PV::Int(i) => i.to_string(),
        PV::Float(f) => py::float_repr(*f),
        PV::Bytes(b) => py::bytes_repr(b),
        PV::Multi(items) => {
            let mut parts = Vec::new();
            for it in items {
                parts.push(match it {
                    PV::Str(s) => py::str_repr(s),
                    PV::Int(_) | PV::Float(_) => pv_str(it)?,
                    _ => return skip("not supported: multi-valued coil name of an unusual type"),
                });
            }
            format!("[{}]", parts.join(", "))
        }
        PV::Seq(_) => return skip("not supported: coil name is a sequence"),
    })
}

/// A raw pydicom value kept as is in an enhanced frame's row.
fn raw(v: &PV) -> R<V> {
    Ok(match v {
        PV::None => V::None,
        PV::Str(s) => V::Str(s.clone()),
        PV::Int(i) => V::Int(*i),
        PV::Float(f) => V::Float(*f),
        PV::Multi(items) => V::List(items.iter().map(raw).collect::<R<_>>()?),
        PV::Seq(s) if s.items().is_empty() => V::List(vec![]),
        // As in regular files: a person name as its text, bytes as their repr.
        PV::PN(s) => V::Str(s.clone()),
        PV::Bytes(b) => V::Str(py::bytes_repr(b)),
        PV::Seq(_) => return skip("sequence inside a multi-valued frame value"),
    })
}

/// A functional group item: values as pydicom gives them. Nested sequences
/// are left out of the item and collected in `nested` (keyword and its items
/// converted as in regular files), see [`add_nested`].
fn raw_item_dict(ctx: Ctx, nested: &mut Vec<(String, V)>) -> R<Row> {
    let mut d = Row::new();
    for (kw, e) in reader::dir(ctx.ds) {
        let v = reader::get_by_tag(ctx, e)?;
        match &v {
            PV::Seq(s) if !s.items().is_empty() => {
                nested.push((kw.to_string(), convert_value(ctx, &v, kw, 0)?.unwrap_or(V::None)));
            }
            other => set(&mut d, kw, raw(other)?),
        }
    }
    Ok(d)
}

/// `_add_nested_frame_values`: each nested sequence's items flattened as in
/// regular files; a value per leaf name (a list when the sequence has several
/// items), under the leaf name, or `<Sequence>_<leaf>` when the row already
/// has that name.
/// Code sequences and image references: their leaves always get the
/// sequence's name as a prefix (`_is_code_or_reference_sequence`).
fn is_code_or_reference_sequence(kw: &str) -> bool {
    kw.ends_with("CodeSequence")
        || kw.contains("Referenced")
        || matches!(kw, "SourceImageSequence" | "DerivationImageSequence" | "SourceInstanceSequence")
}

/// The values of nested sequences: sequence, leaf name and value.
fn nested_leaves(nested: &[(String, V)]) -> R<Vec<(&str, String, V)>> {
    let mut found = Vec::new();
    for (kw, items) in nested {
        let V::List(items) = items else { continue };
        let mut leaves = Vec::new();
        for it in items {
            if let V::Dict(d) = it {
                leaves.push(flatten_reduce(d)?);
            }
        }
        let mut names: Vec<String> = Vec::new();
        for l in &leaves {
            for k in l.keys() {
                if !names.contains(k) {
                    names.push(k.clone());
                }
            }
        }
        for name in names {
            let mut values: Vec<V> = leaves.iter().map(|l| l.get(&name).cloned().unwrap_or(V::None)).collect();
            let value = if values.len() == 1 { values.pop().unwrap() } else { V::List(values) };
            found.push((kw.as_str(), name, value));
        }
    }
    Ok(found)
}

fn add_nested(row: &mut Row, nested: &[(String, V)]) -> R<()> {
    for (kw, name, value) in nested_leaves(nested)? {
        let column = if is_code_or_reference_sequence(kw) || row.contains_key(&name) { format!("{kw}_{name}") } else { name };
        set(row, &column, value);
    }
    Ok(())
}

fn first_item<'x, 'b>(v: &'x PV<'x, 'b>) -> R<Option<&'x Dataset<'b>>> {
    match v {
        PV::Seq(s) => Ok(s.items().first()),
        PV::None => Ok(None),
        PV::Str(s) if s.is_empty() => Ok(None),
        _ => skip("not supported: functional group is not a sequence"),
    }
}

fn shared_groups(ctx: Ctx, out: &mut Row) -> R<()> {
    let Some(sfgs) = reader::get_kw(ctx, "SharedFunctionalGroupsSequence")? else { return Ok(()) };
    let Some(shared) = first_item(&sfgs)? else { return Ok(()) };
    let sctx = Ctx { ds: shared, parent: Some(&ctx) };
    let mut result = Row::new();
    if let Some(rc) = reader::get_kw(sctx, "MRReceiveCoilSequence")? {
        if let Some(coil) = first_item(&rc)? {
            let cctx = Ctx { ds: coil, parent: Some(&sctx) };
            if let Some(v) = reader::get_kw(cctx, "ReceiveCoilName")? {
                set(&mut result, "ReceiveCoilName", V::Str(pv_str(&v)?));
            }
            if let Some(v) = reader::get_kw(cctx, "ReceiveCoilType")? {
                set(&mut result, "ReceiveCoilType", V::Str(pv_str(&v)?));
            }
            if let Some(mc) = reader::get_kw(cctx, "MultiCoilDefinitionSequence")? {
                let PV::Seq(items) = &mc else { return skip("not supported: MultiCoilDefinitionSequence is not a sequence") };
                set(&mut result, "MultiCoilElementCount", V::Int(items.items().len() as i128));
                let mut names = Vec::new();
                for it in items.items() {
                    let ictx = Ctx { ds: it, parent: Some(&cctx) };
                    if let Some(v) = reader::get_kw(ictx, "MultiCoilElementName")? {
                        names.push(V::Str(pv_str(&v)?));
                    }
                }
                if !names.is_empty() {
                    set(&mut result, "MultiCoilElementNames", V::List(names));
                }
            }
        }
    }
    if let Some(tc) = reader::get_kw(sctx, "MRTransmitCoilSequence")? {
        if let Some(tx) = first_item(&tc)? {
            let tctx = Ctx { ds: tx, parent: Some(&sctx) };
            if let Some(v) = reader::get_kw(tctx, "TransmitCoilName")? {
                set(&mut result, "TransmitCoilName", V::Str(pv_str(&v)?));
            }
        }
    }
    for (k, v) in result {
        set(out, &k, v);
    }
    Ok(())
}

/// A functional group's value: its item as a dict, or a list of them.
fn group_value(ctx: Ctx, v: &PV, nested: &mut Vec<(String, V)>) -> R<V> {
    let PV::Seq(s) = v else { return raw(v) };
    let mut items = Vec::new();
    for it in s.items() {
        items.push(V::Dict(raw_item_dict(Ctx { ds: it, parent: Some(&ctx) }, nested)?));
    }
    Ok(if items.len() == 1 { items.pop().unwrap() } else { V::List(items) })
}

/// Drop the modifiers and equivalent codes of nested items, at every depth. They
/// have the attributes of the item they qualify, so one row would mix the two: a
/// region's meaning with the code of its modifier.
fn drop_qualifiers(v: &mut V) {
    match v {
        V::List(items) => items.iter_mut().for_each(drop_qualifiers),
        V::Dict(d) => {
            d.retain(|kw, _| {
                !matches!(
                    kw.as_str(),
                    "AnatomicRegionModifierSequence"
                        | "PrimaryAnatomicStructureModifierSequence"
                        | "ContentItemModifierSequence"
                        | "EquivalentCodeSequence"
                )
            });
            d.values_mut().for_each(drop_qualifiers);
        }
        _ => {}
    }
}

/// The shared functional groups' values, named as a frame's own: those of the
/// groups, and those of their nested sequences (sequence, leaf name, value).
struct SharedValues {
    values: Vec<(String, V)>,
    nested: Vec<(String, String, V)>,
}

/// Left out are
/// - the coil groups, which [`shared_groups`] reads;
/// - the additional X-ray sources of a CT, which repeat the attributes of the
///   first source's groups (PS3.3 C.8.15.3.11);
/// - groups that a frame has too, and `FrameContentSequence`: neither may be
///   shared (PS3.3 C.7.6.16.1.1 and C.7.6.16.2.2);
/// - groups of several items, whose values one row cannot keep apart;
/// - groups that cannot be read, so they do not cost the file its other values.
fn shared_values(ctx: Ctx, frames: &[Dataset]) -> R<SharedValues> {
    let mut shared = SharedValues { values: Vec::new(), nested: Vec::new() };
    let Some(sfgs) = reader::get_kw(ctx, "SharedFunctionalGroupsSequence")? else { return Ok(shared) };
    let Some(item) = first_item(&sfgs)? else { return Ok(shared) };
    let sctx = Ctx { ds: item, parent: Some(&ctx) };
    for (kw, e) in reader::dir(item) {
        if matches!(
            kw,
            "MRReceiveCoilSequence" | "MRTransmitCoilSequence" | "CTAdditionalXRaySourceSequence" | "FrameContentSequence"
        ) || frames.iter().any(|f| f.contains(e.tag))
        {
            continue;
        }
        let read = || -> R<_> {
            let value = reader::get_by_tag(sctx, e)?;
            if matches!(&value, PV::Seq(s) if s.items().len() > 1) {
                return Ok((Row::new(), Vec::new()));
            }
            let mut nested = Vec::new();
            let mut group = Row::new();
            set(&mut group, kw, group_value(sctx, &value, &mut nested)?);
            nested.iter_mut().for_each(|(_, items)| drop_qualifiers(items));
            let leaves = nested_leaves(&nested)?.into_iter().map(|(kw, name, v)| (kw.to_string(), name, v)).collect::<Vec<_>>();
            Ok((process_metadata(&group)?, leaves))
        };
        if let Ok((group, leaves)) = read() {
            shared.values.extend(group.into_iter().filter(|(name, v)| !is_missing(name, Some(v))));
            shared.nested.extend(leaves.into_iter().filter(|(_, name, v)| !is_missing(name, Some(v))));
        }
    }
    Ok(shared)
}

/// No value, or only empty ones. An empty element that is not text can read as
/// "None"; in a text column that is the file's own word.
fn is_missing(column: &str, v: Option<&V>) -> bool {
    match v {
        Some(V::Str(s)) if s == "None" => {
            let keyword = column.rsplit('_').next().unwrap();
            !dict::tag_for_keyword(keyword).and_then(dict::dictionary_vr).is_some_and(reader::is_text_vr)
        }
        Some(V::List(items)) => items.iter().all(|i| is_missing(column, Some(i))),
        _ => is_empty_like(v),
    }
}

/// Add the shared values that a frame's row lacks or has empty. What the row
/// has keeps its value and its name.
fn add_shared(row: &mut Row, shared: &SharedValues) {
    let lacks = |row: &Row, column: &str| is_missing(column, row.get(column));
    for (name, value) in &shared.values {
        if lacks(row, name) {
            set(row, name, value.clone());
        }
    }
    for (kw, name, value) in &shared.nested {
        let qualified = format!("{kw}_{name}");
        if !is_code_or_reference_sequence(kw) && lacks(row, name) {
            set(row, name, value.clone());
        } else if lacks(row, &qualified) {
            set(row, &qualified, value.clone());
        }
    }
}

fn enhanced_rows(ctx: Ctx) -> R<Vec<Row>> {
    let mut common = Row::new();
    for e in &ctx.ds.elems {
        if e.tag == PER_FRAME || e.tag == SHARED {
            continue;
        }
        if let Some(v) = process_element(ctx, e)? {
            set(&mut common, &element_key(e.tag), v);
        }
    }
    if ctx.ds.contains(SHARED) {
        shared_groups(ctx, &mut common)?;
    }
    let pf = reader::value(ctx, ctx.ds.get(PER_FRAME).unwrap())?;
    let PV::Seq(frames) = &pf else { return skip("not supported: PerFrameFunctionalGroupsSequence is not a sequence") };
    let shared = shared_values(ctx, frames.items())?;
    let mut rows = Vec::new();
    for (idx, frame) in frames.items().iter().enumerate() {
        let fctx = Ctx { ds: frame, parent: Some(&ctx) };
        let mut fd = Row::new();
        let mut nested = Vec::new();
        for (kw, e) in reader::dir(frame) {
            let v = reader::get_by_tag(fctx, e)?;
            set(&mut fd, kw, group_value(fctx, &v, &mut nested)?);
        }
        set(&mut fd, "FrameIndex", V::Int(idx as i128));
        let mut merged = common.clone();
        for (k, v) in fd {
            set(&mut merged, &k, v);
        }
        let mut row = process_metadata(&merged)?;
        add_nested(&mut row, &nested)?;
        add_shared(&mut row, &shared);
        rows.push(row);
    }
    Ok(rows)
}

fn regular_row(ctx: Ctx) -> R<Row> {
    let mut d = Row::new();
    for e in &ctx.ds.elems {
        if let Some(v) = process_element(ctx, e)? {
            set(&mut d, &element_key(e.tag), v);
        }
    }
    process_metadata(&d)
}

// ---------------------------------------------------------------------------
// _metadata_from_dataset
// ---------------------------------------------------------------------------

/// A dict (regular file) or list of dicts (enhanced file), with dicompare's
/// helpers that treat both alike.
pub struct Meta {
    pub rows: Vec<Row>,
    pub is_list: bool,
}

impl Meta {
    /// `_get_metadata_value(metadata, key)` (None when missing).
    fn get(&self, key: &str) -> Option<&V> {
        if self.is_list {
            self.rows.iter().filter_map(|r| r.get(key)).find(|v| !v.is_none())
        } else {
            self.rows[0].get(key)
        }
    }
    /// Value or Python None.
    fn val(&self, key: &str) -> V {
        self.get(key).cloned().unwrap_or(V::None)
    }
    fn contains(&self, key: &str) -> bool {
        self.rows.iter().any(|r| r.contains_key(key))
    }
    fn set(&mut self, key: &str, v: V) {
        for r in &mut self.rows {
            set(r, key, v.clone());
        }
    }
    fn update(&mut self, d: &Row) {
        for r in &mut self.rows {
            for (k, v) in d {
                set(r, k, v.clone());
            }
        }
    }
}

fn csa_item_float(it: &Item) -> R<V> {
    Ok(match it {
        Item::Int(i) => V::Float(*i as f64),
        Item::Float(f) => V::Float(*f),
        Item::Str(s) => match py::parse_float(s) {
            Parsed::Ok(f) => V::Float(f),
            Parsed::Invalid => V::Str(s.clone()),
            Parsed::Unsure => return skip("not supported: number too large in the Siemens CSA header"),
        },
        Item::Bytes(b) => {
            let t: Option<String> = if b.is_ascii() { Some(b.iter().map(|&c| c as char).collect()) } else { None };
            match t.as_deref().map(py::parse_float) {
                Some(Parsed::Ok(f)) => V::Float(f),
                Some(Parsed::Unsure) => return skip("not supported: number too large in the Siemens CSA header"),
                _ => V::Str(py::bytes_repr(b)),
            }
        }
    })
}

fn csa_value(tags: &Csa, name: &str, scalar: bool) -> R<V> {
    let Some(items) = tags.get(name) else { return Ok(V::None) };
    if items.is_empty() {
        return Ok(V::None);
    }
    if scalar {
        return csa_item_float(&items[0]);
    }
    Ok(V::List(items.iter().map(csa_item_float).collect::<R<_>>()?))
}

/// nibabel's `get_csa_header(ds, 'image')`.
fn csa_image_header(ctx: Ctx) -> R<Option<Csa>> {
    if !ctx.ds.contains(0x0029_0010) {
        return Ok(None);
    }
    let mut start = None;
    for e in &ctx.ds.elems {
        if e.tag >> 16 != 0x29 {
            continue;
        }
        let elno = e.tag & 0xffff;
        if elno > 0xff {
            break;
        }
        let vr = reader::resolved_vr(ctx, e)?;
        if vr != "LO" && vr != "OB" {
            continue;
        }
        let matched = match reader::value(ctx, e)? {
            PV::Str(s) => s == "SIEMENS CSA HEADER",
            PV::Bytes(b) => reader::latin1(b) == "SIEMENS CSA HEADER",
            _ => false,
        };
        if matched {
            start = Some(elno * 0x100);
            break;
        }
    }
    let Some(start) = start else { return Ok(None) };
    let Some(e) = ctx.ds.get(0x0029_0000 | (start + 0x10)) else { return Ok(None) };
    match reader::value(ctx, e)? {
        PV::Bytes(b) => Ok(Some(csa::read(b)?)),
        _ => skip("CSA header is not bytes"),
    }
}

const CSA_FIELDS: &[(&str, &str, bool)] = &[
    ("DiffusionBValue", "B_value", true),
    ("DiffusionGradientOrientation", "DiffusionGradientDirection", false),
    ("SliceMeasurementDuration", "SliceMeasurementDuration", true),
    ("MultibandAccelerationFactor", "MultibandFactor", true),
    ("BandwidthPerPixelPhaseEncode", "BandwidthPerPixelPhaseEncode", true),
];
const CSA_FIELDS2: &[(&str, &str, bool)] = &[
    ("TotalReadoutTime", "TotalReadoutTime", true),
    ("MosaicRefAcqTimes", "MosaicRefAcqTimes", false),
    ("SliceTiming", "SliceTiming", false),
    ("NumberOfImagesInMosaic", "NumberOfImagesInMosaic", true),
    ("DiffusionDirectionality", "DiffusionDirectionality", true),
    ("GradientMode", "GradientMode", true),
    ("B_matrix", "B_matrix", false),
    ("PhaseEncodingDirectionPositive", "PhaseEncodingDirectionPositive", true),
    ("PostLabelDelay", "PostLabelDelay", true),
    ("BolusDuration", "BolusDuration", true),
    ("LabelOffset", "LabelOffset", true),
    ("NumRFBlocks", "NumRFBlocks", true),
    ("RFGap", "RFGap", true),
    ("MeanGzx10", "MeanGzx10", true),
    ("PhiAdjust", "PhiAdjust", true),
    ("T1", "T1", true),
    ("TagDuration", "TagDuration", true),
    ("TagRFFlipAngle", "TagRFFlipAngle", true),
    ("TagRFDuration", "TagRFDuration", true),
    ("TagRFSeparation", "TagRFSeparation", true),
    ("MeanTagGradient", "MeanTagGradient", true),
    ("TagGradientAmplitude", "TagGradientAmplitude", true),
    ("MaximumT1Opt", "MaximumT1Opt", true),
    ("InitialPostLabelDelay", "InitialPostLabelDelay", false),
    ("TagPlaneDThickness", "TagPlaneDThickness", true),
];

/// `_extract_csa_metadata`.
fn csa_metadata(ctx: Ctx) -> R<Row> {
    let mut m = Row::new();
    let Some(tags) = csa_image_header(ctx)? else { return Ok(m) };
    for (k, n, s) in CSA_FIELDS {
        set(&mut m, k, csa_value(&tags, n, *s)?);
    }
    let bw = m.get("BandwidthPerPixelPhaseEncode").cloned().unwrap();
    let pe = reader::get_kw(ctx, "InPlanePhaseEncodingDirection")?;
    let recon = match pe {
        Some(PV::Str(s)) if s == "ROW" => reader::get_kw(ctx, "Columns")?,
        Some(PV::Str(s)) if s == "COL" => reader::get_kw(ctx, "Rows")?,
        _ => None,
    };
    let ees = match (&bw, recon) {
        (V::Float(b), Some(r)) if *b > 0.0 => match r {
            PV::Int(0) | PV::None => V::None,
            PV::Str(s) if s.is_empty() => V::None,
            PV::Int(n) => V::Float(1.0 / (b * n as f64)),
            PV::Float(0.0) => V::None,
            PV::Float(f) => V::Float(1.0 / (b * f)),
            _ => return skip("unsupported operand type(s) for *"),
        },
        _ => V::None,
    };
    set(&mut m, "EffectiveEchoSpacing", ees);
    for (k, n, s) in CSA_FIELDS2 {
        set(&mut m, k, csa_value(&tags, n, *s)?);
    }
    Ok(m)
}

/// `re.search(r"\bMB(\d+)", s, re.I)` (with_boundary) or `r"mb(\d+)"`.
fn find_mb(s: &str, with_boundary: bool) -> R<Option<i128>> {
    let c: Vec<char> = s.chars().collect();
    for i in 0..c.len().saturating_sub(2) {
        if !(c[i] == 'm' || c[i] == 'M') || !(c[i + 1] == 'b' || c[i + 1] == 'B') {
            continue;
        }
        if with_boundary && i > 0 && py::is_word(c[i - 1]) {
            continue;
        }
        let mut j = i + 2;
        while j < c.len() && py::is_digit(c[j]) {
            j += 1;
        }
        if j > i + 2 {
            let d: String = c[i + 2..j].iter().map(|&ch| char::from_digit(py::decimal_value(ch).unwrap(), 10).unwrap()).collect();
            return match d.parse() {
                Ok(n) => Ok(Some(n)),
                Err(_) => skip("not supported: multiband factor too large"),
            };
        }
    }
    Ok(None)
}

/// `_extract_inferred_metadata`.
fn inferred(ctx: Ctx) -> R<Row> {
    let mut m = Row::new();
    let put = |m: &mut Row, n: i128| {
        set(m, "MultibandAccelerationFactor", V::Int(n));
        set(m, "MultibandFactor", V::Int(n));
        set(m, "ParallelReductionFactorOutOfPlane", V::Int(n));
    };
    if let Some(v) = reader::get_kw(ctx, "ImageComments")? {
        let PV::Str(s) = v else { return skip("expected string or bytes-like object") };
        if let Some(n) = find_mb(&s, true)? {
            put(&mut m, n);
        }
    }
    if !m.contains_key("MultibandFactor") {
        if let Some(v) = reader::get_kw(ctx, "ProtocolName")? {
            let PV::Str(s) = v else { return skip("expected string or bytes-like object") };
            if let Some(n) = find_mb(&s, false)? {
                put(&mut m, n);
            }
        }
    }
    Ok(m)
}

fn has_digit(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric()))
}

/// `is_combined_coil_from_string`.
fn coil_from_string(v: Option<&V>) -> R<Option<bool>> {
    let s = match v {
        None | Some(V::None) => return Ok(None),
        Some(V::Float(f)) if f.is_nan() => return Ok(None),
        Some(V::Str(s)) if s.is_empty() => return Ok(None),
        // pd.isna on a list gives an array: ambiguous truth value unless it has one item
        Some(V::List(l)) if l.len() == 1 => py::repr_of(&V::List(l.clone())),
        Some(V::List(_)) | Some(V::Dict(_)) => {
            return skip("The truth value of an array with more than one element is ambiguous")
        }
        Some(other) => py::str_of(other),
    };
    if s.contains(';') {
        return Ok(Some(true));
    }
    let c: Vec<char> = s.chars().collect();
    for i in 0..c.len() {
        if c[i] == '-' && i > 0 && py::is_digit(c[i - 1]) && i + 1 < c.len() && py::is_digit(c[i + 1]) {
            return Ok(Some(true));
        }
    }
    if !has_digit(&s) {
        return Ok(Some(true));
    }
    Ok(Some(false))
}

fn coil_from_count(v: Option<&V>) -> Option<bool> {
    let v = v?;
    if v.is_none() {
        return None;
    }
    match py::to_int(v) {
        Parsed::Ok(n) if n > 1 => Some(true),
        Parsed::Ok(1) => Some(false),
        _ => None,
    }
}

fn str_of_meta(m: &Meta, key: &str) -> String {
    // str(_get_metadata_value(metadata, key, ''))
    match m.get(key) {
        Some(v) => py::str_of(v),
        None => String::new(),
    }
}

/// `_metadata_from_dataset`.
fn metadata_from_dataset(ctx: Ctx) -> R<Meta> {
    let mut meta = if ctx.ds.contains(PER_FRAME) {
        Meta { rows: enhanced_rows(ctx)?, is_list: true }
    } else {
        Meta { rows: vec![regular_row(ctx)?], is_list: false }
    };

    let manufacturer = match reader::get_kw(ctx, "Manufacturer")? {
        None => String::new(),
        Some(PV::Str(s)) => py::upper(&s),
        Some(_) => return skip("'MultiValue' object has no attribute 'upper'"),
    };
    let siemens = manufacturer.contains("SIEMENS");
    if siemens {
        let csa_md = csa_metadata(ctx)?;
        if !csa_md.is_empty() {
            meta.update(&csa_md);
        }
    }

    let inf = inferred(ctx)?;
    if !inf.is_empty() {
        meta.update(&inf);
    }

    // CoilType
    let mut combined = coil_from_string(meta.get("(0051,100F)"))?;
    if combined.is_none() {
        combined = coil_from_count(meta.get("MultiCoilElementCount"));
    }
    match combined {
        Some(true) => meta.set("CoilType", V::Str("Combined".into())),
        Some(false) => meta.set("CoilType", V::Str("Uncombined".into())),
        None => {}
    }

    // GE ImageType from (0043,102F)
    if meta.contains("(0043,102F)") {
        let gv = meta.val("(0043,102F)");
        let n = match py::to_int(&gv) {
            Parsed::Ok(n) => n,
            _ => return skip("GE image type value (0043,102F) is not 0-3"),
        };
        let mapped = match n {
            0 => "M",
            1 => "P",
            2 => "REAL",
            3 => "IMAGINARY",
            _ => return skip("GE image type value (0043,102F) is not 0-3"),
        };
        if meta.contains("ImageType") {
            let cur = meta.val("ImageType");
            let new = match cur {
                V::List(mut l) => {
                    l.push(V::Str(mapped.into()));
                    l
                }
                other => vec![other, V::Str(mapped.into())],
            };
            meta.set("ImageType", V::List(new));
        } else {
            meta.set("ImageType", V::List(vec![V::Str(mapped.into())]));
        }
    }

    // Siemens XA phase-encoding polarity (0021,111C)
    if meta.contains("(0021,111C)") {
        let xv = meta.val("(0021,111C)");
        if !xv.is_none() {
            match py::to_int(&xv) {
                Parsed::Ok(n) => {
                    if !meta.contains("PhaseEncodingDirectionPositive") {
                        meta.set("PhaseEncodingDirectionPositive", V::Int(n));
                    }
                }
                Parsed::Invalid => {}
                Parsed::Unsure => return skip("cannot convert float infinity to integer"),
            }
        }
    }

    if siemens {
        ascconv_fields(ctx, &mut meta)?;
    }

    asl_fields(&mut meta, &manufacturer)?;

    // AcquisitionPlane
    if meta.contains("ImageOrientationPatient") {
        let iop = meta.val("ImageOrientationPatient");
        let plane = match &iop {
            V::List(l) if l.len() == 6 => {
                let mut f = [0f64; 6];
                let mut ok = true;
                for (i, x) in l.iter().enumerate() {
                    match py::to_float(x) {
                        Parsed::Ok(v) => f[i] = v,
                        Parsed::Invalid => ok = false,
                        Parsed::Unsure => return skip("not supported: ImageOrientationPatient number too large"),
                    }
                }
                if !ok {
                    "Unknown"
                } else {
                    let (r, c) = (&f[..3], &f[3..]);
                    let n = [r[1] * c[2] - r[2] * c[1], r[2] * c[0] - r[0] * c[2], r[0] * c[1] - r[1] * c[0]];
                    let a = [n[0].abs(), n[1].abs(), n[2].abs()];
                    let mut idx = 0;
                    for i in 1..3 {
                        if a[i] > a[idx] {
                            idx = i;
                        }
                    }
                    ["sagittal", "coronal", "axial"][idx]
                }
            }
            _ => "Unknown",
        };
        meta.set("AcquisitionPlane", V::Str(plane.into()));
    }
    Ok(meta)
}

fn ascconv_fields(ctx: Ctx, meta: &mut Meta) -> R<()> {
    let mut raw_csa: Option<&[u8]> = None;
    for tag in [0x0029_1020u32, 0x0021_1019] {
        if let Some(e) = ctx.ds.get(tag) {
            if let PV::Bytes(b) = reader::value(ctx, e)? {
                if !b.is_empty() {
                    raw_csa = Some(b);
                    break;
                }
            }
        }
    }
    let Some(raw) = raw_csa else { return Ok(()) };
    let find = |pat: &[u8]| find_bytes(raw, pat);
    let (Some(start), Some(end)) = (find(b"### ASCCONV BEGIN"), find(b"### ASCCONV END ###")) else { return Ok(()) };
    let stop = (end + 19).min(raw.len());
    let section = if start < stop { &raw[start..stop] } else { &[][..] };
    let parsed = cached_parse(section)?;
    let asc = &*parsed;
    if let A::Dict(d) = asc {
        if d.is_empty() {
            return Ok(());
        }
    }

    // CoilCombinationMethod
    if let Some(m) = ascconv::lookup(asc, "ucCoilCombineMode") {
        let name = match m {
            A::Int(1) | A::Bool(true) => "Sum of Squares".to_string(),
            A::Int(2) => "Adaptive Combine".to_string(),
            A::Float(f) if *f == 1.0 => "Sum of Squares".to_string(),
            A::Float(f) if *f == 2.0 => "Adaptive Combine".to_string(),
            A::Int(i) => format!("Unknown ({i})"),
            A::Float(f) => format!("Unknown ({})", py::float_repr(*f)),
            A::Str(s) => format!("Unknown ({s})"),
            A::Bool(b) => format!("Unknown ({})", if *b { "True" } else { "False" }),
            _ => return skip("unhashable type"),
        };
        meta.set("CoilCombinationMethod", V::Str(name));
    }

    // AccelerationFactorPE
    if let Some(a) = ascconv::lookup(asc, "sPat.lAccelFactPE") {
        match a {
            A::Int(i) if *i > 1 => meta.set("AccelerationFactorPE", V::Int(*i)),
            A::Float(f) if *f > 1.0 => meta.set("AccelerationFactorPE", V::Float(*f)),
            A::Int(_) | A::Float(_) | A::Bool(_) => {}
            _ => return skip("'>' not supported between instances"),
        }
    }

    let asl_mode = ascconv::lookup(asc, "sAsl.ulMode");
    let seq_file = match ascconv::lookup(asc, "tSequenceFileName") {
        Some(a) if a.truthy() => match a {
            A::Str(s) => s.clone(),
            _ => return skip("object has no attribute 'upper'"),
        },
        _ => String::new(),
    };
    let is_ve = py::upper(&seq_file).contains("VEPCASL");
    let seq_lower = py::lower(&seq_file);
    let is_pasl_name = seq_lower.contains("_pasl") || seq_lower.contains("pasl_");
    if !seq_file.is_empty() {
        meta.set("PulseSequenceDetails", V::Str(seq_file.clone()));
    }

    let f_of = |a: &A| -> R<Option<f64>> {
        match ascconv::to_float(a) {
            Parsed::Ok(f) => Ok(Some(f)),
            Parsed::Invalid => Ok(None),
            Parsed::Unsure => skip("not supported: ASCCONV number too large"),
        }
    };
    let nonempty = |a: &A| a.truthy() && !matches!(a, A::List(l) if l.is_empty());

    if is_ve {
        let is3d = seq_lower.contains("jw_tgse") || seq_lower.contains("tgse_vepcasl");
        if let Some(A::List(al)) = ascconv::lookup(asc, "sWipMemBlock.alFree") {
            if !al.is_empty() {
                let (iflip, idur, isep, it1, p0, p1) = if is3d { (6, 7, 8, 9, 30, 38) } else { (4, 5, 6, 10, 11, 31) };
                if al.len() > iflip && nonempty(&al[iflip]) {
                    if let Some(f) = f_of(&al[iflip])? {
                        meta.set("TagRFFlipAngle", V::Float(f));
                    }
                }
                if al.len() > idur && nonempty(&al[idur]) {
                    if let Some(f) = f_of(&al[idur])? {
                        meta.set("TagRFDuration", V::Float(f / 1_000_000.0));
                    }
                }
                if al.len() > isep && nonempty(&al[isep]) {
                    if let Some(f) = f_of(&al[isep])? {
                        meta.set("TagRFSeparation", V::Float(f / 1_000_000.0));
                    }
                }
                if al.len() > it1 && nonempty(&al[it1]) {
                    if let Some(f) = f_of(&al[it1])? {
                        meta.set("MaximumT1Opt", V::Float(f / 1000.0));
                    }
                }
                let mut plds = Vec::new();
                for x in al.iter().take(p1.min(al.len())).skip(p0) {
                    if nonempty(x) && !ascconv::eq_int(Some(x), 0) {
                        if let Some(f) = f_of(x)? {
                            plds.push(V::Float(f / 1000.0));
                        }
                    }
                }
                if !plds.is_empty() {
                    meta.set("InitialPostLabelDelay", V::List(plds));
                }
            }
        }
        meta.set("ArterialSpinLabelingType", V::Str("PCASL".into()));
    } else if (ascconv::eq_int(asl_mode, 1) || ascconv::eq_int(asl_mode, 4)) && !is_pasl_name {
        if let Some(A::List(ad)) = ascconv::lookup(asc, "sWipMemBlock.adFree") {
            if !ad.is_empty() {
                if ad.len() > 1 && nonempty(&ad[1]) {
                    if let Some(f) = f_of(&ad[1])? {
                        meta.set("LabelOffset", V::Float(f));
                    }
                }
                if ad.len() > 2 && nonempty(&ad[2]) {
                    if let Some(f) = f_of(&ad[2])? {
                        meta.set("PostLabelDelay", V::Float(f / 1_000_000.0));
                    }
                }
            }
        }
        meta.set("ArterialSpinLabelingType", V::Str("PCASL".into()));
    } else if ascconv::eq_int(asl_mode, 2) || is_pasl_name {
        if let Some(A::List(ti)) = ascconv::lookup(asc, "alTI") {
            if !ti.is_empty() {
                if nonempty(&ti[0]) {
                    if let Some(f) = f_of(&ti[0])? {
                        meta.set("BolusDuration", V::Float(f / 1_000_000.0));
                    }
                }
                if ti.len() > 2 && nonempty(&ti[2]) {
                    if let Some(f) = f_of(&ti[2])? {
                        meta.set("InversionTime", V::Float(f / 1_000_000.0));
                    }
                }
            }
        }
        meta.set("ArterialSpinLabelingType", V::Str("PASL".into()));
    }

    if let Some(lr) = ascconv::lookup(asc, "lRepetitions") {
        if !meta.contains("NumberOfTemporalPositions") {
            let n = match lr {
                A::Int(i) => Some(*i),
                A::Bool(b) => Some(*b as i128),
                A::Float(f) => {
                    if f.is_nan() {
                        None
                    } else if f.is_infinite() {
                        return skip("cannot convert float infinity to integer");
                    } else {
                        Some(f.trunc() as i128)
                    }
                }
                A::Str(s) => match py::parse_int(s) {
                    Parsed::Ok(i) => Some(i),
                    Parsed::Invalid => None,
                    Parsed::Unsure => return skip("not supported: ASCCONV lRepetitions too large"),
                },
                _ => None,
            };
            if let Some(n) = n {
                meta.set("NumberOfTemporalPositions", V::Int(n + 1));
            }
        }
    }
    Ok(())
}

/// `bytes.find(pat)`.
fn find_bytes(hay: &[u8], pat: &[u8]) -> Option<usize> {
    memchr::memmem::find(hay, pat)
}

fn cached_parse(section: &[u8]) -> R<std::sync::Arc<A>> {
    use std::cell::RefCell;
    use std::sync::Arc;
    thread_local! {
        static CACHE: RefCell<Vec<(Vec<u8>, Arc<A>)>> = const { RefCell::new(Vec::new()) };
    }
    if let Some(a) = CACHE.with(|c| c.borrow().iter().find(|(k, _)| k == section).map(|(_, a)| a.clone())) {
        return Ok(a);
    }
    let text = reader::latin1(section);
    let a = Arc::new(ascconv::parse_buffer(&text)?);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= 8 {
            c.remove(0);
        }
        c.push((section.to_vec(), a.clone()));
    });
    Ok(a)
}

fn asl_fields(meta: &mut Meta, manufacturer: &str) -> R<()> {
    let it = meta.val("ImageType");
    let it_str = if py::truthy(&it) {
        match &it {
            V::List(l) => l.iter().map(py::str_of).collect::<Vec<_>>().join(" ").to_uppercase(),
            other => py::str_of(other).to_uppercase(),
        }
    } else {
        String::new()
    };
    let is_asl = it_str.contains("ASL") || it_str.contains("PERFUSION");

    if manufacturer.contains("PHILIPS") {
        let td = meta.val("TriggerDelayTime");
        if !td.is_none() && !meta.contains("PostLabelDelay") {
            match py::to_float(&td) {
                Parsed::Ok(f) => meta.set("PostLabelDelay", V::Float(f / 1000.0)),
                Parsed::Invalid => {}
                Parsed::Unsure => return skip("not supported: TriggerDelayTime number too large"),
            }
        }
    }

    if !meta.contains("ArterialSpinLabelingType") || meta.val("ArterialSpinLabelingType").is_none() {
        let has_pcasl = ["PostLabelDelay", "TagDuration", "NumRFBlocks", "RFGap"].iter().any(|k| !meta.val(k).is_none());
        let has_pasl = !meta.val("BolusDuration").is_none() && !meta.val("InversionTime").is_none();
        let name = format!(
            "{} {} {} {}",
            py::lower(&str_of_meta(meta, "SequenceName")),
            py::lower(&str_of_meta(meta, "ProtocolName")),
            py::lower(&str_of_meta(meta, "SeriesDescription")),
            py::lower(&str_of_meta(meta, "PulseSequenceDetails"))
        );
        let t = if name.contains("pcasl") || name.contains("pseudo") {
            Some("PCASL")
        } else if name.contains("pasl") || name.contains("ep2d_pasl") {
            Some("PASL")
        } else if name.contains("casl") {
            Some("CASL")
        } else if has_pcasl && is_asl {
            Some("PCASL")
        } else if has_pasl && is_asl {
            Some("PASL")
        } else {
            None
        };
        if let Some(t) = t {
            meta.set("ArterialSpinLabelingType", V::Str(t.into()));
        }
    }

    if !meta.contains("LabelingDuration") || meta.val("LabelingDuration").is_none() {
        let td = meta.val("TagDuration");
        if !td.is_none() {
            meta.set("LabelingDuration", td);
        } else {
            let n = meta.val("NumRFBlocks");
            let g = meta.val("RFGap");
            if !n.is_none() && !g.is_none() {
                match (py::to_float(&n), py::to_float(&g)) {
                    (Parsed::Ok(a), Parsed::Ok(b)) => meta.set("LabelingDuration", V::Float(a * b)),
                    (Parsed::Unsure, _) | (_, Parsed::Unsure) => return skip("not supported: labeling duration number too large"),
                    _ => {}
                }
            }
        }
    }

    if meta.val("ArterialSpinLabelingType") == V::Str("PASL".into()) {
        let bd = meta.val("BolusDuration");
        if !bd.is_none() && !meta.contains("LabelingDuration") {
            meta.set("LabelingDuration", bd);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// What reading one file gives.
#[derive(Debug)]
pub enum Outcome {
    /// One row (regular file, `is_list` false) or one per frame.
    Rows { rows: Vec<Row>, is_list: bool },
    /// dicompare skips this file (the reason is logged).
    Skip(String),
    /// Read at least this many bytes and try again.
    NeedMore(usize),
}

fn from_stop(s: reader::Stop) -> Outcome {
    match s {
        reader::Stop::NeedMore(n) => Outcome::NeedMore(n),
        reader::Stop::NotDicom(w) => Outcome::Skip(w),
        reader::Stop::Skip(w) => Outcome::Skip(w),
    }
}

/// `load_dicom(bytes)`: the metadata dict (or list of dicts), or Skip with
/// the reason (files without the DICM prefix, files pydicom or dicompare's
/// Python code raised on, malformed files not reproduced).
pub fn load_dicom(buf: &[u8], complete: bool) -> Outcome {
    let mut inflated = None;
    let file = match reader::read_file(buf, complete, &mut inflated) {
        Ok(f) => f,
        Err(s) => return from_stop(s),
    };
    let ctx = Ctx { ds: &file.ds, parent: None };
    match metadata_from_dataset(ctx) {
        Ok(m) => Outcome::Rows { rows: m.rows, is_list: m.is_list },
        Err(s) => from_stop(s),
    }
}

/// `_load_one_dicom(source, key)`: rows with DICOM_Path and an int
/// InstanceNumber, or Skip for the files dicompare skips (not DICOM, no
/// Modality, no usable InstanceNumber).
pub fn load_one(buf: &[u8], complete: bool, key: &str) -> Outcome {
    let mut inflated = None;
    let file = match reader::read_file(buf, complete, &mut inflated) {
        Ok(f) => f,
        Err(s) => return from_stop(s),
    };
    let ctx = Ctx { ds: &file.ds, parent: None };
    if !file.ds.contains(0x0008_0060) {
        return Outcome::Skip(format!("File lacks required Modality field - likely not a valid DICOM image: {key}"));
    }
    let mut m = match metadata_from_dataset(ctx) {
        Ok(m) => m,
        Err(s) => return from_stop(s),
    };
    for row in &mut m.rows {
        set(row, "DICOM_Path", V::Str(key.to_string()));
        let inum = match row.get("InstanceNumber") {
            None => return Outcome::Skip("'InstanceNumber'".into()),
            Some(v) => match py::to_int(v) {
                Parsed::Ok(n) => n,
                _ => return Outcome::Skip(format!("InstanceNumber {} is not an integer", py::repr_of(v))),
            },
        };
        set(row, "InstanceNumber", V::Int(inum));
    }
    Outcome::Rows { rows: m.rows, is_list: m.is_list }
}
