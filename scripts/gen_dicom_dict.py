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

# One line per tag, in pydicom's order (sorted by tag):
# TAG<TAB>VR<TAB>Keyword<TAB>VM<TAB>Retired<TAB>Name (VR may contain spaces,
# e.g. "US or SS"). The VM and name serve field lookups and dictionary search.
def _check(*fields):
    for x in fields:
        assert "\n" not in x and "\t" not in x, x


assert list(DicomDictionary) == sorted(DicomDictionary)
with open(os.path.join(out, "public.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} DicomDictionary\n")
    for tag in sorted(DicomDictionary):
        vr, vm, name, ret, kw = DicomDictionary[tag]
        _check(vr, vm, name, ret, kw)
        f.write(f"{tag:08X}\t{vr}\t{kw}\t{vm}\t{ret}\t{name}\n")

# Repeating groups in pydicom's lookup order: MASK<TAB>VR<TAB>Keyword<TAB>VM<TAB>Retired<TAB>Name.
with open(os.path.join(out, "repeaters.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} RepeatersDictionary\n")
    for mask_x, (vr, vm, name, ret, kw) in RepeatersDictionary.items():
        _check(vr, vm, name, ret, kw)
        f.write(f"{mask_x}\t{vr}\t{kw}\t{vm}\t{ret}\t{name}\n")

# Private dictionary: a line "@CREATOR" then KEY<TAB>VR lines (keys as in
# pydicom, lower-case hex with "xx" for the private block).
with open(os.path.join(out, "private.txt"), "w") as f:
    f.write(f"# pydicom {pydicom.__version__} private_dictionaries\n")
    for creator in sorted(private_dictionaries):
        assert "\n" not in creator and "\t" not in creator
        f.write(f"@{creator}\n")
        for key, entry in sorted(private_dictionaries[creator].items()):
            f.write(f"{key}\t{entry[0]}\n")
