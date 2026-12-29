import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run


def measure_with(sample):
    with tempfile.TemporaryDirectory() as tmp, patch.object(run, "build"), \
            patch.object(run, "sample", sample):
        return run.measure(Path(tmp), 5, "HEAD")


class IngestTest(unittest.TestCase):
    def test_bootstrap_resamples_pairs(self):
        # Both samples have a favorable median. Only the upper endpoint
        # distinguishes them. Each pair has its own baseline. Outliers at
        # either end keep the sample range distinct from the interval.
        for upper, passed in [(5, False), (4, True)]:
            with self.subTest(upper=upper):
                scales = {name: iter(range(1, 41)) for name in ("current", "baseline")}

                def sample(exe, path, nodes, repeats):
                    if path.name == "large":
                        return {"ns_per_load": 1}
                    n = next(scales[exe.name])
                    current = {1: 1, 40: 7}.get(n, 3 if n <= 21 else upper)
                    return {"ns_per_load": n * (current if exe.name == "current" else 4)}

                result = measure_with(sample)
                self.assertEqual(result["median_ratio_ci95"], [0.75, upper / 4])
                self.assertEqual(result["latency_pass"], passed)

    def test_probe_order_and_failed_reader(self):
        order = []

        def sample(exe, path, nodes, repeats):
            if path.name == "large" and exe.name == "current":
                raise subprocess.TimeoutExpired("probe", 600)
            order.append(exe.name)
            return {"ns_per_load": 2 if exe.name == "current" else 1}

        result = measure_with(sample)
        self.assertGreaterEqual(len(result["small_pairs"]), 30)
        self.assertEqual(order[:-1], ["baseline", "current", "current", "baseline"] * 20)
        self.assertFalse(result["latency_pass"])
        self.assertFalse(result["reader_sample_pass"])
        self.assertEqual(result["reader"]["current"], {"error": "timeout"})
