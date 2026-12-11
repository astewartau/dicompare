//! Field lookups without pydicom: tag information for a field name or tag
//! (`get_tag_info`), DICOM dictionary search (`search_dicom_dictionary`),
//! field categories for generated test DICOMs (`categorize_fields`,
//! `get_unhandled_field_warnings`) and the field registry checks
//! (`dicompare.fields.check_value`). Each follows the Python function it
//! replaces, on pydicom's own dictionaries (generated into [`crate::dict`]).

use crate::dict;
use crate::py;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

/// `get_tag_info(field_or_tag)`.
#[derive(Debug, Clone, PartialEq)]
pub struct TagInfo {
    /// "(GGGG,EEEE)", or None for derived fields.
    pub tag: Option<String>,
    pub name: String,
    pub typ: String,
    /// "standard" or "derived".
    pub field_type: &'static str,
}

impl TagInfo {
    pub fn json(&self) -> Value {
        let mut m = Map::new();
        m.insert("tag".into(), self.tag.clone().map(Value::String).unwrap_or(Value::Null));
        m.insert("name".into(), Value::String(self.name.clone()));
        m.insert("type".into(), Value::String(self.typ.clone()));
        m.insert("fieldType".into(), Value::String(self.field_type.into()));
        Value::Object(m)
    }

    /// The tag without parentheses ("GGGG,EEEE"), as schemas store it.
    pub fn bare_tag(&self) -> Option<String> {
        self.tag.as_deref().map(|t| t.trim_matches(|c| c == '(' || c == ')').to_string())
    }
}

/// dicompare.schema.tags.PRIVATE_TAGS
const PRIVATE_TAGS: &[(&str, &str, &str)] = &[
    ("(0051,100F)", "CoilStringIdentifier", "string"),
    ("(0043,102F)", "GEImageType", "number"),
    ("(0021,111C)", "PhaseEncodingDirectionPositiveSiemens", "number"),
];

/// dicompare.schema.tags.VR_TO_DATA_TYPE (VRs not listed are 'string').
fn vr_data_type(vr: &str) -> &'static str {
    match vr {
        "DS" | "FD" | "FL" | "IS" | "SL" | "SS" | "UL" | "US" | "SV" | "UV" => "number",
        "SQ" => "sequence",
        _ => "string",
    }
}

/// `_infer_type_from_tag`.
fn infer_type(tag: u32) -> String {
    let Some(e) = dict::get_entry(tag) else { return "string".into() };
    let base = vr_data_type(e.vr);
    if base == "sequence" {
        return "sequence".into();
    }
    if !e.vm.is_empty() && e.vm != "1" && e.vm != "1-1" {
        format!("list_{base}")
    } else {
        base.to_string()
    }
}

/// `int(part, 16)` and `Tag((group, element))` for the two parts of a tag
/// string; None where Python raises.
fn parse_pair(a: &str, b: &str) -> Option<u32> {
    let (py::Parsed::Ok(g), py::Parsed::Ok(e)) = (py::parse_int16(a), py::parse_int16(b)) else { return None };
    dict::tag_from_pair(g, e).ok()
}

fn tag_string(tag: u32) -> String {
    format!("({:04X},{:04X})", tag >> 16, tag & 0xffff)
}

