"""
Reading DICOM files (dicompare/io/dicom.py on the compiled core): the fields
derived from the header (multiband factor, Siemens CSA and ASCCONV, coil
type, GE image type, ASL parameters, acquisition plane), enhanced multi-frame
files, character sets and numbers, skipped files, and the session loaders.

Files are built as bytes in the tests (``dicom_bytes``). Expected values are
what dicompare's former Python (pydicom) reader gave for the same files.
"""

import asyncio
import logging
import struct

import numpy as np
import pandas as pd
import pytest
from pydicom.dataset import Dataset
from pydicom.sequence import Sequence
from pydicom.uid import ExplicitVRLittleEndian, ImplicitVRLittleEndian

from dicompare.io.dicom import (
    load_dicom,
    load_nifti_session,
    async_load_dicom_session,
    load_dicom_session,
)
from .dicom_bytes import (
    BASIC_ELEMENTS,
    add_csa,
    ascconv,
    base,
    enhanced,
    file_meta,
    implicit_le,
    raw_dataset,
    write,
)

ARABIC_INDIC = "٠١٢٣٤٥٦٧٨٩"


def siemens(**kw):
    return base(Manufacturer="SIEMENS", **kw)


def with_private(ds, creator_tag, creator, tag, vr, value):
    ds.add_new(creator_tag, "LO", creator)
    ds.add_new(tag, vr, value)
    return ds


def session_skip_reasons(caplog, files):
    """Load {name: bytes} as a session; returns (DataFrame, {name: reason})
    for the files skipped."""
    caplog.clear()
    with caplog.at_level(logging.ERROR, logger="dicompare.io.dicom"):
        df = load_dicom_session(dicom_bytes=files)
    reasons = {}
    for rec in caplog.records:
        msg = rec.getMessage()
        for name in files:
            prefix = f"Error processing {name}: "
            if msg.startswith(prefix):
                reasons[name] = msg[len(prefix):]
    return df, reasons


# --------------------------------------------------------------------------
# Multiband factor from ImageComments / ProtocolName
# --------------------------------------------------------------------------

def test_multiband_from_image_comments():
    row = load_dicom(write(base(ImageComments="Unaliased MB3/PE3 SENSE1")))
    assert row["MultibandFactor"] == 3
    assert row["MultibandAccelerationFactor"] == 3
    assert row["ParallelReductionFactorOutOfPlane"] == 3


def test_multiband_from_protocol_name():
    assert load_dicom(write(base(ProtocolName="rest_mb4_bold")))["MultibandFactor"] == 4


def test_multiband_image_comments_take_priority():
    row = load_dicom(write(base(ImageComments="Unaliased MB2/PE3", ProtocolName="task_mb8_run")))
    assert row["MultibandFactor"] == 2


def test_multiband_none_found():
    row = load_dicom(write(base(ImageComments="no multiband here", ProtocolName="plain_t1")))
    assert "MultibandFactor" not in row
    assert "MultibandAccelerationFactor" not in row
    assert "ParallelReductionFactorOutOfPlane" not in row


# --------------------------------------------------------------------------
# Siemens CSA image header (0029,1010)
# --------------------------------------------------------------------------

CSA_FIELDS = [
    "DiffusionBValue", "DiffusionGradientOrientation", "SliceMeasurementDuration",
    "MultibandAccelerationFactor", "BandwidthPerPixelPhaseEncode", "EffectiveEchoSpacing",
    "TotalReadoutTime", "MosaicRefAcqTimes", "SliceTiming", "NumberOfImagesInMosaic",
    "DiffusionDirectionality", "GradientMode", "B_matrix", "PhaseEncodingDirectionPositive",
    "PostLabelDelay", "BolusDuration", "LabelOffset", "NumRFBlocks", "RFGap", "MeanGzx10",
    "PhiAdjust", "T1", "TagDuration", "TagRFFlipAngle", "TagRFDuration", "TagRFSeparation",
    "MeanTagGradient", "TagGradientAmplitude", "MaximumT1Opt", "InitialPostLabelDelay",
    "TagPlaneDThickness",
]


def test_csa_scalars_lists_and_missing_tags():
    row = load_dicom(write(add_csa(siemens(), {
        "B_value": ("IS", ["1000"]),
        "DiffusionGradientDirection": ("FD", ["1.0", "0.0", "0.0"]),
        "SliceMeasurementDuration": ("DS", []),   # no items -> None
        "GradientMode": ("SH", ["Fast"]),          # not a number -> text
        "B_matrix": ("LO", ["1.5", "notnum"]),     # mixed list
    })))
    assert row["DiffusionBValue"] == 1000.0
    assert row["DiffusionGradientOrientation"] == [1.0, 0.0, 0.0]
    assert row["SliceMeasurementDuration"] is None
    assert row["GradientMode"] == "Fast"
    assert row["B_matrix"] == [1.5, "notnum"]
    # every CSA field is in the row, None when the header does not have it
    assert all(f in row for f in CSA_FIELDS)
    assert row["TotalReadoutTime"] is None


@pytest.mark.parametrize("direction,expected", [("COL", 0.0005), ("ROW", 0.00078125), (None, None)])
def test_csa_effective_echo_spacing(direction, expected):
    # 1 / (BandwidthPerPixelPhaseEncode * matrix along the phase-encode axis)
    ds = siemens(Rows=100, Columns=64)
    if direction:
        ds.InPlanePhaseEncodingDirection = direction
    row = load_dicom(write(add_csa(ds, {"BandwidthPerPixelPhaseEncode": ("FD", ["20.0"])}), pixels=False))
    assert row["BandwidthPerPixelPhaseEncode"] == 20.0
    assert row["EffectiveEchoSpacing"] == expected


