"""The validation decisions of dicompare 1.0 (D1-D7 and the fixes agreed with
them), through the Rust core and the rules host."""

import json

import numpy as np
import pandas as pd
import pytest

import dicompare as dc
from dicompare import check_acquisition_compliance as cac


def frame(rows, acq="acq-a"):
    df = pd.DataFrame(rows)
    df["Acquisition"] = acq
    return df


def by_field(records):
    return {(r.get("rule_name") or r["field"]): r for r in records}


# ---- D2: missing fields, optional, expected empty, empty values ignored

def test_missing_field_fails_unless_optional_or_expected_empty():
    df = frame([{"EchoTime": 5.0}])
    recs = by_field(cac(df, {"fields": [
        {"field": "FlipAngle", "value": 9},
        {"field": "PixelBandwidth", "value": 200, "severity": "warning"},
        {"field": "ImagedNucleus", "value": "1H", "optional": True},
        {"field": "ScanOptions", "value": ""},
    ]}))
    assert recs["FlipAngle"]["status"] == "error"
    assert recs["FlipAngle"]["message"] == "Field not found in input session."
    assert recs["PixelBandwidth"]["status"] == "warning"
    assert recs["ImagedNucleus"]["status"] == "na"
    assert recs["ScanOptions"]["status"] == "ok"


def test_empty_values_are_ignored():
    df = frame([{"InPlanePhaseEncodingDirection": "ROW"}, {"InPlanePhaseEncodingDirection": None},
                {"InPlanePhaseEncodingDirection": ""}])
    rec = cac(df, {"fields": [{"field": "InPlanePhaseEncodingDirection", "value": "ROW"}]})[0]
    assert rec["status"] == "ok" and rec["value"] == ["ROW"]
    df = frame([{"EchoTime": np.nan, "FlipAngle": 9.0}])
    rec = cac(df, {"fields": [{"field": "EchoTime", "min": 1}]})[0]
    assert rec["status"] == "error"  # all-empty column: missing, not a pass


def test_series_with_missing_field_fails():
    df = frame([{"EchoTime": 5.0}])
    rec = cac(df, {"series": [{"name": "s", "fields": [{"field": "ImageType", "contains": "M"}]}]})[0]
    assert rec["status"] == "error" and rec["message"].startswith("Series not found (required field 'ImageType'")
    rec = cac(df, {"series": [{"name": "s", "fields": [{"field": "ImageType", "contains": "M", "severity": "warning"}]}]})[0]
    assert rec["status"] == "warning"


# ---- messages as before

def test_messages_keep_their_wording():
    df = frame([{"RepetitionTime": 40.0, "ImageType": ("ORIGINAL", "M")}])
    recs = by_field(cac(df, {"fields": [
        {"field": "RepetitionTime", "value": 35, "tolerance": 1.5},
        {"field": "ImageType", "contains": "P"},
        {"field": "Repetition Time", "min": 1, "max": 10},
    ]}))
    assert recs["RepetitionTime"]["message"] == "Expected 35.0 ±1.5, but got [40.0]"
    assert recs["ImageType"]["message"] == "Expected to contain 'P', but got [('ORIGINAL', 'M')]"
    assert recs["Repetition Time"]["message"] == "Expected 1.0-10.0, but got [40.0]"


# ---- rules: D1, D5, missing fields per rule, Count declared, null parameters, empties last

RULE_COUNT = {"id": "c", "name": "Counts", "fields": ["EchoTime"],
              "implementation": "raise ValidationWarning(str(value['Count'].tolist()))"}


def test_count_is_images_per_combination():
    df = frame([{"EchoTime": 5.0}, {"EchoTime": 5.0}, {"EchoTime": 10.0}])
    rec = cac(df, {"rules": [RULE_COUNT]})[0]
    assert rec["status"] == "warning" and rec["message"] == "[2, 1]"


def test_slice_count_mosaic_and_locations():
    rule = {"id": "s", "name": "Slices", "fields": ["EchoTime", "SliceCount"],
            "implementation": "raise ValidationWarning(str(value['SliceCount'].tolist()) + str(list(value.columns)))"}
    mosaic = frame([{"EchoTime": 5.0, "NumberOfImagesInMosaic": 36}] * 2)
    assert cac(mosaic, {"rules": [rule]})[0]["message"] == "[36]['EchoTime', 'SliceCount', 'Count']"
    locs = frame([{"EchoTime": 5.0, "SliceLocation": float(z)} for z in range(4)] * 2)
    assert cac(locs, {"rules": [rule]})[0]["message"].startswith("[4]")


def test_count_declared_as_a_field():
    df = frame([{"SliceThickness": 2.0}] * 3)
    rule = {"id": "c", "name": "Cov", "fields": ["SliceThickness", "Count"],
            "implementation": "assert value['Count'].iloc[0] == 3"}
    assert cac(df, {"rules": [rule]})[0]["status"] == "ok"


