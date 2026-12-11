"""
The Rust header reader (dicompare._native) must give exactly the rows the
Python reader gives: same keys in the same order, same values and types.
Each case writes a file with pydicom and compares both readers on it.
"""

import io
import json
import math
import struct

import numpy as np
import pydicom
import pytest
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.sequence import Sequence
from pydicom.uid import ExplicitVRLittleEndian, ImplicitVRLittleEndian, ExplicitVRBigEndian

from dicompare.io import dicom as dcm

native = dcm._native
pytestmark = pytest.mark.skipif(native is None, reason="dicompare._native not installed")


def same(a, b):
    """Equal including types, key order and NaN."""
    if isinstance(a, dict):
        return isinstance(b, dict) and list(a) == list(b) and all(same(a[k], b[k]) for k in a)
    if isinstance(a, (list, tuple)):
        return type(a) is type(b) and len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    if isinstance(a, float) and isinstance(b, float) and math.isnan(a) and math.isnan(b):
        return True
    if isinstance(a, str) and isinstance(b, str):
        # pydicom's UID is a str subclass; the Rust reader gives plain str
        return str(a) == str(b)
    return type(a) is type(b) and a == b


def python_rows(data: bytes, key="f.dcm"):
    """The Python reader's result for one file: rows, or None if skipped."""
    try:
        r = dcm._load_one_dicom(data, key, True)
    except Exception:
        return None
    return r if isinstance(r, list) else [r]


def native_rows(data: bytes, key="f.dcm"):
    [(status, payload)] = native.load_bytes([key], [data])
    if status == 0:
        return payload[0]
    if status == 1:
        return None
    return "fallback"


def write(ds: Dataset, ts=ExplicitVRLittleEndian, pixels=True) -> bytes:
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID = "1.2.840.10008.5.1.4.1.1.4"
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
    ds = Dataset()
    ds.SOPClassUID = "1.2.840.10008.5.1.4.1.1.4"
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


ASCCONV = (
    "### ASCCONV BEGIN object=MrProtDataImpl@MrProtocolData version=51130001 ###\n"
    "ulVersion                                = 51130001\n"
    'tSequenceFileName                        = ""%SiemensSeq%\\\\tgse_pcasl""\n'
    'tProtocolName                            = "pcasl test"\n'
    "sPat.lAccelFactPE                        = 2\n"
    "ucCoilCombineMode                        = 0x2\n"
    "sAsl.ulMode                              = 4\n"
    "sWipMemBlock.adFree[1]                   = 90.5\n"
    "sWipMemBlock.adFree[2]                   = 1800000\n"
    "sWipMemBlock.alFree.__attribute__.size   = 64\n"
    "alTI[0]                                  = 700000\n"
    "lRepetitions                             = 17\n"
    "### ASCCONV END ###"
)


def siemens(**kw) -> Dataset:
    ds = base(Manufacturer="SIEMENS", InPlanePhaseEncodingDirection="ROW", **kw)
    ds.add_new(0x00290010, "LO", "SIEMENS CSA HEADER")
    ds.add_new(0x00291010, "OB", csa2({
        "B_value": ("IS", ["1000"]),
        "DiffusionGradientDirection": ("FD", ["0.1", "0.2", "0.97"]),
        "BandwidthPerPixelPhaseEncode": ("FD", ["21.5"]),
        "MosaicRefAcqTimes": ("FD", ["0", "1250.5", "625"]),
        "PhaseEncodingDirectionPositive": ("IS", ["1"]),
        "ImaCoilString": ("LO", ["HEA;HEP"]),
        "Empty": ("FD", []),
    }))
    ds.add_new(0x00291020, "OB", (b"\0garbage " + ASCCONV.encode() + b"\0more").ljust(400, b"\0"))
    ds.add_new(0x00510010, "LO", "SIEMENS MR HEADER")
    ds.add_new(0x0051100F, "LO", "HC1-6")
    ds.add_new(0x00191008, "CS", "IMAGE NUM 4")
    return ds


def enhanced() -> Dataset:
    ds = base(Manufacturer="Philips Medical Systems")
    del ds.EchoTime
    shared = Dataset()
    coil = Dataset()
    coil.ReceiveCoilName = "32Ch Head"
    coil.ReceiveCoilType = "MULTICOIL"
    el = []
    for n in ("H1", "H2"):
        e = Dataset()
        e.MultiCoilElementName = n
        el.append(e)
    coil.MultiCoilDefinitionSequence = Sequence(el)
    shared.MRReceiveCoilSequence = Sequence([coil])
    ds.SharedFunctionalGroupsSequence = Sequence([shared])
    frames = []
    for i in range(3):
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
        frames.append(f)
    ds.PerFrameFunctionalGroupsSequence = Sequence(frames)
    ds.NumberOfFrames = 3
    return ds


