//! `analyze_dicom_files_for_ui` from rows: the session table
//! (`prepare_session_dataframe`), acquisitions ([`crate::grouping`]),
//! `build_schema` and the UI shaping, written as the JSON text the web
//! worker sends today (`json.dumps(acquisitions, default=str)`).

use crate::grouping::{assign, Assigned, DEFAULT_SERIES_FIELDS, DEFAULT_SETTINGS_FIELDS, GROUPING_COLUMNS};
use crate::npsort;
use crate::table::{fallback, groupby, py_str, Dtype, Fail, Res, Table};
use crate::value::{Row, V};
use indexmap::IndexMap;
use std::sync::OnceLock;

static UI_FIELDS_TXT: &str = include_str!("../data/ui_fields.txt");

/// Field information as `get_tag_info` / `_get_vr_for_field` give it.
#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub tag: Option<&'static str>,
    pub typ: &'static str,
    pub field_type: &'static str,
    pub vr: &'static str,
}

pub fn ui_fields() -> &'static IndexMap<&'static str, FieldInfo> {
    static T: OnceLock<IndexMap<&'static str, FieldInfo>> = OnceLock::new();
    T.get_or_init(|| {
        UI_FIELDS_TXT
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .map(|l| {
                let p: Vec<&str> = l.split('\t').collect();
                (p[0], FieldInfo { tag: Some(p[1]).filter(|s| !s.is_empty()), typ: p[2], field_type: p[3], vr: p[4] })
            })
            .collect()
    })
}

/// dicompare.config.DEFAULT_DICOM_FIELDS
pub const DEFAULT_DICOM_FIELDS: &[&str] = &[
    "SeriesDescription",
    "SequenceName",
    "SequenceVariant",
    "ScanningSequence",
    "ImageType",
    "Manufacturer",
    "ManufacturerModelName",
    "SoftwareVersion",
    "MRAcquisitionType",
    "SliceThickness",
    "PixelSpacing",
    "Rows",
    "Columns",
    "Slices",
    "AcquisitionMatrix",
    "ReconstructionDiameter",
    "RepetitionTime",
    "EchoTime",
    "InversionTime",
    "FlipAngle",
    "EchoTrainLength",
    "GradientEchoTrainLength",
    "NumberOfTemporalPositions",
    "NumberOfImagesInMosaic",
    "TemporalResolution",
    "SliceTiming",
    "DiffusionBValue",
    "DiffusionGradientOrientation",
    "ParallelAcquisitionTechnique",
    "ParallelReductionFactorInPlane",
    "AccelerationFactorPE",
    "PartialFourier",
    "SliceAccelerationFactor",
    "MultibandFactor",
    "PixelBandwidth",
    "BandwidthPerPixelPhaseEncode",
    "InPlanePhaseEncodingDirection",
    "NumberOfPhaseEncodingSteps",
    "PhaseEncodingDirectionPositive",
    "RectilinearPhaseEncodeReordering",
    "MagneticFieldStrength",
    "ImagingFrequency",
    "ImagedNucleus",
    "TransmitCoilName",
    "ReceiveCoilName",
    "CoilCombinationMethod",
    "SAR",
    "dBdt",
    "NumberOfAverages",
    "CoilType",
    "PercentSampling",
    "PercentPhaseFieldOfView",
    "ScanOptions",
    "AngioFlag",
    "TriggerTime",
    "TriggerSourceOrType",
    "BeatRejectionFlag",
    "LowRRValue",
    "HighRRValue",
    "SpoilingRFPhaseAngle",
    "PerfusionTechnique",
    "SpectrallySelectedExcitation",
    "SaturationRecovery",
    "SpectrallySelectedSuppression",
    "TimeOfFlightContrast",
    "SteadyStatePulseSequence",
    "PartialFourierDirection",
    "ArterialSpinLabelingType",
    "PostLabelDelay",
    "LabelingDuration",
    "BolusDuration",
    "LabelOffset",
    "InitialPostLabelDelay",
    "NumRFBlocks",
    "RFGap",
    "TagDuration",
    "TagRFFlipAngle",
    "TagRFDuration",
    "TagRFSeparation",
    "MeanTagGradient",
    "TagGradientAmplitude",
    "MaximumT1Opt",
    "TagPlaneDThickness",
    "PhiAdjust",
    "T1",
    "MeanGzx10",
];

