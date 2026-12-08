# Rust crates

- `core` (`dicompare-core`): reads DICOM headers and vendor fields into the same per-file rows as
  `dicompare/io/dicom.py`. It follows pydicom 2.4 (element reading, VR lookup with pydicom's own
  dictionaries in `core/data/`, value conversion), nibabel's CSA reader and twixtools' ASCCONV parser,
  then dicompare's flattening and derived fields. A file it does not reproduce exactly comes back as
  `Fallback` and the Python reader reads it, so rows never differ from the Python reader's.
- `py` (`dicompare._native`): PyO3 module used by `load_dicom_session` and `load_dicom`; reads files in
  parallel (rayon), header only, growing each read until the header is in.
- `wasm`: the same reader for dicompare-web, which runs it in Web Workers on file heads.

Regenerate the dictionaries after changing the pydicom requirement:
`python scripts/gen_dicom_dict.py crates/core/data`.

History: the workspace layout, the PyO3/WASM binding pattern and the maturin setup come from
dicompare-next (commit 63d0372, `crates/{core,py,wasm}`); its header reader was replaced by this one,
which must match the Python reader exactly. Header-only reads, the DICM check and parallel reading follow
QSMxT's scanner (`crates/qsmxt-io/src/dicom`).
