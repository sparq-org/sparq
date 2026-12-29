"""Recheck all primary findings. Preserve original sampling predictions."""

import itertools
import json
import subprocess
from base64 import b64decode, b64encode
from pathlib import Path

from common import dump, record, sha

from .cases import compatible, dataset_key, integer, make_case, model
from .host import assess

LANE = Path(__file__).resolve().parent


class Arq:
    def __init__(self, home):
        self.java = subprocess.Popen(
            [
                "java",
                "-XX:ActiveProcessorCount=1",
                "-Xmx384m",
                "-cp",
                str(home / "lib/*"),
                str(LANE / "Arq.java"),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )

    def query(self, c):
        self.java.stdin.write(b" ".join(b64encode(c[k].encode()) for k in ("query", "data")) + b"\n")
        self.java.stdin.flush()
        payload = json.loads(b64decode(self.java.stdout.readline()))
        if "boolean" in payload:
            return {"ask": payload["boolean"]}
        vs = payload["head"]["vars"]

        def convert(t):
            if t is None:
                return None
            s = t["value"]
            if t["type"] == "bnode":
                return "_:" + s
            if t["type"] == "uri":
                return "<" + s + ">"
            if t.get("datatype") in (None, "http://www.w3.org/2001/XMLSchema#string"):
                return dump(s)
            assert t["datatype"] == "http://www.w3.org/2001/XMLSchema#integer"
            assert s == str(int(s))
            return integer(int(s))

        return {
            "vars": vs,
            "rows": [[convert(r.get(v)) for v in vs] for r in payload["results"]["bindings"]],
        }

    def close(self):
        self.java.stdin.close()
        self.java.stdout.close()
        assert self.java.wait() == 0


def triples(c):
    return [tuple(s.removesuffix(" .").split(" ", 2)) for s in c["data"].splitlines()]


def check_left_join(c):
    # SPARQL 1.1 §18.2.2.6 lifts the direct OPTIONAL filter into LeftJoin.
    # Correct the sampling model's pre-evaluation of that right operand.
    t = c["tree"]
    inner = t[1] if t[0] == "filter" else t
    assert inner[0] == "optional" and inner[2][0] in ("exists", "absence")
    left, right, body = [model(a, triples(c), []) for a in (inner[1], inner[2][1], inner[2][2])]
    rows = []
    for l in left:

        def accepts(r, l=l):
            exists = any(compatible(l | r, x) for x in body)
            return compatible(l, r) and exists == (inner[2][0] == "exists")

        rows += [l | r for r in right if accepts(r)] or [l]
    peak = max(map(len, (left, right, body, rows)))
    assert peak <= 4
    if t[0] == "filter":
        assert t[3] == "eq"
        rows = [r for r in rows if r["?x"] == integer(t[4])]
    if not c["columns"]:
        return {"ask": bool(rows)}, peak
    out = [tuple(r.get(v) for v in c["columns"]) for r in rows]
    if c["distinct"]:
        out = list(dict.fromkeys(out))
    return {"vars": [v[1:] for v in c["columns"]], "rows": list(map(list, out))}, peak


def signature(h):
    return [h[k] for k in ("verdict", "host_ox", "host_rd", "refs_agree", "model_host")]


def shrink(c, original, rust):
    # Retain the distinguishing grouping, reduce the data by exhaustive
    # subset cardinality, and simplify to ASK or a single output variable.
    data, tree = triples(c), c["tree"]
    projections = [[], *[[v] for v in c["columns"]], c["columns"]]
    checks = 0
    for size in range(len(data) + 1):
        for subset in itertools.combinations(data, size):
            for cols in projections:
                s = make_case(
                    "min-" + c["id"],
                    c["seed"],
                    c["family"],
                    tree,
                    cols,
                    c["distinct"] and bool(cols),
                    subset,
                    c["bounds"],
                )
                h = assess(s, rust)
                checks += 1
                if signature(h) == signature(original):
                    return s, h, checks
    raise AssertionError(c["id"])


def reductions(cases, refs, rust):
    for c in cases:
        h = refs[c["id"]]
        if h["verdict"] == "unexpected_refusal":
            t = c["tree"]
            inner = t[1] if t[0] == "filter" else t
            if (
                h["host"].get("error") == 'Unsupported("EXISTS / NOT EXISTS")'
                and inner[0] == "optional"
                and inner[2][0] in ("exists", "absence")
            ):
                expected, peak = check_left_join(c)
                record(
                    "sampling",
                    {"id": c["id"], "expected": expected, "peak": peak, "original": c["model"]},
                )
        elif h["verdict"] == "disagree":
            mini, _, _ = shrink(c, h, rust)
            yield mini
    for op, keyword in [("exists", "EXISTS"), ("absence", "NOT EXISTS")]:
        q = "ASK { OPTIONAL { FILTER " + keyword + " {} } }"
        c = {
            "id": "min-refusal-" + op,
            "query": q,
            "data": "",
            "bounds": [1, 4, 4],
            "pair": sha(dump([q, dataset_key([])])),
            "graph": dataset_key([]),
            "quads": 0,
            "peak": 1,
            "seed": None,
            "family": "grammar",
            "model": {"ask": True},
            "outcome": "true",
            "admitted": True,
        }
        yield dict(c, columns=[])
