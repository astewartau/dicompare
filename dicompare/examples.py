"""
Synthetic example sessions for trying dicompare without data of your own.

``write_multisite_example`` writes two small sessions of a numerical phantom:
a reference site that runs a protocol as intended, and a second site that has
drifted from it. The tutorial notebook in ``examples/`` uses them. Every file
is synthetic; no real or patient data is involved.
"""

import hashlib
import os
import struct
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple, Union

import numpy as np

_UID_ROOT = "1.2.826.0.1.3680043.8.498."
_MR_IMAGE_STORAGE = "1.2.840.10008.5.1.4.1.1.4"
_EXPLICIT_VR_LITTLE_ENDIAN = "1.2.840.10008.1.2.1"

_COMMON = dict(MRAcquisitionType="3D", NumberOfAverages=1, PixelBandwidth=200, ReceiveCoilName="HeadNeck_64")
_T1 = dict(_COMMON, SeriesNumber=2, ScanningSequence=["GR", "IR"], RepetitionTime=2400, EchoTime=2.14,
           InversionTime=1000, FlipAngle=8, SliceThickness=0.8)
_QSM = dict(_COMMON, SeriesNumber=3, ScanningSequence="GR", RepetitionTime=30, FlipAngle=12, SliceThickness=1.0)
_FLAIR = dict(_COMMON, SeriesNumber=4, ScanningSequence=["SE", "IR"], RepetitionTime=5000, EchoTime=390,
              InversionTime=1800, FlipAngle=120, SliceThickness=1.0)
_QSM_ECHO_TIMES = [4.0, 10.0, 16.0, 22.0, 28.0]


def _phantom(n: int, slice_index: int, nslices: int) -> np.ndarray:
    """A head-shaped ellipsoid with two 'ventricles', scaled to 12 bits."""
    y, x = np.mgrid[-1:1:n * 1j, -1:1:n * 1j]
    z = (slice_index - (nslices - 1) / 2) / nslices * 0.4
    head = (x / 0.75) ** 2 + (y / 0.9) ** 2 + z ** 2
    img = np.where(head < 1.0, 0.55, 0.0)
    img = np.where(head < 0.8, 0.8, img)
    ventricles = ((np.abs(x) - 0.12) / 0.08) ** 2 + (y / 0.3) ** 2
    img = np.where((head < 0.8) & (ventricles < 1.0), 0.35, img)
    return (img * 4000).astype("<u2")


def _uid(*parts: str) -> str:
    """A UID derived from ``parts`` (as pydicom's ``generate_uid(entropy_srcs=parts)``)."""
    digits = str(int(hashlib.sha512("".join(parts).encode("utf-8")).hexdigest(), 16))
    return _UID_ROOT + digits[: 64 - len(_UID_ROOT)]


def _ds_text(v: Any) -> str:
    """A DS value as pydicom writes a number set on a DS element."""
    return repr(float(v))


def _element(keyword: str, value: Any) -> Tuple[int, bytes]:
    """(tag, explicit VR little endian encoding) of one element."""
    from .dictionary import dictionary_VR, tag_for_keyword

    tag = tag_for_keyword(keyword)
    vr = dictionary_VR(tag)
    if vr == "OB or OW":
        vr = "OW"  # 16-bit pixel data
    values = value if isinstance(value, (list, tuple)) else [value]
    if vr == "US":
        data = struct.pack(f"<{len(values)}H", *values)
    elif vr in ("OB", "OW"):
        data = bytes(value) + (b"\0" if len(value) % 2 else b"")
    else:
        if vr == "DS":
            text = "\\".join(_ds_text(v) for v in values)
        else:
            text = "\\".join(str(v) for v in values)
        data = text.encode("ascii")
        if len(data) % 2:
            data += b"\0" if vr == "UI" else b" "
    if vr in ("OB", "OW", "SQ", "UN", "UT", "UC", "UR", "OF", "OD", "OL", "OV", "SV", "UV"):
        head = struct.pack("<HH2sHI", tag >> 16, tag & 0xFFFF, vr.encode(), 0, len(data))
    else:
        head = struct.pack("<HH2sH", tag >> 16, tag & 0xFFFF, vr.encode(), len(data))
    return tag, head + data


def _part10(meta: List[Tuple[str, Any]], dataset: List[Tuple[str, Any]]) -> bytes:
    """A DICOM Part 10 file (explicit VR little endian) of the given elements."""
    meta_bytes = b"".join(e for _, e in sorted(_element(k, v) for k, v in meta))
    group_length = struct.pack("<HH2sHI", 0x0002, 0x0000, b"UL", 4, len(meta_bytes))
    body = b"".join(e for _, e in sorted(_element(k, v) for k, v in dataset))
    return b"\0" * 128 + b"DICM" + group_length + meta_bytes + body


