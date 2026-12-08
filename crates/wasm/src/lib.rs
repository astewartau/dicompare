//! WebAssembly build of the reader for dicompare-web.
//!
//! `loadOne(path, bytes, fileSize)` returns one line of JSON for one file:
//! `[0, rows]`, `[1, reason]` (skipped), `[2, reason]` (Python must read it)
//! or `[3, n]` (pass at least the first n bytes of the file and call again).
//! The rows are exactly what dicompare's Python loader builds for the file.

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

#[wasm_bindgen]
pub fn version() -> String {
    dicompare_core::VERSION.to_string()
}