/// Every column the acquisition table reads.
pub fn needed_columns() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::new();
    for f in DEFAULT_DICOM_FIELDS
        .iter()
        .chain(DEFAULT_SETTINGS_FIELDS)
        .chain(DEFAULT_SERIES_FIELDS)
        .chain(GROUPING_COLUMNS)
        .chain(&["NumberOfImagesInMosaic", "SliceLocation", "SeriesDescription", "DICOM_Path", "InstanceNumber"])
        .chain(&["Acquisition", "Patient", "Series", "RunNumber"])
    {
        if !v.contains(f) {
            v.push(f);
        }
    }
    v
}

/// JSON values as Python's json.dumps writes them.
#[derive(Debug, Clone)]
pub enum J {
    Null,
    Int(i128),
    Float(f64),
    Str(String),
    List(Vec<J>),
    Obj(Vec<(&'static str, J)>),
    Map(Vec<(String, J)>),
}

/// make_json_serializable of a table value.
pub fn to_j(v: &V) -> J {
    match v {
        V::None => J::Null,
        V::Int(i) => J::Int(*i),
        V::Float(f) => {
            if f.is_finite() {
                J::Float(*f)
            } else {
                J::Null
            }
        }
        V::Str(s) => J::Str(s.clone()),
        V::List(l) => J::List(l.iter().map(to_j).collect()),
        V::Dict(d) => J::List(d.iter().map(|(k, x)| J::List(vec![J::Str(k.clone()), to_j(x)])).collect()),
    }
}

fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `json.dumps(value)` (default separators, ensure_ascii).
pub fn dump(out: &mut String, j: &J) {
    match j {
        J::Null => out.push_str("null"),
        J::Int(i) => out.push_str(&i.to_string()),
        J::Float(f) => out.push_str(&crate::py::float_repr(*f)),
        J::Str(s) => write_str(out, s),
        J::List(l) => {
            out.push('[');
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump(out, x);
            }
            out.push(']');
        }
        J::Obj(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_str(out, k);
                out.push_str(": ");
                dump(out, x);
            }
            out.push('}');
        }
        J::Map(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_str(out, k);
                out.push_str(": ");
                dump(out, x);
            }
            out.push('}');
        }
    }
}

/// determine_field_type_from_values
fn data_type(field: &str, values: &[&J]) -> String {
    let typ = ui_fields().get(field).map(|f| f.typ).unwrap_or("string");
    if typ.starts_with("list_") || typ == "sequence" {
        return typ.to_string();
    }
    let multiple = values.iter().any(|v| match v {
        J::List(_) => true,
        J::Str(s) => s.contains('\\'),
        _ => false,
    });
    if multiple && (typ == "string" || typ == "number") {
        format!("list_{typ}")
    } else {
        typ.to_string()
    }
}

/// One field of a built schema: its name and the value (`build_schema`).
pub struct SchemaField {
    pub field: String,
    pub value: J,
}

/// One acquisition of a built schema: fields every image shares, and one
/// series per combination of the fields that vary.
pub struct SchemaAcq {
    pub fields: Vec<SchemaField>,
    pub series: Vec<(String, Vec<SchemaField>)>,
}

fn info(field: &str) -> Res<&'static FieldInfo> {
    match ui_fields().get(field) {
        Some(i) => Ok(i),
        None => fallback(format!("no field information for {field}")),
    }
}

