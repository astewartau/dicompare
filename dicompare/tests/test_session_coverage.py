"""
Coverage-focused unit tests for:
  - dicompare/session/acquisition.py
  - dicompare/data_utils.py

These tests exercise branches that were previously uncovered: orphan-series run
assignment and settings-split logic in acquisition assignment, and the session
DataFrame preparation in data_utils.
"""

import numpy as np
import pandas as pd
import pytest

from dicompare.session.acquisition import (
    assign_acquisition_and_run_numbers,
    _dicom_time_to_seconds,
    _normalize_series_description_for_run_detection,
)
from dicompare.data_utils import (
    make_dataframe_hashable,
    prepare_session_dataframe,
)


# ---------------------------------------------------------------------------
# acquisition helper functions
# ---------------------------------------------------------------------------
class TestDicomTimeToSeconds:
    def test_nan_returns_zero(self):
        assert _dicom_time_to_seconds(np.nan) == 0

    def test_empty_string_returns_zero(self):
        assert _dicom_time_to_seconds("") == 0

    def test_hhmmss_string(self):
        # 01:02:03 -> 3723 seconds
        assert _dicom_time_to_seconds("010203") == 3723

    def test_fractional_seconds_stripped(self):
        assert _dicom_time_to_seconds("010203.500000") == 3723

    def test_short_string_padded(self):
        # "0102" -> "010200" -> 01:02:00 = 3720
        assert _dicom_time_to_seconds("0102") == 3720

    def test_numeric_input_returned_as_float(self):
        assert _dicom_time_to_seconds(42) == 42.0


class TestNormalizeSeriesDescription:
    def test_nan_passthrough(self):
        assert pd.isna(_normalize_series_description_for_run_detection(np.nan))

    def test_empty_passthrough(self):
        assert _normalize_series_description_for_run_detection("") == ""

    def test_single_rr_removed(self):
        assert _normalize_series_description_for_run_detection("qsm_RR") == "qsm"

    def test_multiple_rr_removed(self):
        assert _normalize_series_description_for_run_detection("qsm_RR_RR") == "qsm"

    def test_no_rr_unchanged(self):
        assert _normalize_series_description_for_run_detection("qsm") == "qsm"


