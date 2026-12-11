"""
Generate test DICOM files from schema-based test data.

This module provides functionality to create valid DICOM files from schema constraints,
useful for testing compliance and generating reference datasets.

The files are made by dicompare's compiled core (``dicompare._native``), which
writes what pydicom 2.4 wrote for the same input (``Dataset.save_as`` with
``write_like_original=False``), so neither pydicom nor numpy is needed.
"""

import json
import logging
import os
from datetime import datetime
from typing import List, Dict, Any, Optional

logger = logging.getLogger(__name__)


def _native():
    """The compiled core's generator, or ImportError when it is missing."""
    try:
        from .. import _native as native
    except ImportError:
        native = None
    if native is None or not hasattr(native, "generate_test_dicoms"):
        raise ImportError(
            "Generating test DICOMs needs dicompare's compiled core (dicompare._native), which "
            "this installation does not have. Install a dicompare wheel for your platform."
        )
    return native


def _json_default(value: Any) -> Any:
    """JSON for values json cannot write: numpy scalars and arrays, tuples' items."""
    if hasattr(value, "tolist"):
        return value.tolist()
    if hasattr(value, "item"):
        return value.item()
    return str(value)


def generate_test_dicoms_from_schema(
    test_data: List[Dict[str, Any]],
    field_definitions: List[Dict[str, str]],
    acquisition_info: Optional[Dict[str, str]] = None
) -> bytes:
    """
    Generate test DICOM files from schema-based test data.

    Creates valid DICOM files with minimal pixel data and schema-defined field values.
    Each row in test_data generates one DICOM file. All files are packaged into a ZIP.

    Args:
        test_data: List of dicts, each representing one DICOM's field values.
                   Example: [{'RepetitionTime': 2000, 'EchoTime': 2.46, ...}, ...]
                   Rows may carry ``_seriesIndex`` (rows with the same index share a
                   SeriesInstanceUID) and ``_seriesName`` (the SeriesDescription).
        field_definitions: List of field metadata with 'name', 'tag', and optionally 'vr'.
                          Example: [{'name': 'RepetitionTime', 'tag': '0018,0080', 'vr': 'DS'}, ...]
        acquisition_info: Optional metadata dict with 'protocolName' and 'seriesDescription'.

    Returns:
        ZIP file as bytes containing all generated DICOM files
        (``test_dicom_000.dcm``, ``test_dicom_001.dcm``, ...).

    Raises:
        ValueError: if the input cannot be made into DICOM files (for example a
            value pydicom accepted but could not write, such as text for a
            binary-number field).
        ImportError: if dicompare's compiled core is missing.

    Fields whose value cannot be stored in the field's VR are left out, with a
    warning in the ``dicompare.io.dicom_generator`` log, as before.

    Example:
        >>> test_data = [
        ...     {'RepetitionTime': 2000, 'EchoTime': 2.46, 'FlipAngle': 9.0},
        ...     {'RepetitionTime': 2000, 'EchoTime': 3.5, 'FlipAngle': 9.0}
        ... ]
        >>> field_defs = [
        ...     {'name': 'RepetitionTime', 'tag': '0018,0080', 'vr': 'DS'},
        ...     {'name': 'EchoTime', 'tag': '0018,0081', 'vr': 'DS'},
        ...     {'name': 'FlipAngle', 'tag': '0018,1314', 'vr': 'DS'}
        ... ]
        >>> zip_bytes = generate_test_dicoms_from_schema(test_data, field_defs)
        >>> # zip_bytes can be saved to file or returned via API
    """
    native = _native()
    now = datetime.now()
    zip_bytes, notes = native.generate_test_dicoms(
        json.dumps(test_data, default=_json_default),
        json.dumps(field_definitions, default=_json_default),
        json.dumps(acquisition_info, default=_json_default),
        int.from_bytes(os.urandom(8), "little"),
        now.strftime('%Y%m%d'),
        now.strftime('%H%M%S'),
    )
    for note in notes:
        logger.warning(note)
    logger.debug("Generated a ZIP of %d test DICOM files (%d bytes)", len(test_data), len(zip_bytes))
    return zip_bytes
