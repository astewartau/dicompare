"""
Reading DICOM files for dicompare.

Headers are read by dicompare's compiled core (``dicompare._native``, Rust):
in parallel, from the head of each file, with Siemens CSA and ASCCONV,
enhanced multi-frame files and the vendor-derived fields. The same code runs
in the browser as WASM (dicompare-web), which hands the rows to this package
with :func:`preparsed_dicom_files`. Files that are not DICOM images, and the
few malformed files the reader does not support, are skipped with a logged
reason.

Without the compiled core (the pure-Python wheel, used by Pyodide) DICOM
files cannot be read here; rows read elsewhere still can be grouped.
"""

import os
import json
import logging
import asyncio
import concurrent.futures

import pandas as pd

from typing import List, Optional, Dict, Any, Union, Callable

from ..config import NONZERO_FIELDS
from ..data_utils import prepare_session_dataframe, make_dataframe_hashable

logger = logging.getLogger(__name__)


def _load_native():
    try:
        from .. import _native
    except ImportError:
        return None
    # The core copies these settings from the Python code; use it only when
    # they match (a mismatch means a mixed-up installation).
    from ..config import ENHANCED_TO_REGULAR_MAPPING
    same_settings = (
        list(_native.NONZERO_FIELDS) == list(NONZERO_FIELDS)
        and [tuple(x) for x in _native.ENHANCED_TO_REGULAR_MAPPING] == list(ENHANCED_TO_REGULAR_MAPPING.items())
    )
    if not same_settings:  # pragma: no cover - only with a mismatched build
        logger.warning("dicompare's compiled core does not match this Python code; it is not used")
        return None
    return _native


_native = _load_native()


def _require_native():
    if _native is None:
        raise ImportError(
            "Reading DICOM files needs dicompare's compiled core (dicompare._native), which this "
            "installation does not have. Install a platform wheel of dicompare (Linux, macOS or "
            "Windows; pip does this by default) or build it from source with a Rust toolchain."
        )
    return _native


def load_dicom(dicom_file: Union[str, bytes]) -> Union[Dict[str, Any], List[Dict[str, Any]]]:
    """
    Read one DICOM file (a path or its bytes) into a dict of its metadata, or
    a list of dicts (one per frame) for an enhanced multi-frame file.

    Raises:
        ValueError: if the file is not DICOM or cannot be read (the reason is
            in the message).
    """
    nat = _require_native()
    if isinstance(dicom_file, (bytes, bytearray, memoryview)):
        status, payload = nat.load_dicom_bytes(bytes(dicom_file))
    else:
        status, payload = nat.load_dicom_path(os.fspath(dicom_file))
    if status == 0:
        rows, is_list = payload
        return rows if is_list else rows[0]
    raise ValueError(payload)


class _ParsedDicom:
    """
    A file already read by the WASM build of the core (dicompare-web reads
    headers in Web Workers), standing in for its bytes in ``dicom_bytes``:
    ``rows`` (as the core gives them for a session), or None with the reason
    the file is skipped.
    """

    __slots__ = ("rows", "reason")

    def __init__(self, rows, reason=None):
        self.rows = rows
        self.reason = reason


def preparsed_dicom_files(records_json: str, fallback_files: Optional[Dict[str, bytes]] = None) -> Dict[str, Any]:
    """
    Turn the WASM reader's results into a ``dicom_bytes`` mapping for
    ``load_dicom_session`` / ``analyze_dicom_files_for_ui``.

    ``records_json`` is a JSON list with one ``[name, status, payload]`` entry
    per file, in load order: status 0 with the file's rows, or 1 with the
    reason it is skipped. (``fallback_files`` is accepted for older callers
    and ignored: no file is handed back for another reader any more.)
    """
    del fallback_files
    out: Dict[str, Any] = {}
    for name, status, payload in json.loads(records_json):
        if status == 0:
            out[name] = _ParsedDicom(payload)
        else:
            out[name] = _ParsedDicom(None, payload if status == 1 else "file not read")
    return out


async def _load_items(dicom_items, from_bytes, progress_function=None):
    """
    Per-item results (a list of rows, or None for a skipped file) in the order
    of ``dicom_items``: paths, or (key, bytes or _ParsedDicom) pairs.
    """
    n = len(dicom_items)
    results: List[Any] = [None] * n

    def take(i, key, status, payload):
        if status == 0:
            results[i] = payload[0]
        else:
            logger.error(f"Error processing {key}: {payload}")

    todo = list(range(n))
    if from_bytes:
        for i in todo:
            key, item = dicom_items[i]
            if isinstance(item, _ParsedDicom):
                if item.rows is None:
                    logger.error(f"Error processing {key}: {item.reason}")
                else:
                    results[i] = item.rows
        todo = [i for i in todo if not isinstance(dicom_items[i][1], _ParsedDicom)]

    if todo:
        nat = _require_native()
        if from_bytes:
            keys = [dicom_items[i][0] for i in todo]
            contents = [c if isinstance(c, bytes) else bytes(c) for c in (dicom_items[i][1] for i in todo)]
            native = nat.load_bytes(keys, contents)
        else:
            keys = [dicom_items[i] for i in todo]
            native = nat.load_paths(keys)
        for i, key, (status, payload) in zip(todo, keys, native):
            take(i, key, status, payload)
    if progress_function is not None:
        progress_function(100)
    return results


