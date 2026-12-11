"""Build the pure-Python wheel (no Rust reader) with setuptools.

pyproject.toml builds platform wheels that include the Rust reader
(dicompare._native, via maturin). This builds the py3-none-any wheel that
Pyodide's micropip installs (dicompare-web reads headers with the WASM build;
Python runs protocol files and sessions the WASM grouping declines) and that
pip falls back to on platforms without a platform wheel. Without the core the
package cannot read DICOM files or check sessions; protocol files, schemas
and rules work. The DICOM dictionary files the core is built from are copied
in as dicompare/_data.

    python scripts/build_pure_wheel.py [outdir]   (default: dist)
"""
import os
import shutil
import subprocess
import sys
import tempfile

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
outdir = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else os.path.join(root, "dist"))

with tempfile.TemporaryDirectory() as tmp:
    shutil.copytree(
        os.path.join(root, "dicompare"),
        os.path.join(tmp, "dicompare"),
        ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.so", "*.pyd"),
    )
    os.makedirs(os.path.join(tmp, "dicompare", "_data"))
    for name in ("public.txt", "repeaters.txt"):
        shutil.copy(os.path.join(root, "crates", "core", "data", name), os.path.join(tmp, "dicompare", "_data"))
    for name in ("setup.py", "README.md", "LICENSE"):
        shutil.copy(os.path.join(root, name), tmp)
    with open(os.path.join(tmp, "pyproject.toml"), "w") as f:
        f.write('[build-system]\nrequires = ["setuptools>=61", "wheel"]\nbuild-backend = "setuptools.build_meta"\n')
    subprocess.run([sys.executable, "-m", "build", "--wheel", "--outdir", outdir, tmp], check=True)
