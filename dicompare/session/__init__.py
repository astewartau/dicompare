"""
Grouping a session's images into acquisitions, series and runs.
"""

from .acquisition import assign_acquisition_and_run_numbers

__all__ = ["assign_acquisition_and_run_numbers"]
