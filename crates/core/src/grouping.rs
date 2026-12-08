//! `dicompare.session.assign_acquisition_and_run_numbers` on a [`Table`]:
//! acquisitions by protocol, series signatures, runs from SeriesInstanceUID
//! and times, new acquisitions where settings change between runs, and the
//! final Acquisition / Series / RunNumber per row. Follows the pandas code
//! step by step, including its group orders and the text of its series
//! signatures (which decide series numbering).

use crate::table::{fallback, groupby, has_nan, hkey_of, level_repr, level_str, py_str, Dtype, Fail, Res, Table};
use crate::value::V;
use indexmap::IndexMap;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// dicompare.config.DEFAULT_SETTINGS_FIELDS
pub const DEFAULT_SETTINGS_FIELDS: &[&str] = &[
    "ScanOptions",
    "MRAcquisitionType",
    "AngioFlag",
    "SliceThickness",
    "AcquisitionMatrix",
    "RepetitionTime",
    "EchoTime",
    "InversionTime",
    "FlipAngle",
    "NumberOfAverages",
    "ImagedNucleus",
    "MagneticFieldStrength",
    "NumberOfPhaseEncodingSteps",
    "EchoTrainLength",
    "PercentSampling",
    "PercentPhaseFieldOfView",
    "PixelBandwidth",
    "ReceiveCoilName",
    "TransmitCoilName",
    "CoilCombinationMethod",
    "ReconstructionDiameter",
    "InPlanePhaseEncodingDirection",
    "ParallelReductionFactorInPlane",
    "ParallelAcquisitionTechnique",
    "AccelerationFactorPE",
    "TriggerTime",
    "TriggerSourceOrType",
    "BeatRejectionFlag",
    "LowRRValue",
    "HighRRValue",
    "dBdt",
    "GradientEchoTrainLength",
    "SpoilingRFPhaseAngle",
    "DiffusionBValue",
    "PerfusionTechnique",
    "SpectrallySelectedExcitation",
    "SaturationRecovery",
    "SpectrallySelectedSuppression",
    "TimeOfFlightContrast",
    "SteadyStatePulseSequence",
    "PartialFourierDirection",
    "MultibandFactor",
    "ImageType",
    "ArterialSpinLabelingType",
    "PostLabelDelay",
    "LabelingDuration",
    "BolusDuration",
    "LabelOffset",
];

/// dicompare.config.DEFAULT_SERIES_FIELDS
pub const DEFAULT_SERIES_FIELDS: &[&str] = &["SeriesDescription", "ImageType", "InversionTime"];

/// Columns the grouping reads besides the settings and series fields.
pub const GROUPING_COLUMNS: &[&str] = &[
    "ProtocolName",
    "SequenceName",
    "PatientName",
    "PatientID",
    "SeriesInstanceUID",
    "SeriesTime",
    "AcquisitionTime",
];

/// Per-row results (the columns the pandas code adds).
pub struct Assigned {
    pub patient: Vec<V>,
    pub acquisition: Vec<String>,
    pub series: Vec<String>,
    pub run: Vec<i64>,
}

/// dicompare.utils.clean_string
pub fn clean_string(s: &str) -> String {
    const FORBIDDEN: &str = "`~!@#$%^&*()_+=[]{}|;':,.<>?/\\ ";
    let kept: String = s.chars().filter(|c| !FORBIDDEN.contains(*c)).collect();
    kept.to_lowercase()
}

fn notna(v: &V) -> bool {
    !v.is_none()
}

/// `re.sub(r'(_RR)+$', '', s)`
fn strip_rr(s: &str) -> String {
    let (body, nl) = match s.strip_suffix('\n') {
        Some(b) => (b, "\n"),
        None => (s, ""),
    };
    let mut b = body;
    while let Some(x) = b.strip_suffix("_RR") {
        b = x;
    }
    if b.len() == body.len() && nl.is_empty() {
        return s.to_string();
    }
    format!("{b}{nl}")
}

