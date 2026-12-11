//! Diffusion gradient files (`dicompare/io/gradients.py`): parse a Siemens
//! `.dvs` or an FSL `.bvec`/`.bval` pair, derive the diffusion descriptors
//! (shells, b-values, directions per shell, volumes, b0 count, hemisphere
//! coverage), and bind gradient files to the web app's acquisitions
//! (`attach_gradient_files_to_acquisitions`). Arithmetic follows Python's,
//! including `sum()`'s compensated summation (Python 3.12, as Pyodide runs)
//! and `round()`'s ties to even.

use crate::fields::{py_eq, py_hashable, py_truthy};
use crate::py;
use serde_json::{Map, Value};

type Vector = (f64, f64, f64);

/// A volume is a b0 at or below this b-value (s/mm^2).
const B0_THRESHOLD: f64 = 50.0;

fn float_of(tok: &str) -> Result<f64, String> {
    match py::parse_float(tok) {
        py::Parsed::Ok(f) => Ok(f),
        _ => Err(format!("could not convert string to float: {}", py::str_repr(tok))),
    }
}

/// `str.split()`.
fn split_ws(s: &str) -> impl Iterator<Item = &str> {
    s.split(py::is_space).filter(|t| !t.is_empty())
}

/// `str.splitlines()`.
fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let brk = matches!(
            c,
            '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        );
        if brk {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some(&(j, '\n')) = it.peek() {
                    it.next();
                    end = j + 1;
                }
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// The raw vectors of a `.dvs` file: every
/// `Vector[n] = (x, y, z)` (as `re.findall` finds them).
pub fn parse_dvs_vectors(text: &str) -> Result<Vec<Vector>, String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0;
    let is_num = |c: char| c == '-' || c == '.' || c == 'e' || c == 'E' || c == '+' || py::is_digit(c);
    while i < n {
        let m = (|| -> Option<(usize, [(usize, usize); 3])> {
            let mut p = i;
            for want in "Vector[".chars() {
                if p >= n || chars[p].1 != want {
                    return None;
                }
                p += 1;
            }
            let ws = |p: &mut usize| {
                while *p < n && py::is_space(chars[*p].1) {
                    *p += 1;
                }
            };
            ws(&mut p);
            let d0 = p;
            while p < n && py::is_digit(chars[p].1) {
                p += 1;
            }
            if p == d0 {
                return None;
            }
            ws(&mut p);
            if p >= n || chars[p].1 != ']' {
                return None;
            }
            p += 1;
            ws(&mut p);
            if p >= n || chars[p].1 != '=' {
                return None;
            }
            p += 1;
            ws(&mut p);
            if p >= n || chars[p].1 != '(' {
                return None;
            }
            p += 1;
            let mut groups = [(0, 0); 3];
            for (k, g) in groups.iter_mut().enumerate() {
                ws(&mut p);
                let s = p;
                while p < n && is_num(chars[p].1) {
                    p += 1;
                }
                if p == s {
                    return None;
                }
                *g = (s, p);
                ws(&mut p);
                let close = if k == 2 { ')' } else { ',' };
                if p >= n || chars[p].1 != close {
                    return None;
                }
                p += 1;
            }
            Some((p, groups))
        })();
        match m {
            Some((end, groups)) => {
                let byte = |k: usize| if k < n { chars[k].0 } else { text.len() };
                let g = |k: usize| &text[byte(groups[k].0)..byte(groups[k].1)];
                out.push((float_of(g(0))?, float_of(g(1))?, float_of(g(2))?));
                i = end;
            }
            None => i += 1,
        }
    }
    Ok(out)
}

/// `parse_bval`.
pub fn parse_bval(text: &str) -> Result<Vec<f64>, String> {
    split_ws(text).map(float_of).collect()
}

/// `parse_bvec`: three rows (x, y, z) into vectors.
pub fn parse_bvec(text: &str) -> Result<Vec<Vector>, String> {
    let mut rows: Vec<Vec<f64>> = Vec::new();
    for line in splitlines(text) {
        if py::strip(line).is_empty() {
            continue;
        }
        rows.push(split_ws(line).map(float_of).collect::<Result<_, _>>()?);
    }
    if rows.len() != 3 {
        return Err(format!("Expected 3 rows in bvec file, found {}", rows.len()));
    }
    let n = rows[0].len();
    if !rows.iter().all(|r| r.len() == n) {
        return Err("bvec rows have inconsistent lengths".into());
    }
    Ok((0..n).map(|i| (rows[0][i], rows[1][i], rows[2][i])).collect())
}

fn norm(v: &Vector) -> f64 {
    (v.0 * v.0 + v.1 * v.1 + v.2 * v.2).sqrt()
}

/// `dvs_to_bvec_bval(vectors, b_max)`.
pub fn dvs_to_bvec_bval(vectors: &[Vector], b_max: f64) -> (Vec<Vector>, Vec<f64>) {
    let eps = 1e-6;
    let mut bvecs = Vec::with_capacity(vectors.len());
    let mut bvals = Vec::with_capacity(vectors.len());
    for v in vectors {
        let n = norm(v);
        if n < eps {
            bvecs.push((0.0, 0.0, 0.0));
            bvals.push(0.0);
        } else {
            bvecs.push((v.0 / n, v.1 / n, v.2 / n));
            bvals.push(b_max * n * n);
        }
    }
    (bvecs, bvals)
}

/// `sum(floats)` as CPython 3.12 computes it (Neumaier compensation).
pub fn py_sum(vals: &[f64]) -> f64 {
    let Some((&first, rest)) = vals.split_first() else { return 0.0 };
    let mut f = 0.0 + first;
    let mut c = 0.0;
    for &x in rest {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

struct Cluster {
    mean: f64,
    vals: Vec<f64>,
}

fn cluster_bvalues(bvals: &[f64], rel_tol: f64) -> Vec<(f64, usize)> {
    let zeros: Vec<f64> = bvals.iter().copied().filter(|&b| b <= B0_THRESHOLD).collect();
    let mut nonzero: Vec<f64> = bvals.iter().copied().filter(|&b| b > B0_THRESHOLD).collect();
    nonzero.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut clusters: Vec<Cluster> = Vec::new();
    if !zeros.is_empty() {
        clusters.push(Cluster { mean: 0.0, vals: zeros });
    }
    for b in nonzero {
        let mut placed = false;
        for c in clusters.iter_mut() {
            if c.mean > B0_THRESHOLD && (b - c.mean).abs() / c.mean <= rel_tol {
                c.vals.push(b);
                c.mean = py_sum(&c.vals) / c.vals.len() as f64;
                placed = true;
                break;
            }
        }
        if !placed {
            clusters.push(Cluster { mean: b, vals: vec![b] });
        }
    }
    // stable sort by mean (means are never NaN here)
    clusters.sort_by(|a, b| a.mean.partial_cmp(&b.mean).unwrap_or(std::cmp::Ordering::Equal));
    clusters.into_iter().map(|c| (c.mean, c.vals.len())).collect()
}

fn hemisphere_coverage(bvecs: &[Vector], bvals: &[f64]) -> &'static str {
    let cos_tol = -0.98;
    let dirs: Vec<&Vector> =
        bvecs.iter().zip(bvals).filter(|(bv, &b)| b > B0_THRESHOLD && norm(bv) > 1e-6).map(|(bv, _)| bv).collect();
    if dirs.len() < 2 {
        return "unknown";
    }
    let mut with_antipode = 0usize;
    for (i, a) in dirs.iter().enumerate() {
        for (j, b) in dirs.iter().enumerate() {
            if i == j {
                continue;
            }
            let dot = a.0 * b.0 + a.1 * b.1 + a.2 * b.2;
            if dot <= cos_tol {
                with_antipode += 1;
                break;
            }
        }
    }
    if with_antipode as f64 >= 0.5 * dirs.len() as f64 {
        "full-sphere"
    } else {
        "half-sphere"
    }
}

/// `int(round(x))` (ties to even), or the error Python raises.
fn py_round_int(x: f64) -> Result<i128, String> {
    if x.is_nan() {
        return Err("cannot convert float NaN to integer".into());
    }
    if x.is_infinite() {
        return Err("cannot convert float infinity to integer".into());
    }
    let r = x.round_ties_even();
    if r.abs() >= 1e36 {
        return Err("b-value too large".into());
    }
    Ok(r as i128)
}

/// `derive_diffusion_descriptors(bvecs, bvals)`: (name, value) in Python's order.
pub fn derive_descriptors(bvecs: &[Vector], bvals: &[f64]) -> Result<Vec<(&'static str, Value)>, String> {
    let clusters = cluster_bvalues(bvals, 0.05);
    let has_b0 = !clusters.is_empty() && clusters[0].0 <= B0_THRESHOLD;
    let mut bvalues = Vec::with_capacity(clusters.len());
    for (mean, _) in &clusters {
        let v = py_round_int(mean / 10.0)? * 10;
        bvalues.push(int_value(v)?);
    }
    let per_shell: Vec<Value> = clusters.iter().map(|c| Value::from(c.1 as u64)).collect();
    let n_b0 = if has_b0 { clusters[0].1 } else { 0 };
    let n_shells = clusters.len() - usize::from(has_b0);
    Ok(vec![
        ("NumberOfDiffusionShells", Value::from(n_shells as u64)),
        ("DiffusionBValues", Value::Array(bvalues)),
        ("DirectionsPerShell", Value::Array(per_shell)),
        ("NumberOfDiffusionVolumes", Value::from(bvals.len() as u64)),
        ("NumberOfB0Volumes", Value::from(n_b0 as u64)),
        ("DiffusionHemisphereCoverage", Value::from(hemisphere_coverage(bvecs, bvals))),
    ])
}

fn int_value(v: i128) -> Result<Value, String> {
    i64::try_from(v).map(Value::from).map_err(|_| "b-value too large".to_string())
}

/// `descriptors_from_dvs(text, b_max)`.
pub fn descriptors_from_dvs(text: &str, b_max: f64) -> Result<Vec<(&'static str, Value)>, String> {
    let vectors = parse_dvs_vectors(text)?;
    if vectors.is_empty() {
        return Err("No vectors found in .dvs file".into());
    }
    let (bvecs, bvals) = dvs_to_bvec_bval(&vectors, b_max);
    derive_descriptors(&bvecs, &bvals)
}

/// `descriptors_from_bvec_bval(bvec_text, bval_text)`.
pub fn descriptors_from_bvec_bval(bvec: &str, bval: &str) -> Result<Vec<(&'static str, Value)>, String> {
    let bvals = parse_bval(bval)?;
    let bvecs = parse_bvec(bvec)?;
    if bvecs.len() != bvals.len() {
        return Err(format!(
            "bvec/bval length mismatch: {} directions vs {} b-values",
            bvecs.len(),
            bvals.len()
        ));
    }
    derive_descriptors(&bvecs, &bvals)
}

fn text_of<'a>(v: &'a Value, what: &str) -> Result<&'a str, String> {
    v.as_str().ok_or_else(|| format!("{what} is not text"))
}