/// `get_tag_info(field_or_tag)`.
pub fn tag_info(field_or_tag: &str) -> TagInfo {
    let derived = |name: &str| TagInfo { tag: None, name: name.into(), typ: "string".into(), field_type: "derived" };
    if field_or_tag.starts_with('(') && field_or_tag.contains(',') {
        let tag_str = field_or_tag;
        if let Some((_, name, typ)) = PRIVATE_TAGS.iter().find(|(t, _, _)| *t == tag_str) {
            return TagInfo { tag: Some(tag_str.into()), name: (*name).into(), typ: (*typ).into(), field_type: "standard" };
        }
        let unknown = TagInfo { tag: Some(tag_str.into()), name: tag_str.into(), typ: "string".into(), field_type: "standard" };
        let inner = tag_str.trim_matches(|c| c == '(' || c == ')');
        let parts: Vec<&str> = inner.split(',').collect();
        let Some(tag) = parse_pair(parts[0], parts.get(1).copied().unwrap_or("")) else { return unknown };
        let Some(e) = dict::get_entry(tag) else { return unknown };
        let name = if e.name.is_empty() { tag_str.to_string() } else { e.name.to_string() };
        return TagInfo { tag: Some(tag_str.into()), name, typ: infer_type(tag), field_type: "standard" };
    }
    // dicompare.schema.tags.FIELD_TO_KEYWORD_MAP: CoilType has no tag.
    if field_or_tag == "CoilType" {
        return derived(field_or_tag);
    }
    let candidates = [field_or_tag.to_string(), field_or_tag.replace('_', ""), field_or_tag.replace(' ', "")];
    for kw in &candidates {
        if let Some(tag) = dict::tag_for_keyword(kw) {
            return TagInfo { tag: Some(tag_string(tag)), name: field_or_tag.into(), typ: infer_type(tag), field_type: "standard" };
        }
    }
    derived(field_or_tag)
}

/// `_get_vr_for_field(field)`: the VR the web app shows (pydicom's for the
/// field's tag, else "LO").
pub fn vr_for_field(field: &str) -> String {
    let info = tag_info(field);
    if let Some(bare) = info.bare_tag() {
        let parts: Vec<&str> = bare.split(',').collect();
        if parts.len() >= 2 {
            if let Some(tag) = parse_pair(parts[0], parts[1]) {
                if let Some(e) = dict::get_entry(tag) {
                    if !e.vr.is_empty() {
                        return e.vr.to_string();
                    }
                }
            }
        }
    }
    "LO".into()
}

/// `search_dicom_dictionary(query, limit)`: dictionary entries whose
/// keyword, name or tag contains the query (any case), in pydicom's order.
pub fn search(query: &str, limit: f64) -> Value {
    let q = py::lower(query);
    let mut out = Vec::new();
    for (tag, e) in dict::public_entries() {
        if (out.len() as f64) >= limit {
            break;
        }
        if e.keyword.is_empty() {
            continue;
        }
        let tag_str = format!("{:08X}", tag);
        let formatted = format!("{},{}", &tag_str[..4], &tag_str[4..]);
        let vr = if e.vr.is_empty() { "UN" } else { e.vr };
        let vm = if e.vm.is_empty() { "1" } else { e.vm };
        let description = if e.name.is_empty() { e.keyword } else { e.name };
        if py::lower(e.keyword).contains(&q)
            || py::lower(description).contains(&q)
            || formatted.to_lowercase().contains(&q)
            || tag_str.to_lowercase().contains(&q)
        {
            let mut suggested = vr_data_type(vr).to_string();
            if vm != "1" && vm != "1-1" && (suggested == "string" || suggested == "number") {
                suggested = format!("list_{suggested}");
            }
            let mut m = Map::new();
            m.insert("tag".into(), formatted.into());
            m.insert("name".into(), description.into());
            m.insert("keyword".into(), e.keyword.into());
            m.insert("vr".into(), vr.into());
            m.insert("vm".into(), vm.into());
            m.insert("description".into(), description.into());
            m.insert("suggested_data_type".into(), suggested.into());
            m.insert("suggested_validation".into(), "exact".into());
            m.insert("common_values".into(), Value::Array(vec![]));
            out.push(Value::Object(m));
        }
    }
    Value::Array(out)
}

// ---------------------------------------------------------------------------
// Python semantics for JSON values (as json.loads gives them)
// ---------------------------------------------------------------------------

/// `str(value)`.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `repr(value)`.
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                py::float_repr(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        Value::String(s) => py::str_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter().map(|(k, x)| format!("{}: {}", py::str_repr(k), py_repr(x))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// Python truthiness.
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// Python `==` between JSON values (numbers and booleans compare by value).
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (num(a), num(b)) {
        (Some(x), Some(y)) => {
            // ints compare exactly with ints
            if let (Value::Number(m), Value::Number(n)) = (a, b) {
                if let (Some(i), Some(j)) = (m.as_i64(), n.as_i64()) {
                    return i == j;
                }
            }
            x == y
        }
        (Some(_), None) | (None, Some(_)) => false,
        _ => match (a, b) {
            (Value::Null, Value::Null) => true,
            (Value::String(x), Value::String(y)) => x == y,
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
            (Value::Object(x), Value::Object(y)) => {
                x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).map(|q| py_eq(p, q)).unwrap_or(false))
            }
            _ => false,
        },
    }
}

