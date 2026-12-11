//! WebAssembly build of the reader for dicompare-web.
//!
//! `loadOne(path, bytes, fileSize)` returns one line of JSON for one file:
//! `[0, rows]`, `[1, reason]` (skipped), `[2, reason]` (Python must read it)
//! or `[3, n]` (pass at least the first n bytes of the file and call again).
//! The rows are exactly what dicompare's Python loader builds for the file.
//!
//! `analyzeRecords(recordsJson, timestamp)` groups the rows of a whole session
//! into the acquisition table dicompare-web shows (as dicompare's
//! `analyze_dicom_files_for_ui` does).
//!
//! Validation: `new Session(recordsJson)` keeps a session's images (every
//! field); `session.validate(uiAcquisitionJson, schemaJson, index)` and
//! `validateRows(...)` (for acquisitions without images) return
//! `{"results": [...], "jobs": [...]}`: the web app's result rows, with rule
//! rows pending, and the rule jobs for `rules_host.py` in Pyodide;
//! `finishResults(resultsJson, outcomesJson)` fills the rule outcomes in.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = loadOne)]
pub fn load_one(path: &str, data: &[u8], file_size: f64) -> String {
    let complete = data.len() as f64 >= file_size;
    dicompare_core::json::outcome_json(&dicompare_core::load_one(data, complete, path))
}

/// Bytes to read first from a file of this size.
#[wasm_bindgen(js_name = firstReadSize)]
pub fn first_read_size(file_size: f64) -> f64 {
    dicompare_core::first_read_size(file_size as u64) as f64
}

/// Bytes to read next after `[3, need]`, having read `have`.
#[wasm_bindgen(js_name = nextReadSize)]
pub fn next_read_size(have: f64, need: f64, file_size: f64) -> f64 {
    dicompare_core::next_read_size(have as usize, need as usize, file_size as u64) as f64
}

/// The result of [`analyze_records`]: `status` 0 with the acquisitions JSON
/// in `text`, 1 with the error message, 2 with why Python must do it.
#[wasm_bindgen]
pub struct Analysis {
    status: i32,
    text: String,
}

#[wasm_bindgen]
impl Analysis {
    #[wasm_bindgen(getter)]
    pub fn status(&self) -> i32 {
        self.status
    }
    #[wasm_bindgen(getter)]
    pub fn text(&self) -> String {
        self.text.clone()
    }
}

/// The acquisition table (what `analyze_dicom_files_for_ui` returns, as
/// JSON) from the records JSON `[[name, status, payload], ...]` that the
/// parse workers produce, files in load order.
#[wasm_bindgen(js_name = analyzeRecords)]
pub fn analyze_records(records_json: &str, timestamp: &str) -> Analysis {
    let (status, text) = dicompare_core::ui::analyze_records_json(records_json, timestamp);
    Analysis { status, text }
}

#[wasm_bindgen]
pub fn version() -> String {
    dicompare_core::VERSION.to_string()
}

/// A session's images (every field) for validation.
#[wasm_bindgen]
pub struct Session {
    data: dicompare_core::check::Data,
}

#[wasm_bindgen]
impl Session {
    /// From the parse workers' records JSON. Throws when the session needs
    /// Python (a file only the Python reader reads, or grouping it alone does).
    #[wasm_bindgen(constructor)]
    pub fn new(records_json: &str) -> Result<Session, JsError> {
        use dicompare_core::table::Fail;
        match dicompare_core::check::data_from_records_json(records_json) {
            Ok(data) => Ok(Session { data }),
            Err(Fail::Error(m)) | Err(Fail::Fallback(m)) => Err(JsError::new(&m)),
        }
    }

    /// Acquisition names as the web app shows them.
    #[wasm_bindgen(js_name = acquisitionNames)]
    pub fn acquisition_names(&self) -> Vec<String> {
        self.data.acquisitions().iter().map(|a| dicompare_core::check::ui_name(a)).collect()
    }

    /// Validates the web app's acquisition (by protocolName) against a schema
    /// acquisition; falls back to the acquisition's own rows when this
    /// session does not hold it.
    pub fn validate(&self, ui_acquisition_json: &str, schema_json: &str, index: Option<u32>) -> Result<String, JsError> {
        validate_with(Some(&self.data), ui_acquisition_json, schema_json, index)
    }

    /// Whether this session holds the acquisition the web app shows under this name.
    pub fn has(&self, name: &str) -> bool {
        dicompare_core::check::find_acquisition(&self.data, name).is_some()
    }
}

fn validate_with(
    data: Option<&dicompare_core::check::Data>,
    ui_acquisition_json: &str,
    schema_json: &str,
    index: Option<u32>,
) -> Result<String, JsError> {
    let ui: serde_json::Value = serde_json::from_str(ui_acquisition_json).map_err(|e| JsError::new(&e.to_string()))?;
    let schema: serde_json::Value = serde_json::from_str(schema_json).map_err(|e| JsError::new(&e.to_string()))?;
    dicompare_core::check::validate_ui(data, &ui, &schema, index.map(|i| i as usize))
        .map(|v| v.to_string())
        .map_err(|e| JsError::new(&e))
}

/// Validation for an acquisition without images (rows from its table).
#[wasm_bindgen(js_name = validateRows)]
pub fn validate_rows(ui_acquisition_json: &str, schema_json: &str, index: Option<u32>) -> Result<String, JsError> {
    validate_with(None, ui_acquisition_json, schema_json, index)
}

/// Result rows with the rule outcomes (from rules_host.run_jobs) filled in.
#[wasm_bindgen(js_name = finishResults)]
pub fn finish_results(results_json: &str, outcomes_json: &str) -> Result<String, JsError> {
    let mut r: serde_json::Value = serde_json::from_str(results_json).map_err(|e| JsError::new(&e.to_string()))?;
    let o: serde_json::Value = serde_json::from_str(outcomes_json).map_err(|e| JsError::new(&e.to_string()))?;
    dicompare_core::check::finish_ui(&mut r, &dicompare_core::check::outcomes_from_json(&o));
    Ok(r.to_string())
}