def test_csa_only_for_siemens():
    row = load_dicom(write(add_csa(base(), {"B_value": ("IS", ["1000"])})))
    assert not any(f in row for f in CSA_FIELDS)


def test_siemens_without_csa_header():
    row = load_dicom(write(siemens()))
    assert not any(f in row for f in CSA_FIELDS)


def test_unreadable_csa_header_skips_the_file(caplog):
    ds = siemens()
    ds.add_new(0x00290010, "LO", "SIEMENS CSA HEADER")
    ds.add_new(0x00291010, "OB", b"not a csa header at all!")
    data = write(ds)
    with pytest.raises(ValueError, match="CSA header tag count"):
        load_dicom(data)
    df, reasons = session_skip_reasons(caplog, {"bad.dcm": data, "good.dcm": write(siemens())})
    assert reasons == {"bad.dcm": "CSA header tag count"}
    assert list(df["DICOM_Path"]) == ["good.dcm"]


# --------------------------------------------------------------------------
# Siemens ASCCONV (CSA series header)
# --------------------------------------------------------------------------

def test_ascconv_vseries_tag():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "ucCoilCombineMode = 1", "sPat.lAccelFactPE = 2", "lRepetitions = 17"))))
    assert row["CoilCombinationMethod"] == "Sum of Squares"
    assert row["AccelerationFactorPE"] == 2
    assert row["NumberOfTemporalPositions"] == 18


def test_ascconv_xa_tag():
    ds = with_private(siemens(), 0x00210010, "SIEMENS MR SDS 01", 0x00211019, "OB", ascconv("ucCoilCombineMode = 2"))
    assert load_dicom(write(ds))["CoilCombinationMethod"] == "Adaptive Combine"


@pytest.mark.parametrize("series", [b"some bytes without ascconv markers", b""], ids=["no markers", "empty"])
def test_ascconv_absent(series):
    row = load_dicom(write(add_csa(siemens(), series=series)))
    for field in ("CoilCombinationMethod", "AccelerationFactorPE", "NumberOfTemporalPositions", "PulseSequenceDetails"):
        assert field not in row


def test_ascconv_only_for_siemens():
    row = load_dicom(write(add_csa(base(), series=ascconv("ucCoilCombineMode = 1"))))
    assert "CoilCombinationMethod" not in row


def test_ascconv_unknown_coil_mode_and_no_acceleration():
    row = load_dicom(write(add_csa(siemens(), series=ascconv("ucCoilCombineMode = 9", "sPat.lAccelFactPE = 1"))))
    assert row["CoilCombinationMethod"] == "Unknown (9)"
    assert "AccelerationFactorPE" not in row  # 1 is no acceleration


def test_ascconv_product_pcasl():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "sAsl.ulMode = 1",
        'tSequenceFileName = ""%SiemensSeq%\\\\ep2d_pcasl""',
        "sWipMemBlock.adFree[1] = 60.0",
        "sWipMemBlock.adFree[2] = 1800000.0",
    ))))
    assert row["ArterialSpinLabelingType"] == "PCASL"
    assert row["LabelOffset"] == 60.0
    assert row["PostLabelDelay"] == 1.8
    assert row["PulseSequenceDetails"] == "%SiemensSeq%\\\\ep2d_pcasl"


def test_ascconv_pasl():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "sAsl.ulMode = 2",
        'tSequenceFileName = ""%SiemensSeq%\\\\ep2d_pasl""',
        "alTI[0] = 700000",
        "alTI[2] = 1800000",
    ))))
    assert row["ArterialSpinLabelingType"] == "PASL"
    assert row["BolusDuration"] == 0.7
    assert row["InversionTime"] == 1.8
    assert row["LabelingDuration"] == 0.7


def test_ascconv_pasl_by_sequence_name_overrides_mode():
    # tgse_pasl reports mode 4 (as 3D pCASL does): the name wins
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "sAsl.ulMode = 4", 'tSequenceFileName = ""%SiemensSeq%\\\\tgse_pasl""', "alTI[0] = 800000"))))
    assert row["ArterialSpinLabelingType"] == "PASL"
    assert row["BolusDuration"] == 0.8
    assert row["LabelingDuration"] == 0.8


def test_ascconv_vessel_encoded_2d():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "sAsl.ulMode = 2",
        'tSequenceFileName = ""%CustomerSeq%\\\\to_ep2d_VEPCASL""',
        "sWipMemBlock.alFree[4] = 25",
        "sWipMemBlock.alFree[5] = 500",
        "sWipMemBlock.alFree[6] = 100",
        "sWipMemBlock.alFree[10] = 4000",
        "sWipMemBlock.alFree[11] = 1000",
        "sWipMemBlock.alFree[12] = 1500",
        "sWipMemBlock.alFree[31] = 7",  # past the 2D delays
    ))))
    assert row["ArterialSpinLabelingType"] == "PCASL"  # vessel-encoded is pCASL whatever the mode
    assert row["TagRFFlipAngle"] == 25.0
    assert row["TagRFDuration"] == 0.0005
    assert row["TagRFSeparation"] == 0.0001
    assert row["MaximumT1Opt"] == 4.0
    assert row["InitialPostLabelDelay"] == [1.0, 1.5]


