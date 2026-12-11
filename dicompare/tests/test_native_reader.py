"""
The header reader (dicompare's compiled core) gives the rows recorded in
``fixtures/reader_rows.json``: same keys in the same order, same values and
types. The recorded rows are what dicompare's former Python (pydicom) reader
gave for the same files, which the compiled reader matches: files written
here with pydicom ("written") and the test files that ship with pydicom
("pydicom": character sets with ISO 2022 escapes, GB18030, deflate, a
missing transfer syntax, truncated files). Skipped files are recorded as
{"skipped": reason}.
"""

import asyncio
import json
import logging
import math
import os
import pathlib

import pandas as pd
import pydicom
import pytest
from pydicom.dataset import Dataset
from pydicom.sequence import Sequence
from pydicom.uid import ImplicitVRLittleEndian, ExplicitVRBigEndian

from dicompare.io import dicom as dcm
from .dicom_bytes import base, enhanced, siemens, write

native = dcm._native
pytestmark = pytest.mark.skipif(native is None, reason="dicompare._native not installed")

GOLDEN = json.loads((pathlib.Path(__file__).parent / "fixtures" / "reader_rows.json").read_text(encoding="utf-8"))


def same(a, b):
    """Equal including types, key order and NaN (lists and tuples alike, as
    the recorded rows went through JSON)."""
    if isinstance(a, dict):
        return isinstance(b, dict) and list(a) == list(b) and all(same(a[k], b[k]) for k in a)
    if isinstance(a, (list, tuple)):
        return isinstance(b, (list, tuple)) and len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    if isinstance(a, float) and isinstance(b, float) and math.isnan(a) and math.isnan(b):
        return True
    return type(a) is type(b) and a == b


def read(name, data, caplog):
    """(rows, None) for a file read, or (None, reason) for a file skipped."""
    caplog.clear()
    with caplog.at_level(logging.ERROR, logger="dicompare.io.dicom"):
        [rows] = asyncio.run(dcm._load_items([(name, data)], True))
    if rows is not None:
        return rows, None
    prefix = f"Error processing {name}: "
    reasons = [r.getMessage()[len(prefix):] for r in caplog.records if r.getMessage().startswith(prefix)]
    assert len(reasons) == 1
    return None, reasons[0]


def check(name, data, expected, caplog):
    rows, reason = read(name, data, caplog)
    if isinstance(expected, dict):
        assert rows is None, f"{name}: read, expected skipped ({expected['skipped']})"
        assert reason == expected["skipped"]
    else:
        assert rows is not None, f"{name}: skipped: {reason}"
        assert same(rows, expected), f"{name}:\ngot      {rows}\nexpected {expected}"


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


CASES = list(cases())


def test_every_case_is_recorded():
    assert [name for name, _ in CASES] == list(GOLDEN["written"])


@pytest.mark.parametrize("name,data", CASES, ids=[c[0] for c in CASES])
def test_rows(name, data, caplog):
    check(name, data, GOLDEN["written"][name], caplog)


@pytest.mark.parametrize("name,data", CASES, ids=[c[0] for c in CASES])
def test_load_dicom(name, data, tmp_path):
    """load_dicom gives the same rows (without DICOM_Path) from bytes and
    from a path; a file that is not DICOM raises ValueError."""
    expected = GOLDEN["written"][name]
    p = tmp_path / "f.dcm"
    p.write_bytes(data)
    if name == "not dicom":
        for source in (data, str(p)):
            with pytest.raises(ValueError, match="DICM"):
                dcm.load_dicom(source)
        return
    if isinstance(expected, dict):  # skipped in a session, but load_dicom reads it
        expected = None
    from_bytes = dcm.load_dicom(data)
    from_path = dcm.load_dicom(str(p))
    assert same(from_bytes, from_path)
    assert isinstance(from_bytes, list) == name.startswith("enhanced")
    if expected is not None:
        rows = from_bytes if isinstance(from_bytes, list) else [from_bytes]
        assert same(rows, [{k: v for k, v in row.items() if k != "DICOM_Path"} for row in expected])


def test_session_from_dir_equals_session_from_bytes(tmp_path):
    files = {f"{i:03d}_{name}.dcm": data for i, (name, data) in enumerate(CASES)}
    for k, v in files.items():
        (tmp_path / k).write_bytes(v)
    # In the order the folder walk lists them, so both sessions build their
    # columns from the same first file.
    walked = [os.path.join(r, f) for r, _, fs in os.walk(tmp_path) for f in fs]
    blobs = {p: files[os.path.basename(p)] for p in walked}
    from_dir = dcm.load_dicom_session(session_dir=str(tmp_path))
    from_bytes = dcm.load_dicom_session(dicom_bytes=blobs)
    pd.testing.assert_frame_equal(from_dir, from_bytes, check_exact=True)
    read_rows = sum(len(r) for r in GOLDEN["written"].values() if isinstance(r, list))
    assert len(from_dir) == read_rows
    # skipped files leave no rows
    paths = set(from_dir["DICOM_Path"])
    assert not any("not dicom" in p or "no instance number" in p for p in paths)


def test_preparsed_files_equal():
    """The web hand-off: rows as JSON (as the WASM reader writes them) give the
    same session as reading the bytes here."""
    data = {f"{n}.dcm": d for n, d in CASES}
    records = []
    for key, d in data.items():
        [(status, payload)] = native.load_bytes([key], [d])
        assert status in (0, 1)
        records.append([key, status, payload[0] if status == 0 else payload])
    files = dcm.preparsed_dicom_files(json.dumps(records))
    got = dcm.load_dicom_session(dicom_bytes=files)
    expected = dcm.load_dicom_session(dicom_bytes=data)
    pd.testing.assert_frame_equal(got, expected, check_exact=True)


def test_preparsed_skips_are_logged(caplog):
    records = [["a.dcm", 1, "not a DICOM image"], ["b.dcm", 7, None]]
    files = dcm.preparsed_dicom_files(json.dumps(records), {"ignored.dcm": b""})
    with caplog.at_level(logging.ERROR, logger="dicompare.io.dicom"):
        results = asyncio.run(dcm._load_items(list(files.items()), True))
    assert results == [None, None]
    messages = [r.getMessage() for r in caplog.records]
    assert "Error processing a.dcm: not a DICOM image" in messages
    assert "Error processing b.dcm: file not read" in messages


def test_nested_frame_sequence_is_flattened():
    """Nested sequences inside enhanced per-frame groups are flattened like
    those of regular files (DiffusionGradientDirectionSequence becomes
    DiffusionGradientOrientation)."""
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
    assert rows[0]["DiffusionBValue"] == 1000.0
    assert "DiffusionGradientDirectionSequence" not in rows[0]
    assert "DiffusionGradientOrientation" not in rows[1]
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


def public_test_files():
    # pydicom ships these with the package (pydicom.data needs setuptools, so read the folders directly)
    root = os.path.join(os.path.dirname(pydicom.__file__), "data")
    files = {}
    for name in GOLDEN["pydicom"]:
        for folder in ("charset_files", "test_files"):
            path = os.path.join(root, folder, name)
            if os.path.exists(path):
                files[name] = path
    return files


@pytest.mark.parametrize("name", list(GOLDEN["pydicom"]))
def test_pydicom_test_files(name, caplog):
    """Character sets (ISO 2022 with escape sequences, GB18030, ...), deflate,
    a missing transfer syntax and truncated files."""
    path = public_test_files().get(name)
    if path is None:
        pytest.skip(f"{name} is not in this pydicom")
    with open(path, "rb") as f:
        data = f.read()
    check(name, data, GOLDEN["pydicom"][name], caplog)