/// `load_gradient_file_for_ui(files, b_max)`: `{"fields": [...]}`, the
/// descriptors as the web app's derived acquisition fields.
pub fn load_gradient_file(files: &Map<String, Value>, b_max: Option<f64>) -> Result<Value, String> {
    let descriptors = if let Some(dvs) = files.get("dvs") {
        let Some(b) = b_max else {
            return Err("b_max (DiffusionBValue) is required to interpret a .dvs file".into());
        };
        descriptors_from_dvs(text_of(dvs, "the .dvs file")?, b)?
    } else if let (Some(bvec), Some(bval)) = (files.get("bvec"), files.get("bval")) {
        descriptors_from_bvec_bval(text_of(bvec, "the .bvec file")?, text_of(bval, "the .bval file")?)?
    } else {
        return Err("Provide either {'dvs': ...} or {'bvec': ..., 'bval': ...}".into());
    };
    let data_type = |v: &Value| -> &'static str {
        match v {
            Value::Number(_) => "number",
            Value::Array(a) if !a.is_empty() && a.iter().all(|x| x.is_number()) => "list_number",
            Value::Array(_) => "list_string",
            _ => "string",
        }
    };
    let fields: Vec<Value> = descriptors
        .into_iter()
        .map(|(name, value)| {
            let mut m = Map::new();
            m.insert("tag".into(), Value::Null);
            m.insert("name".into(), name.into());
            m.insert("keyword".into(), name.into());
            let dt = data_type(&value);
            m.insert("value".into(), value);
            m.insert("vr".into(), "LO".into());
            m.insert("level".into(), "acquisition".into());
            m.insert("dataType".into(), dt.into());
            m.insert("fieldType".into(), "derived".into());
            let mut rule = Map::new();
            rule.insert("type".into(), "exact".into());
            m.insert("validationRule".into(), Value::Object(rule));
            Value::Object(m)
        })
        .collect();
    let mut out = Map::new();
    out.insert("fields".into(), Value::Array(fields));
    Ok(Value::Object(out))
}

