"""Generate the Rust reader's dictionaries from pydicom's.

The Rust reader must give the same VRs and keywords as pydicom (the Python
reader it stands in for), so its dictionaries are pydicom's own: the public
dictionary, the repeating-group dictionary and the private dictionary,
written as small text files that the core crate embeds. Run with the pydicom
version dicompare requires (2.4.x) whenever that requirement changes:

    python scripts/gen_dicom_dict.py crates/core/data
"""
import os
import sys

import pydicom
from pydicom._dicom_dict import DicomDictionary, RepeatersDictionary
from pydicom._private_dict import private_dictionaries

out = sys.argv[1]
os.makedirs(out, exist_ok=True)

# One line per tag: TAG<TAB>VR<TAB>Keyword (VR may contain spaces, e.g. "US or SS").
with open(os.path.join(out, "public.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} DicomDictionary\n")
    for tag in sorted(DicomDictionary):
        vr, _vm, _name, _ret, kw = DicomDictionary[tag]
        f.write(f"{tag:08X}\t{vr}\t{kw}\n")

# Repeating groups in pydicom's lookup order: MASK<TAB>VR<TAB>Keyword.
with open(os.path.join(out, "repeaters.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} RepeatersDictionary\n")
    for mask_x, (vr, _vm, _name, _ret, kw) in RepeatersDictionary.items():
        f.write(f"{mask_x}\t{vr}\t{kw}\n")

# Private dictionary: a line "@CREATOR" then KEY<TAB>VR lines (keys as in
# pydicom, lower-case hex with "xx" for the private block).
with open(os.path.join(out, "private.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} private_dictionaries\n")
    for creator in sorted(private_dictionaries):
        assert "\n" not in creator and "\t" not in creator
        f.write(f"@{creator}\n")
        for key, entry in sorted(private_dictionaries[creator].items()):
            f.write(f"{key}\t{entry[0]}\n")
