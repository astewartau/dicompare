//! `dicompare._native`: the Rust reader for the Python package.
//!
//! Each function returns, per file, `(status, payload)`:
//! - `(0, (rows, is_list))`: the metadata rows (`is_list` true for enhanced
//!   multi-frame files, which `load_dicom` returns as a list);
//! - `(1, reason)`: dicompare skips this file;
//! - `(2, reason)`: the Python reader must handle this file.

use dicompare_core::{Outcome, Row, V};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use rayon::prelude::*;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

fn v_to_py<'py>(py: Python<'py>, v: &V) -> PyResult<Bound<'py, PyAny>> {
    Ok(match v {
        V::None => py.None().into_bound(py),
        V::Str(s) => s.into_pyobject(py)?.into_any(),
        V::Int(i) => i.into_pyobject(py)?.into_any(),
        V::Float(f) => f.into_pyobject(py)?.into_any(),
        V::List(l) => {
            let items: Vec<Bound<PyAny>> = l.iter().map(|x| v_to_py(py, x)).collect::<PyResult<_>>()?;
            PyList::new(py, items)?.into_any()
        }
        V::Dict(d) => row_to_py(py, d)?.into_any(),
    })
}

fn row_to_py<'py>(py: Python<'py>, r: &Row) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    for (k, v) in r {
        d.set_item(k, v_to_py(py, v)?)?;
    }
    Ok(d)
}

fn outcome_to_py<'py>(py: Python<'py>, o: &Outcome) -> PyResult<Bound<'py, PyTuple>> {
    match o {
        Outcome::Rows { rows, is_list } => {
            let l: Vec<Bound<PyDict>> = rows.iter().map(|r| row_to_py(py, r)).collect::<PyResult<_>>()?;
            let payload = (PyList::new(py, l)?, *is_list).into_pyobject(py)?;
            PyTuple::new(py, [0i32.into_pyobject(py)?.into_any(), payload.into_any()])
        }
        Outcome::Skip(w) => (1i32, w.as_str()).into_pyobject(py),
        Outcome::Fallback(w) => (2i32, w.as_str()).into_pyobject(py),
        Outcome::NeedMore(_) => (2i32, "header longer than the file").into_pyobject(py),
    }
}

/// Read the head of a file, growing it until the header is in.
fn parse_path(path: &str, key: &str, session: bool) -> Outcome {
    let run = || -> std::io::Result<Outcome> {
        let mut f = File::open(path)?;
        let size = f.metadata()?.len();
        let mut buf = vec![0u8; dicompare_core::first_read_size(size)];
        f.read_exact(&mut buf)?;
        loop {
            let complete = buf.len() as u64 >= size;
            let o = if session {
                dicompare_core::load_one(&buf, complete, key)
            } else {
                dicompare_core::load_dicom(&buf, complete)
            };
            match o {
                Outcome::NeedMore(n) if !complete => {
                    let have = buf.len();
                    let want = dicompare_core::next_read_size(have, n, size);
                    buf.resize(want, 0);
                    f.seek(SeekFrom::Start(have as u64))?;
                    f.read_exact(&mut buf[have..])?;
                }
                other => return Ok(other),
            }
        }
    };
    match run() {
        Ok(o) => o,
        Err(e) => Outcome::Fallback(format!("could not read file: {e}")),
    }
}

fn pool(threads: Option<usize>) -> PyResult<Option<rayon::ThreadPool>> {
    match threads {
        Some(n) if n > 0 => Ok(Some(
            rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build()
                .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))?,
        )),
        _ => Ok(None),
    }
}

fn run_in<T: Send>(p: &Option<rayon::ThreadPool>, f: impl FnOnce() -> T + Send) -> T {
    match p {
        Some(p) => p.install(f),
        None => f(),
    }
}

/// Load files from paths (as dicompare's session loader does), in parallel.
#[pyfunction]
#[pyo3(signature = (paths, threads=None))]
fn load_paths<'py>(py: Python<'py>, paths: Vec<String>, threads: Option<usize>) -> PyResult<Bound<'py, PyList>> {
    let p = pool(threads)?;
    let outs: Vec<Outcome> = py.detach(|| run_in(&p, || paths.par_iter().map(|path| parse_path(path, path, true)).collect()));
    let items: Vec<Bound<PyTuple>> = outs.iter().map(|o| outcome_to_py(py, o)).collect::<PyResult<_>>()?;
    PyList::new(py, items)
}

