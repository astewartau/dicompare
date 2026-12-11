"""
Builders for DICOM files as bytes, for the reader tests: data sets written
with pydicom (a test dependency), Siemens CSA2 headers and ASCCONV text, and
raw byte layouts pydicom does not write (implicit VR file meta, undefined
length values, command set elements).

No dicompare imports here, so the same builders can be used to work out
expected values with other readers.
"""

import io
import struct

import numpy as np
import pydicom
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.sequence import Sequence
from pydicom.uid import ExplicitVRLittleEndian, ImplicitVRLittleEndian, ExplicitVRBigEndian

MR_IMAGE_STORAGE = "1.2.840.10008.5.1.4.1.1.4"


def write(ds: Dataset, ts=ExplicitVRLittleEndian, pixels=True) -> bytes:
    """A DICOM file (preamble, DICM, file meta) holding ``ds``."""
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID = MR_IMAGE_STORAGE
    meta.MediaStorageSOPInstanceUID = "1.2.3.4.5"
    meta.TransferSyntaxUID = ts
    ds.file_meta = meta
    ds.is_implicit_VR = ts == ImplicitVRLittleEndian
    ds.is_little_endian = ts != ExplicitVRBigEndian
    if pixels and "PixelData" not in ds:
        ds.Rows, ds.Columns = 4, 4
        ds.BitsAllocated, ds.BitsStored, ds.HighBit = 16, 12, 11
        ds.SamplesPerPixel, ds.PixelRepresentation = 1, 0
        ds.PhotometricInterpretation = "MONOCHROME2"
        ds.PixelData = np.arange(16, dtype=np.uint16).tobytes()
    buf = io.BytesIO()
    pydicom.dcmwrite(buf, ds, write_like_original=False)
    return buf.getvalue()


def base(**kw) -> Dataset:
    """An MR image data set with the usual header fields; keywords add or
    replace elements."""
    ds = Dataset()
    ds.SOPClassUID = MR_IMAGE_STORAGE
    ds.SOPInstanceUID = "1.2.3.4.5"
    ds.Modality = "MR"
    ds.Manufacturer = "ACME"
    ds.ProtocolName = "t1_mprage"
    ds.SeriesDescription = "T1 MPRAGE"
    ds.InstanceNumber = 3
    ds.EchoTime = 2.5
    ds.RepetitionTime = 2300
    ds.FlipAngle = 9
    ds.ImageType = ["ORIGINAL", "PRIMARY", "M", "ND"]
    ds.ImageOrientationPatient = [1, 0, 0, 0, 1, 0]
    ds.PixelSpacing = [0.9765625, 0.9765625]
    for k, v in kw.items():
        setattr(ds, k, v)
    return ds


def csa2(tags) -> bytes:
    """A CSA2 ("SV10") header from {name: (vr, [items])}."""
    out = b"SV10" + b"\x04\x03\x02\x01" + struct.pack("<2I", len(tags), 77)
    for name, (vr, items) in tags.items():
        out += struct.pack("<64si4s3i", name.encode() + b"\0", len(items), vr.encode() + b"\0", 0, len(items), 77)
        for it in items:
            raw = it.encode() + b"\0"
            out += struct.pack("<4i", len(raw), len(raw), 77, len(raw))
            out += raw + b"\0" * ((4 - len(raw) % 4) % 4)
    return out


def ascconv(*lines: str) -> bytes:
    """A CSA series header value with an ASCCONV section of ``lines`` among
    other bytes (as in Siemens files)."""
    text = (
        "### ASCCONV BEGIN object=MrProtDataImpl@MrProtocolData version=51130001 ###\n"
        + "".join(line + "\n" for line in lines)
        + "### ASCCONV END ###"
    )
    return (b"\0garbage " + text.encode("latin-1") + b"\0more").ljust(len(text) + 40, b"\0")


ASCCONV_LINES = (
    "ulVersion                                = 51130001",
    'tSequenceFileName                        = ""%SiemensSeq%\\\\tgse_pcasl""',
    'tProtocolName                            = "pcasl test"',
    "sPat.lAccelFactPE                        = 2",
    "ucCoilCombineMode                        = 0x2",
    "sAsl.ulMode                              = 4",
    "sWipMemBlock.adFree[1]                   = 90.5",
    "sWipMemBlock.adFree[2]                   = 1800000",
    "sWipMemBlock.alFree.__attribute__.size   = 64",
    "alTI[0]                                  = 700000",
    "lRepetitions                             = 17",
)


def add_csa(ds: Dataset, image_tags=None, series: bytes = None) -> Dataset:
    """Siemens CSA image header (0029,1010) from {name: (vr, [items])} and a
    CSA series header (0029,1020)."""
    ds.add_new(0x00290010, "LO", "SIEMENS CSA HEADER")
    if image_tags is not None:
        ds.add_new(0x00291010, "OB", csa2(image_tags))
    if series is not None:
        ds.add_new(0x00291020, "OB", series)
    return ds


