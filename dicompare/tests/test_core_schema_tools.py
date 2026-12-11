"""Field lookups, gradient files, schema lint and schema building in the
compiled core (stage 4) give what the Python code they replace gives."""

import copy
import json
import os
import random
import sys

import pandas as pd
import pytest

import dicompare as dc
import dicompare.dictionary as dd
from dicompare.tests.test_dicom_factory import create_test_dicom_series

nat = dd.native()
pytestmark = pytest.mark.skipif(nat is None, reason="needs dicompare's compiled core")

HERE = os.path.dirname(__file__)
DVS = os.path.join(HERE, "fixtures", "gradients", "DiffusionVectors_AxonDiameter_ERJV.dvs")


@pytest.fixture
def pydicom_lookups(monkeypatch):
    """Lookups from the dictionary files in Python (the code used without the
    compiled core)."""
    monkeypatch.setattr(dd, "_checked", False)


def _python(fn, *args, **kwargs):
    """fn with the compiled core switched off for lookups and gradients
    (the dictionary files read in Python)."""
    saved = dd._checked
    dd._checked = False
    try:
        return fn(*args, **kwargs)
    finally:
        dd._checked = saved


# ---------------------------------------------------------------------------
# Dictionary lookups
# ---------------------------------------------------------------------------

def _names():
    from pydicom._dicom_dict import DicomDictionary

    rng = random.Random(3)
    entries = list(DicomDictionary.items())
    picked = rng.sample(entries, 300)
    out = []
    for tag, e in picked:
        out += [e[4], e[2], f"({tag >> 16:04X},{tag & 0xFFFF:04X})", e[4].replace("e", "_e")]
    return out + [
        "", "(", "(,)", "(0018,0080", "(0x0018,0x0080)", "( 0018 , 0080 )", "(1FFFF,0001)", "(-1,0)",
        "(0019,0010)", "(6001,0010)", "(0051,100F)", "(0043,102F)", "(0021,111C)", "CoilType",
        "Echo_Time", "Echo Time", "Flip Angle", "Unknown", "(0028,1201)", "(6000,0010)", "(50FF,0010)",
        "(0018,0080,1)", "(zz,yy)", "Acquisition",
    ]


def test_tag_info_and_vr_match_pydicom():
    from dicompare.interface.session_analysis import _get_vr_for_field
    from dicompare.schema.tags import get_tag_info

    for name in _names():
        assert get_tag_info(name) == _python(get_tag_info, name), name
        assert _get_vr_for_field(name) == _python(_get_vr_for_field, name), name


@pytest.mark.parametrize("query", ["", "echo", "ECHO TIME", "0018", "0018,00", "00180080", "zzz", "sequence", "µ", ","])
@pytest.mark.parametrize("limit", [0, 1, 20, 10000, -1, 2.5])
def test_search_matches_pydicom(query, limit):
    from dicompare.interface import search_dicom_dictionary

    assert search_dicom_dictionary(query, limit) == _python(search_dicom_dictionary, query, limit)


def test_dictionary_functions():
    assert dd.dictionary_VR((0x0018, 0x0080)) == "DS"
    assert dd.dictionary_VM((0x0018, 0x0080)) == "1"
    assert dd.dictionary_description((0x0018, 0x0080)) == "Repetition Time"
    assert dd.keyword_for_tag((0x0019, 0x0010)) == ""
    assert dd.dictionary_VR((0x6000, 0x3000)) == "OB or OW"  # repeating group
    assert dd.tag_for_keyword("EchoTime") == 0x00180081
    assert dd.tag_for_keyword("NoSuchKeyword") is None
    with pytest.raises(KeyError):
        dd.get_entry((0x0019, 0x0010))
    with pytest.raises(OverflowError):
        dd.get_entry((0x1FFFF, 1))
    with pytest.raises(ValueError):
        dd.get_entry((-1, 0))
    with pytest.raises(ValueError):
        dd.get_entry((1, 2, 3))
    with pytest.raises(OverflowError):
        dd.get_entry(0x100000000)
    assert len(nat.dictionary_entries()) > 5000


