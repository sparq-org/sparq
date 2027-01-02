"""Scheduling and reporting tests for the opt-in preparation benchmark."""

import unittest
from unittest.mock import call, patch

import reference


class Reference(unittest.TestCase):
    def test_balanced_pairs_exclude_both_warmups(self):
        fixture = {"name": "stock", "plan": "p", "statement_sha256": "s"}
        with patch.object(reference, "sample", side_effect=[90, 91, 1, 6, 4, 3]) as run:
            row = reference.compare(fixture, 2)
        self.assertEqual(
            run.call_args_list,
            [
                call(fixture, p)
                for p in ("acir", "noir", "acir", "noir", "noir", "acir")
            ],
        )
        self.assertEqual(
            row["pairs_s"], [{"acir": 1, "noir": 6}, {"noir": 4, "acir": 3}]
        )
        self.assertEqual(row["median_s"], {"acir": 2, "noir": 5})


if __name__ == "__main__":
    unittest.main()