def test_ascconv_vessel_encoded_3d():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        'tSequenceFileName = ""%CustomerSeq%\\\\jw_tgse_VEPCASL""',
        "sWipMemBlock.alFree[6] = 30",
        "sWipMemBlock.alFree[7] = 600",
        "sWipMemBlock.alFree[8] = 120",
        "sWipMemBlock.alFree[9] = 3500",
        "sWipMemBlock.alFree[30] = 900",
        "sWipMemBlock.alFree[31] = 1400",
        "sWipMemBlock.alFree[39] = 1",  # past the 3D delays
    ))))
    assert row["ArterialSpinLabelingType"] == "PCASL"
    assert row["TagRFFlipAngle"] == 30.0
    assert row["TagRFDuration"] == 0.0006
    assert row["TagRFSeparation"] == 0.00012
    assert row["MaximumT1Opt"] == 3.5
    assert row["InitialPostLabelDelay"] == [0.9, 1.4]


def test_ascconv_repetitions_do_not_replace_temporal_positions():
    row = load_dicom(write(add_csa(siemens(NumberOfTemporalPositions=5), series=ascconv("lRepetitions = 17"))))
    assert row["NumberOfTemporalPositions"] == 5


def test_ascconv_text_values_are_ignored():
    row = load_dicom(write(add_csa(siemens(), series=ascconv(
        "sAsl.ulMode = 1", 'sWipMemBlock.adFree[1] = "x"', 'lRepetitions = "y"'))))
    assert row["ArterialSpinLabelingType"] == "PCASL"
    assert "LabelOffset" not in row
    assert "NumberOfTemporalPositions" not in row


# --------------------------------------------------------------------------
# ASL fields from the CSA header and from names
# --------------------------------------------------------------------------

def test_labeling_duration_from_tag_duration():
    row = load_dicom(write(add_csa(siemens(), {"TagDuration": ("FD", ["1.5"])})))
    assert row["LabelingDuration"] == 1.5


def test_labeling_duration_from_rf_blocks():
    row = load_dicom(write(add_csa(siemens(), {"NumRFBlocks": ("IS", ["20"]), "RFGap": ("FD", ["0.001"])})))
    assert row["NumRFBlocks"] == 20.0
    assert row["LabelingDuration"] == 0.02


def test_labeling_duration_rf_blocks_not_numbers():
    row = load_dicom(write(add_csa(siemens(), {"NumRFBlocks": ("LO", ["x"]), "RFGap": ("LO", ["y"])})))
    assert row["NumRFBlocks"] == "x"
    assert "LabelingDuration" not in row


def test_pasl_bolus_is_labeling_duration():
    row = load_dicom(write(add_csa(siemens(SeriesDescription="pasl_scan"), {"BolusDuration": ("FD", ["0.7"])})))
    assert row["ArterialSpinLabelingType"] == "PASL"
    assert row["LabelingDuration"] == 0.7


def test_pcasl_from_parameters_on_asl_scan():
    row = load_dicom(write(add_csa(siemens(ImageType=["ORIGINAL", "ASL"]), {"RFGap": ("FD", ["0.001"])})))
    assert row["ArterialSpinLabelingType"] == "PCASL"


def test_pasl_from_parameters_on_perfusion_scan():
    ds = siemens(ImageType=["ORIGINAL", "PERFUSION"], InversionTime=1800)
    row = load_dicom(write(add_csa(ds, {"BolusDuration": ("FD", ["0.7"])})))
    assert row["ArterialSpinLabelingType"] == "PASL"
    assert row["LabelingDuration"] == 0.7


def test_pasl_parameters_need_inversion_time():
    ds = siemens(ImageType=["ORIGINAL", "PERFUSION"])
    row = load_dicom(write(add_csa(ds, {"BolusDuration": ("FD", ["0.7"])})))
    assert "ArterialSpinLabelingType" not in row


@pytest.mark.parametrize("kw,expected", [
    ({"ImageType": ["ORIGINAL", "PRIMARY", "ASL"], "ProtocolName": "my_pcasl_scan"}, "PCASL"),
    ({"SeriesDescription": "ep2d_pasl_run"}, "PASL"),
    ({"SeriesDescription": "some_casl_thing"}, "CASL"),
])
def test_asl_type_from_names(kw, expected):
    assert load_dicom(write(base(**kw)))["ArterialSpinLabelingType"] == expected


def test_single_valued_image_type():
    row = load_dicom(write(base(ImageType="PERFUSION")))
    assert row["ImageType"] == "PERFUSION"
    assert "ArterialSpinLabelingType" not in row


def test_philips_trigger_time_is_not_post_label_delay():
    # PostLabelDelay comes from a TriggerDelayTime field, which the DICOM
    # dictionary does not have; TriggerTime is a different element.
    row = load_dicom(write(base(Manufacturer="Philips", TriggerTime=1800)))
    assert row["TriggerTime"] == 1800.0
    assert "PostLabelDelay" not in row


# --------------------------------------------------------------------------
# Coil type, GE image type, Siemens XA phase-encoding polarity
# --------------------------------------------------------------------------

@pytest.mark.parametrize("coil,expected", [
    ("HC1-6", "Combined"),     # range of elements
    ("H15", "Uncombined"),     # one element
    ("HEA;HEP", "Combined"),   # several groups
    ("HEA", "Combined"),       # no element number
])
def test_coil_type_from_private_tag(coil, expected):
    ds = with_private(base(), 0x00510010, "SIEMENS MR HEADER", 0x0051100F, "LO", coil)
    row = load_dicom(write(ds))
    assert row["(0051,100F)"] == coil
    assert row["CoilType"] == expected


@pytest.mark.parametrize("names,expected", [(("H1", "H2"), "Combined"), (("H1",), "Uncombined"), ((), None)])
def test_coil_type_from_element_count(names, expected):
    rows = load_dicom(write(enhanced(frames=2, coil_names=names)))
    assert isinstance(rows, list) and len(rows) == 2
    for row in rows:
        assert row["MultiCoilElementCount"] == len(names)
        assert row.get("CoilType") == expected