def test_dictionary_without_core(pydicom_lookups):
    assert dd.native() is None
    assert dd.dictionary_VR((0x0018, 0x0080)) == "DS"
    assert dd.tag_for_keyword("EchoTime") == 0x00180081


def _pydicom_entry(datadict, tag):
    try:
        return datadict.get_entry(tag)
    except KeyError:
        return None


def _entry(tag):
    try:
        return dd.get_entry(tag)
    except KeyError:
        return None


def test_dictionary_without_core_matches_pydicom(pydicom_lookups):
    """Without the core the dictionary files give pydicom's entries."""
    from pydicom import datadict
    from pydicom._dicom_dict import DicomDictionary, RepeatersDictionary

    assert dd.native() is None
    assert list(dd.dictionary_items()) == list(DicomDictionary.items())
    rng = random.Random(5)
    tags = rng.sample(sorted(DicomDictionary), 300)
    # repeating groups (even groups match; odd groups are private and do
    # not), private and unknown tags
    for mask in RepeatersDictionary:
        for fill in ("0", "2", "F", "1"):
            tags.append(int(mask.replace("x", fill), 16))
    tags += [0x00191010, 0x00090010, 0x00510010, 0x7FE00011, 0xFFFFFFFF, 0]
    for tag in tags:
        assert _entry(tag) == _pydicom_entry(datadict, tag), hex(tag)
        assert dd.keyword_for_tag(tag) == datadict.keyword_for_tag(tag), hex(tag)
    keywords = [DicomDictionary[t][4] for t in rng.sample(sorted(DicomDictionary), 300)]
    keywords += ["", "NoSuchKeyword", "echotime", "OverlayData", "EchoTime"]
    for keyword in keywords:
        assert dd.tag_for_keyword(keyword) == datadict.tag_for_keyword(keyword), keyword


def test_dictionary_core_matches_pydicom():
    from pydicom import datadict
    from pydicom._dicom_dict import RepeatersDictionary

    tags = [0x00180080, 0x00191010, 0x60003000, 0x60013000, 0x60FF3000, 0x50000010, 0x7F110010, 0x00280410]
    tags += [int(mask.replace("x", "1"), 16) for mask in RepeatersDictionary]
    for tag in tags:
        assert _entry(tag) == _pydicom_entry(datadict, tag), hex(tag)


# ---------------------------------------------------------------------------
# Field categories (test-DICOM generator)
# ---------------------------------------------------------------------------

def _summary_py(fields, rows):
    from dicompare.io import categorize_fields, get_unhandled_field_warnings

    try:
        c = categorize_fields(fields)
        w = get_unhandled_field_warnings(fields, rows)
    except Exception:
        return "error"
    return {"standardFields": len(c["standard"]), "handledFields": len(c["handled"]),
            "unhandledFields": len(c["unhandled"]), "unhandledFieldWarnings": w}


def _summary_rs(fields, rows):
    try:
        return json.loads(nat.categorize_summary(json.dumps(fields), json.dumps(rows)))
    except ValueError:
        return "error"


def test_categorize_matches_python():
    rng = random.Random(5)
    for _ in range(300):
        fields = []
        for _ in range(rng.randint(0, 6)):
            d = {"name": rng.choice(["RepetitionTime", "MultibandFactor", "PhaseEncodingShift", "Custom", "X", "",
                                     "ParallelReductionFactorOutOfPlane"]),
                 "tag": rng.choice(["0018,0080", "", None, "(0018,0080)", "zz,1", "1FFFF,1", "-1,0", "0019,1010", ",", "0018"])}
            if rng.random() < 0.1:
                del d["tag"]
            fields.append(d)
        rows = [{rng.choice(["Custom", "X", "", "Other"]): rng.choice([1, None, "a"]) for _ in range(rng.randint(0, 3))}
                for _ in range(rng.randint(0, 3))]
        assert _summary_rs(fields, rows) == _summary_py(fields, rows), (fields, rows)