def cases():
    yield "plain", write(base())
    yield "implicit", write(base(), ImplicitVRLittleEndian)
    yield "big endian", write(base(), ExplicitVRBigEndian)
    yield "zero nonzero-field", write(base(EchoTime=0, InversionTime=0, SliceThickness="0.0"))
    yield "blanks and multi", write(base(
        ImageComments="Unaliased MB3/PE3 SENSE1", PatientName="Doe^John==",
        SequenceVariant=["SK", "", "SP"], WindowCenter=["40", " 50 "], AcquisitionMatrix=[0, 256, 256, 0],
        ScanOptions="", StudyDescription="  lead", ReferencedFrameNumber=["1", "", "3"],
    ))
    yield "empty values", write(base(SmallestImagePixelValue=None, AccessionNumber=None, ReferencedImageSequence=Sequence([])))
    nested = base()
    ref = Dataset()
    ref.ReferencedSOPClassUID = "1.2.3"
    ref.ReferencedSOPInstanceUID = "1.2.3.4"
    ref.ReferencedFrameNumber = 0
    ref.add_new(0x00091001, "LO", "private")
    nested.ReferencedImageSequence = Sequence([ref, ref])
    nested.add_new(0x00091010, "OB", b"\x00\x01'x")
    yield "nested", write(nested)
    yield "nested implicit", write(nested, ImplicitVRLittleEndian)
    yield "siemens", write(siemens())
    yield "siemens implicit", write(siemens(), ImplicitVRLittleEndian)
    yield "siemens asl", write(siemens(ImageType=["ORIGINAL", "PRIMARY", "ASL"], ProtocolName="ep2d_pasl_mb4"))
    ge = base(Manufacturer="GE MEDICAL SYSTEMS")
    ge.add_new(0x00430010, "LO", "GEMS_PARM_01")
    ge.add_new(0x0043102F, "SS", 1)
    yield "ge", write(ge)
    yield "ge implicit", write(ge, ImplicitVRLittleEndian)
    xa = base(Manufacturer="Siemens Healthineers")
    xa.add_new(0x00210010, "LO", "SIEMENS MR SDS 01")
    xa.add_new(0x0021111C, "IS", "0")
    yield "xa", write(xa)
    philips = base(Manufacturer="Philips", TriggerDelayTime=1800, ProtocolName="pCASL")
    yield "philips asl", write(philips)
    yield "enhanced", write(enhanced())
    yield "enhanced implicit", write(enhanced(), ImplicitVRLittleEndian)
    yield "no modality", write(base(Modality=None))
    no_inst = base()
    del no_inst.InstanceNumber
    yield "no instance number", write(no_inst)
    yield "utf8", write(base(SpecificCharacterSet="ISO_IR 192", SeriesDescription="Tête ünïcode", PatientName="Müller^Jörg"))
    yield "latin1", write(base(SpecificCharacterSet="ISO_IR 100", SeriesDescription="T\xeate"))
    yield "no pixels", write(base(), pixels=False)
    yield "not dicom", b"just some text\n" * 20


@pytest.mark.parametrize("name,data", list(cases()), ids=[c[0] for c in cases()])
def test_native_rows_equal_python_rows(name, data):
    expected = python_rows(data)
    got = native_rows(data)
    if got == "fallback":
        pytest.fail(f"{name}: the Rust reader handed the file back to Python")
    assert same(got, expected), f"{name}:\nrust   {got}\npython {expected}"


def test_session_load_equal(tmp_path):
    files = {f"{i:03d}_{name}.dcm": data for i, (name, data) in enumerate(cases())}
    for k, v in files.items():
        (tmp_path / k).write_bytes(v)
    blobs = {str(tmp_path / k): v for k, v in files.items()}
    with_native = dcm.load_dicom_session(session_dir=str(tmp_path))
    from_bytes = dcm.load_dicom_session(dicom_bytes=blobs)
    saved, dcm._native = dcm._native, None
    try:
        python = dcm.load_dicom_session(session_dir=str(tmp_path))
        python_bytes = dcm.load_dicom_session(dicom_bytes=blobs)
    finally:
        dcm._native = saved
    import pandas as pd
    pd.testing.assert_frame_equal(with_native, python, check_exact=True)
    pd.testing.assert_frame_equal(from_bytes, python_bytes, check_exact=True)


def test_load_dicom_equal(tmp_path):
    for name, data in cases():
        if name in ("not dicom",):
            continue
        p = tmp_path / "f.dcm"
        p.write_bytes(data)
        saved, dcm._native = dcm._native, None
        try:
            expected = dcm.load_dicom(data)
        finally:
            dcm._native = saved
        assert same(dcm.load_dicom(data), expected), name
        assert same(dcm.load_dicom(str(p)), expected), name


