"""The FIFO queue of jobs waiting for a slot."""

from collections import deque


class JobQueue:
    def __init__(self):
        self._items = deque()

    def push(self, job_id):
        self._items.append(job_id)

    def pop(self):
        return self._items.popleft()

    def position(self, job_id):
        """1-based position, or None when the job is not queued."""
        for i, item in enumerate(self._items):
            if item == job_id:
                return i + 1
        return None

    def __len__(self):
        return len(self._items)

    def __iter__(self):
        return iter(list(self._items))
