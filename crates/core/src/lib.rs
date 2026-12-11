//! dicompare-core: reads DICOM headers and vendor fields into the same
//! per-file rows as dicompare's Python reader (`dicompare/io/dicom.py`, on
//! pydicom 2.4, nibabel and twixtools), for the Python package (PyO3) and the
//! web app (WASM).
//!
//! The reader follows the Python code step by step. Where a file needs
//! something it does not reproduce exactly, it says so ([`Outcome::Fallback`])
//! and the caller hands that file to the Python reader, so the rows are
//! always the Python reader's rows.
//!
//! [`check`] validates acquisitions against schemas (stage 3); Python rules
//! run in the host (`rules_host.py`). [`fields`] (tag information, dictionary
//! search, field categories, the field registry), [`gradients`] (diffusion
//! gradient files) and [`schema`] (schema from a session, lint) replace the
//! remaining Python helpers the web app calls (stage 4). [`testdicom`] makes
//! test DICOMs from schema test data, as pydicom wrote them (stage 5).

pub mod ascconv;
pub mod check;
pub mod charset;
pub mod csa;
pub mod dict;
pub mod fields;
pub mod gradients;
pub mod grouping;
pub mod jsonin;
pub mod npsort;
pub mod json;
pub mod meta;
pub mod py;
pub mod pyval;
pub mod reader;
pub mod schema;
pub mod table;
pub mod testdicom;
pub mod ui;
pub mod value;

pub use meta::{load_dicom, load_one, Outcome, ENHANCED_TO_REGULAR_MAPPING, NONZERO_FIELDS};
pub use value::{Row, V};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The pydicom version whose dictionaries are built in.
pub fn pydicom_dictionary_version() -> &'static str {
    let first = include_str!("../data/public.txt").lines().next().unwrap_or("");
    first.trim_start_matches("# pydicom ").split(' ').next().unwrap_or("")
}

/// How many bytes to read first from a file of `size` bytes: enough for most
/// headers (ReproIn Siemens headers are 120-170 KB).
pub fn first_read_size(size: u64) -> usize {
    size.min(192 * 1024) as usize
}

/// The next read size after [`Outcome::NeedMore`]: at least what was asked,
/// at least double what was read, at most the file.
pub fn next_read_size(have: usize, need: usize, size: u64) -> usize {
    (need.max(have * 2) as u64).min(size) as usize
}
