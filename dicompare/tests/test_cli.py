"""The dicompare command line tool: check (formats, exit status, --each, --pair),
build, inspect, protocol, lint, library and match."""

import json
import zipfile
from pathlib import Path
from xml.etree import ElementTree

import pytest

from dicompare.cli.main import main
from dicompare.tests.test_dicom_factory import create_test_dicom_series

T1 = {"ProtocolName": "T1_MPRAGE", "RepetitionTime": 2000.0, "EchoTime": 3.0, "FlipAngle": 9.0,
      "SliceThickness": 1.0, "Manufacturer": "SIEMENS", "MagneticFieldStrength": 3.0}


def run(argv, capsys):
    with pytest.raises(SystemExit) as e:
        main(argv)
    out = capsys.readouterr()
    return e.value.code, out.out, out.err


@pytest.fixture
def session(tmp_path):
    d = tmp_path / "session"
    create_test_dicom_series(str(d), "T1_MPRAGE", num_slices=3, metadata_base=T1)
    return d


def schema_for(tmp_path, fields, rules=None, extra_acqs=None):
    acqs = {"T1": {"fields": fields}}
    if rules:
        acqs["T1"]["rules"] = rules
    acqs.update(extra_acqs or {})
    p = tmp_path / "schema.json"
    p.write_text(json.dumps({"name": "Test", "version": "1.0", "acquisitions": acqs}))
    return str(p)


def test_check_passes(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "RepetitionTime", "value": 2000}, {"field": "FlipAngle", "value": 9}])
    code, out, _ = run(["check", str(session), "--schema", s], capsys)
    assert code == 0
    assert "PASSED" in out and "T1 <- acq-t1mprage" in out


def test_check_fails_with_exit_1(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "RepetitionTime", "value": 2000}, {"field": "FlipAngle", "value": 30}])
    code, out, _ = run(["check", str(session), "--schema", s], capsys)
    assert code == 1
    assert "FAIL" in out and "Expected 30.0 but got 9.0" in out


def test_bad_input_exit_2(tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 9}])
    code, _, err = run(["check", str(tmp_path / "missing"), "--schema", s], capsys)
    assert code == 2 and "No such file" in err
    code, _, err = run(["check", str(tmp_path), "--schema", "no-such-library-schema"], capsys)
    assert code == 2


def test_formats(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 9}, {"field": "EchoTime", "value": 4}])
    code, out, _ = run(["check", str(session), "--schema", s, "--format", "json"], capsys)
    rep = json.loads(out)
    assert code == 1 and rep["passed"] is False and rep["counts"]["fail"] == 1
    assert rep["pairing"][0] == {"schema_acquisition": "T1", "acquisition": "acq-t1mprage", "score": 50, "manual": False}
    code, out, _ = run(["check", str(session), "--schema", s, "--format", "junit"], capsys)
    root = ElementTree.fromstring(out)
    suite = root.find("testsuite")
    assert suite.get("tests") == "2" and suite.get("failures") == "1"
    html = tmp_path / "r.html"
    code, _, _ = run(["check", str(session), "--schema", s, "--format", "html", "-o", str(html)], capsys)
    assert "<table>" in html.read_text() and "Failed" in html.read_text()


def test_unmapped_is_information_unless_required(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 9}],
                   extra_acqs={"DWI": {"fields": [{"field": "DiffusionBValue", "value": 1000}]}})
    code, out, _ = run(["check", str(session), "--schema", s], capsys)
    assert code == 0 and "DWI: no matching acquisition" in out
    code, _, _ = run(["check", str(session), "--schema", s, "--require-all"], capsys)
    assert code == 1


def test_pair_option(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 30}])
    code, out, _ = run(["check", str(session), "--schema", s, "--pair", "T1=", "--format", "json"], capsys)
    assert code == 0 and json.loads(out)["pairing"][0]["acquisition"] is None
    code, out, _ = run(["check", str(session), "--schema", s, "--pair", "T1=acq-t1mprage", "--format", "json"], capsys)
    rep = json.loads(out)
    assert code == 1 and rep["pairing"][0]["manual"] is True
    code, _, err = run(["check", str(session), "--schema", s, "--pair", "T1"], capsys)
    assert code == 2 and "--pair" in err


