"""
Tests for multiband factor extraction from the ImageComments field (CMRR
convention) and the ProtocolName, as read from DICOM files.
"""
from dicompare.io import load_dicom
from .dicom_bytes import base, write


def read(**kw):
    return load_dicom(write(base(**kw)))


class TestMultibandExtraction:
    """Test multiband factor extraction from ImageComments and ProtocolName."""

    def test_extract_from_image_comments_unaliased_mb3(self):
        """Test extraction from ImageComments 'Unaliased MB3/PE3 SENSE1'."""
        metadata = read(ImageComments="Unaliased MB3/PE3 SENSE1")

        assert metadata["MultibandFactor"] == 3
        assert metadata["MultibandAccelerationFactor"] == 3
        assert metadata["ParallelReductionFactorOutOfPlane"] == 3

    def test_extract_from_image_comments_with_leakblock(self):
        """Test extraction from ImageComments with LeakBlock notation."""
        metadata = read(ImageComments="Unaliased MB4/PE3/LB")

        assert metadata["MultibandFactor"] == 4
        assert metadata["MultibandAccelerationFactor"] == 4

    def test_extract_from_image_comments_mb2(self):
        """Test extraction from ImageComments with MB2."""
        assert read(ImageComments="Unaliased MB2/PE2")["MultibandFactor"] == 2

    def test_extract_from_protocol_name(self):
        """Test extraction from ProtocolName when ImageComments doesn't have MB."""
        assert read(ProtocolName="diff_PA_MPopt_MB3_3b0_lowflip")["MultibandFactor"] == 3

    def test_image_comments_takes_priority_over_protocol_name(self):
        """Test that ImageComments takes priority over ProtocolName."""
        metadata = read(ImageComments="Unaliased MB4/PE3", ProtocolName="diff_MB2_test")

        # Should get MB4 from ImageComments, not MB2 from ProtocolName
        assert metadata["MultibandFactor"] == 4

    def test_fallback_to_protocol_name_when_no_mb_in_comments(self):
        """Test fallback to ProtocolName when ImageComments has no MB pattern."""
        metadata = read(ImageComments="Single-band reference SENSE1", ProtocolName="diff_MB3_test")

        # Should fall back to ProtocolName
        assert metadata["MultibandFactor"] == 3

    def test_no_multiband_info(self):
        """Test that no multiband info adds no multiband fields."""
        metadata = read(ImageComments="Single-band reference SENSE1", ProtocolName="T1_weighted")

        assert "MultibandFactor" not in metadata
        assert "MultibandAccelerationFactor" not in metadata

    def test_case_insensitive_matching(self):
        """Test case-insensitive matching for MB pattern."""
        assert read(ImageComments="Unaliased mb5/PE3")["MultibandFactor"] == 5

    def test_protocol_name_case_insensitive(self):
        """Test case-insensitive matching for ProtocolName."""
        assert read(ProtocolName="diff_Mb6_test")["MultibandFactor"] == 6

    def test_multidigit_multiband_factor(self):
        """Test extraction of multi-digit multiband factors."""
        assert read(ImageComments="Unaliased MB12/PE3")["MultibandFactor"] == 12

    def test_image_comments_needs_word_boundary(self):
        """ImageComments matches MB only at the start of a word; ProtocolName anywhere."""
        assert "MultibandFactor" not in read(ImageComments="xMB3", ProtocolName="T1")
        assert read(ProtocolName="diffmb3")["MultibandFactor"] == 3