def test_categorize_errors():
    assert _summary_rs([{"name": "X", "tag": "1FFFF,1"}], []) == "error"
    assert _summary_rs("x", []) == "error"
    assert _summary_rs([{"tag": ""}], [{"a": 1}]) == "error"  # unhandled field without a name, with rows
    assert _summary_rs([{"name": "X"}], [[1]]) == "error"
    assert _summary_rs([{"name": [1]}], []) == "error"
    assert _summary_rs([{"name": "X", "tag": 5}], []) == "error"
    assert _summary_rs([{"name": "X", "tag": [","]}], []) == "error"
    assert _summary_rs([{"name": "X", "tag": ["a"]}], [])["unhandledFields"] == 1


# ---------------------------------------------------------------------------
# Gradient files
# ---------------------------------------------------------------------------

def test_python_sum_is_compensated():
    # The core reproduces Python 3.12's sum(); older Pythons add plainly.
    if sys.version_info >= (3, 12):
        assert sum([0.1] * 10) == 1.0


def _random_gradient_cases():
    rng = random.Random(11)
    dvs = open(DVS).read()
    cases = [({"dvs": dvs}, b) for b in (1000, 3000, 6000.0, 50, 0, None, 2999.5)]

    def num():
        r = rng.random()
        if r < 0.05:
            return rng.choice(["nan", "inf", "1e400", "1_000", "--1", "1.2.3", "e5", "+5", ".5", "5.", "-0"])
        return repr(rng.choice([0.0, 5.0, 1000.0, 2000, 3000.0]) * rng.uniform(0.9, 1.1))

    for _ in range(150):
        n = rng.randint(0, 30)
        if rng.random() < 0.5:
            bvals = [num() for _ in range(n)]
            rows = [[repr(rng.uniform(-1, 1)) for _ in range(n + (rng.random() < 0.03))]
                    for _ in range(3 if rng.random() > 0.03 else 2)]
            sep = rng.choice([" ", "\t", " ", "\x1c"])
            cases.append(({"bvec": "\n".join(sep.join(r) for r in rows), "bval": sep.join(bvals)}, None))
        else:
            lines = [f"[directions={n}]"]
            for i in range(n):
                v = [repr(rng.uniform(-1, 1) * rng.choice([0, 0.5, 1])) for _ in range(3)]
                if rng.random() < 0.03:
                    v[0] = rng.choice(["1-2", "e", "1E-3"])
                lines.append(rng.choice(["Vector[%d] = ( %s, %s, %s )", "Vector[ %d ]=(%s,%s,%s)", "vector[%d] = (%s, %s, %s)"])
                             % (i, *v))
            cases.append(({"dvs": "\n".join(lines)}, rng.choice([1000, 3000.0, None])))
    cases.append(({"bvec": "1 2"}, None))
    return cases


def test_gradient_descriptors_match_python():
    from dicompare.interface import load_gradient_file_for_ui

    def run(fn, files, b):
        try:
            return fn(files, b)
        except Exception as e:  # noqa: BLE001
            return type(e).__name__

    for files, b in _random_gradient_cases():
        assert run(load_gradient_file_for_ui, files, b) == _python(run, load_gradient_file_for_ui, files, b)