@pytest.mark.parametrize("image_type,value,expected", [
    (["ORIGINAL", "PRIMARY"], 1, ["ORIGINAL", "PRIMARY", "P"]),
    (None, 0, ["M"]),
    ("DERIVED", 2, ["DERIVED", "REAL"]),
    (["ORIGINAL"], 3, ["ORIGINAL", "IMAGINARY"]),
])
def test_ge_image_type(image_type, value, expected):
    ds = base()
    if image_type is None:
        del ds.ImageType
    else:
        ds.ImageType = image_type
    ds = with_private(ds, 0x00430010, "GEMS_PARM_01", 0x0043102F, "SS", value)
    row = load_dicom(write(ds))
    assert row["(0043,102F)"] == value
    assert row["ImageType"] == expected


def test_siemens_xa_phase_encoding_polarity():
    ds = with_private(base(), 0x00210010, "SIEMENS MR SDS 01", 0x0021111C, "IS", "1")
    assert load_dicom(write(ds))["PhaseEncodingDirectionPositive"] == 1


def test_siemens_xa_phase_encoding_not_a_number():
    ds = with_private(base(), 0x00210010, "SIEMENS MR SDS 01", 0x0021111C, "SH", "notanumber")
    row = load_dicom(write(ds))
    assert row["(0021,111C)"] == "notanumber"
    assert "PhaseEncodingDirectionPositive" not in row


# --------------------------------------------------------------------------
# AcquisitionPlane
# --------------------------------------------------------------------------

@pytest.mark.parametrize("iop,expected", [
    ([1, 0, 0, 0, 1, 0], "axial"),
    ([0, 1, 0, 0, 0, 1], "sagittal"),
    ([1, 0, 0, 0, 0, 1], "coronal"),
    ([1, 0, 0], "Unknown"),   # wrong length
    (None, "Unknown"),        # empty element
])
def test_acquisition_plane(iop, expected):
    assert load_dicom(write(base(ImageOrientationPatient=iop)))["AcquisitionPlane"] == expected


def test_no_acquisition_plane_without_orientation():
    ds = base()
    del ds.ImageOrientationPatient
    assert "AcquisitionPlane" not in load_dicom(write(ds))


# --------------------------------------------------------------------------
# load_dicom: sources and errors
# --------------------------------------------------------------------------

def test_load_dicom_from_path_and_bytes(tmp_path):
    data = write(base(SeriesDescription="T1w", PatientName="Test^Patient"))
    path = tmp_path / "a.dcm"
    path.write_bytes(data)
    for source in (str(path), path, data, bytearray(data), memoryview(data)):
        row = load_dicom(source)
        assert row["SeriesDescription"] == "T1w"
        assert row["PatientName"] == "Test^Patient"
        assert "DICOM_Path" not in row


def test_load_dicom_missing_file_raises(tmp_path):
    with pytest.raises(ValueError):
        load_dicom(str(tmp_path / "does_not_exist.dcm"))


def test_load_dicom_not_dicom_raises():
    with pytest.raises(ValueError, match="DICM"):
        load_dicom(b"just some text\n" * 20)


def test_sequences_flattened_and_numbers_rounded():
    # Values inside sequences go into the row under their own keyword (the
    # first item's value when several items have it); numbers are rounded to
    # 5 decimals.
    ds = base(SliceThickness="1.123456789", ImagingFrequency=123.2500049)
    code = Dataset()
    code.CodeValue = "T-A0100"
    code.CodeMeaning = "Brain"
    ds.AnatomicRegionSequence = Sequence([code])
    refs = []
    for uid in ("1.2.3", "1.2.4"):
        ref = Dataset()
        ref.ReferencedSOPInstanceUID = uid
        refs.append(ref)
    ds.ReferencedImageSequence = Sequence(refs)
    row = load_dicom(write(ds))
    assert row["CodeValue"] == "T-A0100"
    assert row["CodeMeaning"] == "Brain"
    assert row["ReferencedSOPInstanceUID"] == "1.2.3"
    assert "AnatomicRegionSequence" not in row and "ReferencedImageSequence" not in row
    assert row["SliceThickness"] == 1.12346
    assert row["ImagingFrequency"] == 123.25
    assert row["PixelSpacing"] == [0.97656, 0.97656]


def test_enhanced_frames():
    rows = load_dicom(write(enhanced()))
    assert [r["FrameIndex"] for r in rows] == [0, 1, 2]
    assert [r["EchoTime"] for r in rows] == [5.0, 10.0, 15.0]
    assert [r["ImagePositionPatient"] for r in rows] == [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, 2.0]]
    for r in rows:
        # shared groups in every frame
        assert r["ReceiveCoilName"] == "32Ch Head"
        assert r["MultiCoilElementNames"] == ["H1", "H2"]
        # FrameType -> ImageType, FrameAcquisitionDateTime -> AcquisitionDateTime split
        assert r["ImageType"] == ["ORIGINAL", "PRIMARY", "M", "NONE"]
        assert r["AcquisitionDateTime"] == "20240102030405.123"
        assert r["AcquisitionDate"] == "20240102"
        assert r["AcquisitionTime"] == "030405.123"
        assert "PerFrameFunctionalGroupsSequence" not in r


def item(**values) -> Sequence:
    ds = Dataset()
    for name, value in values.items():
        setattr(ds, name, value)
    return Sequence([ds])


def enhanced_with_shared(frames=2, **groups):
    ds = enhanced(frames=frames)
    for name, group in groups.items():
        setattr(ds.SharedFunctionalGroupsSequence[0], name, group)
    return ds


