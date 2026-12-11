"""Generate the field information the Rust acquisition table uses.

dicompare-web shows, for each field of DEFAULT_DICOM_FIELDS (and of
DEFAULT_SETTINGS_FIELDS, which build_schema falls back to), its tag, data
type, field type and VR as ``analyze_dicom_files_for_ui`` works them out from
pydicom's dictionary. The Rust code reads them from a small text file written
by this script; dicompare checks at import that the file matches.

    python scripts/gen_field_info.py crates/core/data

It also writes ``field_types.txt`` (registry value types for rule helpers) and
``field_registry.json`` (the field registry, for schema lint).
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

# Value types of the field registry, for the rule helper ``ctx`` (typed rows).
from dicompare.fields import FIELD_REGISTRY  # noqa: E402

with open(os.path.join(out, "field_types.txt"), "w") as f:
    f.write("# keyword\tvalue_type (from dicompare.fields.FIELD_REGISTRY; only typed fields)\n")
    for k, fd in FIELD_REGISTRY.items():
        if fd.value_type in ("number", "list_number", "list_string"):
            f.write(f"{k}\t{fd.value_type}\n")

# The registry itself (keyword -> type, tag, VR, unit, vocabulary, continuous,
# suggested tolerance), for schema lint in the Rust core.
import json  # noqa: E402

from dicompare.fields import registry_to_json  # noqa: E402

with open(os.path.join(out, "field_registry.json"), "w") as f:
    json.dump(registry_to_json(), f, indent=1)
    f.write("\n")