/// Sort the table's rows as prepare_session_dataframe does (InstanceNumber,
/// numpy's quicksort). `order` comes from numpy itself when given.
pub fn session_order(t: &Table) -> Res<Vec<usize>> {
    let Some(c) = t.col("InstanceNumber") else { return fallback("no InstanceNumber") };
    if c.dtype != Dtype::Int {
        return fallback("InstanceNumber is not an integer column");
    }
    let keys: Vec<i128> = c.cells.iter().map(|v| if let V::Int(i) = v { *i } else { 0 }).collect();
    Ok(npsort::argsort(&keys, |a, b| a < b))
}

/// The acquisition table for the web UI, as JSON text.
pub fn analyze_rows(rows: &[Row], order: Option<Vec<usize>>, timestamp: &str) -> Res<String> {
    if rows.is_empty() {
        return Err(Fail::Error("No session data found to process.".into()));
    }
    let names = needed_columns();
    let mut t = Table::from_rows(rows, &names)?;
    let order = match order {
        Some(o) => o,
        None => session_order(&t)?,
    };
    if order.len() != t.n {
        return fallback("row order of the wrong length");
    }
    t.permute(&order);
    let available: Vec<&'static str> = DEFAULT_DICOM_FIELDS.iter().copied().filter(|f| t.has(f)).collect();
    let a = assign(&t, DEFAULT_SETTINGS_FIELDS, DEFAULT_SERIES_FIELDS)?;
    let acqs = ui_acquisitions(&t, &a, &available, timestamp)?;
    let mut out = String::new();
    dump(&mut out, &acqs);
    Ok(out)
}

/// `build_schema(df, reference)` on a table whose acquisitions are already
/// assigned (`acquisition`, one label per row): per acquisition (sorted by
/// name), the reference fields with one value, and a series for each
/// combination of the fields that vary. With `ui_info`, every field must
/// have web field information (the acquisition table needs it).
pub fn build_schema(
    t: &Table,
    acquisition: &[String],
    reference: &[&str],
    ui_info: bool,
) -> Res<IndexMap<String, SchemaAcq>> {
    let info = |f: &str| if ui_info { info(f).map(|_| ()) } else { Ok(()) };
    let reference: Vec<&str> = if reference.is_empty() {
        DEFAULT_SETTINGS_FIELDS.iter().copied().filter(|f| t.has(f)).collect()
    } else {
        reference.to_vec()
    };
    let available: Vec<&str> = reference.iter().copied().filter(|f| t.has(f)).collect();
    let mut by_acq: std::collections::BTreeMap<&str, Vec<usize>> = Default::default();
    for (r, a) in acquisition.iter().enumerate().take(t.n) {
        by_acq.entry(a.as_str()).or_default().push(r);
    }
    let mut schema: IndexMap<String, SchemaAcq> = IndexMap::new();
    for (name, rows) in &by_acq {
        let mut entry = SchemaAcq { fields: Vec::new(), series: Vec::new() };
        let mut varying: Vec<&str> = Vec::new();
        for &f in &available {
            let c = t.col(f).unwrap();
            let u = c.unique_rows(rows);
            if u.len() == 1 {
                info(f)?;
                entry.fields.push(SchemaField { field: f.to_string(), value: to_j(&c.cells[u[0]]) });
            } else if u.len() > 1 {
                varying.push(f);
            }
        }
        if !varying.is_empty() {
            // A field listed twice groups as once (the same rows, in the same order); it is
            // written twice, as pandas does.
            let mut distinct: Vec<&str> = Vec::new();
            for f in &varying {
                if !distinct.contains(f) {
                    distinct.push(f);
                }
            }
            let g = groupby(t, &distinct, rows)?;
            for (i, key) in g.keys.iter().enumerate() {
                let mut fields = Vec::new();
                for f in varying.iter() {
                    info(f)?;
                    let j = distinct.iter().position(|d| d == f).unwrap();
                    let mut v = key[j].clone();
                    if let V::List(l) = &v {
                        if l.len() == 1 && matches!(l[0], V::List(_)) {
                            v = l[0].clone();
                        }
                    }
                    fields.push(SchemaField { field: f.to_string(), value: to_j(&v) });
                }
                entry.series.push((format!("Series {:02}", i + 1), fields));
            }
        }
        schema.insert(crate::check::ui_name(name), entry);
    }
    Ok(schema)
}