def test_each(tmp_path, capsys):
    good, bad = tmp_path / "good", tmp_path / "bad"
    create_test_dicom_series(str(good), "T1_MPRAGE", num_slices=2, metadata_base=T1)
    create_test_dicom_series(str(bad), "T1_MPRAGE", num_slices=2, metadata_base={**T1, "FlipAngle": 20.0})
    z = tmp_path / "good.zip"
    with zipfile.ZipFile(z, "w") as zf:
        for f in good.iterdir():
            zf.write(f, f.name)
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 9}, {"field": "EchoTime", "value": 3},
                              {"field": "RepetitionTime", "value": 2000}])
    code, out, _ = run(["check", "--each", str(good), str(bad), str(z), "--schema", s, "--format", "json", "-j", "2"], capsys)
    lines = [json.loads(x) for x in out.strip().splitlines()]
    assert code == 1
    assert [x["passed"] for x in lines] == [True, False, True]
    assert lines[0]["session"] == str(good)
    code, out, _ = run(["check", "--each", str(good), str(tmp_path / "none"), "--schema", s], capsys)
    assert code == 2 and "ERROR" in out


def test_build_then_check(session, tmp_path, capsys):
    out_schema = tmp_path / "built.json"
    code, _, err = run(["build", str(session), "-o", str(out_schema), "--name", "Built"], capsys)
    assert code == 0 and "1 acquisitions" in err
    data = json.loads(out_schema.read_text())
    assert data["name"] == "Built" and list(data["acquisitions"]) == ["acq-t1mprage"]
    code, _, _ = run(["check", str(session), "--schema", str(out_schema)], capsys)
    assert code == 0
    code, out, _ = run(["build", str(session), "--fields", "FlipAngle,EchoTime"], capsys)
    fields = [f["field"] for f in json.loads(out)["acquisitions"]["acq-t1mprage"]["fields"]]
    assert sorted(fields) == ["EchoTime", "FlipAngle"]


def test_inspect(session, capsys):
    code, out, _ = run(["inspect", str(session)], capsys)
    assert code == 0 and "acq-t1mprage" in out
    code, out, _ = run(["inspect", str(session), "--format", "json"], capsys)
    rows = json.loads(out)
    assert rows[0]["Acquisition"] == "acq-t1mprage" and rows[0]["Images"] == 3
    code, out, _ = run(["inspect", str(session), "--format", "csv"], capsys)
    assert out.startswith("Acquisition,Images")


def test_library_and_lint(capsys):
    code, out, _ = run(["library"], capsys)
    assert code == 0 and "QSM_Consensus_Guidelines_v1.0.json" in out
    code, out, _ = run(["library", "--format", "json"], capsys)
    assert any(e["name"] == "QSM Consensus Guidelines" for e in json.loads(out))
    code, out, _ = run(["lint", "QSM"], capsys)
    assert code == 0


def test_lint_reports_errors(tmp_path, capsys):
    p = tmp_path / "bad.json"
    p.write_text(json.dumps({"name": "x", "acquisitions": {"a": {"fields": [{"field": "EchoTime", "value": 1}],
                 "rules": [{"id": "r", "name": "r", "fields": ["EchoTime"], "implementation": "raise ValidationError('x')",
                            "testCases": [{"id": "t", "name": "t", "data": {"EchoTime": [1]}, "expectedResult": "pass"}]}]}}}))
    code, out, _ = run(["lint", str(p)], capsys)
    assert code == 1


def test_protocol(tmp_path, capsys):
    fixtures = Path(__file__).parent / "fixtures"
    pro = next(iter(sorted(fixtures.rglob("*.pro"))), None)
    if pro is None:
        pytest.skip("no .pro fixture")
    out = tmp_path / "p.json"
    code, _, _ = run(["protocol", str(pro), "-o", str(out)], capsys)
    assert code == 0
    data = json.loads(out.read_text())
    assert data["acquisitions"] and all("fields" in a for a in data["acquisitions"].values())
    code, _, err = run(["protocol", str(tmp_path / "x.unknown")], capsys)
    assert code == 2


def test_match(session, tmp_path, capsys):
    s = schema_for(tmp_path, [{"field": "FlipAngle", "value": 9}])
    code, out, _ = run(["match", str(session), "--schemas", s, "--format", "json"], capsys)
    assert code == 0 and json.loads(out)[0]["score"] == 100
    code, out, _ = run(["match", str(session), "--top", "2"], capsys)
    assert code == 0 and len(out.strip().splitlines()) == 2