/// `_dicom_time_to_seconds`
fn time_to_seconds(v: &V) -> Res<f64> {
    match v {
        V::None => Ok(0.0),
        V::Str(s) => {
            if s.is_empty() {
                return Ok(0.0);
            }
            let head: Vec<char> = s.split('.').next().unwrap_or("").chars().collect();
            let mut t = head.clone();
            while t.len() < 6 {
                t.push('0');
            }
            let part = |a: usize, b: usize| -> Res<f64> {
                let x: String = t[a..b].iter().collect();
                match crate::py::parse_int(&x) {
                    crate::py::Parsed::Ok(i) => Ok(i as f64),
                    _ => fallback("time value that int() cannot read"),
                }
            };
            Ok(part(0, 2)? * 3600.0 + part(2, 4)? * 60.0 + part(4, 6)?)
        }
        V::Int(i) => Ok(*i as f64),
        V::Float(f) => Ok(*f),
        _ => fallback("time value of an unexpected type"),
    }
}

/// `Series.median()`
fn median(mut x: Vec<f64>) -> Option<f64> {
    if x.is_empty() {
        return None;
    }
    x.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = x.len();
    Some(if n % 2 == 1 { x[n / 2] } else { (x[n / 2 - 1] + x[n / 2]) / 2.0 })
}

/// Rows grouped by a string key, in sorted key order.
fn by_str<'a>(rows: &[usize], key: impl Fn(usize) -> &'a str) -> BTreeMap<&'a str, Vec<usize>> {
    let mut m: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for &r in rows {
        m.entry(key(r)).or_default().push(r);
    }
    m
}