def test_enhanced_shared_groups_are_in_every_frame():
    # Siemens XA files hold the parameters that no frame changes in the shared groups
    ds = enhanced_with_shared(
        MRTimingAndRelatedParametersSequence=item(RepetitionTime=2300.0, FlipAngle=8.0),
        PixelMeasuresSequence=item(PixelSpacing=[0.5, 0.5], SliceThickness=1.2),
    )
    del ds.RepetitionTime, ds.FlipAngle, ds.PixelSpacing
    rows = load_dicom(write(ds))
    assert [(r["RepetitionTime"], r["FlipAngle"], r["SliceThickness"], r["PixelSpacing"]) for r in rows] == [
        (2300.0, 8.0, 1.2, [0.5, 0.5])] * 2
    # what a frame has itself is still its own, and the coil keeps its columns
    assert [r["EchoTime"] for r in rows] == [5.0, 10.0]
    assert rows[0]["MultiCoilElementNames"] == ["H1", "H2"]
    assert "MultiCoilElementName" not in rows[0]


def test_enhanced_shared_values_fill_only_what_is_missing_or_empty():
    direction = item(DiffusionGradientOrientation=[1.0, 0.0, 0.0])
    ds = enhanced_with_shared(
        MRTimingAndRelatedParametersSequence=item(RepetitionTime=2300.0, FlipAngle=8.0),
        MRDiffusionSequence=item(DiffusionGradientDirectionSequence=direction),
    )
    ds.RepetitionTime = None  # an empty element
    ds.DiffusionGradientOrientation = None
    ds.FlipAngle = 12.0
    [row, _] = load_dicom(write(ds))
    assert (row["RepetitionTime"], row["FlipAngle"]) == (2300.0, 12.0)
    assert row["DiffusionGradientOrientation"] == [1.0, 0.0, 0.0]


def test_enhanced_shared_empty_elements_give_no_columns():
    no_value = item(SpecificAbsorptionRateValue=None)
    ds = enhanced_with_shared(
        MRTimingAndRelatedParametersSequence=item(
            GradientEchoTrainLength=None, SpecificAbsorptionRateSequence=Sequence([*no_value, *no_value])),
        MRDiffusionSequence=item(DiffusionGradientDirectionSequence=item(DiffusionGradientOrientation=None)),
    )
    [row, _] = load_dicom(write(ds))
    assert not {"GradientEchoTrainLength", "SpecificAbsorptionRateValue"} & set(row)
    assert not [c for c in row if c.startswith("DiffusionGradientDirectionSequence")]


def test_enhanced_text_none_is_a_value():
    def code(meaning):
        return item(CodeValue="1", CodingSchemeDesignator="SCT", CodeMeaning=meaning)
    ds = enhanced_with_shared(
        RealWorldValueMappingSequence=item(LUTLabel="None", MeasurementUnitsCodeSequence=code("None")),
        FrameAnatomySequence=item(AnatomicRegionSequence=code("Brain")),
    )
    for frame in ds.PerFrameFunctionalGroupsSequence:
        frame.MRArterialSpinLabelingSequence = item(ASLSlabSequence=item(AnatomicRegionSequence=code("None")))
    [row, _] = load_dicom(write(ds))
    assert (row["LUTLabel"], row["MeasurementUnitsCodeSequence_CodeMeaning"]) == ("None", "None")
    assert (row["CodeMeaning"], row["AnatomicRegionSequence_CodeMeaning"]) == ("None", "Brain")


def test_enhanced_group_that_may_not_be_shared_is_left_out():
    ds = enhanced_with_shared(
        PlaneOrientationSequence=item(ImageOrientationPatient=[1, 0, 0, 0, 1, 0]),  # axial
        FrameContentSequence=item(FrameAcquisitionDateTime="20230303010203"),
    )
    ds.AcquisitionDateTime = "20241103"
    del ds.ImageOrientationPatient
    first, second = ds.PerFrameFunctionalGroupsSequence
    for frame in (first, second):
        for name in ("PlaneOrientationSequence", "FrameContentSequence"):
            if name in frame:
                del frame[name]
    second.PlaneOrientationSequence = item(ImageOrientationPatient=[0, 1, 0, 0, 0, 1])
    rows = load_dicom(write(ds))
    assert [r["AcquisitionPlane"] for r in rows] == ["sagittal", "sagittal"]
    assert [(r["AcquisitionDate"], r["AcquisitionTime"]) for r in rows] == [("20241103", None)] * 2


def test_enhanced_shared_group_of_several_items_is_left_out():
    mappings = [*item(LUTLabel="T1", RealWorldValueFirstValueMapped=0), *item(LUTLabel="T2", RealWorldValueSlope=3.0)]
    ds = enhanced_with_shared(RealWorldValueMappingSequence=Sequence(mappings))
    [row, _] = load_dicom(write(ds))
    assert "LUTLabel" not in row
    assert "RealWorldValueSlope" not in row


def test_enhanced_shared_additional_xray_source_does_not_replace_the_first():
    ds = enhanced_with_shared(
        CTExposureSequence=item(XRayTubeCurrentInmA=200.0),
        CTXRayDetailsSequence=item(KVP=120.0),
        CTAdditionalXRaySourceSequence=item(KVP=80.0, XRayTubeCurrentInmA=300.0),
    )
    [row, _] = load_dicom(write(ds))
    assert (row["KVP"], row["XRayTubeCurrentInmA"]) == (120.0, 200.0)


def test_enhanced_shared_code_is_named_after_its_sequence():
    units = item(CodeValue="ms", CodingSchemeDesignator="UCUM", CodeMeaning="milliseconds")
    ds = enhanced_with_shared(RealWorldValueMappingSequence=item(MeasurementUnitsCodeSequence=units))
    [row, _] = load_dicom(write(ds))
    assert row["MeasurementUnitsCodeSequence_CodeValue"] == "ms"
    assert "CodeValue" not in row


