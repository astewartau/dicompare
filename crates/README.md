# Rust crates

- `core` (`dicompare-core`): reads DICOM headers and vendor fields into the same per-file rows as
  `dicompare/io/dicom.py`. It follows pydicom 2.4 (element reading, VR lookup with pydicom's own
  dictionaries in `core/data/`, value conversion), nibabel's CSA reader and twixtools' ASCCONV parser,
  then dicompare's flattening and derived fields. A file it does not reproduce exactly comes back as
  `Fallback` and the Python reader reads it, so rows never differ from the Python reader's.
  It also groups a session's rows into acquisitions, series and runs (`grouping.rs`, the pandas code of
  `assign_acquisition_and_run_numbers`) and builds the acquisition table the web app shows (`ui.rs`,
  `analyze_dicom_files_for_ui`), following pandas' own rules (`table.rs`: dtypes, missing values, group order,
  `npsort.rs`: numpy's sort of InstanceNumber). A session it does not reproduce exactly goes to the pandas
  code (counted in `dicompare.session.acquisition.grouping_fallbacks`).
  `testdicom.rs` makes test DICOMs from schema test data (`generate_test_dicoms_from_schema`, and
  `generateTestDicoms` in the web app) as pydicom 2.4 wrote them, in a deflated ZIP, so neither needs pydicom.
- `py` (`dicompare._native`): PyO3 module used by `load_dicom_session` and `load_dicom`; reads files in
  parallel (rayon), header only, growing each read until the header is in.
- `wasm`: the same reader for dicompare-web, which runs it in Web Workers on file heads, and the same
  grouping (`analyzeRecords`), so the web app shows acquisitions without Python.

Regenerate the dictionaries after changing the pydicom requirement:
`python scripts/gen_dicom_dict.py crates/core/data`; and the field information after changing the field
lists in `dicompare/config.py` or the requirement: `python scripts/gen_field_info.py crates/core/data`.

History: the workspace layout, the PyO3/WASM binding pattern and the maturin setup come from
dicompare-next (commit 63d0372, `crates/{core,py,wasm}`); its header reader was replaced by this one,
which must match the Python reader exactly. Header-only reads, the DICM check and parallel reading follow
QSMxT's scanner (`crates/qsmxt-io/src/dicom`).
