"""Manual scope review keyed to the pinned mf:entries order. Never calls the method."""

import collections
import json
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote, urlparse

import rdflib as rdf
from common import digest, example, snapshot

PIN = "f25dbc092c654d792974848e81bb519d7328f0e8"


def local(iri):
    uri = urlparse(str(iri))
    assert uri.scheme == "file" and not uri.netloc
    return Path(unquote(uri.path))


# Independent list walk. Require manifest IDs, kinds and all source and graph paths to agree.
mf = rdf.Namespace("http://www.w3.org/2001/sw/DataAccess/tests/test-manifest#")
qt = rdf.Namespace("http://www.w3.org/2001/sw/DataAccess/tests/test-query#")


def walk(p):
    m = rdf.URIRef(p.as_uri())
    g = rdf.Graph().parse(m)
    for i in g.items(g.value(m, mf.include)):
        yield from walk(local(i))
    for i in g.items(g.value(m, mf.entries)):
        a = g.value(i, mf.action)
        yield (
            i,
            g.value(i, rdf.RDF.type),
            g.value(a, qt.query) or a,
            list(g.objects(a, qt.data)),
            list(g.objects(a, qt.graphData)),
            g.value(i, mf.result),
        )


# Upper bounds by inspection of these public datasets. Use actual graph SET sizes,
# never an interpreter count. Each VALUES self-join produces 3^2+2^2=13 rows.
bounds = {
    **dict.fromkeys(
        [1, 2, 3, 4, 5, 6, 7, 20, 22, 25, 29, 41, 42, 46, 59, 63, 64, 67, 82, 170, 171, 176, 177], 8
    ),
    **dict.fromkeys([24, 32, 33, 34, 35, 83, 85, 86, 140, 141, 142, 163, 164, 181, 226, 229, 230], 2),
    **dict.fromkeys([51, 56, 57, 58, 65, 66, 166, 169, 228], 4),
    **dict.fromkeys([37, 60, 61, 62], 16),
}


def exclude(r):
    n = r["number"]
    suite = r["suite"].split("/")[-1]
    if r["kind"] != "QueryEval":
        return "manifest", r["kind"] + " has no published evaluation answer"
    if r["named"]:
        return (
            "dataset",
            "qt:graphData requires W3C named graphs, outside the single default graph profile",
        )
    if suite == "construct" or n in (232, 234):
        return "form", "CONSTRUCT"
    if suite == "property-path":
        return "algebra", "property-path syntax outside the triple-pattern profile"
    if suite == "cast":
        return "expression", "datatype conversion " + r["name"]
    if n in (9, 178, 179, 184, 231, 233):
        return "algebra", "ORDER BY"
    if n in (*range(14, 20), 43):
        return "aggregate", "GROUP_CONCAT"
    if n in (21, 23, 26, 27, 28, 40, 44, 45, 47):
        return "representation", "floating-point operand in SUM/AVG or MIN/MAX ordering"
    if n in (30, 118, 119, 182, 183) or 48 <= n <= 55:
        return "expression", "arithmetic value projection or BIND"
    if n in (31, 38, 39, 165, 185, 186, 187):
        return "expression", {
            31: "AVG of IF with type conversion",
            38: "xsd:integer",
            165: "COALESCE",
        }.get(n, "DATATYPE")
    if n == 143:
        return "expression", "division in NOT IN list"
    if suite == "functions":
        text = Path(r["query_file"]).read_text()
        calls = re.findall(r"(?i)\b([a-zA-Z_0-9]+)\s*\(", text)
        return "expression", "function outside comparison profile: " + ", ".join(
            dict.fromkeys(
                k.upper() for k in calls if k.upper() not in ("SELECT", "FILTER", "BIND", "WHERE", "ASK")
            )
        )
    if n == 174:
        return "expression", "STR ordering"
    if n in (172, 173, 175):
        return "bound", "six sets cross six sets gives 36 rows before filtering, exceeds 32"
    raise ValueError(r)


def inventory(root):
    root = root.resolve()
    assert subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip() == PIN
    assert not subprocess.check_output(["git", "-C", root, "status", "--porcelain", "--", "sparql"])
    S = root / "sparql"
    manifest = example("assurance_manifest", "sparq-conformance")

    def entries(*args):
        out = subprocess.check_output([manifest, root, *args], text=True)
        return list(map(json.loads, out.splitlines()))

    rows = entries()
    assert len(rows) == len({r["id"] for r in rows}) == 328

    def paths(values):
        return sorted(local(s) for s in values)

    for r, (i, kind, q, ds, gs, ans) in zip(
        rows, walk(S / "sparql11/manifest-sparql11-query.ttl"), strict=True
    ):
        assert str(i) == r["id"] and (kind == mf.QueryEvaluationTest) == (r["kind"] == "QueryEval")
        assert str(q) == r["base"] and paths(ds) == sorted(map(Path, r["data"]))
        assert paths(gs) == sorted(Path(v) for _, v in r["named"]) and all(
            k == Path(v).as_uri() for k, v in r["named"]
        )
        assert (str(ans) if ans else None) == (
            Path(r["result_file"]).as_uri() if r["result_file"] else None
        )
        r["sha256"] = {
            p: digest(Path(p))
            for p in [r["query_file"], *r["data"], *(p for _, p in r["named"]), r["result_file"]]
            if p
        }
        assert not r["withdrawn"] and not r["feature"]
    cases = {x["number"]: x for x in entries(",".join(map(str, bounds)))}
    assert set(cases) == bounds.keys()
    for r in rows:
        n = r["number"]
        if n in bounds:
            assert not r["named"] and r["kind"] == "QueryEval" and len(r["data"]) <= 1
            c = cases[n]
            nq = len(c["nt"].splitlines())
            b = [1, next(k for k in (4, 8, 16, 32, 64) if nq <= k), bounds[n]]
            r.update(
                scope="admitted",
                stage="profile",
                reason="reviewed default graph ASK/SELECT",
                bounds=b,
                quads=nq,
            )
            assert isinstance(c["expected"], bool) or len(c["expected"]["rows"]) <= b[2]
            c.update(bounds=b, quads=nq)
        else:
            stage, why = exclude(r)
            r.update(scope="excluded", stage=stage, reason=why)
    assert len(cases) == 53
    snapshot("inventory", rows)
    snapshot("exclusions", (r for r in rows if r["scope"] == "excluded"))
    print("inventory", dict(collections.Counter(r["stage"] for r in rows)), flush=True)
    return cases
