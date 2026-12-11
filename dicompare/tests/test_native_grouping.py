"""
The Rust grouping (dicompare._native: acquisitions, series, runs and the web
acquisition table) must give exactly what the pandas code gives. Random
sessions with awkward values are run both ways; where the Rust code declines
(it hands such sessions to pandas), the result must still be pandas'.
"""

import asyncio
import json
import random
import re

import pandas as pd
import pytest

import dicompare.io.dicom as dcm
import dicompare.session.acquisition as acqmod
from dicompare.data_utils import prepare_session_dataframe
from dicompare.interface import analyze_dicom_files_for_ui
from dicompare.interface.session_analysis import ui_field_info
from .dicom_bytes import base, write

native = acqmod.grouping_native()
pytestmark = pytest.mark.skipif(native is None, reason="dicompare._native not installed")


def random_session(rng):
    """Rows as the reader builds them, with missing values, mixed types,
    repeated series, _RR suffixes, several patients and changed settings."""
    n = rng.randint(1, 80)
    protos = [rng.choice(["T1 MPRAGE", "t2_tse", "dwi_AP", "rest-bold", "Loc(1)", "ÄBC prot", 7]) for _ in range(rng.randint(1, 3))]
    patients = [(rng.choice(["P1", "Smith^J"]), rng.choice(["001", "002", None])) for _ in range(rng.randint(1, 2))]
    uids = [f"1.2.{i}" for i in range(rng.randint(1, 5))]
    scan = rng.choice([("PFP", "FS", ""), (["PFP", "FS"], ["FS"])])
    numbers = list(range(1, n + 1))
    rng.shuffle(numbers)  # unique InstanceNumbers: every numpy sort gives the same order

    def maybe(v, missing=0.1):
        return "MISSING" if rng.random() < missing else v

    rows = []
    for i in range(n):
        p = rng.choice(patients)
        r = {
            "ProtocolName": maybe(rng.choice(protos), 0.05),
            "SequenceName": maybe(rng.choice(["*tfl3d1", "epfid2d1", None]), 0.3),
            "PatientName": maybe(p[0], 0.05),
            "PatientID": maybe(p[1], 0.1),
            "SeriesDescription": maybe(rng.choice(["desc", "desc_RR", "desc_RR_RR", "other", "", None]), 0.05),
            "ImageType": maybe(rng.choice([["ORIGINAL", "PRIMARY", "M"], ["ORIGINAL", "PRIMARY", "P"], ["DERIVED"], "ORIGINAL"]), 0.05),
            "InversionTime": maybe(rng.choice([900.0, 1100.0, 1100, 0.5, -0.0, 0.0]), 0.3),
            "SeriesInstanceUID": maybe(rng.choice(uids), 0.05),
            "SeriesTime": maybe(rng.choice(["101010.5", "101015", "101200", "102000.25", "1030", "", "235959"]), 0.1),
            "EchoTime": maybe(rng.choice([2.5, 3.0, 3, 5.12345, None]), 0.1),
            "FlipAngle": maybe(rng.choice([9, 15, 90]), 0.1),
            "ScanOptions": maybe(rng.choice(scan), 0.3),
            "SliceLocation": maybe(rng.choice([-10.5, 0.0, -0.0, 10.25, 20]), 0.2),
            "PixelSpacing": maybe(rng.choice([[0.5, 0.5], [1.0, 1.0], [1, 1]]), 0.1),
            "Manufacturer": maybe(rng.choice(["SIEMENS", "GE"]), 0.1),
            "InstanceNumber": numbers[i],
            "DICOM_Path": f"f{i:04d}.dcm",
        }
        rows.append({k: v for k, v in r.items() if v != "MISSING"})
    return rows


def pandas_assign(df):
    acqmod._native_checked = False  # the pandas code
    try:
        return acqmod.assign_acquisition_and_run_numbers(df.copy())
    finally:
        acqmod._native_checked = None


def outcome(fn):
    try:
        return fn(), None
    except Exception as e:  # both must raise alike
        return None, type(e).__name__


@pytest.mark.parametrize("seed", range(40))
def test_assign_matches_pandas(seed):
    df = prepare_session_dataframe(random_session(random.Random(seed)))
    expected, expected_err = outcome(lambda: pandas_assign(df))
    got, got_err = outcome(lambda: acqmod.assign_acquisition_and_run_numbers(df.copy()))
    assert got_err == expected_err
    if expected is not None:
        pd.testing.assert_frame_equal(got, expected, check_exact=True)


@pytest.mark.parametrize("seed", range(40))
def test_web_table_matches_pandas(seed):
    rows = random_session(random.Random(1000 + seed))
    records = json.dumps([[r["DICOM_Path"], 0, [r]] for r in rows])
    status, text = native.analyze_records_json(records, "")
    acqmod._native_checked = False  # the pandas code
    try:
        acqs = asyncio.run(analyze_dicom_files_for_ui(dcm.preparsed_dicom_files(records), None))
    except RuntimeError as e:
        assert status in (1, 2)
        if status == 1:
            assert text in str(e)
        return
    finally:
        acqmod._native_checked = None
    if status == 2:  # declined: the pandas code runs instead
        return
    assert status == 0
    expected = re.sub(r'"analysis_timestamp": "[^"]*"', '"analysis_timestamp": ""', json.dumps(acqs, default=str))
    assert text == expected


def test_field_information_matches():
    assert [tuple(x) for x in native.UI_FIELDS] == [tuple(x) for x in ui_field_info()]


def test_declined_session_is_counted():
    df = pd.DataFrame({"ProtocolName": ["a", "b"], "PatientName": [1.5, 2.5], "InstanceNumber": [1, 2]})
    before = sum(acqmod.grouping_fallbacks.values())
    out = acqmod.assign_acquisition_and_run_numbers(df)
    assert sum(acqmod.grouping_fallbacks.values()) == before + 1
    assert list(out["Acquisition"]) == ["acq-a", "acq-b"]


def test_records_with_unknown_file_status_go_to_pandas():
    # The reader gives status 0 (rows) or 1 (skipped) only; anything else in
    # the records makes the Rust table decline, and the pandas code skips the
    # file ("file not read").
    [(read, (rows, _))] = native.load_bytes(["b.dcm"], [write(base())])
    assert read == 0
    records = json.dumps([["a.dcm", 2, "unknown"], ["b.dcm", 0, rows]])
    status, text = native.analyze_records_json(records, "")
    assert status == 2
    assert text == "records could not be read: file status 2 in records JSON"
    acqs = asyncio.run(analyze_dicom_files_for_ui(dcm.preparsed_dicom_files(records), None))
    assert len(acqs) == 1


def test_no_rows_is_the_python_error():
    status, text = native.analyze_records_json("[]", "")
    assert status == 1
    assert text == "Error analyzing DICOM files: No session data found to process."
