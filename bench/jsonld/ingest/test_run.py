import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import run


class IngestTest(unittest.TestCase):
    def test_bootstrap_resamples_pairs(self):
        pairs = [{"native": {"ns_per_load": 3 * n}, "oxjsonld": {"ns_per_load": n}}
                 for n in range(1, 41)]
        self.assertEqual(run.interval(pairs), [3, 3])

    def test_probe_order_and_failed_reader(self):
        order = []

        def sample(exe, path, nodes, repeats):
            if path.name == "large" and exe.name == "native":
                raise subprocess.TimeoutExpired("probe", 600)
            order.append(exe.name)
            return {"ns_per_load": 2 if exe.name == "native" else 1}

        with tempfile.TemporaryDirectory() as tmp, patch.object(run, "build"), \
                patch.object(run, "sample", sample):
            result = run.measure(Path(tmp), 5)
        self.assertGreaterEqual(len(result["small_pairs"]), 30)
        self.assertEqual(order[:-1], ["oxjsonld", "native", "native", "oxjsonld"] * 20)
        self.assertFalse(result["latency_pass"])
        self.assertFalse(result["reader_sample_pass"])
        self.assertEqual(result["reader"]["native"], {"error": "timeout"})
