"""
DICOM data dictionary lookups: pydicom 2.4's dictionaries, as built into
dicompare's compiled core (generated from pydicom by
``scripts/gen_dicom_dict.py``), so looking up a tag or keyword does not need
pydicom. Without the compiled core (or with ``DICOMPARE_NO_NATIVE=1``) the
same functions use pydicom.

The functions behave as ``pydicom.datadict``'s do, including the exceptions
for unknown or invalid tags.
"""

from typing import Any, Optional, Tuple

__all__ = [
    "native",
    "get_entry",
    "dictionary_VR",
    "dictionary_VM",
    "dictionary_description",
    "keyword_for_tag",
    "tag_for_keyword",
]

_checked = None


def native():
    """dicompare._native when it has the field lookups, else None."""
    global _checked
    if _checked is None:
        from .io.dicom import _native

        _checked = _native if _native is not None and hasattr(_native, "tag_info") else False
    return _checked or None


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
    if nat is None:
        from pydicom.datadict import get_entry as _get_entry

        return _get_entry(tag)
    t = _tag(tag)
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
        from pydicom.datadict import tag_for_keyword as _tag_for_keyword

        return _tag_for_keyword(keyword)
    return nat.tag_for_keyword(keyword)
