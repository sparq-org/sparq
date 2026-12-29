"""Local regressions for the assurance harness itself. Only Python is needed."""

import gzip
import tempfile
import unittest
from pathlib import Path

from answers import EMPTY, controls, matches, release
from common import audit, dump, sha
from generated import cases, extra


class Assurance(unittest.TestCase):
    def test_compare_answers_separately_from_physical_order(self):
        controls()
        blanks = [dict(EMPTY, bound=True, kind=2, enc=f"0x{i:064x}") for i in (1, 2)]
        good, valid = release({"len": 2, "rows": [[c] for c in blanks]}, ["x"], {})
        self.assertTrue(valid)
        reversed_rows, valid = release({"len": 2, "rows": [[c] for c in reversed(blanks)]}, ["x"], {})
        self.assertTrue(matches(good, reversed_rows))
        self.assertFalse(valid)

    def test_read_back_public_and_private_inputs(self):
        # Small beta.21 witness with the result between two other inputs.
        abi = {
            "parameters": [
                {"name": name, "type": {"kind": "field"}, "visibility": visibility}
                for name, visibility in [
                    ("request_digest", "public"),
                    ("result", "public"),
                    ("t0", "private"),
                ]
            ]
        }
        data = {"request_digest": 7, "result": 1, "t0": 2}
        frame = bytes.fromhex("0391919200de0003") + b"".join(
            bytes([i, 0xC4, 32]) + value.to_bytes(32, "big") for i, value in enumerate(data.values())
        )
        with tempfile.TemporaryDirectory() as tmp:
            witness = Path(tmp) / "w.gz"
            witness.write_bytes(gzip.compress(frame))
            self.assertEqual(audit(abi, data, witness)["result_range"], [1, 2])
            for name in data:
                with self.subTest(name=name), self.assertRaises(AssertionError):
                    audit(abi, {**data, name: 0}, witness)
            abi["parameters"][1]["visibility"] = "private"
            with self.assertRaises(AssertionError):
                audit(abi, data, witness)

    def test_frozen_generation_and_selection(self):
        # Digests of the original JSONL inputs and preselected samples at f512aa70d.
        primary = cases.generate()
        selected = sorted((c for c in primary if "sample" in c), key=lambda c: c["sample"])
        groups = [primary, selected, *extra.extension(primary)]
        expected = [
            "577a677bf76064501ef0b381bda0ea37bbf21e3575ea061983b5269626edf5e2",
            "105145bd9f95bc2ffbf6b213245145fdd4cbca2b62b850cb64aff5a548a1abbc",
            "1a06db982a4445059183b458850f09cc939f9850fd18c3d41eba4ed2af3a4647",
            "755841b39ee795360247f1e01d4fffcf6cb357bbc28d6953208f4632f2ddbcc0",
        ]
        for group, digest in zip(groups, expected, strict=True):
            self.assertEqual(sha("".join(dump(c) + "\n" for c in group)), digest)


if __name__ == "__main__":
    unittest.main()