/// Load files from bytes, keyed by name (as dicompare's session loader does).
#[pyfunction]
#[pyo3(signature = (keys, contents, threads=None))]
fn load_bytes<'py>(
    py: Python<'py>,
    keys: Vec<String>,
    contents: Vec<Bound<'py, pyo3::types::PyBytes>>,
    threads: Option<usize>,
) -> PyResult<Bound<'py, PyList>> {
    let p = pool(threads)?;
    let data: Vec<&[u8]> = contents.iter().map(|b| b.as_bytes()).collect();
    let outs: Vec<Outcome> = py.detach(|| {
        run_in(&p, || keys.par_iter().zip(data.par_iter()).map(|(k, d)| dicompare_core::load_one(d, true, k)).collect())
    });
    let items: Vec<Bound<PyTuple>> = outs.iter().map(|o| outcome_to_py(py, o)).collect::<PyResult<_>>()?;
    PyList::new(py, items)
}

/// The JSON the WASM build returns for each file (`[status, payload]`), as
/// dicompare-web hands it to `preparsed_dicom_files`. For checking that path.
#[pyfunction]
fn load_bytes_json(py: Python<'_>, keys: Vec<String>, contents: Vec<Bound<'_, pyo3::types::PyBytes>>) -> Vec<String> {
    let data: Vec<&[u8]> = contents.iter().map(|b| b.as_bytes()).collect();
    py.detach(|| {
        keys.par_iter()
            .zip(data.par_iter())
            .map(|(k, d)| dicompare_core::json::outcome_json(&dicompare_core::load_one(d, true, k)))
            .collect()
    })
}

/// `load_dicom` for one file's bytes.
#[pyfunction]
fn load_dicom_bytes<'py>(py: Python<'py>, data: &[u8]) -> PyResult<Bound<'py, PyTuple>> {
    let o = py.detach(|| dicompare_core::load_dicom(data, true));
    outcome_to_py(py, &o)
}

/// `load_dicom` for one file by path.
#[pyfunction]
fn load_dicom_path<'py>(py: Python<'py>, path: String) -> PyResult<Bound<'py, PyTuple>> {
    let o = py.detach(|| parse_path(&path, &path, false));
    outcome_to_py(py, &o)
}

// ---- Stage 2: acquisitions, series and runs; the web acquisition table ----

/// A Python value from a DataFrame column (object columns hold None, floats,
/// ints, strings and tuples here); anything else makes the caller use pandas.
fn py_to_v(o: &Bound<'_, PyAny>) -> Option<V> {
    if o.is_none() {
        return Some(V::None);
    }
    if o.is_instance_of::<pyo3::types::PyBool>() {
        return None;
    }
    if let Ok(s) = o.cast_exact::<pyo3::types::PyString>() {
        return s.to_str().ok().map(|s| V::Str(s.to_string()));
    }
    if o.is_exact_instance_of::<pyo3::types::PyInt>() {
        return o.extract::<i128>().ok().map(V::Int);
    }
    if o.is_exact_instance_of::<pyo3::types::PyFloat>() {
        return o.extract::<f64>().ok().map(V::Float);
    }
    if let Ok(t) = o.cast_exact::<PyTuple>() {
        let mut items = Vec::with_capacity(t.len());
        for x in t.iter() {
            items.push(py_to_v(&x)?);
        }
        return Some(V::List(items));
    }
    None
}