pub fn assign(t: &Table, settings_fields: &[&str], series_fields: &[&str]) -> Res<Assigned> {
    let n = t.n;
    if t.has("Acquisition") || t.has("Patient") || t.has("Series") || t.has("RunNumber") {
        return fallback("rows already hold grouping columns");
    }
    let all: Vec<usize> = (0..n).collect();

    // ===== Stage 1: protocol per row
    let pcol = t.col("ProtocolName");
    let scol = t.col("SequenceName");
    if pcol.is_none() && scol.is_none() {
        return Err(Fail::Error("Neither ProtocolName nor SequenceName found in session data".into()));
    }
    let unknown = V::Str("Unknown".into());
    let protocol: Vec<String> = (0..n)
        .map(|i| {
            let p = pcol.map(|c| &c.cells[i]).filter(|v| notna(v));
            let s = scol.map(|c| &c.cells[i]).filter(|v| notna(v));
            let raw = p.or(s).unwrap_or(&unknown);
            clean_string(&py_str(raw))
        })
        .collect();

    let pn = t.col("PatientName");
    let pid = t.col("PatientID");
    let patient: Vec<V> = (0..n)
        .map(|i| match (pn, pid) {
            (Some(a), Some(b)) => {
                let (x, y) = (&a.cells[i], &b.cells[i]);
                if notna(x) && notna(y) {
                    V::Str(format!("{}|{}", py_str(x), py_str(y)))
                } else if notna(x) {
                    x.clone()
                } else if notna(y) {
                    y.clone()
                } else {
                    unknown.clone()
                }
            }
            (Some(a), None) | (None, Some(a)) => {
                if notna(&a.cells[i]) {
                    a.cells[i].clone()
                } else {
                    unknown.clone()
                }
            }
            (None, None) => unknown.clone(),
        })
        .collect();
    if patient.iter().any(|p| !matches!(p, V::Str(_))) {
        return fallback("patient name or ID that is not text");
    }
    let pstr: Vec<&str> = patient.iter().map(|p| if let V::Str(s) = p { s.as_str() } else { "" }).collect();

    // ===== Stage 2: series signatures within each protocol
    let avail_series: Vec<&str> = series_fields.iter().copied().filter(|f| t.has(f)).collect();
    if avail_series.iter().collect::<HashSet<_>>().len() != avail_series.len() {
        return fallback("repeated series field");
    }
    let mut sig = vec![String::new(); n];
    let mut nsig = vec![String::new(); n];
    let by_protocol = by_str(&all, |r| protocol[r].as_str());
    for rows in by_protocol.values() {
        if avail_series.is_empty() {
            for &r in rows {
                sig[r] = "default".into();
                nsig[r] = "default".into();
            }
            continue;
        }
        let g = groupby(t, &avail_series, rows)?;
        let multi = avail_series.len() > 1;
        let sd = avail_series.iter().position(|f| *f == "SeriesDescription");
        for (key, members) in g.keys.iter().zip(&g.rows) {
            let reprs: Vec<String> =
                key.iter().zip(&g.levels).map(|(v, l)| level_repr(v, l.numeric, multi)).collect();
            let mut nreprs = reprs.clone();
            if let Some(k) = sd {
                let v = &key[k];
                let empty = matches!(v, V::Str(s) if s.is_empty());
                if !v.is_none() && !empty {
                    nreprs[k] = crate::py::str_repr(&strip_rr(&level_str(v)));
                }
            }
            let fmt = |p: &[String]| if p.len() == 1 { format!("({},)", p[0]) } else { format!("({})", p.join(", ")) };
            let s = fmt(&reprs);
            let ns = fmt(&nreprs);
            for &r in members {
                sig[r] = s.clone();
                nsig[r] = ns.clone();
            }
        }
    }

    // ===== Stage 3: runs within each protocol and patient
    let mut run = vec![1i64; n];
    let uidcol = t.col("SeriesInstanceUID");
    for rows in by_protocol.values() {
        for prow in by_str(rows, |r| pstr[r]).values() {
            let time_col = ["SeriesTime", "AcquisitionTime"]
                .iter()
                .filter_map(|f| t.col(f))
                .find(|c| c.any_notna(prow));
            let (Some(tc), Some(uc)) = (time_col, uidcol) else { continue };
            let times = |rs: &[usize]| -> Res<Option<f64>> {
                Ok(median(rs.iter().map(|&r| time_to_seconds(&tc.cells[r])).collect::<Res<Vec<_>>>()?))
            };
            let by_sig = by_str(prow, |r| nsig[r].as_str());
            // repeated series: signatures with more than one SeriesInstanceUID
            let mut repeated: Vec<(&str, Vec<String>)> = Vec::new();
            for (s, srows) in &by_sig {
                let mut uids: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                for &r in srows {
                    match &uc.cells[r] {
                        V::None => {}
                        V::Str(u) => {
                            if seen.insert(u.as_str()) {
                                uids.push(u.clone())
                            }
                        }
                        _ => return fallback("SeriesInstanceUID that is not text"),
                    }
                }
                if uids.len() > 1 {
                    uids.sort();
                    repeated.push((s, uids));
                }
            }
            if repeated.is_empty() {
                continue;
            }
            let mut uid_time: IndexMap<&str, f64> = IndexMap::new();
            for (s, uids) in &repeated {
                for u in uids {
                    let urows: Vec<usize> = by_sig[s]
                        .iter()
                        .copied()
                        .filter(|&r| matches!(&uc.cells[r], V::Str(x) if x == u))
                        .collect();
                    if let Some(m) = times(&urows)? {
                        uid_time.insert(u.as_str(), m);
                    }
                }
            }
            if uid_time.is_empty() {
                return fallback("no times for repeated series");
            }
            let mut sorted: Vec<(&str, f64)> = uid_time.iter().map(|(k, v)| (*k, *v)).collect();
            sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let mut uid_run: HashMap<&str, i64> = HashMap::new();
            let mut current = 1i64;
            let mut start = sorted[0].1;
            for (i, (u, tm)) in sorted.iter().enumerate() {
                if i > 0 && tm - start > 60.0 {
                    current += 1;
                    start = *tm;
                }
                uid_run.insert(u, current);
            }
            let num_runs = current;
            for (s, uids) in &repeated {
                for u in uids {
                    let rn = *uid_run.get(u.as_str()).unwrap_or(&1);
                    for &r in &by_sig[s] {
                        if matches!(&uc.cells[r], V::Str(x) if x == u) {
                            run[r] = rn;
                        }
                    }
                }
            }
            let rep: HashSet<&str> = repeated.iter().map(|(s, _)| *s).collect();
            let mut run_median: Vec<(i64, f64)> = Vec::new();
            for rn in 1..=num_runs {
                let rrows: Vec<usize> =
                    prow.iter().copied().filter(|&r| run[r] == rn && rep.contains(nsig[r].as_str())).collect();
                if !rrows.is_empty() {
                    if let Some(m) = times(&rrows)? {
                        run_median.push((rn, m));
                    }
                }
            }
            // orphan signatures, in order of first appearance
            let mut order: Vec<&str> = Vec::new();
            let mut seen = HashSet::new();
            for &r in prow {
                if seen.insert(nsig[r].as_str()) {
                    order.push(nsig[r].as_str());
                }
            }
            for s in order.into_iter().filter(|s| !rep.contains(s)) {
                let srows = &by_sig[s];
                let closest = match times(srows)? {
                    None => 1,
                    Some(m) => {
                        let mut best = 1;
                        let mut dist = f64::INFINITY;
                        for (rn, rm) in &run_median {
                            let d = (m - rm).abs();
                            if d < dist {
                                dist = d;
                                best = *rn;
                            }
                        }
                        best
                    }
                };
                for &r in srows {
                    run[r] = closest;
                }
            }
        }
    }

    // ===== Stage 4: new acquisition where settings change between runs
    let avail_settings: Vec<&str> = settings_fields.iter().copied().filter(|f| t.has(f)).collect();
    let mut sgroup = vec![0i64; n];
    for rows in by_protocol.values() {
        for prow in by_str(rows, |r| pstr[r]).values() {
            let runs: BTreeSet<i64> = prow.iter().map(|&r| run[r]).collect();
            if runs.len() == 1 {
                continue;
            }
            let signature = |rn: i64| -> Res<Vec<BTreeMap<String, V>>> {
                let rrows: Vec<usize> = prow.iter().copied().filter(|&r| run[r] == rn).collect();
                avail_settings
                    .iter()
                    .map(|f| {
                        let c = t.col(f).unwrap();
                        let mut s = BTreeMap::new();
                        for &r in &rrows {
                            let v = &c.cells[r];
                            if v.is_none() {
                                continue;
                            }
                            if matches!(v, V::List(_)) && has_nan(v) {
                                return fallback("NaN inside a multi-valued setting");
                            }
                            s.entry(hkey_of(v)?).or_insert_with(|| v.clone());
                        }
                        Ok(s)
                    })
                    .collect()
            };
            let mut current = 0i64;
            let mut baseline: Option<Vec<BTreeMap<String, V>>> = None;
            for &rn in &runs {
                let sigv = signature(rn)?;
                match &baseline {
                    None => baseline = Some(sigv),
                    Some(b) => {
                        let mut changed = false;
                        for (x, y) in b.iter().zip(&sigv) {
                            if x.keys().ne(y.keys()) {
                                changed = true;
                                // the pandas code logs sorted() of both sets, which
                                // raises for values that cannot be ordered
                                for set in [x, y] {
                                    let vals: Vec<V> = set.values().cloned().collect();
                                    if crate::table::sorted_check(&vals).is_err() {
                                        return fallback("changed setting whose values cannot be sorted");
                                    }
                                }
                            }
                        }
                        if changed {
                            current += 1;
                            baseline = Some(sigv);
                        }
                    }
                }
                for &r in prow {
                    if run[r] == rn {
                        sgroup[r] = current;
                    }
                }
            }
        }
    }

    // ===== Final: names, run numbers per patient, series numbers per run
    let mut acquisition = vec![String::new(); n];
    let mut series = vec![String::new(); n];
    let mut runno = vec![1i64; n];
    let mut groups: BTreeMap<(&str, i64), Vec<usize>> = BTreeMap::new();
    for r in 0..n {
        groups.entry((protocol[r].as_str(), sgroup[r])).or_default().push(r);
    }
    for ((p, sg), rows) in &groups {
        let name = if *sg == 0 { format!("acq-{p}") } else { format!("acq-{p}_{}", sg + 1) };
        for prow in by_str(rows, |r| pstr[r]).values() {
            let runs: BTreeSet<i64> = prow.iter().map(|&r| run[r]).collect();
            for (k, orig) in runs.iter().enumerate() {
                let rrows: Vec<usize> = prow.iter().copied().filter(|&r| run[r] == *orig).collect();
                let sigs: BTreeSet<&str> = rrows.iter().map(|&r| sig[r].as_str()).collect();
                let idx: HashMap<&str, usize> = sigs.iter().enumerate().map(|(i, s)| (*s, i + 1)).collect();
                for &r in &rrows {
                    acquisition[r] = name.clone();
                    series[r] = format!("Series {:02}", idx[sig[r].as_str()]);
                    runno[r] = k as i64 + 1;
                }
            }
        }
    }
    let _ = Dtype::Object;
    Ok(Assigned { patient, acquisition, series, run: runno })
}