def load_nifti_session(
    session_dir: Optional[str] = None,
    acquisition_fields: Optional[List[str]] = ["ProtocolName"],
    show_progress: bool = False,
) -> pd.DataFrame:

    try:
        import nibabel as nib
    except ImportError as e:  # pragma: no cover - depends on the installation
        raise ImportError("load_nifti_session needs nibabel: pip install 'dicompare[nifti]'") from e

    session_data = []

    nifti_files = [
        os.path.join(root, file)
        for root, _, files in os.walk(session_dir)
        for file in files
        if ".nii" in file
    ]

    if not nifti_files:
        raise ValueError(f"No NIfTI files found in {session_dir}.")

    if show_progress:
        from tqdm import tqdm

        nifti_files = tqdm(nifti_files, desc="Loading NIfTIs")

    for nifti_path in nifti_files:
        nifti_data = nib.load(nifti_path)
        shape = nifti_data.shape

        # Check if this is a 4D volume
        is_4d = len(shape) == 4 and shape[3] > 1
        num_volumes = shape[3] if is_4d else 1

        # Create a row for each 3D volume in the 4D data
        for vol_idx in range(num_volumes):
            nifti_values = {
                "NIfTI_Path": nifti_path,
                "NIfTI_Shape": shape,
                "NIfTI_Affine": nifti_data.affine,
                "NIfTI_Header": nifti_data.header,
            }

            # Add volume index for 4D data
            if is_4d:
                nifti_values["Volume_Index"] = vol_idx
                # Modify displayed path to show volume index
                display_path = nifti_path + f"[{vol_idx}]"
                nifti_values["NIfTI_Path_Display"] = display_path
            else:
                nifti_values["Volume_Index"] = None
                nifti_values["NIfTI_Path_Display"] = nifti_path

            # extract BIDS tags from filename
            bids_tags = os.path.splitext(os.path.basename(nifti_path))[0].split("_")
            for tag in bids_tags:
                key_val = tag.split("-")
                if len(key_val) == 2:
                    key, val = key_val
                    nifti_values[key] = val

            # extract suffix
            if len(bids_tags) > 1:
                nifti_values["suffix"] = bids_tags[-1]

            # if corresponding json file exists
            json_path = nifti_path.replace(".nii.gz", ".nii").replace(".nii", ".json")
            if os.path.exists(json_path):
                with open(json_path, "r") as f:
                    json_data = json.load(f)
                nifti_values["JSON_Path"] = json_path
                nifti_values.update(json_data)

            session_data.append(nifti_values)

    session_df = pd.DataFrame(session_data)
    session_df = make_dataframe_hashable(session_df)

    if acquisition_fields:
        # Filter acquisition_fields to only include columns that exist in the DataFrame
        available_fields = [field for field in acquisition_fields if field in session_df.columns]

        # Only group if we have fields to group by
        if available_fields:
            session_df = session_df.groupby(available_fields).apply(
                lambda x: x.reset_index(drop=True)
            )

    return session_df


async def async_load_dicom_session(
    session_dir: Optional[str] = None,
    dicom_bytes: Optional[Union[Dict[str, bytes], Any]] = None,
    show_progress: bool = False,
    progress_function: Optional[Callable[[int], None]] = None,
) -> pd.DataFrame:
    """
    Read every DICOM file in a folder (any depth), or in a dict of file name
    to bytes, into a DataFrame with one row per image (per frame for enhanced
    multi-frame files). Files are read in parallel by the compiled core; files
    that are not DICOM images are skipped and logged.

    Raises:
        ValueError: if neither ``session_dir`` nor ``dicom_bytes`` is given.
    """
    del show_progress  # reading is a single parallel step
    if dicom_bytes is not None:
        dicom_items = list(dicom_bytes.items())
        from_bytes = True
    elif session_dir is not None:
        dicom_items = [
            os.path.join(root, file)
            for root, _, files in os.walk(session_dir)
            for file in files
        ]
        from_bytes = False
    else:
        raise ValueError("Either session_dir or dicom_bytes must be provided.")

    session_data = await _load_items(dicom_items, from_bytes, progress_function)
    rows = []
    for item in session_data:
        if item is not None:
            rows.extend(item)
    return prepare_session_dataframe(rows)


def load_dicom_session(
    session_dir: Optional[str] = None,
    dicom_bytes: Optional[Union[Dict[str, bytes], Any]] = None,
    show_progress: bool = False,
    progress_function: Optional[Callable[[int], None]] = None,
) -> pd.DataFrame:
    """
    Synchronous version of :func:`async_load_dicom_session`. When an event
    loop is already running in this thread (as in Jupyter), the load runs in
    a worker thread.
    """
    coro = async_load_dicom_session(
        session_dir=session_dir,
        dicom_bytes=dicom_bytes,
        show_progress=show_progress,
        progress_function=progress_function,
    )
    try:
        asyncio.get_running_loop()
    except RuntimeError:
        return asyncio.run(coro)
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
        return executor.submit(asyncio.run, coro).result()


from ..session import assign_acquisition_and_run_numbers  # noqa: E402,F401  (re-exported)
