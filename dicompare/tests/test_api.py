"""The 1.0 Python API: load, Session, Schema, check, Report, lint, library, protocol."""

import json
import zipfile
from pathlib import Path

import pytest

import dicompare as dc
from dicompare.tests.test_dicom_factory import create_test_dicom_series

T1 = {"ProtocolName": "T1_MPRAGE", "RepetitionTime": 2000.0, "EchoTime": 3.0, "FlipAngle": 9.0, "SliceThickness": 1.0}


@pytest.fixture
def session_dir(tmp_path):
    d = tmp_path / "s"
    create_test_dicom_series(str(d), "T1_MPRAGE", num_slices=3, metadata_base=T1)
    (d / "README.txt").write_text("not DICOM")
    return d


def test_load_folders_files_and_zips(session_dir, tmp_path):
    s = dc.load(session_dir)
    assert len(s.to_frame()) == 3 and s.acquisitions == ["acq-t1mprage"]
    z = tmp_path / "s.zip"
    with zipfile.ZipFile(z, "w") as zf:
        for f in session_dir.iterdir():
            zf.write(f, f.name)
    one = sorted(session_dir.glob("*.dcm"))[0]
    s2 = dc.load(z, one)
    assert len(s2.to_frame()) == 4
    with pytest.raises(FileNotFoundError):
        dc.load(tmp_path / "missing")
    with pytest.raises(ValueError):
        dc.load()
    empty = tmp_path / "empty"
    empty.mkdir()
    with pytest.raises(ValueError):
        dc.load(empty)
    t = s.table()
    assert t.loc[0, "Acquisition"] == "acq-t1mprage" and t.loc[0, "Images"] == 3
    assert "Session" in repr(s)


def test_schema_load_and_build(session_dir, tmp_path):
    q = dc.Schema.load("QSM")
    assert q.name == "QSM Consensus Guidelines" and q.acquisitions
    assert dc.Schema.load(q) is q
    assert dc.Schema.load(q.to_json()).name == q.name
    assert dc.Schema.load(q.to_dict()).version == q.version
    built = dc.Schema.from_session(dc.load(session_dir), name="Ref")
    p = tmp_path / "ref.json"
    built.save(p)
    assert dc.Schema.load(p).name == "Ref" and "Schema" in repr(built)
    with pytest.raises(KeyError):
        dc.Schema.load("no such schema anywhere")
    with pytest.raises(Exception):
        dc.Schema({"acquisitions": {}})  # no name: metaschema error


def test_check_report(session_dir):
    s = dc.load(session_dir)
    schema = {"name": "T", "acquisitions": {"T1": {"fields": [{"field": "FlipAngle", "value": 9}]}}}
    r = dc.check(s, schema)
    assert r.passed and r.counts["pass"] == 1 and r.pairing == {"T1": "acq-t1mprage"}
    assert "passed" in repr(r)
    r2 = dc.check(session_dir, schema)
    assert r2.to_dict()["results"] == r.to_dict()["results"]
    for ext in ("json", "html", "xml", "txt"):
        out = session_dir.parent / f"report.{ext}"
        r.save(out)
        assert out.read_text()
    assert json.loads((session_dir.parent / "report.json").read_text())["passed"] is True


def test_library_and_lint():
    names = dc.library.names()
    assert "QSM Consensus Guidelines" in names and len(names) == len(dc.library.files())
    assert dc.library.path("QSM_Consensus_Guidelines_v1.0").name == "QSM_Consensus_Guidelines_v1.0.json"
    assert dc.library.path("QSM Consensus Guidelines").exists()
    with pytest.raises(KeyError):
        dc.library.path("v1.0")  # several
    assert all(e["acquisitions"] for e in dc.library.entries())
    findings = dc.lint("QSM")
    assert not [f for f in findings if f.severity == "error"]
    assert dc.lint(dc.library.load("QSM")) == findings


def test_library_matches_index():
    idx = json.loads((Path(dc.library.__file__).parent / "schemas" / "index.json").read_text())
    assert dc.library.files() == idx


def test_protocol_kinds(tmp_path):
    assert dc.protocol.kind_of("a.pro") == "pro" and dc.protocol.kind_of("a.exar1") == "exar1"
    assert dc.protocol.kind_of("x.ExamCard") == "examcard" and dc.protocol.kind_of("p.pdf") == "printprot"
    assert dc.protocol.kind_of("LxProtocol") == "lxprotocol"
    with pytest.raises(ValueError):
        dc.protocol.kind_of("a.doc")
    pro = sorted((Path(__file__).parent / "fixtures" / "pro_files").glob("*.pro"))[0]
    s = dc.protocol.to_schema(pro)
    assert s.name == pro.stem and len(s.acquisitions) >= 1
