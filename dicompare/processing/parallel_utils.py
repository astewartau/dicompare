"""
Generic parallel processing utilities.

This module provides consistent parallel processing patterns that can be
used across different types of data processing tasks.
"""

import asyncio
import logging
import math
import os
import sys
from concurrent.futures import ThreadPoolExecutor, as_completed
from typing import List, Callable, Any, Optional, Sequence
from .progress_utils import ProgressTracker, track_iteration

logger = logging.getLogger(__name__)


async def process_items_parallel(
    items: List[Any],
    worker_func: Callable,
    max_workers: int = 1,
    progress_function: Optional[Callable[[int], None]] = None,
    show_progress: bool = False,
    description: str = "Processing in parallel"
) -> List[Any]:
    """
    Process items in parallel using ThreadPoolExecutor.

    Args:
        items: Items to process
        worker_func: Function to apply to each item
        max_workers: Maximum number of parallel workers
        progress_function: Optional progress callback
        show_progress: Whether to show progress bar
        description: Description for progress bar

    Returns:
        List of processed results
    """
    if max_workers <= 1:
        # Fall back to sequential processing
        return await process_items_sequential(
            items, worker_func, progress_function, show_progress, description
        )

    results = []
    with ThreadPoolExecutor(max_workers=max_workers) as executor:
        futures = [
            executor.submit(worker_func, item)
            for item in items
        ]

        # Use concurrent.futures.as_completed for ThreadPoolExecutor futures
        with ProgressTracker(
            total=len(futures),
            progress_function=progress_function,
            show_progress=show_progress,
            description=description
        ) as tracker:
            for future in as_completed(futures):
                result = future.result()
                results.append(result)
                await tracker.update()

    return results


async def process_items_sequential(
    items: List[Any],
    worker_func: Callable,
    progress_function: Optional[Callable[[int], None]] = None,
    show_progress: bool = False,
    description: str = "Processing sequentially"
) -> List[Any]:
    """
    Process items sequentially with progress tracking.
    
    Args:
        items: Items to process
        worker_func: Function to apply to each item
        progress_function: Optional progress callback
        show_progress: Whether to show progress bar
        description: Description for progress bar
        
    Returns:
        List of processed results
    """
    return await track_iteration(
        items, worker_func, progress_function, show_progress, description
    )

def _process_pool(max_workers: int):
    """
    Return a ProcessPoolExecutor, or None where worker processes are not
    available (Pyodide, or platforms without working multiprocessing).
    """
    if sys.platform == "emscripten":  # pragma: no cover - Pyodide only
        return None
    try:
        from concurrent.futures import ProcessPoolExecutor
        return ProcessPoolExecutor(max_workers=max_workers)
    except (ImportError, NotImplementedError, OSError) as e:  # pragma: no cover - platform specific
        logger.warning(f"Worker processes are not available ({e}); processing sequentially")
        return None


async def process_items_in_processes(
    items: Sequence[Any],
    chunk_func: Callable[..., List[Any]],
    chunk_args: tuple = (),
    max_workers: int = 1,
    progress_function: Optional[Callable[[int], None]] = None,
    show_progress: bool = False,
    description: str = "Processing in parallel",
) -> List[Any]:
    """
    Apply ``chunk_func(chunk, *chunk_args)`` to chunks of ``items`` in worker
    processes and return the per-item results in the order of ``items``.

    ``chunk_func`` takes a list of items and returns one result per item. It
    must be defined at module level (so worker processes can import it) and
    should handle its own per-item errors. Python-heavy work gains from
    processes where threads would contend for the GIL.

    With ``max_workers <= 1``, or where processes are not available (Pyodide),
    items are processed one at a time in this process. If the pool breaks (for
    example a worker cannot start because a script started the work without an
    ``if __name__ == "__main__":`` guard), the items are processed sequentially.
    """
    items = list(items)

    async def sequential():
        return await track_iteration(
            items,
            lambda item: chunk_func([item], *chunk_args)[0],
            progress_function,
            show_progress,
            description,
        )

    if max_workers <= 1 or len(items) < 2:
        return await sequential()

    workers = max(1, min(max_workers, os.cpu_count() or 1))
    # Several chunks per worker keeps the load balanced and progress moving;
    # chunks of up to 64 files keep the per-task overhead small.
    chunk_size = max(1, min(64, math.ceil(len(items) / (workers * 4))))
    chunks = [items[i:i + chunk_size] for i in range(0, len(items), chunk_size)]

    executor = _process_pool(min(workers, len(chunks)))
    if executor is None:  # pragma: no cover - Pyodide / platform specific
        return await sequential()

    from concurrent.futures.process import BrokenProcessPool
    try:
        with executor:
            futures = [executor.submit(chunk_func, chunk, *chunk_args) for chunk in chunks]
            with ProgressTracker(
                total=len(items),
                progress_function=progress_function,
                show_progress=show_progress,
                description=description,
            ) as tracker:
                for done in asyncio.as_completed([asyncio.wrap_future(f) for f in futures]):
                    await tracker.update(len(await done))
            return [result for f in futures for result in f.result()]
    except (BrokenProcessPool, OSError, EOFError) as e:
        # Usually a worker that could not start: with the spawn and forkserver
        # start methods each worker imports the main script, so a script must
        # start the work from under `if __name__ == "__main__":`.
        logger.warning(
            f"Worker processes failed ({e!r}); processing sequentially. In a script, "
            "start parallel work from under `if __name__ == \"__main__\":`."
        )
        return await sequential()
