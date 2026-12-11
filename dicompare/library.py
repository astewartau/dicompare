"""The schema library shipped with dicompare (a copy of dicompare-web's
library, ``public/schemas``; refresh it with ``scripts/sync_library.py``)."""

import json
from pathlib import Path
from typing import List

from .schemas import _SCHEMAS_DIR, list_bundled_schemas


def files() -> List[str]:
    """Schema file names, in the library's order."""
    return [Path(f).name for f in list_bundled_schemas()]


def _read(fname: str) -> dict:
    with open(_SCHEMAS_DIR / fname) as f:
        return json.load(f)


def names() -> List[str]:
    """Schema names, in the library's order."""
    return [_read(f).get("name", Path(f).stem) for f in files()]


def entries() -> List[dict]:
    """{file, name, version, acquisitions} for each schema."""
    out = []
    for f in files():
        d = _read(f)
        out.append({"file": f, "name": d.get("name"), "version": d.get("version"),
                    "acquisitions": len(d.get("acquisitions", {}))})
    return out


def path(name: str) -> Path:
    """The file of a library schema: by file name (with or without .json),
    schema name, or a word that names exactly one schema (case ignored)."""
    fs = files()
    stems = {Path(f).stem: f for f in fs}
    if name in fs:
        return _SCHEMAS_DIR / name
    if name in stems:
        return _SCHEMAS_DIR / stems[name]
    by_name = {_read(f).get("name"): f for f in fs}
    if name in by_name:
        return _SCHEMAS_DIR / by_name[name]
    low = name.lower()
    hits = [f for f in fs if low in f.lower() or low in str(_read(f).get("name", "")).lower()]
    if len(hits) == 1:
        return _SCHEMAS_DIR / hits[0]
    if hits:
        raise KeyError(f"'{name}' names several library schemas: {', '.join(hits)}")
    raise KeyError(f"No library schema '{name}'. Library: {', '.join(names())}")


def load(name: str):
    """A library schema as a :class:`dicompare.Schema`."""
    from .api import Schema

    p = path(name)
    return Schema(_read(p.name), source=str(p))
