"""Offline tests for the comparison drivers."""

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
import urllib.error
import urllib.request
from email.message import Message
from pathlib import Path
from unittest.mock import patch
from urllib.response import addinfourl


def driver(folder):
    path = Path(__file__).resolve().parents[2] / "bench" / folder / "compare.py"
    spec = importlib.util.spec_from_file_location(folder, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


pss = driver("pss-update-set")
gsp = driver("gsp")
fed = driver("federation")


class UpdateTests(unittest.TestCase):
    def test_count(self):
        def parse(*values):
            bindings = [{"n": {"type": "literal", "value": v}} for v in values]
            return pss._parse_sparql_count_json(json.dumps({"results": {"bindings": bindings}}))

        self.assertEqual(parse("0"), "0")
        self.assertEqual(parse("+002"), "2")
        for args in ((), ("1", "2"), ("-1",), ("NaN",)):
            with self.subTest(args=args), self.assertRaises(ValueError):
                parse(*args)

    def test_count_term(self):
        integer = "http://www.w3.org/2001/XMLSchema#integer"

        def parse(**changes):
            term = dict({"type": "literal", "value": "2", "datatype": integer}, **changes)
            return pss._parse_sparql_count_json(json.dumps({"results": {"bindings": [{"n": term}]}}))

        self.assertEqual(parse(), "2")
        for change in ({"type": "bnode"}, {"datatype": "urn:text"}, {"xml:lang": "en"}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                parse(**change)

    def test_bad_settings(self):
        for args in (["0"], ["--tolerance", "NaN"], ["--tolerance", "inf"], ["--sparq", ""]):
            with self.subTest(args=args), self.assertRaises(SystemExit):
                pss.parse_args(["compare.py", *args])

    def test_parity_and_counts(self):
        for other, count, agree, gate in (
            (2, "2", True, "pass"), (1, "3", False, "fail"),
            (3, "ERROR:timeout", None, "pass"),
        ):
            with self.subTest(other=other), tempfile.TemporaryDirectory() as tmp:
                out = Path(tmp) / "result file"
                with (
                    patch.object(sys, "argv", ["compare.py", "1", "--fuseki", "peer", "--json-out", str(out)]),
                    patch.object(pss, "measure", side_effect=[[2], [other]]),
                    patch.object(pss, "state_count", side_effect=["2", count]),
                    contextlib.redirect_stdout(io.StringIO()),
                ):
                    if gate == "fail":
                        with self.assertRaises(SystemExit):
                            pss.main()
                    else:
                        pss.main()
                data = json.loads(out.read_text())
                self.assertEqual(data["parity_gate"], gate)
                self.assertIs(data["state_agree"], agree)
                self.assertEqual(data["throughput_s"]["sparq"], 500)


class PanelTests(unittest.TestCase):
    def test_redirects(self):
        url = "http://localhost/endpoint"
        engine = gsp.GspEngine("test", url)
        triples = gsp.gen_ntriples(100, "t100").encode()

        def respond(handler, req):
            headers = Message()
            if req.full_url.startswith("http://localhost/other"):
                status, body = 200, triples if req.full_url.endswith("GET") else b"{}"
            elif req.get_method() in ("PUT", "DELETE"):
                status, body = 204, b""
            else:
                headers["Location"] = "http://localhost/other/" + req.get_method()
                status, body = 302, b""
            response = addinfourl(io.BytesIO(body), headers, req.full_url, status)
            response.msg = "test"
            return response

        with patch.object(urllib.request.HTTPHandler, "http_open", respond):
            with self.subTest("GSP"), self.assertRaisesRegex(RuntimeError, "HTTP 302"):
                gsp.time_sweep(engine, 100, 1)
            with self.subTest("update"), self.assertRaises(urllib.error.HTTPError):
                pss.sparq_update(url, "INSERT DATA {}")
            with self.subTest("federation"), self.assertRaises(urllib.error.HTTPError):
                fed.sparql_json_request(url, "SELECT * WHERE {}")

    def test_empty_workloads(self):
        for module, args in (
            (fed, ["--scale", "0"]), (fed, ["--iters", "0"]),
            (gsp, ["--sizes", ","]), (gsp, ["--sizes", "0"]), (gsp, ["--iters", "0"]),
            (gsp, ["--patch-ops", "0"]), (gsp, ["--crud-ops", "-1"]),
        ):
            with (
                self.subTest(args=args), patch.object(sys, "argv", ["compare.py", *args]),
                patch.object(fed, "run_panel"), patch.object(gsp, "GspEngine"),
                contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()),
                self.assertRaisesRegex(SystemExit, "^2$"),
            ):
                module.main()

    def test_federation_repeats(self):
        rows = [{"x": {"type": "literal", "value": "x"}}]
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            out = Path(tmp) / "panel"
            stack.enter_context(patch.object(sys, "argv", [
                "compare.py", "--scale", "1", "--iters", "2", "--workdir", tmp,
                "--jena-arq", "", "--json-out", str(out)]))
            stack.enter_context(patch.object(fed, "QUERIES", fed.QUERIES[:1]))
            for name in ("free_port_check", "wait_ready", "CountingProxy", "sparql_json_request"):
                fake = stack.enter_context(patch.object(fed, name))
                fake.return_value.snapshot.return_value = 1
            stack.enter_context(patch.object(fed.subprocess, "Popen"))
            stack.enter_context(patch.object(fed, "run_sparq", side_effect=[
                (rows, 4), (rows, 2), ([], 1)]))
            stack.enter_context(patch.object(fed, "run_comunica", side_effect=[
                (rows, 4, "v"), (rows, 2, "v"), RuntimeError("failed"),
                (rows, 4, "v"), (rows, 3, "v"), (rows, 2, "v")]))
            stack.enter_context(patch.object(fed, "run_fedclient", side_effect=[
                (rows, 4, {"queries": {}}), ([], 1, {"queries": {}}), (rows, 3, {"queries": {}})]))
            stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
            stack.enter_context(contextlib.redirect_stderr(io.StringIO()))
            code = fed.main()
            q = json.loads(out.read_text())["queries"][0]
            self.assertNotIn("best_us", q["explicit"]["sparq"])
            self.assertNotIn("best_us", q["explicit"]["comunica"])
            self.assertNotIn("best_us", q["virtual"]["sparq"])
            self.assertEqual(q["virtual"]["comunica"]["best_us"], 2)
            self.assertEqual(code, 1)


if __name__ == "__main__":
    unittest.main()
