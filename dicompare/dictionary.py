"""
DICOM data dictionary lookups: pydicom 2.4's dictionaries, as built into
dicompare's compiled core (generated from pydicom by
``scripts/gen_dicom_dict.py``), so looking up a tag or keyword does not need
pydicom. Without the compiled core (the pure-Python wheel that Pyodide
installs) the same functions read the dictionary files the core is built
from (``crates/core/data``, copied into the wheel as ``dicompare/_data``).

The functions behave as ``pydicom.datadict``'s do, including the exceptions
for unknown or invalid tags.
"""

import os
from typing import Any, Dict, Iterator, List, Optional, Tuple

__all__ = [
    "native",
    "get_entry",
    "dictionary_VR",
    "dictionary_VM",
    "dictionary_description",
    "keyword_for_tag",
    "tag_for_keyword",
    "dictionary_items",
]

_checked = None


def native():
    """dicompare._native when it has the field lookups, else None."""
    global _checked
    if _checked is None:
        from .io.dicom import _native

        _checked = _native if _native is not None and hasattr(_native, "tag_info") else False
    return _checked or None


_tables = None


def _data_file(name: str) -> str:
    here = os.path.dirname(os.path.abspath(__file__))
    for path in (os.path.join(here, "_data", name),
                 os.path.join(os.path.dirname(here), "crates", "core", "data", name)):
        if os.path.exists(path):
            return path
    raise ImportError(f"dicompare's DICOM dictionary file {name} is missing from this installation")


def _python_tables():
    """(public, repeaters, keywords): the dictionary files read into dicts as
    pydicom holds them. public: tag -> entry in tag order; repeaters: (mask
    value, mask, entry) in pydicom's order; keywords: keyword -> tag (the last
    tag wins, as in pydicom's keyword_dict)."""
    global _tables
    if _tables is None:
        public: Dict[int, Tuple[str, str, str, str, str]] = {}
        repeaters: List[Tuple[int, int, Tuple[str, str, str, str, str]]] = []
        for name in ("public.txt", "repeaters.txt"):
            with open(_data_file(name), encoding="utf-8") as f:
                for line in f:
                    if line.startswith("#") or not line.strip():
                        continue
                    tag, vr, kw, vm, ret, desc = line.rstrip("\n").split("\t")
                    entry = (vr, vm, desc, ret, kw)
                    if name == "public.txt":
                        public[int(tag, 16)] = entry
                    else:
                        value = int(tag.replace("x", "0"), 16)
                        mask = int("".join("0" if c == "x" else "F" for c in tag), 16)
                        repeaters.append((value, mask, entry))
        keywords = {entry[4]: tag for tag, entry in public.items()}
        _tables = (public, repeaters, keywords)
    return _tables


def dictionary_items() -> Iterator[Tuple[int, Tuple[str, str, str, str, str]]]:
    """(tag, (VR, VM, name, retired, keyword)) of the public dictionary, in
    tag order (pydicom's DicomDictionary)."""
    return iter(_python_tables()[0].items())


def _tag(tag: Any) -> int:
    """``pydicom.tag.Tag(tag)`` for an int or a (group, element) pair."""
    if isinstance(tag, (tuple, list)):
        if len(tag) != 2:
            raise ValueError("Tags must contain two values")
        first, second = tag
        if first > 0xFFFF or second > 0xFFFF:
            raise OverflowError(
                f"Unable to create an element tag from '{tag}': the group "
                "and element values are limited to a maximum of 2-bytes each"
            )
        value = (first << 16) | second
    else:
        value = int(tag)
    if value < 0:
        raise ValueError(f"Unable to create an element tag from '{value}': tags must be positive")
    if value > 0xFFFFFFFF:
        raise OverflowError(f"Unable to create an element tag from '{value}': the value is too large")
    return value


def get_entry(tag: Any) -> Tuple[str, str, str, str, str]:
    """(VR, VM, name, retired, keyword) of a tag: the public dictionary, then
    the repeating groups. KeyError when the dictionary does not have it."""
    nat = native()
    t = _tag(tag)
    if nat is None:
        public, repeaters, _ = _python_tables()
        entry = public.get(t)
        if entry is None and not (t >> 16) & 1:  # pydicom skips repeaters for private tags
            entry = next((e for value, mask, e in repeaters if t & mask == value), None)
    else:
        entry = nat.dictionary_entry(t)
    if entry is None:
        raise KeyError(f"Tag ({t >> 16:04X}, {t & 0xFFFF:04X}) not found in DICOM dictionary")
    return entry


def dictionary_VR(tag: Any) -> str:
    return get_entry(tag)[0]


def dictionary_VM(tag: Any) -> str:
    return get_entry(tag)[1]


def dictionary_description(tag: Any) -> str:
    return get_entry(tag)[2]


def keyword_for_tag(tag: Any) -> str:
    """The keyword of a tag, '' when the dictionary does not have it."""
    try:
        return get_entry(tag)[4]
    except KeyError:
        return ""


def tag_for_keyword(keyword: str) -> Optional[int]:
    nat = native()
    if nat is None:
        return _python_tables()[2].get(keyword)
    return nat.tag_for_keyword(keyword)
