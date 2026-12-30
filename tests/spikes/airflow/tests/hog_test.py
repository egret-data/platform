#!/usr/bin/env python3
"""Tests of lib/hog.py's decision on recorded values. Nothing here starts a pod."""

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "lib"))
import hog  # noqa: E402

# What the real core-profile run measured (A0_OUT/hog.txt, 2026-12-30).
REAL = {
    "exit_code": "137",
    "oom_kill_before": "0",
    "oom_kill_after": "2",
    "peak_bytes": "15032385536",
    "cap_bytes": "15032385536",
    "swap_bytes": "0",
    "drop_mib": "10445",
    "node_ready": "1",
    "allocated_mib": "12288",
}


class HogDecision(unittest.TestCase):
    def check(self, **changes):
        return hog.decide({**REAL, **changes})

    def test_the_real_run_passes(self):
        self.assertEqual(hog.decide(REAL), (True, []))

    def test_exit_without_oom_kill_fails(self):
        ok, reasons = self.check(oom_kill_after="0")
        self.assertFalse(ok)
        self.assertTrue(any("oom_kill" in r for r in reasons))

    def test_drop_of_16_gb_fails(self):
        ok, reasons = self.check(drop_mib=str(16 * 1024))
        self.assertFalse(ok)
        self.assertTrue(any("MemAvailable" in r for r in reasons))

    def test_node_not_ready_fails(self):
        ok, reasons = self.check(node_ready="0")
        self.assertFalse(ok)
        self.assertTrue(any("Ready" in r for r in reasons))

    def test_a_zero_exit_fails(self):
        self.assertFalse(self.check(exit_code="0")[0])

    def test_allocating_less_than_10_gb_fails(self):
        self.assertFalse(self.check(allocated_mib=str(10 * 1024 - 1))[0])

    def test_peak_above_the_cap_fails(self):
        self.assertFalse(self.check(peak_bytes=str(14 * 2**30 + 1))[0])

    def test_swap_used_fails(self):
        self.assertFalse(self.check(swap_bytes="4096")[0])

    def test_oom_kill_must_rise_within_the_run(self):
        self.assertFalse(self.check(oom_kill_before="2", oom_kill_after="2")[0])

    def test_a_missing_field_fails(self):
        record = dict(REAL)
        del record["allocated_mib"]
        self.assertFalse(hog.decide(record)[0])

    def test_parse_reads_a_key_value_line(self):
        line = " ".join(f"{k}={v}" for k, v in REAL.items())
        self.assertEqual(hog.decide(hog.parse(line)), (True, []))


if __name__ == "__main__":
    unittest.main(verbosity=2)
