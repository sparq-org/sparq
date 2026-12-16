#!/usr/bin/env python3
"""Checks a built workload and records the reference answers.

usage: check.py <built-dir> <sparq-cli> [--strict] [--fit <limits.json>]

For every family: every wanted probe has a query (coverage), and the
reference engine (sparq-cli over the query's cases/<id>/dataset.trig)
answers every query. Each answer
goes to <family>/answers/<id>.json with its row count. A query whose answer
is empty (no rows, ASK false, empty graph) is flagged "vacuous": it still
exercises the feature's code path, but a reviewer should see it; --strict
fails on vacuous probe queries other than those that are empty by design.
Every answer must fit the request profile (at most 64 rows). --fit updates
<limits.json> with a smaller fill budget for each case over it (0 = a single
match and no fill); rebuild with CASE_LIMITS=<limits.json> and check again.
Writes <built-dir>/coverage.tsv (probe x family -> query id, rows).
"""

import json
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from probes import PROBES  # noqa: E402
from build import EMPTY_BY_DESIGN, EMPTY_STANDARD  # noqa: E402


MAX_ROWS = 64


def nondeterministic(query):
    """Whether SPARQL leaves the exact answer open: SAMPLE, the order inside
    GROUP_CONCAT, or LIMIT/OFFSET without ORDER BY. Such answers are left
    unchecked by the runner."""
    q = query.upper()
    return ("SAMPLE(" in q or "GROUP_CONCAT(" in q
            or (re.search(r"\b(LIMIT|OFFSET)\b", q) is not None and "ORDER BY" not in q))


def ordered(query):
    """Whether the outermost query orders its solutions: an ORDER BY after the
    last closing brace (solution modifiers follow the WHERE clause)."""
    return re.search(r"\bORDER\s+BY\b", query[query.rfind("}") + 1:], re.I) is not None


def run(cli, data, query):
    out = subprocess.run([cli, "query", str(data), "trig", query, "--format", "json"],
                         capture_output=True, text=True, timeout=120)
    if out.returncode != 0:
        return {"status": "error", "error": (out.stderr or out.stdout).strip()[-400:]}
    text = out.stdout.strip()
    try:
        doc = json.loads(text)
    except json.JSONDecodeError:
        # CONSTRUCT answers come back as N-Triples
        lines = [l for l in text.splitlines() if l.strip() and not l.startswith("(")]
        return {"status": "ok", "rows": len(lines), "graph": lines}
    if "boolean" in doc:
        return {"status": "ok", "rows": int(bool(doc["boolean"])), "boolean": doc["boolean"]}
    rows = doc.get("results", {}).get("bindings", [])
    return {"status": "ok", "rows": len(rows), "vars": doc.get("head", {}).get("vars", []),
            "bindings": rows, "ordered": ordered(query)}


def main(argv):
    built, cli = Path(argv[1]), argv[2]
    strict = "--strict" in argv
    families = sorted(p.parent.name for p in built.glob("*/manifest.tsv"))
    cover = [["probe", "class"] + families]
    problems = []
    per_family = {}
    for fam in families:
        root = built / fam
        base = fam.removesuffix("-small")
        rows = [l.split("\t") for l in (root / "manifest.tsv").read_text().splitlines()[1:]]
        (root / "answers").mkdir(exist_ok=True)
        results = {}
        for qid, kind, probe, cls, _src in rows:
            q = (root / "queries" / f"{qid}.rq").read_text()
            r = run(cli, root / "cases" / qid / "dataset.trig", q)
            if nondeterministic(q):
                r["nondeterministic"] = True
            (root / "answers" / f"{qid}.json").write_text(json.dumps(r, indent=1, ensure_ascii=False) + "\n")
            results[qid] = (kind, probe, r)
            if r["status"] != "ok":
                problems.append(f"{fam}/{qid}: reference engine error: {r['error']}")
            elif r["rows"] == 0 and kind == "standard" and f"{base}/{qid}" not in EMPTY_STANDARD:
                problems.append(f"{fam}/{qid}: standard query has no matches")
            elif r["rows"] > 0 and kind == "standard" and f"{base}/{qid}" in EMPTY_STANDARD:
                problems.append(f"{fam}/{qid}: answer is empty or false by design but has matches")
            elif r["rows"] == 0 and kind == "probe" and probe not in EMPTY_BY_DESIGN and strict:
                problems.append(f"{fam}/{qid}: vacuous probe query")
        per_family[fam] = results
    for probe, cls, _sig, _t in PROBES:
        line = [probe, cls]
        for fam in families:
            hits = [(q, r) for q, (k, p, r) in per_family[fam].items() if p == probe]
            if not hits:
                problems.append(f"{fam}: no query covers probe {probe}")
                line.append("MISSING")
            else:
                q, r = hits[0]
                line.append(f"{q}:{r.get('rows', 'error')}")
        cover.append(line)
    over = {f"{fam}/{q}": r["rows"] for fam, res in per_family.items()
            for q, (_k, _p, r) in res.items() if r.get("rows", 0) > MAX_ROWS}
    for key, n in sorted(over.items()):
        problems.append(f"{key}: {n} rows, over the profile's {MAX_ROWS}")
    if "--fit" in argv:
        path = Path(argv[argv.index("--fit") + 1])
        limits = json.loads(path.read_text()) if path.exists() else {}
        for key in over:
            fam, qid = key.split("/", 1)
            n = sum(1 for f in (built / fam / "cases" / qid).glob("cred-*.nt") for _ in f.open())
            prev = limits.get(key, n)
            limits[key] = 0 if prev <= 16 else prev // 2
        path.write_text(json.dumps(limits, indent=1, sort_keys=True) + "\n")
    (built / "coverage.tsv").write_text("\n".join("\t".join(r) for r in cover) + "\n")
    summary = {}
    for fam, results in per_family.items():
        s = summary.setdefault(fam, {"queries": 0, "errors": 0, "vacuous_probes": [], "empty_standard": []})
        for qid, (kind, probe, r) in results.items():
            s["queries"] += 1
            if r["status"] != "ok":
                s["errors"] += 1
            elif r["rows"] == 0 and kind == "probe" and probe not in EMPTY_BY_DESIGN:
                s["vacuous_probes"].append(probe)
            elif r["rows"] == 0 and kind == "standard" and f"{fam.removesuffix('-small')}/{qid}" not in EMPTY_STANDARD:
                s["empty_standard"].append(qid)
    (built / "check.json").write_text(json.dumps({"summary": summary, "problems": problems}, indent=1) + "\n")
    print(json.dumps(summary, indent=1))
    for p in problems:
        print("PROBLEM", p)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
