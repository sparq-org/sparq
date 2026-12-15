"""Two independent engine calls and a strict named-column RDF bag comparison.

Read RDFLib's bindings directly so that an all-unbound solution is still an occurrence.
"""

import json
import subprocess

import pyoxigraph as ox
import rdflib as rd
import rdflib.plugins.sparql as rd_sparql
from answers import matches
from common import dump
from rdflib.query import Result

rd.NORMALIZE_LITERALS = False
rd_sparql.SPARQL_LOAD_GRAPHS = False


def oxigraph(case):
    store = ox.Store()
    store.load(case["data"], format=ox.RdfFormat.N_TRIPLES)
    a = store.query(case["query"])
    if isinstance(a, ox.QueryBoolean):
        return {"ask": bool(a)}
    vs = [v.value for v in a.variables]
    return {
        "vars": vs,
        "rows": [[None if row[v] is None else str(row[v]) for v in vs] for row in a],
    }


def term(t):
    if t is None:
        return None
    if isinstance(t, rd.Literal) and t.datatype == rd.XSD.string:
        return rd.Literal(str(t)).n3()
    # All generated terms are single-line, canonical and free of escapes.
    return t.n3()


def rdflib(case):
    graph = rd.Graph()
    graph.parse(data=case["data"], format="nt")
    a = graph.query(case["query"], use_store_provided=False)
    if a.type == "ASK":
        return {"ask": bool(a.askAnswer)}
    return {
        "vars": [str(v) for v in a.vars],
        "rows": [[term(row.get(v)) for v in a.vars] for row in Result.bindings.fget(a)],
    }


def same(a, b):
    def normalized(v):
        if v is None or "ask" in v:
            return v and v["ask"]
        return {"variables": v["vars"], "rows": v["rows"]}

    return matches(normalized(a), normalized(b))


class Rust:
    def __init__(self, binary):
        self.binary = binary
        self.proc = None

    def query(self, c, emit=False):
        if self.proc is None or self.proc.poll() is not None:
            self.proc = subprocess.Popen(
                [self.binary],
                text=True,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
            )
        p = self.proc
        p.stdin.write(dump({k: c[k] for k in ("id", "query", "data", "bounds")} | {"emit": emit}) + "\n")
        p.stdin.flush()
        line = p.stdout.readline()
        if not line:
            return {"id": c["id"], "stage": "process", "error": f"rust exit {p.wait()}"}
        v = json.loads(line)
        assert v["id"] == c["id"]
        return v

    def close(self):
        if self.proc is not None:
            self.proc.stdin.close()
            self.proc.stdout.close()
            self.proc.wait()


def assess(c, rust):
    row = {
        "id": c["id"],
        "seed": c["seed"],
        "pair": c["pair"],
        "family": c["family"],
        "outcome": c["outcome"],
        "admitted": c["admitted"],
    }
    for key, engine in (("ox", oxigraph), ("rd", rdflib)):
        try:
            row[key] = engine(c)
        except Exception as e:  # noqa: BLE001 - record unexpected third-party exceptions by engine
            row[key + "_error"] = repr(e)
    row["host"] = rust.query(c)
    a, b, h = row.get("ox"), row.get("rd"), row["host"].get("answer")
    row["refs_agree"] = same(a, b)
    row["host_ox"], row["host_rd"] = same(h, a), same(h, b)
    row["model_ox"], row["model_rd"], row["model_host"] = (same(c["model"], z) for z in (a, b, h))
    if a is None or b is None:
        row["verdict"] = "reference_error"
    elif not c["admitted"]:
        expected = {"quads": "credential dataset", "rows": "operator output", "join": "join output"}[
            c["family"]
        ]
        err = row["host"].get("error", "")
        row["verdict"] = (
            "expected_capacity" if err == f'Capacity("{expected}")' else "unexpected_boundary"
        )
    elif h is None:
        row["verdict"] = "unexpected_refusal" if row["host"]["stage"] != "process" else "harness_error"
    elif not row["host_ox"] or not row["host_rd"]:
        row["verdict"] = "disagree"
    elif not row["model_host"]:
        row["verdict"] = "model_disagree"
    else:
        row["verdict"] = "agree"

    return row
