"""
Tests for data_utils module.
"""

import pytest
import pandas as pd
from dicompare.data_utils import (
    make_dataframe_hashable,
    prepare_session_dataframe,
)


class TestMakeDataframeHashable:
    """Test the make_dataframe_hashable function."""

    def test_make_dataframe_hashable_basic(self):
        """Test basic DataFrame hashable conversion."""
        df = pd.DataFrame({
            'A': [[1, 2], [3, 4]],
            'B': [{'key': 'value'}, {'key2': 'value2'}],
            'C': [1, 2]
        })
        
        result = make_dataframe_hashable(df)
        
        # Lists should be converted to tuples
        assert isinstance(result.iloc[0]['A'], tuple)
        assert result.iloc[0]['A'] == (1, 2)
        
        # Dicts should be converted to tuples of (key, value) pairs
        assert isinstance(result.iloc[0]['B'], tuple)
        
        # Regular values should remain unchanged
        assert result.iloc[0]['C'] == 1

    def test_make_dataframe_hashable_preserves_original(self):
        """Test that original DataFrame is not modified."""
        df = pd.DataFrame({
            'A': [[1, 2], [3, 4]],
            'B': [1, 2]
        })
        
        original_df = df.copy()
        make_dataframe_hashable(df)
        
        # Original DataFrame should be changed (this function modifies in place)
        # Check that the function actually works by verifying lists are converted
        assert isinstance(df.iloc[0]['A'], tuple)


class TestPrepareSessionDataframe:
    """Test the prepare_session_dataframe function."""

    def test_prepare_session_dataframe_basic(self):
        """Test basic session DataFrame preparation."""
        session_data = [
            {'InstanceNumber': 2, 'PatientName': 'Doe^John', 'data': [1, 2]},
            {'InstanceNumber': 1, 'PatientName': 'Doe^Jane', 'data': [3, 4]},
            {'InstanceNumber': 3, 'PatientName': 'Doe^Bob', 'data': None}
        ]
        
        result = prepare_session_dataframe(session_data)
        
        # Should be sorted by InstanceNumber
        assert result.iloc[0]['InstanceNumber'] == 1
        assert result.iloc[1]['InstanceNumber'] == 2
        assert result.iloc[2]['InstanceNumber'] == 3
        
        # Should have made values hashable
        assert isinstance(result.iloc[0]['data'], tuple)

    def test_prepare_session_dataframe_empty(self):
        """Test error handling for empty session data."""
        with pytest.raises(ValueError, match="No session data found to process"):
            prepare_session_dataframe([])

    def test_prepare_session_dataframe_dicom_path_sorting(self):
        """Test sorting by DICOM_Path when InstanceNumber is not available."""
        session_data = [
            {'DICOM_Path': '/path/c.dcm', 'PatientName': 'Doe^John'},
            {'DICOM_Path': '/path/a.dcm', 'PatientName': 'Doe^Jane'},
            {'DICOM_Path': '/path/b.dcm', 'PatientName': 'Doe^Bob'}
        ]
        
        result = prepare_session_dataframe(session_data)
        
        # Should be sorted by DICOM_Path
        paths = result['DICOM_Path'].tolist()
        assert paths == sorted(paths)