def _write_acquisition(
    site_dir: Path,
    protocol: str,
    params: dict,
    pixel_spacing: float,
    echo_times: Sequence[Optional[float]] = (None,),
    image_types: Sequence[str] = ("M",),
    nslices: int = 2,
    n: int = 64,
) -> None:
    """Write one acquisition: one file per image type x echo x slice."""
    out = site_dir / protocol
    out.mkdir(parents=True, exist_ok=True)
    site = site_dir.name
    for itype in image_types:
        series_uid = _uid(site, protocol, itype)
        for echo, te in enumerate(echo_times, start=1):
            for k in range(nslices):
                sop_uid = _uid(site, protocol, itype, str(echo), str(k))
                ds: Dict[str, Any] = {
                    "SOPClassUID": _MR_IMAGE_STORAGE,
                    "SOPInstanceUID": sop_uid,
                    "StudyInstanceUID": _uid(site),
                    "SeriesInstanceUID": series_uid,
                    "Modality": "MR",
                    "Manufacturer": "SIEMENS",
                    "MagneticFieldStrength": 3,
                    "PatientName": "Synthetic^Phantom",
                    "PatientID": f"PHANTOM-{site}",
                    "StudyDate": "20260101",
                    "SeriesDate": "20260101",
                    "SeriesTime": "090000",
                    "ProtocolName": protocol,
                    "SeriesDescription": protocol,
                    "InstanceNumber": (echo - 1) * nslices + k + 1,
                    "ImageType": ["ORIGINAL", "PRIMARY", itype],
                }
                ds.update(params)
                if te is not None:
                    ds["EchoTime"], ds["EchoNumbers"] = te, echo
                ds.update({
                    "PixelSpacing": [pixel_spacing, pixel_spacing],
                    "ImageOrientationPatient": [1, 0, 0, 0, 1, 0],
                    "ImagePositionPatient": [0, 0, k * params["SliceThickness"]],
                    "SamplesPerPixel": 1,
                    "PhotometricInterpretation": "MONOCHROME2",
                    "Rows": n,
                    "Columns": n,
                    "BitsAllocated": 16,
                    "BitsStored": 12,
                    "HighBit": 11,
                    "PixelRepresentation": 0,
                    "PixelData": _phantom(n, k, nslices).tobytes(),
                })
                meta = [
                    ("FileMetaInformationVersion", b"\x00\x01"),
                    ("MediaStorageSOPClassUID", _MR_IMAGE_STORAGE),
                    ("MediaStorageSOPInstanceUID", sop_uid),
                    ("TransferSyntaxUID", _EXPLICIT_VR_LITTLE_ENDIAN),
                    ("ImplementationClassUID", _uid("dicompare examples")),
                    ("ImplementationVersionName", "DICOMPARE"),
                ]
                path = out / f"{itype}_echo{echo}_slice{k + 1}.dcm"
                path.write_bytes(_part10(meta, list(ds.items())))


def write_multisite_example(dest: Union[str, os.PathLike] = "dicompare_example_data") -> Dict[str, Path]:
    """
    Write two synthetic sessions of one protocol, for trying dicompare.

    The protocol has a 3D T1-weighted MPRAGE, a five-echo 3D GRE for QSM
    (magnitude and phase) and a 3D T2-weighted FLAIR. Each volume is a 64 x 64
    phantom with two slices per echo, so the whole set is about 600 KB.

    - ``site_A`` runs the protocol as intended.
    - ``site_B`` has drifted: its T1 has TR 2300 ms instead of 2400, TE
      2.98 ms instead of 2.14 and 1 mm voxels instead of 0.8 mm; its QSM has
      2 mm slices instead of 1 mm; it has no FLAIR; and its protocols have
      different names (``t1_mprage_sag``, ``gre_qsm_5echo``).

    Writing again to the same folder overwrites the files with identical ones.

    Args:
        dest: Folder to write into. It is created if needed.

    Returns:
        Dict[str, Path]: ``{"site_A": path, "site_B": path}``, the folder of
        each session.

    Example:
        >>> sites = write_multisite_example("example_data")
        >>> results = check_session(sites["site_B"], build_schema(load_dicom_session(sites["site_A"])))
    """
    dest = Path(dest)
    site_a, site_b = dest / "site_A", dest / "site_B"

    _write_acquisition(site_a, "T1w_MPR", _T1, pixel_spacing=0.8)
    _write_acquisition(site_a, "QSM_ME_GRE", _QSM, pixel_spacing=1.0,
                       echo_times=_QSM_ECHO_TIMES, image_types=("M", "P"))
    _write_acquisition(site_a, "T2w_FLAIR", _FLAIR, pixel_spacing=1.0)

    _write_acquisition(site_b, "t1_mprage_sag", dict(_T1, RepetitionTime=2300, EchoTime=2.98, SliceThickness=1.0),
                       pixel_spacing=1.0)
    _write_acquisition(site_b, "gre_qsm_5echo", dict(_QSM, SliceThickness=2.0), pixel_spacing=1.0,
                       echo_times=_QSM_ECHO_TIMES, image_types=("M", "P"))

    return {"site_A": site_a, "site_B": site_b}