def test_attach_matches_python():
    from dicompare.interface import attach_gradient_files_to_acquisitions as attach

    rng = random.Random(13)
    dvs = open(DVS).read()
    bvec = "1 0 0 -1\n0 1 0 0\n0 0 1 0\n"
    bval = "0 1000 1000 1000"

    def acq(i):
        f = [{"keyword": "ProtocolName", "value": f"p{i}"}]
        b = rng.choice([None, 1000, "3000", "x", [1], True, 2000.0])
        if b is not None:
            f.append({"name": "DiffusionBValue", "value": b})
        d = rng.choice([None, "DiffusionVectors_AxonDiameter_ERJV", "Other"])
        if d is not None:
            f.append({"keyword": "DiffusionDirectionSet", "value": d})
        if rng.random() < 0.3:
            f.append({"keyword": "NumberOfDiffusionShells", "value": 9})
        return {"id": f"a{i}", "protocolName": f"P{i}", "acquisitionFields": f}

    for _ in range(200):
        acqs = [acq(i) for i in range(rng.randint(0, 4))]
        files = []
        for _ in range(rng.randint(0, 4)):
            kind = rng.choice(["dvs", "bvec", "bval", "txt", "DVS"])
            base = rng.choice(["DiffusionVectors_AxonDiameter_ERJV", "Other", "dir/sub\\x", ".hidden"])
            content = {"dvs": dvs, "DVS": "junk", "bvec": bvec, "bval": bval}.get(kind, "x")
            files.append({"name": f"{base}.{kind}", "content": content})
        a1, a2 = copy.deepcopy(acqs), copy.deepcopy(acqs)
        r1 = attach(a1, files)
        r2 = _python(attach, a2, files)
        assert r1 == r2
        assert a1 == a2  # bound acquisitions updated in place, as before


def test_attach_falls_back_for_odd_input():
    from dicompare.interface import attach_gradient_files_to_acquisitions as attach

    with pytest.raises(AttributeError):
        attach([{"acquisitionFields": "x"}], [{"name": "a.dvs", "content": "x"}])
    out = attach([{"acquisitionFields": [{"keyword": "DiffusionBValue", "value": float("nan")}]}], [])
    assert out["bound"] == [] and out["unmatched"] == []


# ---------------------------------------------------------------------------
# Lint
# ---------------------------------------------------------------------------

def _lint(schema):
    from dicompare.schema.lint import lint_schema

    try:
        return [f.to_dict() for f in lint_schema(copy.deepcopy(schema))]
    except Exception as e:  # noqa: BLE001 - both paths must fail alike
        return type(e).__name__


def _lint_both(schema):
    return _lint(schema), _python(_lint, schema)


def test_lint_library_matches_python():
    for name in dc.library.files():
        a, b = _lint_both(dc.library.load(name).data)
        assert a == b, name


def test_lint_odd_schemas_match_python():
    acq = {
        "description": "d", "detailed_description": "  ",
        "fields": [
            {"field": "InPlanePhaseEncodingDirection", "value": ["ROW", "A >> P", "row ", 1]},
            {"field": "EchoTime", "value": 5}, {"field": "EchoTime", "value": 5, "severity": "warning"},
            {"field": "FlipAngle", "value": 9, "tolerance": 1}, {"field": None, "value": "a -> b"},
            {"field": 5, "value": "x->y"}, {"value": 1}, {"field": "PhaseEncodingDirectionPositive", "value": True},
            {"field": "PatientPosition", "value": {"a": "HFS"}}, {"field": "ImagedNucleus", "value": "1h"},
            {"field": "MRAcquisitionType", "value": 2.0}, {"field": "ComplexImageComponent", "value": [["MAG"], None]},
        ],
        "series": [{"name": "S", "fields": [{"field": "EchoTime", "value": 1.5}]}, {"fields": []}],
        "rules": [
            {"id": "r", "fields": ["EchoTime"], "implementation": "x = value['EchoTime']", "testCases": [
                {"id": "t", "expectedResult": "pass", "data": {"EchoTime": [1]}}, {"id": "t", "data": {}}]},
            {"id": "r", "fields": [], "implementation": "def ("},
            {"id": 1, "implementation": ""}, {"id": 1.0, "implementation": ""}, {"implementation": ""},
        ],
    }
    schemas = [
        {"name": "x", "acquisitions": {"A": acq, "B": "not an acquisition", "C": {}}},
        {"name": "x", "acquisitions": {}},
        {"name": "x"},
        {"name": "x", "acquisitions": {"A": {**acq, "detailed_description": 5}}},
        {"name": "x", "acquisitions": {"A": {**acq, "fields": "x"}}},
        {"name": "x", "acquisitions": {"A": {**acq, "fields": [{"field": ["a"], "value": 1}]}}},
        {"name": "x", "acquisitions": {"A": {**acq, "rules": [{"id": ["a"]}]}}},
        {"name": "x", "acquisitions": {"A": {**acq, "fields": None, "series": 0, "rules": []}}},
        {"name": "x", "acquisitions": [1]},
    ]
    for s in schemas:
        a, b = _lint_both(s)
        assert a == b, s