/// Whether a JSON value can be a dict key / set member in Python.
pub fn py_hashable(v: &Value) -> bool {
    !matches!(v, Value::Array(_) | Value::Object(_))
}

// ---------------------------------------------------------------------------
// Field registry (dicompare.fields)
// ---------------------------------------------------------------------------

static REGISTRY_JSON: &str = include_str!("../data/field_registry.json");

/// One registry entry (`registry_to_json`).
#[derive(Debug, Clone)]
pub struct RegEntry {
    pub vocabulary: Option<Vec<Value>>,
    pub continuous: bool,
}

pub fn registry() -> &'static HashMap<String, RegEntry> {
    static R: OnceLock<HashMap<String, RegEntry>> = OnceLock::new();
    R.get_or_init(|| {
        let v: Value = serde_json::from_str(REGISTRY_JSON).expect("field_registry.json");
        let mut out = HashMap::new();
        if let Value::Object(m) = v {
            for (k, e) in m {
                let vocabulary = e.get("vocabulary").and_then(|x| x.as_array()).cloned();
                let continuous = e.get("continuous").and_then(|x| x.as_bool()).unwrap_or(false);
                out.insert(k, RegEntry { vocabulary, continuous });
            }
        }
        out
    })
}

/// Console display strings never stored in DICOM.
const DISPLAY_MARKERS: &[&str] = &[">>", "<<", "->", "<-", "\u{2192}", "\u{2190}"];

/// `dicompare.fields.check_value(keyword, value)`.
pub fn check_value(keyword: &str, value: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    if let Value::String(s) = value {
        if DISPLAY_MARKERS.iter().any(|m| s.contains(m)) {
            problems.push(format!("{keyword}={} looks like a console display string, which DICOM does not store", py_repr(value)));
        }
    }
    let Some(entry) = registry().get(keyword) else { return problems };
    let Some(vocab) = &entry.vocabulary else { return problems };
    if value.is_null() {
        return problems;
    }
    let single = [value.clone()];
    let values: &[Value] = match value {
        Value::Array(a) => a,
        _ => &single,
    };
    let lowered: Vec<String> = vocab.iter().map(|v| py::lower(py::strip(&py_str(v)))).collect();
    let vocab_repr = format!("[{}]", vocab.iter().map(py_repr).collect::<Vec<_>>().join(", "));
    for v in values {
        if vocab.iter().any(|x| py_eq(v, x)) {
            continue;
        }
        let key = py::lower(py::strip(&py_str(v)));
        if lowered.contains(&key) {
            continue;
        }
        problems.push(format!(
            "{keyword}={} is not in the canonical vocabulary {vocab_repr} (raw vendor code or display value?)",
            py_repr(v)
        ));
    }
    problems
}

// ---------------------------------------------------------------------------
// Test-DICOM field categories (dicompare.io.special_fields)
// ---------------------------------------------------------------------------

/// HANDLED_SPECIAL_FIELDS: name and description.
const HANDLED: &[(&str, &str)] = &[
    ("MultibandFactor", "Multiband acceleration factor (stored in ImageComments as \"Unaliased MB{n}/PE{shift}\")"),
    ("MultibandAccelerationFactor", "Multiband acceleration factor (alias of MultibandFactor)"),
    ("ParallelReductionFactorOutOfPlane", "Out-of-plane parallel reduction factor (alias of MultibandFactor)"),
    ("PhaseEncodingShift", "Phase encoding shift for multiband (PE shift in ImageComments)"),
];