/// assign_acquisition_and_run_numbers on columns given as (name, dtype,
/// values). Returns (0, (patient, acquisition, series, run)), (1, message)
/// for the error pandas raises, or (2, reason) to run the pandas code.
#[pyfunction]
fn assign_acquisitions<'py>(
    py: Python<'py>,
    n: usize,
    columns: Vec<(String, String, Bound<'py, PyList>)>,
    settings_fields: Vec<String>,
    series_fields: Vec<String>,
) -> PyResult<Bound<'py, PyTuple>> {
    use dicompare_core::table::{Col, Dtype, Fail, Table};
    let mut cols = std::collections::HashMap::new();
    for (name, dtype, values) in columns {
        let dt = match dtype.as_str() {
            "int64" => Dtype::Int,
            "float64" => Dtype::Float,
            "object" => Dtype::Object,
            _ => return (2i32, format!("column {name} has dtype {dtype}")).into_pyobject(py),
        };
        let mut cells = Vec::with_capacity(n);
        for x in values.iter() {
            match py_to_v(&x) {
                Some(V::Float(f)) if f.is_nan() => cells.push(V::None),
                Some(V::Int(i)) if dt == Dtype::Float => cells.push(V::Float(i as f64)),
                Some(v) => cells.push(v),
                None => return (2i32, format!("column {name} holds a value of type {}", x.get_type().name()?)).into_pyobject(py),
            }
        }
        if cells.len() != n {
            return (2i32, "column length").into_pyobject(py);
        }
        match Col::new(dt, cells) {
            Ok(c) => {
                cols.insert(name, c);
            }
            Err(Fail::Fallback(w)) | Err(Fail::Error(w)) => return (2i32, w).into_pyobject(py),
        }
    }
    let t = Table { n, cols };
    let s: Vec<&str> = settings_fields.iter().map(|x| x.as_str()).collect();
    let r: Vec<&str> = series_fields.iter().map(|x| x.as_str()).collect();
    match py.detach(|| dicompare_core::grouping::assign(&t, &s, &r)) {
        Ok(a) => {
            let patient: Vec<Bound<PyAny>> = a.patient.iter().map(|v| v_to_py(py, v)).collect::<PyResult<_>>()?;
            let payload = (PyList::new(py, patient)?, a.acquisition, a.series, a.run).into_pyobject(py)?;
            PyTuple::new(py, [0i32.into_pyobject(py)?.into_any(), payload.into_any()])
        }
        Err(Fail::Error(m)) => (1i32, m).into_pyobject(py),
        Err(Fail::Fallback(m)) => (2i32, m).into_pyobject(py),
    }
}

/// The web acquisition table from the parse workers' records JSON, as the
/// WASM build computes it: (0, json), (1, error message) or (2, reason).
#[pyfunction]
fn analyze_records_json(py: Python<'_>, records_json: String, timestamp: String) -> (i32, String) {
    py.detach(|| dicompare_core::ui::analyze_records_json(&records_json, &timestamp))
}

/// Files read in Rust and kept for building the acquisition table.
#[pyclass]
struct LoadedSession {
    rows: Vec<Row>,
    /// (key, reason) of files dicompare skips
    #[pyo3(get)]
    skipped: Vec<(String, String)>,
    /// keys of files the Python reader must read
    #[pyo3(get)]
    fallback: Vec<String>,
}

#[pymethods]
impl LoadedSession {
    /// InstanceNumber of every row (all rows have one), in load order.
    fn instance_numbers(&self) -> Vec<Option<i128>> {
        self.rows
            .iter()
            .map(|r| match r.get("InstanceNumber") {
                Some(V::Int(i)) => Some(*i),
                _ => None,
            })
            .collect()
    }

    fn __len__(&self) -> usize {
        self.rows.len()
    }

