"""
Processing module for dicompare.

This module provides parallel processing and progress tracking utilities
for efficient data processing operations.
"""

from .parallel_utils import (
    process_items_parallel,
    process_items_in_processes,
)

from .progress_utils import (
    ProgressTracker,
    track_iteration
)

__all__ = [
    # Parallel processing
    'process_items_parallel',
    'process_items_in_processes',

    # Progress tracking
    'ProgressTracker',
    'track_iteration'
]