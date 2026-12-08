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
