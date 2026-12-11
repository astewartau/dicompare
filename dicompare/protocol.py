"""Scanner protocol files as schemas: Siemens .pro and .exar1, Philips
ExamCard, GE LxProtocol, and Siemens/Philips/GE protocol printouts."""

from pathlib import Path
from typing import Any, Dict, List, Optional

KINDS = ("pro", "exar1", "examcard", "lxprotocol", "printprot")


def kind_of(path) -> str:
    """The protocol kind from a file name."""
    p = Path(path)
    ext = p.suffix.lower()
    if ext == ".pro":
        return "pro"
    if ext in (".exar1", ".exar"):
        return "exar1"
    if ext == ".examcard":
        return "examcard"
    if ext in (".pdf", ".txt"):
        return "printprot"
    if "lxprotocol" in p.name.lower() or ext in ("", ".xml"):
        return "lxprotocol"
    raise ValueError(f"Unknown protocol file type: {p.name}")


def load(path, kind: Optional[str] = None) -> List[Dict[str, Any]]:
    """The acquisitions a protocol file describes, in schema form (each with
    ``acquisition_info``, ``fields`` and ``series``)."""
    from . import io

    kind = kind or kind_of(path)
    loader = {
        "pro": io.load_pro_file_schema_format,
        "exar1": io.load_exar_file_schema_format,
        "examcard": io.load_examcard_file_schema_format,
        "lxprotocol": io.load_lxprotocol_file_schema_format,
        "printprot": io.load_printprot_file_schema_format,
    }[kind]
    out = loader(str(path))
    return out if isinstance(out, list) else [out]


def to_schema(path, name: Optional[str] = None, kind: Optional[str] = None):
    """A :class:`dicompare.Schema` with one acquisition per protocol entry."""
    from .api import Schema
    from .utils import clean_string

    acqs = {}
    for i, a in enumerate(load(path, kind)):
        info = a.get("acquisition_info", {})
        key = info.get("protocol_name") or f"acquisition{i + 1}"
        base, n = key, 2
        while key in acqs:
            key = f"{base}_{n}"
            n += 1
        entry = {"fields": a.get("fields", [])}
        if a.get("series"):
            entry["series"] = a["series"]
        acqs[key] = entry
    del clean_string
    return Schema({"name": name or Path(path).stem, "version": "1.0", "acquisitions": acqs})