def test_preparsed_files_equal():
    """The web hand-off: rows as JSON (as the WASM reader writes them) give the same session."""
    data = dict((f"{n}.dcm", d) for n, d in cases())
    records = []
    fallback = {}
    for key, d in data.items():
        [(status, payload)] = native.load_bytes([key], [d])
        if status == 0:
            records.append([key, 0, payload[0]])
        elif status == 1:
            records.append([key, 1, payload])
        else:
            records.append([key, 2, payload])
            fallback[key] = d
    files = dcm.preparsed_dicom_files(json.dumps(records), fallback)
    got = dcm.load_dicom_session(dicom_bytes=files)
    saved, dcm._native = dcm._native, None
    try:
        expected = dcm.load_dicom_session(dicom_bytes=data)
    finally:
        dcm._native = saved
    import pandas as pd
    pd.testing.assert_frame_equal(got, expected, check_exact=True)


def test_nested_frame_sequence_is_flattened():
    """Nested sequences inside enhanced per-frame groups are flattened like
    those of regular files (DiffusionGradientDirectionSequence becomes
    DiffusionGradientOrientation), by both readers alike."""
    ds = enhanced()
    nested = Dataset()
    nested.DiffusionGradientOrientation = [1, 0, 0]
    diff = Dataset()
    diff.DiffusionBValue = 1000
    diff.DiffusionGradientDirectionSequence = Sequence([nested])
    ds.PerFrameFunctionalGroupsSequence[0].MRDiffusionSequence = Sequence([diff])
    data = write(ds)
    [(status, (rows, _))] = native.load_bytes(["f.dcm"], [data])
    assert status == 0
    assert rows[0]["DiffusionGradientOrientation"] == [1.0, 0.0, 0.0]
    assert "DiffusionGradientDirectionSequence" not in rows[0]
    saved = dcm._native
    dcm._native = None
    try:
        python_rows = dcm._load_one_dicom(data, "f.dcm", True)
    finally:
        dcm._native = saved
    assert python_rows[0]["DiffusionGradientOrientation"] == rows[0]["DiffusionGradientOrientation"]
    df = dcm.load_dicom_session(dicom_bytes={"f.dcm": data})
    assert len(df) == 3


def test_nested_frame_sequence_keeps_colliding_values():
    """A nested value whose name the row already has goes under
    <Sequence>_<name>; a sequence with several items gives a list."""
    ds = enhanced()
    ds.CodeValue = "TOP"  # a top-level CodeValue already in the row
    code = Dataset()
    code.CodeValue = "113041"
    code.CodeMeaning = "Apparent Diffusion Coefficient"
    src1, src2 = Dataset(), Dataset()
    src1.ReferencedFrameNumber = 1
    src2.ReferencedFrameNumber = 2
    deriv = Dataset()
    deriv.DerivationCodeSequence = Sequence([code])
    deriv.SourceImageSequence = Sequence([src1, src2])
    ds.PerFrameFunctionalGroupsSequence[0].DerivationImageSequence = Sequence([deriv])
    data = write(ds)
    [(status, (rows, _))] = native.load_bytes(["f.dcm"], [data])
    assert status == 0
    row = rows[0]
    assert row["CodeValue"] == "TOP"
    assert row["DerivationCodeSequence_CodeValue"] == "113041"
    # code and reference sequences always carry their sequence's name
    assert row["DerivationCodeSequence_CodeMeaning"] == "Apparent Diffusion Coefficient"
    assert row["SourceImageSequence_ReferencedFrameNumber"] == [1, 2]
    assert "CodeMeaning" not in row and "ReferencedFrameNumber" not in row
    assert dcm._load_one_dicom(data, "f.dcm", True)[0] == row


def public_test_files():
    # pydicom ships these with the package (pydicom.data needs setuptools, so read the folders directly)
    import glob
    import os
    root = os.path.join(os.path.dirname(pydicom.__file__), "data")
    files = sorted(glob.glob(os.path.join(root, "charset_files", "*.dcm")))
    for name in ("image_dfl.dcm", "meta_missing_tsyntax.dcm", "rtplan_truncated.dcm", "MR_small_bigendian.dcm",
                 "MR_small_implicit.dcm", "ExplVR_BigEnd.dcm", "UN_sequence.dcm", "badVR.dcm", "emri_small.dcm"):
        path = os.path.join(root, "test_files", name)
        if os.path.exists(path):
            files.append(path)
    return files


@pytest.mark.parametrize("path", public_test_files(), ids=lambda p: p.rsplit("/", 1)[-1])
def test_pydicom_test_files(path):
    """Character sets (ISO 2022 with escape sequences, GB18030, ...), deflate,
    a missing transfer syntax and truncated files read as the Python reader reads them."""
    data = open(path, "rb").read()
    expected = python_rows(data, path)
    got = native_rows(data, path)
    if got == "fallback":
        pytest.skip("handed to the Python reader (enhanced frame with a nested sequence)")
    assert same(got, expected)