/// `categorize_field(name, tag)` for JSON values: Ok((category,
/// description)), or Err with the exception Python raises.
pub fn categorize_field(name: &Value, tag: &Value) -> Result<(&'static str, &'static str), String> {
    if py_truthy(tag) {
        match tag {
            Value::String(t) if t.contains(',') => {
                let inner = t.trim_matches(|c| c == '(' || c == ')');
                let parts: Vec<&str> = inner.split(',').collect();
                let g = py::parse_int16(py::strip(parts[0]));
                let e = py::parse_int16(py::strip(parts[1]));
                match (g, e) {
                    (py::Parsed::Ok(g), py::Parsed::Ok(e)) => match dict::tag_from_pair(g, e) {
                        Ok(_) => return Ok(("standard", "Standard DICOM field")),
                        Err(dict::TagError::Overflow(m)) => return Err(format!("OverflowError: {m}")),
                        Err(dict::TagError::Negative(_)) => {}
                    },
                    (py::Parsed::Unsure, _) | (_, py::Parsed::Unsure) => {
                        return Err("tag numbers this reader does not convert".into());
                    }
                    _ => {}
                }
            }
            Value::String(_) => {}
            Value::Array(a) if a.iter().any(|x| x.as_str() == Some(",")) => {
                return Err("AttributeError: 'list' object has no attribute 'strip'".into());
            }
            Value::Object(m) if m.contains_key(",") => {
                return Err("AttributeError: 'dict' object has no attribute 'strip'".into());
            }
            Value::Array(_) | Value::Object(_) => {}
            _ => return Err("TypeError: argument of type is not iterable".into()),
        }
    }
    if !py_hashable(name) {
        return Err("TypeError: unhashable type".into());
    }
    if let Value::String(n) = name {
        if let Some((_, d)) = HANDLED.iter().find(|(h, _)| h == n) {
            return Ok(("handled", d));
        }
    }
    Ok(("unhandled", "Non-standard field with no encoding method"))
}

fn get_or<'a>(d: &'a Map<String, Value>, k: &str, default: &'a Value) -> &'a Value {
    d.get(k).unwrap_or(default)
}

/// What the web worker's `categorizeFields` returns: the counts of
/// `categorize_fields(fields)` and `get_unhandled_field_warnings(fields,
/// test_data)`. Err when the Python code would raise.
pub fn categorize_summary(fields: &Value, test_data: &Value) -> Result<Value, String> {
    let empty = Value::String(String::new());
    let Value::Array(defs) = fields else { return Err("fields must be a list".into()) };
    let mut counts = [0usize; 3];
    let mut unhandled: Vec<&Map<String, Value>> = Vec::new();
    for d in defs {
        let Value::Object(d) = d else { return Err("AttributeError: field definition is not a dict".into()) };
        let (cat, _) = categorize_field(get_or(d, "name", &empty), get_or(d, "tag", &empty))?;
        match cat {
            "standard" => counts[0] += 1,
            "handled" => counts[1] += 1,
            _ => {
                counts[2] += 1;
                unhandled.push(d);
            }
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    if !unhandled.is_empty() && py_truthy(test_data) {
        // The web app always sends a list of row objects; other shapes are
        // reported as errors (the worker then shows no categories).
        let Value::Array(rows) = test_data else { return Err("test data is not a list of rows".into()) };
        let mut with_data: Vec<String> = Vec::new();
        for row in rows {
            for f in &unhandled {
                let Some(name) = f.get("name") else { return Err("KeyError: 'name'".into()) };
                let present = match row {
                    Value::Object(r) => match name {
                        Value::String(n) => r.get(n).map(|v| !v.is_null()),
                        x if py_hashable(x) => None,
                        _ => return Err("TypeError: unhashable type".into()),
                    },
                    _ => return Err("test data row is not a dict".into()),
                };
                if present == Some(true) {
                    if let Value::String(n) = name {
                        if !with_data.contains(n) {
                            with_data.push(n.clone());
                        }
                    }
                }
            }
        }
        with_data.sort();
        warnings = with_data
            .into_iter()
            .map(|n| format!("'{n}' cannot be encoded in generated DICOMs (no standard tag or encoding method)"))
            .collect();
    }
    let mut m = Map::new();
    m.insert("standardFields".into(), counts[0].into());
    m.insert("handledFields".into(), counts[1].into());
    m.insert("unhandledFields".into(), counts[2].into());
    m.insert("unhandledFieldWarnings".into(), Value::Array(warnings.into_iter().map(Value::String).collect()));
    Ok(Value::Object(m))
}
