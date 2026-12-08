"""Generate the field information the Rust acquisition table uses.

dicompare-web shows, for each field of DEFAULT_DICOM_FIELDS (and of
DEFAULT_SETTINGS_FIELDS, which build_schema falls back to), its tag, data
type, field type and VR as ``analyze_dicom_files_for_ui`` works them out from
pydicom's dictionary. The Rust code reads them from a small text file written
by this script; dicompare checks at import that the file matches.

    python scripts/gen_field_info.py crates/core/data
"""
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))

from dicompare.interface.session_analysis import ui_field_info  # noqa: E402

out = sys.argv[1]
with open(os.path.join(out, "ui_fields.txt"), "w") as f:
    f.write("# field\ttag\ttype\tfieldType\tvr (from dicompare.interface.session_analysis.ui_field_info)\n")
    for row in ui_field_info():
        f.write("\t".join("" if x is None else x for x in row) + "\n")
