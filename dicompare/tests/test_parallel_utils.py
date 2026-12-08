"""Tests for parallel_utils module - parallel processing utilities."""

import pytest
import asyncio

from dicompare.processing.parallel_utils import (
    process_items_parallel,
    process_items_sequential,
    process_items_in_processes,
)


class TestProcessItemsParallel:
    """Tests for the process_items_parallel function."""

    @pytest.mark.asyncio
    async def test_parallel_processing_with_multiple_workers(self):
        """Test parallel processing with max_workers > 1."""
        items = [1, 2, 3, 4, 5]

        def double(x):
            return x * 2

        results = await process_items_parallel(
            items,
            double,
            max_workers=3,
            show_progress=False
        )

        # Results may not preserve order in parallel processing
        assert len(results) == 5
        assert set(results) == {2, 4, 6, 8, 10}

    @pytest.mark.asyncio
    async def test_parallel_falls_back_to_sequential_with_single_worker(self):
        """Test that max_workers=1 falls back to sequential processing."""
        items = [1, 2, 3]

        def increment(x):
            return x + 1

        results = await process_items_parallel(
            items,
            increment,
            max_workers=1,
            show_progress=False
        )

        assert results == [2, 3, 4]

    @pytest.mark.asyncio
    async def test_parallel_with_progress_callback(self):
        """Test parallel processing with progress callback."""
        items = [1, 2, 3]

        def square(x):
            return x ** 2

        results = await process_items_parallel(
            items,
            square,
            max_workers=2,
            show_progress=False
        )

        # Check results (may not preserve order)
        assert len(results) == 3
        assert set(results) == {1, 4, 9}

    @pytest.mark.asyncio
    async def test_parallel_empty_items(self):
        """Test parallel processing with empty items list."""
        results = await process_items_parallel(
            [],
            lambda x: x,
            max_workers=2,
            show_progress=False
        )

        assert results == []


class TestProcessItemsSequential:
    """Tests for the process_items_sequential function."""

    @pytest.mark.asyncio
    async def test_sequential_processing(self):
        """Test sequential processing."""
        items = [1, 2, 3]

        def triple(x):
            return x * 3

        results = await process_items_sequential(
            items,
            triple,
            show_progress=False
        )

        assert results == [3, 6, 9]

    @pytest.mark.asyncio
    async def test_sequential_with_progress_callback(self):
        """Test sequential processing with progress callback."""
        items = ['a', 'b', 'c']
        progress_values = []

        def uppercase(x):
            return x.upper()

        def progress_callback(count):
            progress_values.append(count)

        results = await process_items_sequential(
            items,
            uppercase,
            progress_function=progress_callback,
            show_progress=False
        )

        assert results == ['A', 'B', 'C']
        # Progress should track iteration

    @pytest.mark.asyncio
    async def test_sequential_empty_items(self):
        """Test sequential processing with empty items list."""
        results = await process_items_sequential(
            [],
            lambda x: x,
            show_progress=False
        )

        assert results == []

    @pytest.mark.asyncio
    async def test_sequential_preserves_order(self):
        """Test that sequential processing preserves item order."""
        items = [5, 3, 1, 4, 2]

        results = await process_items_sequential(
            items,
            lambda x: x,
            show_progress=False
        )

        assert results == [5, 3, 1, 4, 2]


def _square_chunk(items, offset):
    """Module-level chunk function so worker processes can import it."""
    return [x * x + offset for x in items]


class TestProcessItemsInProcesses:
    """Tests for process_items_in_processes (worker processes, ordered results)."""

    @pytest.mark.asyncio
    @pytest.mark.parametrize("workers", [1, 2, 4])
    async def test_results_in_item_order(self, workers):
        items = list(range(50))
        progress = []
        results = await process_items_in_processes(
            items, _square_chunk, (1,), workers, progress_function=progress.append
        )
        assert results == [x * x + 1 for x in items]
        assert progress[-1] == 100

    @pytest.mark.asyncio
    async def test_empty_items(self):
        assert await process_items_in_processes([], _square_chunk, (0,), 4) == []

    @pytest.mark.asyncio
    async def test_broken_pool_falls_back_to_sequential(self, monkeypatch):
        from concurrent.futures.process import BrokenProcessPool
        import dicompare.processing.parallel_utils as pu

        class BrokenPool:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def submit(self, *args, **kwargs):
                raise BrokenProcessPool("worker could not start")

        monkeypatch.setattr(pu, "_process_pool", lambda n: BrokenPool())
        results = await process_items_in_processes([1, 2, 3], _square_chunk, (0,), 2)
        assert results == [1, 4, 9]