fn tag_j(f: &FieldInfo) -> J {
    match f.tag {
        Some(t) => J::Str(t.to_string()),
        None => J::Null,
    }
}

fn is_alnum(c: char) -> bool {
    c.is_alphanumeric()
}

fn ui_acquisitions(t: &Table, a: &Assigned, available: &[&'static str], timestamp: &str) -> Res<J> {
    let schema = build_schema(t, &a.acquisition, available, true)?;
    let mut out: Vec<J> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    for (key, entry) in &schema {
        let rows: Vec<usize> = (0..t.n).filter(|&r| a.acquisition[r] == *key).collect();
        let mut acq_fields = Vec::new();
        for f in &entry.fields {
            let fi = info(&f.field)?;
            let vals: Vec<&J> = if matches!(f.value, J::Null) { vec![] } else { vec![&f.value] };
            acq_fields.push(J::Obj(vec![
                ("tag", tag_j(fi)),
                ("name", J::Str(f.field.clone())),
                ("keyword", J::Str(f.field.clone())),
                ("value", f.value.clone()),
                ("vr", J::Str(fi.vr.into())),
                ("level", J::Str("acquisition".into())),
                ("dataType", J::Str(data_type(&f.field, &vals))),
                ("fieldType", J::Str(fi.field_type.into())),
                ("consistency", J::Str("constant".into())),
                ("validationRule", J::Obj(vec![("type", J::Str("exact".into()))])),
            ]));
        }
        let mut series_fields = Vec::new();
        let mut series_list = Vec::new();
        if !entry.series.is_empty() {
            let mut per_field: IndexMap<&str, Vec<J>> = IndexMap::new();
            for (_, fields) in &entry.series {
                for f in fields {
                    per_field.entry(f.field.as_str()).or_default().push(f.value.clone());
                }
            }
            for (name, values) in &per_field {
                let fi = info(name)?;
                let refs: Vec<&J> = values.iter().filter(|v| !matches!(v, J::Null)).collect();
                series_fields.push(J::Obj(vec![
                    ("tag", tag_j(fi)),
                    ("name", J::Str(name.to_string())),
                    ("keyword", J::Str(name.to_string())),
                    ("values", J::List(values.clone())),
                    ("vr", J::Str(fi.vr.into())),
                    ("level", J::Str("series".into())),
                    ("dataType", J::Str(data_type(name, &refs))),
                    ("fieldType", J::Str(fi.field_type.into())),
                    ("consistency", J::Str("varying".into())),
                    ("validationRule", J::Obj(vec![("type", J::Str("exact".into()))])),
                ]));
            }
            for (sname, fields) in &entry.series {
                let arr = fields
                    .iter()
                    .map(|f| {
                        let fi = info(&f.field)?;
                        Ok(J::Obj(vec![
                            ("name", J::Str(f.field.clone())),
                            ("tag", tag_j(fi)),
                            ("value", f.value.clone()),
                            ("fieldType", J::Str(fi.field_type.into())),
                        ]))
                    })
                    .collect::<Res<Vec<J>>>()?;
                series_list.push(J::Obj(vec![("name", J::Str(sname.clone())), ("fields", J::List(arr))]));
            }
        }
        let mut series_desc = key.clone();
        if let Some(c) = t.col("SeriesDescription") {
            if let Some(&r) = rows.iter().find(|&&r| !c.is_na(r)) {
                series_desc = py_str(&c.cells[r]);
            }
        }
        let base: String = key.replace([' ', '-', '/'], "_");
        let base: String = base.chars().filter(|&c| is_alnum(c) || c == '_').collect();
        let id = if ids.contains(&base) {
            let mut k = 2;
            while ids.contains(&format!("{base}_{k}")) {
                k += 1;
            }
            format!("{base}_{k}")
        } else {
            base
        };
        ids.push(id.clone());
        let slice_count: i128 = match t.col("NumberOfImagesInMosaic").filter(|c| c.any_notna(&rows)) {
            Some(c) => match &c.cells[rows[0]] {
                V::Int(i) => *i,
                V::Float(f) if f.is_finite() => f.trunc() as i128,
                _ => return fallback("NumberOfImagesInMosaic of the first image is not a number"),
            },
            None => match t.col("SliceLocation") {
                Some(c) if c.unique_rows(&rows).len() > 1 => c.unique_rows(&rows).len() as i128,
                _ => rows.len() as i128,
            },
        };
        let mut mapping: Vec<(String, J)> = Vec::new();
        if t.has("DICOM_Path") && !entry.series.is_empty() {
            let path = t.col("DICOM_Path").unwrap();
            let varying: Vec<&str> =
                available.iter().copied().filter(|f| t.col(f).unwrap().unique_rows(&rows).len() > 1).collect();
            let paths = |rs: &[usize]| J::List(rs.iter().map(|&r| to_j(&path.cells[r])).collect());
            if !varying.is_empty() {
                if varying.iter().collect::<std::collections::HashSet<_>>().len() != varying.len() {
                    return fallback("repeated reference field");
                }
                let g = groupby(t, &varying, &rows)?;
                for (i, rs) in g.rows.iter().enumerate() {
                    mapping.push((format!("Series {:02}", i + 1), paths(rs)));
                }
            } else {
                mapping.push(("Series 01".into(), paths(&rows)));
            }
        }
        out.push(J::Obj(vec![
            ("id", J::Str(id)),
            ("protocolName", J::Str(key.clone())),
            ("seriesDescription", J::Str(series_desc)),
            ("totalFiles", J::Int(rows.len() as i128)),
            ("sliceCount", J::Int(slice_count)),
            ("acquisitionFields", J::List(acq_fields)),
            ("seriesFields", J::List(series_fields)),
            ("series", J::List(series_list)),
            ("seriesFileMapping", J::Map(mapping)),
            (
                "metadata",
                J::Obj(vec![
                    ("analysis_timestamp", J::Str(timestamp.to_string())),
                    ("source", J::Str("dicom_analysis".into())),
                ]),
            ),
        ]));
    }
    Ok(J::List(out))
}

/// `[status, text]` for a result: 0 with the acquisitions JSON, 1 with the
/// error the Python code raises, 2 with why the pandas code must run.
pub fn outcome(r: Res<String>) -> (i32, String) {
    match r {
        Ok(s) => (0, s),
        Err(Fail::Error(m)) => (1, format!("Error analyzing DICOM files: {m}")),
        Err(Fail::Fallback(m)) => (2, m),
    }
}

/// The acquisition table from the parse workers' records JSON
/// (`[[name, status, payload], ...]`, files in load order).
pub fn analyze_records_json(text: &str, timestamp: &str) -> (i32, String) {
    let names = needed_columns();
    let keep: std::collections::HashSet<&str> = names.iter().copied().collect();
    let entries = match crate::jsonin::Parser::new(text).records(Some(&keep)) {
        Ok(e) => e,
        Err(e) => return (2, format!("records could not be read: {e}")),
    };
    let mut rows = Vec::new();
    for (_, e) in entries {
        match e {
            crate::jsonin::Entry::Rows(r) => rows.extend(r),
            crate::jsonin::Entry::Skip(_) => {}
            crate::jsonin::Entry::Fallback(_) => return (2, "a file is read by the Python reader".into()),
        }
    }
    outcome(analyze_rows(&rows, None, timestamp))
}
