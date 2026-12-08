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

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(load_paths, m)?)?;
    m.add_function(wrap_pyfunction!(load_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(load_dicom_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(load_bytes_json, m)?)?;
    m.add_function(wrap_pyfunction!(load_dicom_path, m)?)?;
    m.add("VERSION", dicompare_core::VERSION)?;
    m.add("PYDICOM_DICTIONARY", dicompare_core::pydicom_dictionary_version())?;
    m.add("NONZERO_FIELDS", dicompare_core::NONZERO_FIELDS.to_vec())?;
    m.add(
        "ENHANCED_TO_REGULAR_MAPPING",
        dicompare_core::ENHANCED_TO_REGULAR_MAPPING.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>(),
    )?;
    Ok(())
}