def test_enhanced_shared_nested_values_leave_the_frames_columns():
    # the anatomy of the whole image is shared, that of the ASL slab is the frame's
    def region(meaning):
        return item(CodeValue="1", CodingSchemeDesignator="SCT", CodeMeaning=meaning)
    ds = enhanced_with_shared(FrameAnatomySequence=item(AnatomicRegionSequence=region("Brain")))
    for frame in ds.PerFrameFunctionalGroupsSequence:
        frame.MRArterialSpinLabelingSequence = item(ASLSlabSequence=item(AnatomicRegionSequence=region("Neck")))
    [row, _] = load_dicom(write(ds))
    assert row["CodeMeaning"] == "Neck"
    assert row["AnatomicRegionSequence_CodeMeaning"] == "Brain"


def test_enhanced_shared_region_does_not_mix_with_its_modifier():
    region = item(URNCodeValue="http://snomed.info/id/12738006", CodeMeaning="Brain")
    region[0].AnatomicRegionModifierSequence = item(
        CodeValue="264217000", CodingSchemeDesignator="SCT", CodeMeaning="Superior")
    slab = item(AnatomicRegionSequence=region)
    for groups in (
        {"FrameAnatomySequence": item(AnatomicRegionSequence=region)},
        {"MRArterialSpinLabelingSequence": item(ASLSlabSequence=slab)},  # a level deeper
    ):
        [row, _] = load_dicom(write(enhanced_with_shared(**groups)))
        assert (row["CodeMeaning"], row["URNCodeValue"]) == ("Brain", "http://snomed.info/id/12738006")
        assert "CodeValue" not in row  # only the modifier has one


def test_enhanced_unreadable_shared_group_is_left_out():
    ds = enhanced_with_shared(
        MRTimingAndRelatedParametersSequence=item(RepetitionTime=2300.0),
        MRAveragesSequence=item(NumberOfAverages=1.0),
        MRFOVGeometrySequence=item(PercentSampling=77.0, MRAcquisitionFrequencyEncodingSteps=256),
    )
    del ds.RepetitionTime
    data = write(ds)
    steps = data.index(b"\x18\x00\x58\x90US\x02\x00")
    broken = data[:steps + 4] + b"FD" + data[steps + 6:]  # an 8-byte type in 2 bytes
    [row, _] = load_dicom(broken)
    assert (row["RepetitionTime"], row["NumberOfAverages"]) == (2300.0, 1.0)
    assert "PercentSampling" not in row


def test_enhanced_acquisition_date_time_split():
    # a date-time without a time gives no AcquisitionTime
    ds = enhanced(frames=1)
    ds.PerFrameFunctionalGroupsSequence[0].FrameContentSequence[0].FrameAcquisitionDateTime = "20250101"
    [row] = load_dicom(write(ds))
    assert row["AcquisitionDate"] == "20250101"
    assert row["AcquisitionTime"] is None
    # date and time already in the file are kept
    ds = enhanced(frames=1)
    ds.AcquisitionDate = "19990101"
    ds.AcquisitionTime = "010101"
    [row] = load_dicom(write(ds))
    assert row["AcquisitionDateTime"] == "20240102030405.123"
    assert row["AcquisitionDate"] == "19990101"
    assert row["AcquisitionTime"] == "010101"


def test_enhanced_effective_echo_time_becomes_echo_time():
    # the frame's EffectiveEchoTime replaces a top-level EchoTime ...
    ds = enhanced(frames=1)
    ds.EchoTime = 3.0
    [row] = load_dicom(write(ds))
    assert row["EchoTime"] == 5.0
    assert "EffectiveEchoTime" not in row
    # ... unless it is empty
    ds.PerFrameFunctionalGroupsSequence[0].MREchoSequence[0].EffectiveEchoTime = None
    [row] = load_dicom(write(ds))
    assert row["EchoTime"] == 3.0
    assert "EffectiveEchoTime" not in row


# --------------------------------------------------------------------------
# Character sets and numbers (read as Python reads them)
# --------------------------------------------------------------------------

def raw_file(*elements, ts=ExplicitVRLittleEndian):
    return file_meta(ts) + raw_dataset(*elements)


def with_charset(charset, description: bytes):
    return raw_file(
        (0x00080005, "CS", charset), *BASIC_ELEMENTS[:4],
        (0x0008103E, "LO", description), (0x00200013, "IS", "1"),
    )


def test_unicode_decimal_digits():
    data = raw_file(
        (0x00080005, "CS", "ISO_IR 192"), *BASIC_ELEMENTS[:5],
        (0x00180081, "DS", (ARABIC_INDIC[2] + "." + ARABIC_INDIC[5]).encode()),
        BASIC_ELEMENTS[5],
        (0x00200013, "IS", (" " + ARABIC_INDIC[1] + ARABIC_INDIC[2]).encode()),
        (0x00204000, "LT", ("Unaliased MB" + ARABIC_INDIC[3] + "/PE3").encode()),
    )
    row = load_dicom(data)
    # the DS text is kept as written (pydicom does not convert it)
    assert row["EchoTime"] == ARABIC_INDIC[2] + "." + ARABIC_INDIC[5]
    assert row["ImageComments"] == "Unaliased MB٣/PE3"
    # MB<digits> as Python's \d and int() read them
    assert row["MultibandFactor"] == 3
    assert row["MultibandAccelerationFactor"] == 3
    assert row["ParallelReductionFactorOutOfPlane"] == 3
    # InstanceNumber as int() reads it in a session
    df = load_dicom_session(dicom_bytes={"digits.dcm": data})
    assert df["InstanceNumber"].tolist() == [12]