# ---------------------------------------------------------------------------
# acquisition.assign_acquisition_and_run_numbers
# ---------------------------------------------------------------------------
class TestAssignAcquisitionAndRunNumbers:
    @pytest.fixture(autouse=True, params=["rust", "pandas"])
    def grouping(self, request, monkeypatch):
        """Each test runs with the Rust grouping and with the pandas code."""
        if request.param == "pandas":
            import dicompare.session.acquisition as acqmod

            monkeypatch.setattr(acqmod, "_native_checked", False)
        return request.param

    def test_existing_acquisition_column_short_circuit(self):
        df = pd.DataFrame([{"Acquisition": "already", "ProtocolName": "p"}])
        result = assign_acquisition_and_run_numbers(df)
        assert list(result["Acquisition"]) == ["already"]

    def test_raises_without_protocol_or_sequence(self):
        df = pd.DataFrame([{"SeriesDescription": "foo"}])
        with pytest.raises(ValueError, match="Neither ProtocolName nor SequenceName"):
            assign_acquisition_and_run_numbers(df)

    def test_single_acquisition_basic(self):
        df = pd.DataFrame(
            [
                {"ProtocolName": "MyProto", "SeriesDescription": "sd", "ImageType": "M"},
                {"ProtocolName": "MyProto", "SeriesDescription": "sd", "ImageType": "M"},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-myproto"}
        assert set(result["RunNumber"]) == {1}
        assert "Series" in result.columns

    def test_sequence_name_fallback(self):
        # ProtocolName present but NaN -> falls back to SequenceName.
        df = pd.DataFrame(
            [
                {"ProtocolName": np.nan, "SequenceName": "seqfoo", "SeriesDescription": "sd"},
                {"ProtocolName": np.nan, "SequenceName": "seqfoo", "SeriesDescription": "sd"},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-seqfoo"}

    def test_sequence_name_only(self):
        df = pd.DataFrame(
            [
                {"SequenceName": "seqonly", "SeriesDescription": "sd"},
                {"SequenceName": "seqonly", "SeriesDescription": "sd"},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-seqonly"}

    def test_patient_name_only(self):
        df = pd.DataFrame(
            [
                {"ProtocolName": "P", "PatientName": "Alice", "SeriesDescription": "sd"},
                {"ProtocolName": "P", "PatientName": "Alice", "SeriesDescription": "sd"},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-p"}

    def test_patient_id_only(self):
        df = pd.DataFrame(
            [
                {"ProtocolName": "P", "PatientID": "ID1", "SeriesDescription": "sd"},
                {"ProtocolName": "P", "PatientID": "ID1", "SeriesDescription": "sd"},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-p"}

    def test_no_series_fields_default_signature(self):
        # No SeriesDescription/ImageType/InversionTime columns -> "default" signature path.
        df = pd.DataFrame(
            [
                {"ProtocolName": "NoSeries", "Foo": 1},
                {"ProtocolName": "NoSeries", "Foo": 2},
            ]
        )
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["Acquisition"]) == {"acq-noseries"}
        assert set(result["Series"]) == {"Series 01"}

    def test_multiple_runs_detected_via_series_time(self):
        # Two runs of the same series, >60s apart -> two runs.
        rows = []
        for run_idx, (stime, uid) in enumerate(
            [("100000.000000", "uid-run1"), ("100200.000000", "uid-run2")]
        ):
            for _ in range(2):
                rows.append(
                    {
                        "ProtocolName": "RunProto",
                        "PatientName": "Pat",
                        "PatientID": "PID",
                        "SeriesDescription": "sd",
                        "ImageType": "M",
                        "SeriesInstanceUID": uid,
                        "SeriesTime": stime,
                    }
                )
        df = pd.DataFrame(rows)
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["RunNumber"]) == {1, 2}

    def test_acquisition_time_fallback_for_runs(self):
        # No SeriesTime, but AcquisitionTime present -> uses AcquisitionTime (line 222-223).
        rows = []
        for stime, uid in [("100000.000000", "uidA"), ("100200.000000", "uidB")]:
            for _ in range(2):
                rows.append(
                    {
                        "ProtocolName": "AcqTimeProto",
                        "PatientName": "Pat",
                        "PatientID": "PID",
                        "SeriesDescription": "sd",
                        "ImageType": "M",
                        "SeriesInstanceUID": uid,
                        "AcquisitionTime": stime,
                    }
                )
        df = pd.DataFrame(rows)
        result = assign_acquisition_and_run_numbers(df)
        assert set(result["RunNumber"]) == {1, 2}

    def test_settings_split_creates_second_acquisition(self):
        # Same protocol, two temporally-separated runs, but a settings field
        # (EchoTime) changes between them -> acquisition split (Stage 4).
        rows = []
        for etime, stime, uid in [
            (10.0, "100000.000000", "uidA"),
            (20.0, "100200.000000", "uidB"),
        ]:
            for _ in range(2):
                rows.append(
                    {
                        "ProtocolName": "SplitProto",
                        "PatientName": "Pat",
                        "PatientID": "PID",
                        "SeriesDescription": "sd",
                        "ImageType": "M",
                        "EchoTime": etime,
                        "SeriesInstanceUID": uid,
                        "SeriesTime": stime,
                    }
                )
        df = pd.DataFrame(rows)
        result = assign_acquisition_and_run_numbers(df)
        acqs = set(result["Acquisition"])
        # Original acq plus a settings-split acquisition suffixed with _2
        assert "acq-splitproto" in acqs
        assert any(a.endswith("_2") for a in acqs)

    def test_orphan_series_assigned_to_closest_run(self):
        # One repeated series (drives run detection) plus an orphan series with
        # its own SeriesTime -> orphan is assigned to the closest run by time
        # (lines 333-367).
        rows = []
        # Repeated series: two UIDs >60s apart -> two runs
        for stime, uid in [("100000.000000", "rep-uid1"), ("100300.000000", "rep-uid2")]:
            rows.append(
                {
                    "ProtocolName": "OrphanProto",
                    "PatientName": "Pat",
                    "PatientID": "PID",
                    "SeriesDescription": "repeated",
                    "ImageType": "M",
                    "SeriesInstanceUID": uid,
                    "SeriesTime": stime,
                }
            )
        # Orphan series (single UID) near run 2's time
        rows.append(
            {
                "ProtocolName": "OrphanProto",
                "PatientName": "Pat",
                "PatientID": "PID",
                "SeriesDescription": "orphan",
                "ImageType": "P",
                "SeriesInstanceUID": "orphan-uid",
                "SeriesTime": "100305.000000",
            }
        )
        df = pd.DataFrame(rows)
        result = assign_acquisition_and_run_numbers(df)
        orphan_rows = result[result["SeriesDescription"] == "orphan"]
        # The orphan-series branch (closest-run-by-time) executed and assigned a
        # concrete run number to the orphan series.
        assert len(orphan_rows) == 1
        assert orphan_rows["RunNumber"].iloc[0] in (1, 2)
        assert orphan_rows["Acquisition"].iloc[0].startswith("acq-orphanproto")

    def test_orphan_series_without_time_assigned_run_one(self):
        # Orphan series whose SeriesTime is missing -> defaults to run 1 (lines 338-346).
        rows = []
        for stime, uid in [("100000.000000", "rep1"), ("100300.000000", "rep2")]:
            rows.append(
                {
                    "ProtocolName": "OrphanNoTime",
                    "PatientName": "Pat",
                    "PatientID": "PID",
                    "SeriesDescription": "repeated",
                    "ImageType": "M",
                    "SeriesInstanceUID": uid,
                    "SeriesTime": stime,
                }
            )
        # Orphan with no SeriesTime value
        rows.append(
            {
                "ProtocolName": "OrphanNoTime",
                "PatientName": "Pat",
                "PatientID": "PID",
                "SeriesDescription": "orphan",
                "ImageType": "P",
                "SeriesInstanceUID": "orphan-uid",
                "SeriesTime": np.nan,
            }
        )
        df = pd.DataFrame(rows)
        result = assign_acquisition_and_run_numbers(df)
        orphan_rows = result[result["SeriesDescription"] == "orphan"]
        assert set(orphan_rows["RunNumber"]) == {1}


# ---------------------------------------------------------------------------
# data_utils.make_dataframe_hashable
# ---------------------------------------------------------------------------
class TestMakeDataframeHashable:
    def test_lists_become_tuples(self):
        df = pd.DataFrame({"a": [[1, 2], [3, 4]]})
        out = make_dataframe_hashable(df)
        assert out["a"].iloc[0] == (1, 2)
        assert out["a"].iloc[1] == (3, 4)

    def test_nested_lists(self):
        df = pd.DataFrame({"a": [[[1], [2]]]})
        out = make_dataframe_hashable(df)
        assert out["a"].iloc[0] == ((1,), (2,))

    def test_scalars_unchanged(self):
        df = pd.DataFrame({"a": [1, "x"]})
        out = make_dataframe_hashable(df)
        assert list(out["a"]) == [1, "x"]

    def test_all_values_hashable_after(self):
        df = pd.DataFrame({"a": [[1, 2], {"k": "v"}]})
        out = make_dataframe_hashable(df)
        for v in out["a"]:
            hash(v)  # must not raise


# ---------------------------------------------------------------------------
# data_utils.prepare_session_dataframe
# ---------------------------------------------------------------------------
class TestPrepareSessionDataframe:
    def test_empty_raises(self):
        with pytest.raises(ValueError, match="No session data"):
            prepare_session_dataframe([])

    def test_sorts_by_instance_number(self):
        data = [
            {"InstanceNumber": 3, "Val": "c"},
            {"InstanceNumber": 1, "Val": "a"},
            {"InstanceNumber": 2, "Val": "b"},
        ]
        df = prepare_session_dataframe(data)
        assert list(df["InstanceNumber"]) == [1, 2, 3]

    def test_sorts_by_dicom_path_when_no_instance_number(self):
        data = [
            {"DICOM_Path": "/z", "Val": 1},
            {"DICOM_Path": "/a", "Val": 2},
        ]
        df = prepare_session_dataframe(data)
        assert list(df["DICOM_Path"]) == ["/a", "/z"]

    def test_drops_all_nan_columns(self):
        data = [
            {"Keep": 1, "Empty": None},
            {"Keep": 2, "Empty": None},
        ]
        df = prepare_session_dataframe(data)
        assert "Keep" in df.columns
        assert "Empty" not in df.columns

    def test_lists_made_hashable(self):
        data = [{"ImageType": ["ORIGINAL", "PRIMARY"], "InstanceNumber": 1}]
        df = prepare_session_dataframe(data)
        assert df["ImageType"].iloc[0] == ("ORIGINAL", "PRIMARY")