def test_each_rule_reports_its_own_missing_fields():
    df = frame([{"EchoTime": 5.0}])
    rules = [{"id": f"r{i}", "name": f"R{i}", "fields": ["Missing"], "implementation": "pass"} for i in range(2)]
    recs = cac(df, {"rules": rules})
    assert [r["message"] for r in recs] == ["Missing fields: Missing."] * 2


def test_explicit_null_parameter_stays_null():
    df = frame([{"EchoTime": 5.0}])
    rule = {"id": "p", "name": "P", "fields": ["EchoTime"],
            "parameterDefinitions": [{"name": "limit", "type": "number", "default": 1}],
            "parameters": {"limit": None},
            "implementation": "if params['limit'] is not None: raise ValidationError('limit set')"}
    assert cac(df, {"rules": [rule]})[0]["status"] == "ok"


def test_empty_values_sort_last_in_rule_rows():
    df = frame([{"Manufacturer": None, "EchoTime": 1.0}, {"Manufacturer": "GE", "EchoTime": 2.0}])
    rule = {"id": "m", "name": "M", "fields": ["Manufacturer"],
            "implementation": "raise ValidationWarning(str(value['Manufacturer'].iloc[0]))"}
    assert cac(df, {"rules": [rule]})[0]["message"] == "GE"


def test_top_level_rules_run_per_paired_acquisition():
    df = pd.concat([frame([{"MagneticFieldStrength": 3.0, "FlipAngle": 9.0}], "acq-a"),
                    frame([{"MagneticFieldStrength": 1.5, "FlipAngle": 20.0}], "acq-b")])
    schema = {"name": "s", "acquisitions": {"A": {"fields": [{"field": "FlipAngle", "value": 9}]},
                                            "B": {"fields": [{"field": "FlipAngle", "value": 20}]}},
              "rules": [{"id": "f", "name": "3T", "fields": ["MagneticFieldStrength"],
                         "implementation": "if value['MagneticFieldStrength'].iloc[0] != 3: raise ValidationError('not 3T')"}]}
    rep = dc.check(dc.Session(df), schema)
    rule = [r for r in rep.results if r["kind"] == "schema_rule"]
    assert [(r["schema_acquisition"], r["status"]) for r in rule] == [("A", "pass"), ("B", "fail")]


# ---- D4

def test_not_applicable_and_legacy_not_found():
    df = frame([{"EchoTime": 5.0}])
    na = {"id": "n", "name": "N", "fields": ["EchoTime"], "implementation": "raise ValidationNotApplicable('no')"}
    nf = {"id": "f", "name": "F", "fields": ["EchoTime"], "implementation": "raise ValidationError('value not found')"}
    recs = by_field(cac(df, {"rules": [na, nf]}))
    assert recs["N"]["status"] == "na"
    assert recs["F"]["status"] == "na"  # no formatVersion: old heuristic
    recs = by_field(cac(df, {"rules": [nf]}, schema={"name": "s", "formatVersion": 1}))
    assert recs["F"]["status"] == "error"


# ---- pairing and reports

def test_pairing_minimum_score_and_unmapped_information():
    df = frame([{"FlipAngle": 9.0, "EchoTime": 3.0, "RepetitionTime": 2000.0}], "acq-t1")
    schema = {"name": "s", "acquisitions": {
        "T1": {"fields": [{"field": "FlipAngle", "value": 9}, {"field": "EchoTime", "value": 3}]},
        "DWI": {"fields": [{"field": "FlipAngle", "value": 90}, {"field": "EchoTime", "value": 80},
                           {"field": "RepetitionTime", "value": 8000}]}}}
    rep = dc.check(dc.Session(df), schema)
    assert rep.pairing == {"T1": "acq-t1", "DWI": None}
    assert rep.passed and rep.counts["unmapped"] == 1
    rep = dc.check(dc.Session(df), schema, pairing={"T1": None, "DWI": "acq-t1"})
    assert rep.pairing == {"T1": None, "DWI": "acq-t1"} and not rep.passed
    with pytest.raises(ValueError):
        dc.check(dc.Session(df), schema, pairing={"Nope": "acq-t1"})


def test_unmatched_data_is_reported():
    df = pd.concat([frame([{"FlipAngle": 9.0}], "acq-a"), frame([{"FlipAngle": 20.0}], "acq-b")])
    rep = dc.check(dc.Session(df), {"name": "s", "acquisitions": {"A": {"fields": [{"field": "FlipAngle", "value": 9}]}}})
    assert rep.unmatched_acquisitions == ["acq-b"]
    df2 = rep.to_frame()
    assert list(df2.columns)[:3] == ["schema_acquisition", "acquisition", "kind"] and df2["passed"].all()
    assert json.loads(rep.to_json())["passed"] is True
    assert "<table>" in rep.to_html() and "<testsuites" in rep.to_junit() and "PASSED" in rep.to_text()
