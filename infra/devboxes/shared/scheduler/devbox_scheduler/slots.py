"""Build slots: each has its own checkout and target dir.

A slot is idle, busy (running a job), clean-pending (running a job, and
its target dir goes when that job ends) or cleaning (its target dir is
being moved aside; it takes no job until that is done)."""


class Slots:
    def __init__(self, count):
        self.count = count
        self._busy = set()
        self._cleaning = set()
        self._pending = {}  # slot -> why it is cleaned when its job ends

    def acquire(self):
        """Returns the lowest free slot, or None when all are busy or
        cleaning."""
        for n in range(self.count):
            if n not in self._busy and n not in self._cleaning:
                self._busy.add(n)
                return n
        return None

    def release(self, n):
        if n not in self._busy:
            raise ValueError(f"slot {n} is not busy")
        self._busy.remove(n)

    def free_count(self):
        return self.count - len(self._busy | self._cleaning)

    def busy(self):
        return set(self._busy)

    # Cleaning

    def begin_cleaning(self, n):
        if n in self._busy:
            raise ValueError(f"slot {n} is busy")
        self._cleaning.add(n)
        self._pending.pop(n, None)

    def end_cleaning(self, n):
        self._cleaning.discard(n)

    def cleaning(self):
        return set(self._cleaning)

    def mark_pending(self, n, reason):
        """Marks a busy slot to be cleaned when its job ends. The first
        reason given stays."""
        self._pending.setdefault(n, reason)

    def pending_reason(self, n):
        return self._pending.get(n)

    def take_pending(self, n):
        return self._pending.pop(n, None)

    def state(self, n):
        if n in self._cleaning:
            return "cleaning"
        if n in self._busy:
            return "clean-pending" if n in self._pending else "busy"
        return "idle"
