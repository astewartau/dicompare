# Rust crates

- `core` (`dicompare-core`): reads DICOM headers and vendor fields into per-file rows. It follows the
  Python reader it replaced (deleted in stage 5): pydicom 2.4 (element reading, VR lookup with pydicom's own
  dictionaries in `core/data/`, value conversion, character sets with Python's codecs: `core/data/charsets`),
  nibabel's CSA reader and twixtools' ASCCONV parser, then dicompare's flattening and derived fields. The few
  malformed files whose reading it does not reproduce (listed in `reader.rs`/`meta.rs` as `skip("not supported: ...")`)
  are skipped with that reason, as files pydicom cannot read always were.
  It also groups a session's rows into acquisitions, series and runs (`grouping.rs`, the pandas code of
  `assign_acquisition_and_run_numbers`) and builds the acquisition table the web app shows (`ui.rs`,
  `analyze_dicom_files_for_ui`), following pandas' own rules (`table.rs`: dtypes, missing values, group order,
  `npsort.rs`: numpy's sort of InstanceNumber). A session it does not reproduce exactly goes to the pandas
  code (counted in `dicompare.session.acquisition.grouping_fallbacks`).
  `testdicom.rs` makes test DICOMs from schema test data (`generate_test_dicoms_from_schema`, and
  `generateTestDicoms` in the web app) as pydicom 2.4 wrote them, in a deflated ZIP, so neither needs pydicom.
- `py` (`dicompare._native`): PyO3 module used by `dicompare.load`, `load_dicom_session` and `load_dicom`; reads
  files in parallel (rayon), header only, growing each read until the header is in.
- `wasm`: the same reader for dicompare-web, which runs it in Web Workers on file heads, and the same
  grouping (`analyzeRecords`), so the web app shows acquisitions without Python.

The data files are generated from pydicom 2.4 and Python: the dictionaries with
`python scripts/gen_dicom_dict.py crates/core/data`, the character set tables with
`python scripts/gen_charsets.py crates/core/data/charsets` and Python's codec names with
`python scripts/gen_codec_names.py crates/core/data/charsets/names.txt`; the field information after changing
the field lists in `dicompare/config.py`: `python scripts/gen_field_info.py crates/core/data`.

History: the workspace layout, the PyO3/WASM binding pattern and the maturin setup come from
dicompare-next (commit 63d0372, `crates/{core,py,wasm}`); its header reader was replaced by this one,
which matched the Python reader exactly on the public test data before that was deleted. Header-only reads, the DICM check and parallel reading follow
QSMxT's scanner (`crates/qsmxt-io/src/dicom`).
