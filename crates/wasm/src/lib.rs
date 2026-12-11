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
//!
//! Field lookups and gradient files: `fieldInfo`, `searchFields`,
//! `categorizeFields`, `loadGradientFile`, `attachGradientFiles` (what the
//! web worker's messages of the same names returned from Python).
//!
//! Test DICOMs: `generateTestDicoms(testDataJson, fieldsJson,
//! acquisitionInfoJson)` returns the ZIP of generated files (what
//! `generate_test_dicoms_from_schema` returned from Python).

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

// ---- Field lookups and gradient files (stage 4) ----

/// `get_tag_info(fieldOrTag)` as JSON: `{"tag", "name", "type", "fieldType"}`.
#[wasm_bindgen(js_name = fieldInfo)]
pub fn field_info(field_or_tag: &str) -> String {
    dicompare_core::fields::tag_info(field_or_tag).json().to_string()
}

/// `search_dicom_dictionary(query, limit)` as JSON.
#[wasm_bindgen(js_name = searchFields)]
pub fn search_fields(query: &str, limit: f64) -> String {
    dicompare_core::fields::search(query, limit).to_string()
}

/// The test-DICOM generator's field categories:
/// `{"standardFields", "handledFields", "unhandledFields", "unhandledFieldWarnings"}`.
#[wasm_bindgen(js_name = categorizeFields)]
pub fn categorize_fields(fields_json: &str, test_data_json: &str) -> Result<String, JsError> {
    let f: serde_json::Value = serde_json::from_str(fields_json).map_err(|e| JsError::new(&e.to_string()))?;
    let t: serde_json::Value = serde_json::from_str(test_data_json).map_err(|e| JsError::new(&e.to_string()))?;
    dicompare_core::fields::categorize_summary(&f, &t).map(|v| v.to_string()).map_err(|e| JsError::new(&e))
}

/// Diffusion descriptors from a gradient file (`{"dvs": text}` or
/// `{"bvec": text, "bval": text}`) as derived fields: `{"fields": [...]}`.
#[wasm_bindgen(js_name = loadGradientFile)]
pub fn load_gradient_file(files_json: &str, b_max: Option<f64>) -> Result<String, JsError> {
    let f: serde_json::Value = serde_json::from_str(files_json).map_err(|e| JsError::new(&e.to_string()))?;
    let f = f.as_object().ok_or_else(|| JsError::new("files must be an object"))?;
    dicompare_core::gradients::load_gradient_file(f, b_max).map(|v| v.to_string()).map_err(|e| JsError::new(&e))
}

/// Binds gradient files (`[{name, content}]`) to the acquisitions they
/// describe: `{"acquisitions", "bound", "unmatched"}`.
#[wasm_bindgen(js_name = attachGradientFiles)]
pub fn attach_gradient_files(acquisitions_json: &str, files_json: &str) -> Result<String, JsError> {
    let a: serde_json::Value = serde_json::from_str(acquisitions_json).map_err(|e| JsError::new(&e.to_string()))?;
    let f: serde_json::Value = serde_json::from_str(files_json).map_err(|e| JsError::new(&e.to_string()))?;
    let serde_json::Value::Array(a) = a else { return Err(JsError::new("acquisitions must be a list")) };
    let serde_json::Value::Array(f) = f else { return Err(JsError::new("files must be a list")) };
    dicompare_core::gradients::attach(a, &f).map(|v| v.to_string()).map_err(|e| JsError::new(&e))
}

// ---- Test DICOMs ----

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = Math)]
    fn random() -> f64;

    type Date;
    #[wasm_bindgen(constructor)]
    fn new() -> Date;
    #[wasm_bindgen(method, js_name = getFullYear)]
    fn year(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getMonth)]
    fn month0(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getDate)]
    fn day(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getHours)]
    fn hours(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getMinutes)]
    fn minutes(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getSeconds)]
    fn seconds(this: &Date) -> f64;
    #[wasm_bindgen(method, js_name = getTime)]
    fn time(this: &Date) -> f64;
}

/// Test DICOMs from schema test data (`generate_test_dicoms_from_schema`):
/// the ZIP bytes. Throws an Error saying what is wrong when the input cannot
/// be made into files.
#[wasm_bindgen(js_name = generateTestDicoms)]
pub fn generate_test_dicoms(test_data_json: &str, fields_json: &str, acquisition_info_json: &str) -> Result<Vec<u8>, JsError> {
    let now = Date::new();
    let date = format!("{:04}{:02}{:02}", now.year() as u32, now.month0() as u32 + 1, now.day() as u32);
    let time = format!("{:02}{:02}{:02}", now.hours() as u32, now.minutes() as u32, now.seconds() as u32);
    let mut seed = now.time() as u64;
    for _ in 0..3 {
        seed = seed.rotate_left(21) ^ (random() * 4294967296.0) as u64;
    }
    dicompare_core::testdicom::generate_json(test_data_json, fields_json, acquisition_info_json, seed, &date, &time)
        .map(|(zip, _notes)| zip)
        .map_err(|e| JsError::new(&format!("Could not generate test DICOMs: {e}")))
}