def siemens(**kw) -> Dataset:
    ds = base(Manufacturer="SIEMENS", InPlanePhaseEncodingDirection="ROW", **kw)
    add_csa(ds, {
        "B_value": ("IS", ["1000"]),
        "DiffusionGradientDirection": ("FD", ["0.1", "0.2", "0.97"]),
        "BandwidthPerPixelPhaseEncode": ("FD", ["21.5"]),
        "MosaicRefAcqTimes": ("FD", ["0", "1250.5", "625"]),
        "PhaseEncodingDirectionPositive": ("IS", ["1"]),
        "ImaCoilString": ("LO", ["HEA;HEP"]),
        "Empty": ("FD", []),
    }, ascconv(*ASCCONV_LINES))
    ds.add_new(0x00510010, "LO", "SIEMENS MR HEADER")
    ds.add_new(0x0051100F, "LO", "HC1-6")
    ds.add_new(0x00191008, "CS", "IMAGE NUM 4")
    return ds


def coil_sequence(names, coil_name="32Ch Head") -> Sequence:
    """MRReceiveCoilSequence with one MultiCoilDefinitionSequence item per name."""
    coil = Dataset()
    coil.ReceiveCoilName = coil_name
    coil.ReceiveCoilType = "MULTICOIL"
    elements = []
    for n in names:
        e = Dataset()
        e.MultiCoilElementName = n
        elements.append(e)
    coil.MultiCoilDefinitionSequence = Sequence(elements)
    return Sequence([coil])


def enhanced(frames=3, coil_names=("H1", "H2")) -> Dataset:
    """An enhanced (multi-frame) MR data set: shared receive coil, per-frame
    echo time, position, frame type and acquisition date-time."""
    ds = base(Manufacturer="Philips Medical Systems")
    del ds.EchoTime
    shared = Dataset()
    shared.MRReceiveCoilSequence = coil_sequence(coil_names)
    ds.SharedFunctionalGroupsSequence = Sequence([shared])
    per_frame = []
    for i in range(frames):
        f = Dataset()
        echo = Dataset()
        echo.EffectiveEchoTime = 5.0 * (i + 1)
        f.MREchoSequence = Sequence([echo])
        pos = Dataset()
        pos.ImagePositionPatient = [0, 0, float(i)]
        f.PlanePositionSequence = Sequence([pos])
        ft = Dataset()
        ft.FrameType = ["ORIGINAL", "PRIMARY", "M", "NONE"]
        f.MRImageFrameTypeSequence = Sequence([ft])
        content = Dataset()
        content.FrameAcquisitionDateTime = "20240102030405.123"
        content.StackID = "1"
        f.FrameContentSequence = Sequence([content])
        per_frame.append(f)
    ds.PerFrameFunctionalGroupsSequence = Sequence(per_frame)
    ds.NumberOfFrames = frames
    return ds


# --------------------------------------------------------------------------
# Raw byte layouts
# --------------------------------------------------------------------------

def explicit_le(tag: int, vr: str, value: bytes) -> bytes:
    """One explicit VR little endian element."""
    group, elem = tag >> 16, tag & 0xFFFF
    if len(value) % 2:
        value += b"\0" if vr in ("UI", "OB", "UN") else b" "
    if vr in ("OB", "OW", "OF", "SQ", "UT", "UN", "UC", "UR", "OD", "OL", "OV"):
        return struct.pack("<HH2sHI", group, elem, vr.encode(), 0, len(value)) + value
    return struct.pack("<HH2sH", group, elem, vr.encode(), len(value)) + value


def implicit_le(tag: int, value: bytes, length=None) -> bytes:
    """One implicit VR little endian element (``length`` overrides the
    length field, e.g. 0xFFFFFFFF for an undefined length)."""
    if len(value) % 2 and length is None:
        value += b" "
    return struct.pack("<HHI", tag >> 16, tag & 0xFFFF, len(value) if length is None else length) + value


def file_meta(ts_uid: str, implicit=False) -> bytes:
    """Preamble, DICM and a file meta group (explicit VR as the standard
    says, or implicit VR as some writers do)."""
    def el(tag, vr, value):
        return implicit_le(tag, value) if implicit else explicit_le(tag, vr, value)

    body = (
        el(0x00020001, "OB", b"\x00\x01")
        + el(0x00020002, "UI", MR_IMAGE_STORAGE.encode())
        + el(0x00020003, "UI", b"1.2.3.4.5")
        + el(0x00020010, "UI", ts_uid.encode())
    )
    group_length = el(0x00020000, "UL", struct.pack("<I", len(body)))
    return b"\0" * 128 + b"DICM" + group_length + body


def raw_dataset(*elements) -> bytes:
    """Explicit VR little endian elements from (tag, vr, str or bytes), in
    tag order."""
    out = b""
    for tag, vr, value in elements:
        out += explicit_le(tag, vr, value.encode("latin-1") if isinstance(value, str) else value)
    return out


BASIC_ELEMENTS = (
    (0x00080016, "UI", MR_IMAGE_STORAGE),
    (0x00080018, "UI", "1.2.3.4.5"),
    (0x00080060, "CS", "MR"),
    (0x00080070, "LO", "ACME"),
    (0x0008103E, "LO", "raw series"),
    (0x00181030, "LO", "raw_protocol"),
    (0x00200013, "IS", "7"),
)