def test_unicode_digits_in_protocol_name():
    data = raw_file(
        (0x00080005, "CS", "ISO_IR 192"), *BASIC_ELEMENTS[:5],
        (0x00181030, "LO", ("rest_mb" + ARABIC_INDIC[4]).encode()), (0x00200013, "IS", "1"),
    )
    row = load_dicom(data)
    assert row["ProtocolName"] == "rest_mb٤"
    assert row["MultibandFactor"] == 4


@pytest.mark.parametrize("text,expected", [
    (" " + ARABIC_INDIC[1], 1),   # int(" ١") == 1
    ("²", None),             # superscript two is numeric but not a decimal digit
])
def test_unicode_digits_in_xa_phase_encoding(text, expected):
    data = raw_file(
        (0x00080005, "CS", "ISO_IR 192"), *BASIC_ELEMENTS,
        (0x00210010, "LO", "SIEMENS MR SDS 01"), (0x0021111C, "SH", text.encode()),
    )
    row = load_dicom(data)
    assert row["(0021,111C)"] == text
    assert row.get("PhaseEncodingDirectionPositive") == expected


@pytest.mark.parametrize("charset,raw", [
    ("latin-1", b"T\xeate"),          # a Python codec name, not a DICOM term
    ("utf-8", "Tête".encode()),
    ("NOT_A_CHARSET", b"T\xeate"),    # unknown: the default encoding
])
def test_python_codec_names_and_unknown_terms(charset, raw):
    row = load_dicom(with_charset(charset, raw))
    assert row["SpecificCharacterSet"] == charset
    assert row["SeriesDescription"] == "Tête"


@pytest.mark.parametrize("charset,codec,raw", [
    ("GB18030", "gb18030", "中文".encode("gb18030") + b"\xff" + "字".encode("gb18030")),
    ("GBK", "gbk", "中文".encode("gbk") + b"\x81"),
])
def test_undecodable_text_gets_replacement_characters(charset, codec, raw):
    row = load_dicom(with_charset(charset, raw))
    assert row["SeriesDescription"] == raw.decode(codec, "replace")
    assert "�" in row["SeriesDescription"]


EXPECTED_BASIC = {
    "SOPClassUID": "1.2.840.10008.5.1.4.1.1.4",
    "SOPInstanceUID": "1.2.3.4.5",
    "Modality": "MR",
    "Manufacturer": "ACME",
    "SeriesDescription": "raw series",
    "ProtocolName": "raw_protocol",
    "InstanceNumber": 7,
}


@pytest.mark.parametrize("ts", [ExplicitVRLittleEndian, ImplicitVRLittleEndian])
def test_implicit_vr_file_meta(ts):
    if ts == ImplicitVRLittleEndian:
        body = b"".join(implicit_le(tag, value.encode()) for tag, _, value in BASIC_ELEMENTS)
    else:
        body = raw_dataset(*BASIC_ELEMENTS)
    assert load_dicom(file_meta(ts, implicit=True) + body) == EXPECTED_BASIC


def undefined_length(group, elem, vr, value):
    return (struct.pack("<HH2sHI", group, elem, vr, 0, 0xFFFFFFFF) + value
            + struct.pack("<HHI", 0xFFFE, 0xE0DD, 0))


PIXELS = struct.pack("<HH2sHI", 0x7FE0, 0x0010, b"OW", 0, 4) + b"\0\0\0\0"


def test_undefined_length_values_before_pixel_data():
    head = file_meta(ExplicitVRLittleEndian) + raw_dataset(*BASIC_ELEMENTS[:4], (0x00090010, "LO", "ACME 1.0"))
    tail = raw_dataset(*BASIC_ELEMENTS[4:]) + PIXELS
    # bytes (OB) are left out of the row; text (UT) is read up to the delimiter
    row = load_dicom(head + undefined_length(0x0009, 0x1010, b"OB", b"\x01\x02\x03\x04") + tail)
    assert row == {**EXPECTED_BASIC, "(0009,0010)": "ACME 1.0"}
    row = load_dicom(head + undefined_length(0x0009, 0x1011, b"UT", b"abcd") + tail)
    assert row["(0009,1011)"] == "abcd"
    assert row["ProtocolName"] == "raw_protocol" and row["InstanceNumber"] == 7


def test_command_set_elements_are_not_supported(caplog):
    command_group_length = struct.pack("<HHI", 0x0000, 0x0000, 4) + struct.pack("<I", 0)
    data = (file_meta(ImplicitVRLittleEndian) + command_group_length
            + b"".join(implicit_le(tag, value.encode()) for tag, _, value in BASIC_ELEMENTS))
    with pytest.raises(ValueError, match=r"^not supported: command set \(0000,xxxx\) elements$"):
        load_dicom(data)
    df, reasons = session_skip_reasons(caplog, {"cmd.dcm": data, "ok.dcm": write(base())})
    assert reasons == {"cmd.dcm": "not supported: command set (0000,xxxx) elements"}
    assert list(df["DICOM_Path"]) == ["ok.dcm"]


# --------------------------------------------------------------------------
# Session loaders
# --------------------------------------------------------------------------

def test_load_dicom_session_from_dir(tmp_path):
    for i in range(3):
        (tmp_path / f"f{i}.dcm").write_bytes(write(base(InstanceNumber=i + 1, SeriesDescription="T1w")))
    df = load_dicom_session(session_dir=str(tmp_path))
    assert isinstance(df, pd.DataFrame)
    assert len(df) == 3
    assert sorted(df["InstanceNumber"]) == [1, 2, 3]
    assert set(df["DICOM_Path"]) == {str(tmp_path / f"f{i}.dcm") for i in range(3)}


