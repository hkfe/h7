"""Slots, the queue and the memory reader on their own."""

import unittest

from _support import TempBox

from devbox_scheduler.memory import free_memory_gb
from devbox_scheduler.queue import JobQueue
from devbox_scheduler.slots import Slots


class SlotsTest(unittest.TestCase):
    def test_the_lowest_free_slot_is_given_and_released(self):
        s = Slots(3)
        self.assertEqual([s.acquire(), s.acquire()], [0, 1])
        s.release(0)
        self.assertEqual(s.acquire(), 0)
        self.assertEqual(s.acquire(), 2)
        self.assertIsNone(s.acquire())
        self.assertEqual(s.free_count(), 0)
        self.assertEqual(s.busy(), {0, 1, 2})

    def test_releasing_a_free_slot_is_an_error(self):
        with self.assertRaises(ValueError):
            Slots(2).release(1)


class QueueTest(unittest.TestCase):
    def test_first_in_first_out_with_positions(self):
        q = JobQueue()
        for job in ("a", "b", "c"):
            q.push(job)
        self.assertEqual(q.position("a"), 1)
        self.assertEqual(q.position("c"), 3)
        self.assertEqual(q.pop(), "a")
        self.assertEqual(q.position("c"), 2)
        self.assertEqual(list(q), ["b", "c"])
        self.assertEqual(len(q), 2)
        self.assertIsNone(q.position("a"))


class MemoryTest(TempBox):
    def test_mem_available_is_read_in_gb(self):
        meminfo = self.tmp / "meminfo"
        meminfo.write_text(
            "MemTotal:       131072000 kB\n"
            "MemFree:         1048576 kB\n"
            "MemAvailable:   33554432 kB\n"
        )
        self.assertEqual(free_memory_gb(meminfo), 32.0)

    def test_no_mem_available_line_is_an_error(self):
        meminfo = self.tmp / "meminfo"
        meminfo.write_text("MemTotal: 1 kB\n")
        with self.assertRaises(ValueError):
            free_memory_gb(meminfo)
