"""Build slots: each has its own checkout and target dir."""


class Slots:
    def __init__(self, count):
        self.count = count
        self._busy = set()

    def acquire(self):
        """Returns the lowest free slot, or None when all are busy."""
        for n in range(self.count):
            if n not in self._busy:
                self._busy.add(n)
                return n
        return None

    def release(self, n):
        if n not in self._busy:
            raise ValueError(f"slot {n} is not busy")
        self._busy.remove(n)

    def free_count(self):
        return self.count - len(self._busy)

    def busy(self):
        return set(self._busy)