def test_load_dicom_session_from_bytes():
    df = load_dicom_session(dicom_bytes={"x.dcm": write(base(SeriesDescription="T1w"))})
    assert len(df) == 1
    assert df["DICOM_Path"].tolist() == ["x.dcm"]


def test_instance_number_text_is_an_int():
    df = load_dicom_session(dicom_bytes={"x.dcm": write(base(InstanceNumber="5"))})
    assert df["InstanceNumber"].tolist() == [5]


def test_async_load_dicom_session_with_progress(tmp_path):
    for i in range(2):
        (tmp_path / f"p{i}.dcm").write_bytes(write(base(InstanceNumber=i + 1)))
    progress = []
    df = asyncio.run(async_load_dicom_session(session_dir=str(tmp_path), progress_function=progress.append))
    assert len(df) == 2
    assert progress == [100]


def test_load_dicom_session_inside_running_loop():
    # As in Jupyter: the load runs in a worker thread.
    async def run():
        return load_dicom_session(dicom_bytes={"x.dcm": write(base())})
    assert len(asyncio.run(run())) == 1


@pytest.mark.parametrize("from_bytes", [False, True])
def test_load_dicom_session_skips_non_dicom(tmp_path, caplog, from_bytes):
    for i in range(5):
        (tmp_path / f"f{i}.dcm").write_bytes(write(base(InstanceNumber=i + 1)))
    (tmp_path / "README.txt").write_text("not a DICOM file")
    no_modality = base()
    del no_modality.Modality
    (tmp_path / "nomod.dcm").write_bytes(write(no_modality))
    with caplog.at_level(logging.ERROR, logger="dicompare.io.dicom"):
        if from_bytes:
            df = load_dicom_session(dicom_bytes={p.name: p.read_bytes() for p in sorted(tmp_path.iterdir())})
        else:
            df = load_dicom_session(session_dir=str(tmp_path))
    assert len(df) == 5
    paths = df["DICOM_Path"].astype(str)
    assert not paths.str.contains("README").any()
    assert not paths.str.contains("nomod").any()
    messages = "\n".join(r.getMessage() for r in caplog.records)
    assert "README.txt" in messages
    assert "File lacks required Modality field" in messages


def test_async_load_dicom_session_requires_source():
    with pytest.raises(ValueError, match="Either session_dir or dicom_bytes"):
        asyncio.run(async_load_dicom_session())


def test_load_dicom_session_enhanced_flatten():
    # An enhanced file gives one row per frame
    df = load_dicom_session(dicom_bytes={"enh.dcm": write(enhanced())})
    assert len(df) == 3
    assert sorted(df["FrameIndex"]) == [0, 1, 2]


def test_load_dicom_session_show_progress(tmp_path):
    (tmp_path / "prog.dcm").write_bytes(write(base()))
    df = load_dicom_session(session_dir=str(tmp_path), show_progress=True)
    assert len(df) == 1


# --------------------------------------------------------------------------
# load_nifti_session
# --------------------------------------------------------------------------

def _write_nifti(path, shape=(2, 2, 2)):
    import nibabel as nib
    data = np.zeros(shape, dtype=np.int16)
    nib.save(nib.Nifti1Image(data, np.eye(4)), str(path))


def test_load_nifti_session_basic(tmp_path):
    nii = tmp_path / "sub-01_task-rest_bold.nii"
    _write_nifti(nii)
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=None)
    assert "NIfTI_Path" in df.columns
    # BIDS tag extraction
    vals = df.reset_index(drop=True).iloc[0].to_dict()
    assert vals["sub"] == "01"
    assert vals["suffix"] == "bold"


def test_load_nifti_session_with_json(tmp_path):
    nii = tmp_path / "sub-02_T1w.nii"
    _write_nifti(nii)
    json_path = tmp_path / "sub-02_T1w.json"
    json_path.write_text('{"EchoTime": 0.003}')
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=None)
    row = df.reset_index(drop=True).iloc[0].to_dict()
    assert row["EchoTime"] == 0.003
    assert row["JSON_Path"] == str(json_path)


def test_load_nifti_session_4d(tmp_path):
    nii = tmp_path / "sub-03_bold.nii"
    _write_nifti(nii, shape=(2, 2, 2, 3))
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=None)
    # 4D -> one row per volume
    assert len(df) == 3
    vol_indices = sorted(df["Volume_Index"].tolist())
    assert vol_indices == [0, 1, 2]


def test_load_nifti_session_no_files_raises(tmp_path):
    with pytest.raises(ValueError, match="No NIfTI files found"):
        load_nifti_session(session_dir=str(tmp_path))


def test_load_nifti_session_unavailable_acq_field(tmp_path):
    nii = tmp_path / "plain.nii"
    _write_nifti(nii)
    # acquisition field doesn't exist as a column -> no grouping, no error
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=["NotAColumn"])
    assert len(df) == 1


def test_load_nifti_session_groupby(tmp_path):
    # Two files with a shared BIDS 'sub' key exercise the groupby branch.
    _write_nifti(tmp_path / "sub-01_T1w.nii")
    _write_nifti(tmp_path / "sub-02_T1w.nii")
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=["sub"])
    assert len(df) == 2


def test_load_nifti_session_show_progress(tmp_path):
    _write_nifti(tmp_path / "sub-01_T1w.nii")
    df = load_nifti_session(session_dir=str(tmp_path), acquisition_fields=None,
                            show_progress=True)
    assert len(df) == 1
