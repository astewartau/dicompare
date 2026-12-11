"""
Data processing utilities for dicompare operations.

The session DataFrame: rows from the reader made hashable and sorted.
"""

import pandas as pd
from typing import Any, Dict, List
from .utils import make_hashable


def make_dataframe_hashable(df: pd.DataFrame) -> pd.DataFrame:
    """
    Apply make_hashable to all columns in a DataFrame.
    
    Args:
        df: DataFrame to process
        
    Returns:
        DataFrame with all values made hashable
    """
    for col in df.columns:
        # Numbers and booleans are hashable already (apply would give them back
        # unchanged, with the same dtype), so only other columns are converted.
        column = df[col]
        if isinstance(column, pd.Series) and column.dtype.kind in "iufb":
            continue
        df[col] = df[col].apply(make_hashable)
    return df


def prepare_session_dataframe(session_data: List[Dict[str, Any]]) -> pd.DataFrame:
    """
    Create and prepare a session DataFrame from raw data.
    
    Args:
        session_data: List of dictionaries containing session data
        
    Returns:
        Prepared and sorted DataFrame
    """
    if not session_data:
        raise ValueError("No session data found to process.")
    
    # Create DataFrame
    session_df = pd.DataFrame(session_data)
    
    # Make all values hashable
    session_df = make_dataframe_hashable(session_df)
    
    # Drop empty columns
    session_df.dropna(axis=1, how="all", inplace=True)
    
    # Sort by InstanceNumber or DICOM_Path
    if "InstanceNumber" in session_df.columns:
        session_df.sort_values("InstanceNumber", inplace=True)
    elif "DICOM_Path" in session_df.columns:
        session_df.sort_values("DICOM_Path", inplace=True)

    return session_df