    /// (status, text) as analyze_records_json; `order` is the row order
    /// (numpy's argsort of InstanceNumber), or None to compute it.
    #[pyo3(signature = (order, timestamp))]
    fn analyze(&self, py: Python<'_>, order: Option<Vec<usize>>, timestamp: String) -> (i32, String) {
        py.detach(|| {
            let names = dicompare_core::ui::needed_columns();
            let keep: std::collections::HashSet<&str> = names.iter().copied().collect();
            let rows: Vec<Row> = self
                .rows
                .iter()
                .map(|r| r.iter().filter(|(k, _)| keep.contains(k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect())
                .collect();
            dicompare_core::ui::outcome(dicompare_core::ui::analyze_rows(&rows, order, &timestamp))
        })
    }
}

/// Read files from bytes (as load_bytes) and keep their rows in Rust.
#[pyfunction]
#[pyo3(signature = (keys, contents, threads=None))]
fn load_session_bytes(
    py: Python<'_>,
    keys: Vec<String>,
    contents: Vec<Bound<'_, pyo3::types::PyBytes>>,
    threads: Option<usize>,
) -> PyResult<LoadedSession> {
    let p = pool(threads)?;
    let data: Vec<&[u8]> = contents.iter().map(|b| b.as_bytes()).collect();
    let outs: Vec<Outcome> = py.detach(|| {
        run_in(&p, || keys.par_iter().zip(data.par_iter()).map(|(k, d)| dicompare_core::load_one(d, true, k)).collect())
    });
    let mut s = LoadedSession { rows: Vec::new(), skipped: Vec::new(), fallback: Vec::new() };
    for (k, o) in keys.into_iter().zip(outs) {
        match o {
            Outcome::Rows { rows, .. } => s.rows.extend(rows),
            Outcome::Skip(w) => s.skipped.push((k, w)),
            Outcome::Fallback(_) | Outcome::NeedMore(_) => s.fallback.push(k),
        }
    }
    Ok(s)
}

// ---- Stage 3: validation ----

/// A Python value from a DataFrame cell, leniently: anything not a plain
/// number, string, tuple, list or dict is compared as its str().
fn py_to_v_any(o: &Bound<'_, PyAny>) -> PyResult<V> {
    if o.is_none() {
        return Ok(V::None);
    }
    if o.is_instance_of::<pyo3::types::PyBool>() {
        return Ok(V::Int(o.extract::<bool>()? as i128));
    }
    if let Ok(s) = o.cast::<pyo3::types::PyString>() {
        return Ok(V::Str(s.to_str()?.to_string()));
    }
    if o.is_instance_of::<pyo3::types::PyInt>() {
        if let Ok(i) = o.extract::<i128>() {
            return Ok(V::Int(i));
        }
    }
    if o.is_instance_of::<pyo3::types::PyFloat>() {
        let f = o.extract::<f64>()?;
        return Ok(if f.is_nan() { V::None } else { V::Float(f) });
    }
    if let Ok(t) = o.cast::<PyTuple>() {
        return Ok(V::List(t.iter().map(|x| py_to_v_any(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(l) = o.cast::<PyList>() {
        return Ok(V::List(l.iter().map(|x| py_to_v_any(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(d) = o.cast::<PyDict>() {
        let mut r = Row::new();
        for (k, v) in d.iter() {
            r.insert(k.str()?.to_str()?.to_string(), py_to_v_any(&v)?);
        }
        return Ok(V::Dict(r));
    }
    // numpy scalars and the like
    if o.hasattr("item")? {
        let item = o.call_method0("item")?;
        if !item.is(o) && !item.hasattr("item")? {
            return py_to_v_any(&item);
        }
    }
    Ok(V::Str(o.str()?.to_str()?.to_string()))
}

fn json_err(e: serde_json::Error) -> PyErr {
    pyo3::exceptions::PyValueError::new_err(format!("invalid JSON: {e}"))
}

fn val_err(e: impl std::fmt::Display) -> PyErr {
    pyo3::exceptions::PyValueError::new_err(e.to_string())
}

/// A session table for checking: every column of every image, and each
/// image's acquisition.
#[pyclass]
struct CheckData {
    data: dicompare_core::check::Data,
}

/// CheckData from DataFrame columns given as (name, dtype, values) and the
/// Acquisition column.
#[pyfunction]
fn check_data<'py>(
    n: usize,
    columns: Vec<(String, String, Bound<'py, PyList>)>,
    acquisition: Vec<String>,
) -> PyResult<CheckData> {
    use dicompare_core::table::{Col, Dtype, Fail, Table};
    let mut cols = std::collections::HashMap::new();
    let mut order = Vec::new();
    for (name, dtype, values) in columns {
        let dt = match dtype.as_str() {
            "int64" => Dtype::Int,
            "float64" => Dtype::Float,
            _ => Dtype::Object,
        };
        let mut cells = Vec::with_capacity(n);
        for x in values.iter() {
            cells.push(match py_to_v_any(&x)? {
                V::Int(i) if dt == Dtype::Float => V::Float(i as f64),
                v => v,
            });
        }
        if cells.len() != n {
            return Err(val_err(format!("column {name} has {} values, not {n}", cells.len())));
        }
        if cells.iter().all(|c| c.is_none()) {
            continue;
        }
        match Col::new(dt, cells) {
            Ok(c) => {
                order.push(name.clone());
                cols.insert(name, c);
            }
            Err(Fail::Fallback(w)) | Err(Fail::Error(w)) => return Err(val_err(format!("column {name}: {w}"))),
        }
    }
    if acquisition.len() != n {
        return Err(val_err("acquisition labels of the wrong length"));
    }
    Ok(CheckData {
        data: dicompare_core::check::Data { table: Table { n, cols }, columns: order, acquisition },
    })
}

/// CheckData from the web parse workers' records JSON (every column), grouped
/// as the web app groups it.
#[pyfunction]
fn check_data_from_records_json(py: Python<'_>, records_json: String) -> PyResult<CheckData> {
    use dicompare_core::table::Fail;
    match py.detach(|| dicompare_core::check::data_from_records_json(&records_json)) {
        Ok(data) => Ok(CheckData { data }),
        Err(Fail::Error(m)) | Err(Fail::Fallback(m)) => Err(val_err(m)),
    }
}

#[pymethods]
impl CheckData {
    fn acquisitions(&self) -> Vec<String> {
        self.data.acquisitions()
    }

    /// The name the web app shows for each acquisition.
    fn ui_names(&self) -> Vec<(String, String)> {
        self.data.acquisitions().into_iter().map(|a| (dicompare_core::check::ui_name(&a), a)).collect()
    }

    /// Pairs and checks the whole session: a CheckPlan (run its jobs, then finalize).
    #[pyo3(signature = (schema_json, fixed=Vec::new()))]
    fn prepare(&self, py: Python<'_>, schema_json: String, fixed: Vec<(String, Option<String>)>) -> PyResult<CheckPlan> {
        let schema: serde_json::Value = serde_json::from_str(&schema_json).map_err(json_err)?;
        let plan = py.detach(|| dicompare_core::check::prepare(&self.data, &schema, &fixed)).map_err(val_err)?;
        Ok(CheckPlan { plan: Some(plan) })
    }

    /// One acquisition against one schema acquisition: (records JSON, jobs JSON).
    #[pyo3(signature = (acquisition, schema_json, schema_acquisition, with_rules=true))]
    fn check_acquisition(
        &self,
        acquisition: Option<String>,
        schema_json: String,
        schema_acquisition: String,
        with_rules: bool,
    ) -> PyResult<(String, String)> {
        use dicompare_core::check::{check_acquisition, jobs_json, records_json, View};
        let schema: serde_json::Value = serde_json::from_str(&schema_json).map_err(json_err)?;
        let sa = schema
            .get("acquisitions")
            .and_then(|a| a.get(&schema_acquisition))
            .ok_or_else(|| val_err(format!("The schema has no acquisition named '{schema_acquisition}'")))?;
        let rows = match &acquisition {
            Some(a) => self.data.rows_of(a),
            None => (0..self.data.table.n).collect(),
        };
        let view = View::new(&self.data, rows, vec![]);
        let (recs, jobs) = check_acquisition(&view, &schema, sa, with_rules);
        Ok((records_json(&recs).to_string(), jobs_json(&jobs).to_string()))
    }

    /// The web app's validateAcquisition for an acquisition of this session:
    /// {"results", "jobs"} JSON.
    #[pyo3(signature = (ui_acquisition_json, schema_json, index=None))]
    fn validate_ui(&self, ui_acquisition_json: String, schema_json: String, index: Option<usize>) -> PyResult<String> {
        let ui: serde_json::Value = serde_json::from_str(&ui_acquisition_json).map_err(json_err)?;
        let schema: serde_json::Value = serde_json::from_str(&schema_json).map_err(json_err)?;
        dicompare_core::check::validate_ui(Some(&self.data), &ui, &schema, index).map(|v| v.to_string()).map_err(val_err)
    }
}

/// A prepared session check.
#[pyclass]
struct CheckPlan {
    plan: Option<dicompare_core::check::Plan>,
}

#[pymethods]
impl CheckPlan {
    fn jobs_json(&self) -> PyResult<String> {
        let p = self.plan.as_ref().ok_or_else(|| val_err("plan already finalized"))?;
        Ok(dicompare_core::check::jobs_json(&p.jobs).to_string())
    }

    /// The report JSON, with the rule outcomes (JSON list from rules_host).
    fn finalize(&mut self, outcomes_json: String) -> PyResult<String> {
        let o: serde_json::Value = serde_json::from_str(&outcomes_json).map_err(json_err)?;
        let p = self.plan.take().ok_or_else(|| val_err("plan already finalized"))?;
        Ok(dicompare_core::check::finalize(p, &dicompare_core::check::outcomes_from_json(&o)).to_string())
    }
}

/// validateAcquisition for an acquisition with no images (rows built from the
/// acquisition table): {"results", "jobs"} JSON.
#[pyfunction]
#[pyo3(signature = (ui_acquisition_json, schema_json, index=None))]
fn validate_ui_rows(ui_acquisition_json: String, schema_json: String, index: Option<usize>) -> PyResult<String> {
    let ui: serde_json::Value = serde_json::from_str(&ui_acquisition_json).map_err(json_err)?;
    let schema: serde_json::Value = serde_json::from_str(&schema_json).map_err(json_err)?;
    dicompare_core::check::validate_ui(None, &ui, &schema, index).map(|v| v.to_string()).map_err(val_err)
}

/// Web-app results with the rule outcomes filled in.
#[pyfunction]
fn finish_ui(results_json: String, outcomes_json: String) -> PyResult<String> {
    let mut r: serde_json::Value = serde_json::from_str(&results_json).map_err(json_err)?;
    let o: serde_json::Value = serde_json::from_str(&outcomes_json).map_err(json_err)?;
    dicompare_core::check::finish_ui(&mut r, &dicompare_core::check::outcomes_from_json(&o));
    Ok(r.to_string())
}

/// Records with the rule outcomes filled in.
#[pyfunction]
fn finish_records(records_json: String, outcomes_json: String) -> PyResult<String> {
    let mut r: serde_json::Value = serde_json::from_str(&records_json).map_err(json_err)?;
    let o: serde_json::Value = serde_json::from_str(&outcomes_json).map_err(json_err)?;
    dicompare_core::check::finish_records(&mut r, &dicompare_core::check::outcomes_from_json(&o));
    Ok(r.to_string())
}

// ---- Stage 4: field lookups, gradients, schema build and lint ----

/// `get_tag_info(field_or_tag)` as (tag, name, type, fieldType).
#[pyfunction]
fn tag_info(field_or_tag: &str) -> (Option<String>, String, String, String) {
    let i = dicompare_core::fields::tag_info(field_or_tag);
    (i.tag, i.name, i.typ, i.field_type.to_string())
}

/// The VR the web app shows for a field (pydicom's for its tag, else LO).
#[pyfunction]
fn vr_for_field(field: &str) -> String {
    dicompare_core::fields::vr_for_field(field)
}

/// `search_dicom_dictionary(query, limit)` as JSON text.
#[pyfunction]
fn search_dictionary(query: &str, limit: f64) -> String {
    dicompare_core::fields::search(query, limit).to_string()
}

/// pydicom's `get_entry(tag)`: (VR, VM, name, retired, keyword), or None.
#[pyfunction]
fn dictionary_entry(tag: u32) -> Option<(&'static str, &'static str, &'static str, &'static str, &'static str)> {
    dicompare_core::dict::get_entry(tag).map(|e| (e.vr, e.vm, e.name, e.retired, e.keyword))
}

/// pydicom's `tag_for_keyword(keyword)`.
#[pyfunction]
fn tag_for_keyword(keyword: &str) -> Option<u32> {
    dicompare_core::dict::tag_for_keyword(keyword)
}

/// The public dictionary in pydicom's order: (tag, VR, VM, name, retired, keyword).
#[pyfunction]
fn dictionary_entries() -> Vec<(u32, &'static str, &'static str, &'static str, &'static str, &'static str)> {
    dicompare_core::dict::public_entries().iter().map(|(t, e)| (*t, e.vr, e.vm, e.name, e.retired, e.keyword)).collect()
}

/// What the web app's categorizeFields returns, as JSON text.
#[pyfunction]
fn categorize_summary(fields_json: &str, test_data_json: &str) -> PyResult<String> {
    let f: serde_json::Value = serde_json::from_str(fields_json).map_err(json_err)?;
    let t: serde_json::Value = serde_json::from_str(test_data_json).map_err(json_err)?;
    dicompare_core::fields::categorize_summary(&f, &t).map(|v| v.to_string()).map_err(val_err)
}

/// `load_gradient_file_for_ui(files, b_max)` as JSON text (ValueError when it fails).
#[pyfunction]
#[pyo3(signature = (files_json, b_max=None))]
fn load_gradient_file(files_json: &str, b_max: Option<f64>) -> PyResult<String> {
    let f: serde_json::Value = serde_json::from_str(files_json).map_err(json_err)?;
    let f = f.as_object().ok_or_else(|| val_err("files must be an object"))?;
    dicompare_core::gradients::load_gradient_file(f, b_max).map(|v| v.to_string()).map_err(val_err)
}

/// `attach_gradient_files_to_acquisitions(acquisitions, files)` as JSON text.
#[pyfunction]
fn attach_gradient_files(acquisitions_json: &str, files_json: &str) -> PyResult<String> {
    let a: serde_json::Value = serde_json::from_str(acquisitions_json).map_err(json_err)?;
    let f: serde_json::Value = serde_json::from_str(files_json).map_err(json_err)?;
    let serde_json::Value::Array(a) = a else { return Err(val_err("acquisitions must be a list")) };
    let serde_json::Value::Array(f) = f else { return Err(val_err("files must be a list")) };
    dicompare_core::gradients::attach(a, &f).map(|v| v.to_string()).map_err(val_err)
}

/// Table columns given as (name, dtype, values), strictly (as the grouping
/// takes them): Err(reason) when pandas must do the work.
fn strict_table(
    n: usize,
    columns: Vec<(String, String, Bound<'_, PyList>)>,
) -> PyResult<Result<dicompare_core::table::Table, String>> {
    use dicompare_core::table::{Col, Dtype, Fail, Table};
    let mut cols = std::collections::HashMap::new();
    for (name, dtype, values) in columns {
        let dt = match dtype.as_str() {
            "int64" => Dtype::Int,
            "float64" => Dtype::Float,
            "object" => Dtype::Object,
            _ => return Ok(Err(format!("column {name} has dtype {dtype}"))),
        };
        let mut cells = Vec::with_capacity(n);
        for x in values.iter() {
            match py_to_v(&x) {
                Some(V::Float(f)) if f.is_nan() => cells.push(V::None),
                Some(V::Int(i)) if dt == Dtype::Float => cells.push(V::Float(i as f64)),
                Some(v) => cells.push(v),
                None => return Ok(Err(format!("column {name} holds a value of type {}", x.get_type().name()?))),
            }
        }
        if cells.len() != n {
            return Ok(Err("column length".into()));
        }
        match Col::new(dt, cells) {
            Ok(c) => {
                cols.insert(name, c);
            }
            Err(Fail::Fallback(w)) | Err(Fail::Error(w)) => return Ok(Err(w)),
        }
    }
    Ok(Ok(Table { n, cols }))
}

/// `make_json_serializable(build_schema(df, reference))` on columns given as
/// (name, dtype, values) and the assigned acquisitions: (0, schema JSON) or
/// (2, reason) to run the pandas code.
#[pyfunction]
fn build_schema<'py>(
    py: Python<'py>,
    n: usize,
    columns: Vec<(String, String, Bound<'py, PyList>)>,
    acquisition: Vec<String>,
    reference: Vec<String>,
) -> PyResult<(i32, String)> {
    use dicompare_core::table::Fail;
    let t = match strict_table(n, columns)? {
        Ok(t) => t,
        Err(why) => return Ok((2, why)),
    };
    if acquisition.len() != n {
        return Ok((2, "acquisition labels of the wrong length".into()));
    }
    let r: Vec<&str> = reference.iter().map(|x| x.as_str()).collect();
    Ok(match py.detach(|| dicompare_core::schema::build_from_table(&t, &acquisition, &r)) {
        Ok(text) => (0, text),
        Err(Fail::Error(m)) => (1, m),
        Err(Fail::Fallback(m)) => (2, m),
    })
}

/// Schema lint apart from the metaschema and rule code (see
/// `dicompare_core::schema::lint_plan`), as JSON text; None when the Python
/// code must lint this schema.
#[pyfunction]
fn lint_plan(schema_json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(schema_json).ok()?;
    dicompare_core::schema::lint_plan(&v).ok().map(|v| v.to_string())
}

/// `generate_test_dicoms_from_schema` (dicompare.io.dicom_generator) from
/// JSON text: `(zip_bytes, notes)`, notes being the fields left out and why.
/// The seed and the study date ("%Y%m%d") and time ("%H%M%S") make the
/// UIDs and dates; ValueError when the input cannot be made into files.
#[pyfunction]
fn generate_test_dicoms<'py>(
    py: Python<'py>,
    test_data_json: &str,
    fields_json: &str,
    acquisition_info_json: &str,
    seed: u64,
    study_date: &str,
    study_time: &str,
) -> PyResult<(Bound<'py, pyo3::types::PyBytes>, Vec<String>)> {
    let (zip, notes) = py
        .detach(|| {
            dicompare_core::testdicom::generate_json(
                test_data_json,
                fields_json,
                acquisition_info_json,
                seed,
                study_date,
                study_time,
            )
        })
        .map_err(val_err)?;
    Ok((pyo3::types::PyBytes::new(py, &zip), notes))
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(load_paths, m)?)?;
    m.add_function(wrap_pyfunction!(load_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(load_dicom_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(load_bytes_json, m)?)?;
    m.add_function(wrap_pyfunction!(load_dicom_path, m)?)?;
    m.add_function(wrap_pyfunction!(assign_acquisitions, m)?)?;
    m.add_function(wrap_pyfunction!(analyze_records_json, m)?)?;
    m.add_function(wrap_pyfunction!(load_session_bytes, m)?)?;
    m.add_class::<LoadedSession>()?;
    m.add_function(wrap_pyfunction!(check_data, m)?)?;
    m.add_function(wrap_pyfunction!(check_data_from_records_json, m)?)?;
    m.add_function(wrap_pyfunction!(validate_ui_rows, m)?)?;
    m.add_function(wrap_pyfunction!(finish_ui, m)?)?;
    m.add_function(wrap_pyfunction!(finish_records, m)?)?;
    m.add_class::<CheckData>()?;
    m.add_class::<CheckPlan>()?;
    m.add_function(wrap_pyfunction!(tag_info, m)?)?;
    m.add_function(wrap_pyfunction!(vr_for_field, m)?)?;
    m.add_function(wrap_pyfunction!(search_dictionary, m)?)?;
    m.add_function(wrap_pyfunction!(dictionary_entry, m)?)?;
    m.add_function(wrap_pyfunction!(tag_for_keyword, m)?)?;
    m.add_function(wrap_pyfunction!(dictionary_entries, m)?)?;
    m.add_function(wrap_pyfunction!(categorize_summary, m)?)?;
    m.add_function(wrap_pyfunction!(load_gradient_file, m)?)?;
    m.add_function(wrap_pyfunction!(attach_gradient_files, m)?)?;
    m.add_function(wrap_pyfunction!(build_schema, m)?)?;
    m.add_function(wrap_pyfunction!(lint_plan, m)?)?;
    m.add_function(wrap_pyfunction!(generate_test_dicoms, m)?)?;
    m.add("MIN_PAIR_SCORE", dicompare_core::check::MIN_PAIR_SCORE)?;
    m.add("DEFAULT_SETTINGS_FIELDS", dicompare_core::grouping::DEFAULT_SETTINGS_FIELDS.to_vec())?;
    m.add("DEFAULT_SERIES_FIELDS", dicompare_core::grouping::DEFAULT_SERIES_FIELDS.to_vec())?;
    m.add("DEFAULT_DICOM_FIELDS", dicompare_core::ui::DEFAULT_DICOM_FIELDS.to_vec())?;
    m.add(
        "UI_FIELDS",
        dicompare_core::ui::ui_fields()
            .iter()
            .map(|(k, f)| (*k, f.tag, f.typ, f.field_type, f.vr))
            .collect::<Vec<_>>(),
    )?;
    m.add("VERSION", dicompare_core::VERSION)?;
    m.add("PYDICOM_DICTIONARY", dicompare_core::pydicom_dictionary_version())?;
    m.add("NONZERO_FIELDS", dicompare_core::NONZERO_FIELDS.to_vec())?;
    m.add(
        "ENHANCED_TO_REGULAR_MAPPING",
        dicompare_core::ENHANCED_TO_REGULAR_MAPPING.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>(),
    )?;
    Ok(())
}
