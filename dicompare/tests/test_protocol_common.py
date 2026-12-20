"""Tests for shared importer post-processing (dicompare/io/protocol_common.py)."""

from pathlib import Path

import pandas as pd

import dicompare as dc
from dicompare.io.protocol_common import (
    CLASSIC_MR_IMAGE_FIELDS,
    convert_to_schema_format,
    generate_series_combinations,
    mark_optional_fields,
    sort_output_fields,
)

REPO_ROOT = Path(__file__).resolve().parents[2]


class TestSortOutputFields:
    def test_known_other_last_ordering(self):
        fields = {
            "Vendor_thing": 1,
            "ZZUnknown": 2,
            "EchoTime": 3,
            "RepetitionTime": 4,
            "AAUnknown": 5,
        }
        ordered = list(sort_output_fields(
            fields, ["RepetitionTime", "EchoTime"],
            is_last_group=lambda k: k.startswith("Vendor_")).keys())
        assert ordered == ["RepetitionTime", "EchoTime", "AAUnknown", "ZZUnknown", "Vendor_thing"]

    def test_no_last_group(self):
        ordered = list(sort_output_fields(
            {"B": 1, "A": 2, "EchoTime": 3}, ["EchoTime"]).keys())
        assert ordered == ["EchoTime", "A", "B"]


class TestGenerateSeriesCombinations:
    def test_empty(self):
        assert generate_series_combinations({}) == []

    def test_single_param(self):
        series = generate_series_combinations({"EchoTime": [5.0, 10.0]})
        assert [s["name"] for s in series] == ["Series 01", "Series 02"]
        assert series[0]["fields"] == [{"field": "EchoTime", "value": 5.0}]

    def test_cartesian_product_with_priority(self):
        series = generate_series_combinations(
            {"ImageType": ["M", "P"], "EchoTime": [5.0, 10.0]},
            priority=("EchoTime",))
        assert len(series) == 4
        # EchoTime expands outermost because of priority.
        assert series[0]["fields"][0] == {"field": "EchoTime", "value": 5.0}
        assert series[1]["fields"] == [
            {"field": "EchoTime", "value": 5.0},
            {"field": "ImageType", "value": "P"},
        ]


class TestConvertToSchemaFormat:
    def test_provenance_keys_follow_source_type(self):
        schema = convert_to_schema_format(
            {"EchoTime": 5.0}, "MyScan", "examcard", "/tmp/x.ExamCard")
        info = schema["acquisition_info"]
        assert info["source_type"] == "examcard"
        assert info["examcard_path"] == "/tmp/x.ExamCard"
        assert info["examcard_filename"] == "x.ExamCard"
        assert info["protocol_name"] == "MyScan"

    def test_series_varying_and_skip_fields_excluded(self):
        schema = convert_to_schema_format(
            {"EchoTime": 5.0, "RepetitionTime": 2000, "ScanName": "x", "Empty": ""},
            "S", "printprot", "/tmp/p.txt",
            series_params={"EchoTime": [5.0, 10.0]},
            skip_fields=("ScanName",))
        names = [f["field"] for f in schema["fields"]]
        assert names == ["RepetitionTime"]
        assert len(schema["series"]) == 2


class TestOptionalFields:
    """Fields outside the classic MR image attributes are optional in schemas."""

    def test_mark_optional_fields(self):
        fields = mark_optional_fields([
            {"field": "FlipAngle", "value": 9},
            {"field": "ParallelReductionFactorInPlane", "value": 2},
            {"field": "Philips_ACQ_shot_mode", "value": "SSH"},
        ])
        assert "optional" not in fields[0]
        assert fields[1]["optional"] is True
        assert fields[2]["optional"] is True

    def test_convert_to_schema_format_marks_fields_and_series(self):
        result = convert_to_schema_format(
            {"FlipAngle": 9, "MultibandFactor": 3, "EchoTime": [5, 10]}, "P", "examcard", "/x/p",
            series_params={"EchoTime": [5, 10]})
        fields = {f["field"]: f for f in result["fields"]}
        assert "optional" not in fields["FlipAngle"]
        assert fields["MultibandFactor"]["optional"] is True
        for s in result["series"]:
            assert all("optional" not in f for f in s["fields"])  # EchoTime is classic

    def test_every_importer(self):
        cards = [REPO_ROOT / "DUAL_ECHO_EPI.ExamCard", REPO_ROOT / "SSdense_July2024.ExamCard",
                 REPO_ROOT / "dicompare/tests/fixtures/pro_files/C2P__cmrr_mbep2d_bold__p3_mb2.pro",
                 REPO_ROOT / "dicompare/tests/fixtures/exar/spine-generic_CimaX_XA61_ZOOMit.exar1",
                 REPO_ROOT / "dicompare/tests/fixtures/printprot/AxonDiameterProtocol.txt"]
        for card in cards:
            for acq in dc.protocol.to_schema(str(card)).to_dict()["acquisitions"].values():
                fields = acq["fields"] + [f for s in acq.get("series", []) for f in s["fields"]]
                for f in fields:
                    assert f.get("optional", False) is (f["field"] not in CLASSIC_MR_IMAGE_FIELDS), (card, f)

    def test_per_stack_examcard_fields_are_optional(self):
        acq = dc.protocol.to_schema(str(REPO_ROOT / "SSdense_July2024.ExamCard")).to_dict()[
            "acquisitions"]["EPI_Task_Sesame_Run1"]
        fields = {f["field"]: f for f in acq["fields"]}
        for name in ("NumberOfSlices", "ImagePlaneOrientation", "MultibandFactor"):
            assert fields[name]["optional"] is True

    def test_missing_optional_field_is_not_applicable(self):
        schema = {"name": "s", "acquisitions": {"a": {"fields": mark_optional_fields([
            {"field": "FlipAngle", "value": 9},
            {"field": "MultibandFactor", "value": 3},
            {"field": "PatientWeight", "value": 25},
        ])}}}
        session = dc.Session(pd.DataFrame([{
            "ProtocolName": "a", "SeriesDescription": "a", "FlipAngle": 9.0, "PatientWeight": 70.0}]))
        rows = {r["field"]: r["status"] for r in dc.check(session, schema).results if r["kind"] == "field"}
        assert rows["FlipAngle"] == "pass"
        assert rows["MultibandFactor"] == "na"   # missing: not applicable
        assert rows["PatientWeight"] == "fail"   # present: still checked