def test_lint_plan_declines_odd_shapes():
    assert nat.lint_plan("[1]") is None
    assert nat.lint_plan("not json") is None
    assert nat.lint_plan(json.dumps({"acquisitions": {"A": {"fields": "x"}}})) is None
    assert json.loads(nat.lint_plan(json.dumps({"name": "x"}))) == []


# ---------------------------------------------------------------------------
# Schema from a session
# ---------------------------------------------------------------------------

@pytest.fixture
def session(tmp_path):
    base = {"RepetitionTime": 2000.0, "FlipAngle": 9.0, "SliceThickness": 1.0}
    create_test_dicom_series(str(tmp_path / "a"), "T1_MPRAGE", num_slices=3, metadata_base={**base, "EchoTime": 3.0})
    create_test_dicom_series(str(tmp_path / "b"), "GRE", num_slices=4,
                             metadata_base={**base, "EchoTime": 5.0, "ImageType": ["ORIGINAL", "PRIMARY", "M"]})
    return dc.load(tmp_path)


def _from_session_python(session, fields):
    from dicompare.io import make_json_serializable
    from dicompare.schema import build_schema

    return make_json_serializable(build_schema(session.frame, fields))


@pytest.mark.parametrize("fields", [None, ["EchoTime", "FlipAngle", "ImageType", "InstanceNumber", "EchoTime"],
                                    ["NoSuchField"], ["Acquisition", "SeriesDescription", "SliceLocation"]])
def test_from_session_matches_pandas(session, fields):
    from dicompare.api import _build_schema_native

    native = _build_schema_native(session.frame, fields)
    if native is None:
        # pandas 3 string columns (dtype "str"): the core declines and pandas builds the schema
        assert any(str(session.frame[c].dtype) == "str" for c in fields or [] if c in session.frame)
        return
    assert native == _from_session_python(session, fields)


def test_from_session_varying_fields(session):
    # every image differs: one series per image
    fields = ["InstanceNumber", "EchoTime"]
    from dicompare.api import _build_schema_native

    assert _build_schema_native(session.frame, fields) == _from_session_python(session, fields)
    s = dc.Schema.from_session(session, name="Ref", fields=fields)
    assert s.name == "Ref" and s.version == "1.0"


def test_from_session_falls_back(session):
    from dicompare.api import _build_schema_native
    from dicompare.session.acquisition import grouping_fallbacks

    frame = session.frame.copy()
    frame["Flag"] = True  # bool column: pandas does it
    before = sum(grouping_fallbacks.values())
    assert _build_schema_native(frame, ["Flag"]) is None
    assert sum(grouping_fallbacks.values()) == before + 1
    assert _build_schema_native(pd.DataFrame(), None) is None
    s = dc.Schema.from_session(dc.Session(frame), fields=["Flag", "EchoTime"])
    assert s.acquisitions


def test_from_session_marks_fields_without_tag_derived(session):
    frame = session.frame.copy()
    frame["PhaseEncodingDirectionPositive"] = 1
    s = dc.Schema.from_session(dc.Session(frame), fields=["PhaseEncodingDirectionPositive", "EchoTime"])
    for acq in s.data["acquisitions"].values():
        tags = {f["field"]: f["tag"] for f in acq["fields"]}
        assert tags["PhaseEncodingDirectionPositive"] == "derived"
        assert tags["EchoTime"] == "0018,0081"
