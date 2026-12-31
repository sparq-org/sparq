"""Run with optional pyoxigraph for the synthetic RDF cases."""

import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
try:
    import mpc_mascot_select as adapter
finally:
    sys.path.pop(0)


class Preflight(unittest.TestCase):
    def test_missing_tools_do_not_stage_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with self.assertRaisesRegex(ValueError, "mascot-party"):
                adapter.prepare(root, root / "output")
            self.assertFalse((root / "output").exists())


@unittest.skipUnless(importlib.util.find_spec("pyoxigraph"), "optional pyoxigraph")
class SelectCount(unittest.TestCase):
    def test_graph_set_and_cross_holder_bag(self):
        triple = b'<urn:s> <urn:demo:score> "42" .\n'
        self.assertEqual(adapter.map_counts(triple * 2, triple), (1, 1))

    def test_empty_and_unrelated(self):
        other = b'<urn:s> <urn:other> "42" .\n'
        self.assertEqual(adapter.map_counts(b"", other), (0, 0))
        self.assertEqual(adapter.map_counts(adapter.HOLDERS[1], b""), (3, 0))

    @patch.object(adapter, "inventory", return_value={"tools": True})
    @patch.object(adapter, "compile_in", return_value=True)
    def test_player_order_and_fresh_output(self, compile_in, inventory):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "run"
            self.assertEqual(adapter.prepare(root, output), 5)
            players = output / "Player-Data"
            self.assertEqual((players / "Input-P0-0").read_bytes(), b"2\n")
            self.assertEqual((players / "Input-P1-0").read_bytes(), b"3\n")
            with self.assertRaises(FileExistsError):
                adapter.prepare(root, output)
            compile_in.assert_called_once_with(root, output)

    @patch.object(adapter, "inventory", return_value={"tools": True})
    @patch.object(adapter, "compile_in", return_value=False)
    def test_no_inputs_after_incomplete_compilation(self, compile_in, inventory):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            output = root / "run"
            with self.assertRaisesRegex(ValueError, "incomplete"):
                adapter.prepare(root, output)
            self.assertFalse((output / "Player-Data").exists())


if __name__ == "__main__":
    unittest.main()