fn kind_of(name: &str) -> Option<&'static str> {
    let lower = py::lower(name);
    if lower.ends_with(".dvs") {
        Some("dvs")
    } else if lower.ends_with(".bvec") {
        Some("bvec")
    } else if lower.ends_with(".bval") {
        Some("bval")
    } else {
        None
    }
}

fn base_name(name: &str) -> String {
    let unix = name.replace('\\', "/");
    let base = unix.rsplit('/').next().unwrap_or("");
    match base.rfind('.') {
        Some(dot) if dot > 0 => base[..dot].to_string(),
        _ => base.to_string(),
    }
}

/// `field.get('keyword') or field.get('name')`.
fn field_key(f: &Map<String, Value>) -> Value {
    match f.get("keyword") {
        Some(k) if py_truthy(k) => k.clone(),
        _ => f.get("name").cloned().unwrap_or(Value::Null),
    }
}

/// The acquisition's fields (`acq.get('acquisitionFields', []) or []`).
fn acq_fields(acq: &Map<String, Value>) -> Result<Vec<&Map<String, Value>>, String> {
    match acq.get("acquisitionFields") {
        None => Ok(vec![]),
        Some(v) if !py_truthy(v) => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|f| f.as_object().ok_or_else(|| "an acquisition field is not an object".to_string()))
            .collect(),
        Some(_) => Err("acquisitionFields is not a list".into()),
    }
}

