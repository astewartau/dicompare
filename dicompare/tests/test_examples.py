"""
examples.write_multisite_example writes valid DICOM files (checked by
reading them back with pydicom) with the protocol differences it documents.
"""

import numpy as np
import pydicom
import pytest
from pydicom.uid import ExplicitVRLittleEndian, MRImageStorage

from dicompare.examples import write_multisite_example


@pytest.fixture(scope="module")
def sites(tmp_path_factory):
    return write_multisite_example(tmp_path_factory.mktemp("example"))


def files(folder):
    return sorted(folder.rglob("*.dcm"))


def test_layout(sites):
    assert set(sites) == {"site_A", "site_B"}
    counts = {
        name: {p.parent.name: 0 for p in files(path)} for name, path in sites.items()
    }
    for name, path in sites.items():
        for p in files(path):
            counts[name][p.parent.name] += 1
    assert counts == {
        "site_A": {"T1w_MPR": 2, "QSM_ME_GRE": 20, "T2w_FLAIR": 2},
        "site_B": {"t1_mprage_sag": 2, "gre_qsm_5echo": 20},
    }


def test_every_file_reads_back_with_pydicom(sites):
    sop_uids = set()
    for path in sites.values():
        for p in files(path):
            ds = pydicom.dcmread(p)
            assert ds.file_meta.TransferSyntaxUID == ExplicitVRLittleEndian
            assert ds.file_meta.MediaStorageSOPClassUID == MRImageStorage
            assert ds.file_meta.MediaStorageSOPInstanceUID == ds.SOPInstanceUID
            assert ds.file_meta.ImplementationVersionName == "DICOMPARE"
            assert ds.SOPClassUID == MRImageStorage
            for uid in (ds.SOPInstanceUID, ds.StudyInstanceUID, ds.SeriesInstanceUID):
                assert uid.is_valid and uid.startswith("1.2.826.0.1.3680043.8.498.")
            assert ds.Modality == "MR"
            assert ds.ProtocolName == ds.SeriesDescription == p.parent.name
            assert ds.PatientID == f"PHANTOM-{p.parent.parent.name}"
            pixels = ds.pixel_array
            assert pixels.shape == (64, 64) and pixels.dtype == np.uint16
            assert pixels.max() <= 4095 and pixels.max() > 0
            # elements in tag order
            tags = [e.tag for e in ds]
            assert tags == sorted(tags)
            sop_uids.add(ds.SOPInstanceUID)
    assert len(sop_uids) == 46


def test_site_b_t1_values(sites):
    ds = pydicom.dcmread(sites["site_B"] / "t1_mprage_sag" / "M_echo1_slice1.dcm")
    expected = {
        "ImageType": ["ORIGINAL", "PRIMARY", "M"],
        "StudyDate": "20260101",
        "SeriesDate": "20260101",
        "SeriesTime": "090000",
        "Manufacturer": "SIEMENS",
        "PatientName": "Synthetic^Phantom",
        "ScanningSequence": ["GR", "IR"],
        "MRAcquisitionType": "3D",
        "SliceThickness": 1.0,
        "RepetitionTime": 2300.0,
        "EchoTime": 2.98,
        "InversionTime": 1000.0,
        "NumberOfAverages": 1.0,
        "MagneticFieldStrength": 3.0,
        "PixelBandwidth": 200.0,
        "ReceiveCoilName": "HeadNeck_64",
        "FlipAngle": 8.0,
        "SeriesNumber": 2,
        "InstanceNumber": 1,
        "ImagePositionPatient": [0.0, 0.0, 0.0],
        "ImageOrientationPatient": [1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        "SamplesPerPixel": 1,
        "PhotometricInterpretation": "MONOCHROME2",
        "Rows": 64,
        "Columns": 64,
        "PixelSpacing": [1.0, 1.0],
        "BitsAllocated": 16,
        "BitsStored": 12,
        "HighBit": 11,
        "PixelRepresentation": 0,
    }
    for keyword, value in expected.items():
        got = ds.data_element(keyword).value
        got = list(got) if isinstance(got, pydicom.multival.MultiValue) else got
        assert got == value, keyword
    # DS values are written as Python writes the number
    assert ds["RepetitionTime"].value.original_string == "2300.0"
    assert ds["EchoTime"].value.original_string == "2.98"
    assert ds["PixelData"].VR == "OW"
    assert len(ds.PixelData) == 64 * 64 * 2
    assert "EchoNumbers" not in ds


def test_qsm_echoes_and_drift(sites):
    a = pydicom.dcmread(sites["site_A"] / "QSM_ME_GRE" / "P_echo3_slice2.dcm")
    assert a.ImageType == ["ORIGINAL", "PRIMARY", "P"]
    assert a.EchoTime == 16.0 and a.EchoNumbers == 3
    assert a.InstanceNumber == 6  # (echo - 1) * slices + slice
    assert a.SliceThickness == 1.0
    assert list(a.ImagePositionPatient) == [0.0, 0.0, 1.0]
    b = pydicom.dcmread(sites["site_B"] / "gre_qsm_5echo" / "P_echo3_slice2.dcm")
    assert b.SliceThickness == 2.0
    assert list(b.ImagePositionPatient) == [0.0, 0.0, 2.0]
    # the same phantom in both sites
    assert np.array_equal(a.pixel_array, b.pixel_array)
    t1 = pydicom.dcmread(sites["site_A"] / "T1w_MPR" / "M_echo1_slice1.dcm")
    assert (t1.RepetitionTime, t1.EchoTime, list(t1.PixelSpacing)) == (2400.0, 2.14, [0.8, 0.8])


def test_writing_again_gives_identical_files(sites, tmp_path):
    again = write_multisite_example(tmp_path)
    for name, path in sites.items():
        first = files(path)
        second = files(again[name])
        assert [p.relative_to(path) for p in first] == [p.relative_to(again[name]) for p in second]
        for p, q in zip(first, second):
            assert p.read_bytes() == q.read_bytes()
