#!/usr/bin/env python3
"""The agreement check of the Python binding benchmark (scripts/bench-adapters/python_rdf_adapter.py).

Run:  python3 scripts/tests/test_python_rdf_adapter.py
"""
import contextlib
import importlib.util
import io
from pathlib import Path
import unittest

PATH = Path(__file__).resolve().parents[1] / "bench-adapters" / "python_rdf_adapter.py"
spec = importlib.util.spec_from_file_location("python_rdf_adapter", PATH)
adapter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(adapter)


def engine(name: str, **rows: int) -> dict:
    queries = [{"name": q, "rows": n, "min_us": 5.0} for q, n in rows.items()]
    return {"engine": name, "results": {"queries": queries}}


def cli(**rows: int) -> dict:
    return {"queries": [{"name": q, "rows": n, "min_micros": 2.0} for q, n in rows.items()]}


class Agreement(unittest.TestCase):
    def check(self, *docs: dict, cli_doc: dict | None = None) -> tuple[bool, list]:
        with contextlib.redirect_stderr(io.StringIO()):
            return adapter.check_agreement(docs, cli_doc)

    def test_same_queries_with_the_same_rows(self):
        ok, table = self.check(engine("sparq", a=1, b=2), engine("rdflib", a=1, b=2), cli_doc=cli(a=1, b=2))
        self.assertTrue(ok)
        self.assertEqual([row["sparq_binding_overhead_us"] for row in table], [3.0, 3.0])

    def test_other_rows(self):
        self.assertFalse(self.check(engine("sparq", a=1), engine("rdflib", a=2))[0])
        self.assertFalse(self.check(engine("sparq", a=1), cli_doc=cli(a=2))[0])

    def test_a_query_that_one_engine_did_not_run(self):
        self.assertFalse(self.check(engine("sparq", a=1, b=2), engine("rdflib", a=1))[0])
        self.assertFalse(self.check(engine("sparq", a=1, b=2), cli_doc=cli(a=1))[0])

    def test_no_query_at_all(self):
        self.assertFalse(self.check(engine("sparq"), engine("rdflib"))[0])


if __name__ == "__main__":
    unittest.main()