/// `_acq_field_value(acquisition, name)`.
fn field_value(acq: &Map<String, Value>, name: &str) -> Result<Value, String> {
    for f in acq_fields(acq)? {
        if field_key(f).as_str() == Some(name) {
            return Ok(f.get("value").cloned().unwrap_or(Value::Null));
        }
    }
    Ok(Value::Null)
}

/// `float(raw)` for a DiffusionBValue; None where Python raises TypeError or
/// ValueError.
fn float_value(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => match py::parse_float(s) {
            py::Parsed::Ok(f) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

fn as_acq(v: &Value) -> Result<&Map<String, Value>, String> {
    v.as_object().ok_or_else(|| "an acquisition is not an object".to_string())
}

/// `attach_gradient_files_to_acquisitions(acquisitions, files)`:
/// `{"acquisitions": [...], "bound": [...], "unmatched": [...]}`.
pub fn attach(mut acquisitions: Vec<Value>, files: &[Value]) -> Result<Value, String> {
    // group by base name, in first-seen order; a later file of the same kind replaces an earlier one
    let mut groups: Vec<(String, Map<String, Value>)> = Vec::new();
    for f in files {
        let f = f.as_object().ok_or("a gradient file is not an object")?;
        let name = match f.get("name") {
            None => "",
            Some(Value::String(s)) => s.as_str(),
            Some(_) => return Err("a gradient file name is not text".into()),
        };
        let Some(kind) = kind_of(name) else { continue };
        let base = base_name(name);
        let content = f.get("content").cloned().unwrap_or(Value::String(String::new()));
        match groups.iter_mut().find(|(b, _)| *b == base) {
            Some((_, g)) => {
                g.insert(kind.into(), content);
            }
            None => {
                let mut g = Map::new();
                g.insert(kind.into(), content);
                groups.push((base, g));
            }
        }
    }
    let mut diffusion = Vec::new();
    for (i, a) in acquisitions.iter().enumerate() {
        let a = as_acq(a)?;
        if !field_value(a, "DiffusionBValue")?.is_null() || !field_value(a, "DiffusionDirectionSet")?.is_null() {
            diffusion.push(i);
        }
    }
    let mut bound: Vec<Value> = Vec::new();
    let mut unmatched: Vec<Value> = Vec::new();
    for (base, by_type) in &groups {
        let targets: Vec<usize> = if by_type.contains_key("dvs") {
            let mut t = Vec::new();
            for (i, a) in acquisitions.iter().enumerate() {
                if py_eq(&field_value(as_acq(a)?, "DiffusionDirectionSet")?, &Value::String(base.clone())) {
                    t.push(i);
                }
            }
            if t.is_empty() && diffusion.len() == 1 {
                t.push(diffusion[0]);
            }
            t
        } else if by_type.contains_key("bvec") && by_type.contains_key("bval") {
            if diffusion.len() == 1 {
                vec![diffusion[0]]
            } else {
                vec![]
            }
        } else {
            unmatched.push(base.clone().into());
            continue;
        };
        if targets.is_empty() {
            unmatched.push(base.clone().into());
            continue;
        }
        for t in targets {
            let mut b_max = None;
            if by_type.contains_key("dvs") {
                match float_value(&field_value(as_acq(&acquisitions[t])?, "DiffusionBValue")?) {
                    Some(b) => b_max = Some(b),
                    None => {
                        unmatched.push(base.clone().into());
                        continue;
                    }
                }
            }
            let derived = match load_gradient_file(by_type, b_max) {
                Ok(Value::Object(mut m)) => match m.remove("fields") {
                    Some(Value::Array(a)) => a,
                    _ => vec![],
                },
                _ => {
                    unmatched.push(base.clone().into());
                    continue;
                }
            };
            let names: Vec<Value> = derived.iter().map(|f| field_key(f.as_object().unwrap())).collect();
            let target = acquisitions[t].as_object_mut().unwrap();
            let existing: Vec<Value> = match target.get("acquisitionFields") {
                Some(Value::Array(a)) => a.clone(),
                Some(v) if !py_truthy(v) => vec![],
                None => vec![],
                Some(_) => return Err("acquisitionFields is not a list".into()),
            };
            let mut merged = Vec::with_capacity(existing.len() + derived.len());
            for f in existing {
                let key = field_key(f.as_object().ok_or("an acquisition field is not an object")?);
                if !py_hashable(&key) {
                    return Err("TypeError: unhashable field name".into());
                }
                if !names.iter().any(|n| py_eq(n, &key)) {
                    merged.push(f);
                }
            }
            merged.extend(derived);
            target.insert("acquisitionFields".into(), Value::Array(merged));
            let mut b = Map::new();
            b.insert("protocolName".into(), target.get("protocolName").cloned().unwrap_or(Value::Null));
            b.insert("id".into(), target.get("id").cloned().unwrap_or(Value::Null));
            b.insert("descriptors".into(), Value::Array(names));
            bound.push(Value::Object(b));
        }
    }
    let mut out = Map::new();
    out.insert("acquisitions".into(), Value::Array(acquisitions));
    out.insert("bound".into(), Value::Array(bound));
    out.insert("unmatched".into(), Value::Array(unmatched));
    Ok(Value::Object(out))
}
