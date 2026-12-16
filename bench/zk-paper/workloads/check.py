#!/usr/bin/env python3
"""Checks a built workload and records the reference answers.

usage: check.py <built-dir> <sparq-cli> [--strict]

For every family: every wanted probe has a query (coverage), and the
reference engine (sparq-cli over dataset.nq) answers every query. Each answer
goes to <family>/answers/<id>.json with its row count. A query whose answer
is empty (no rows, ASK false, empty graph) is flagged "vacuous": it still
exercises the feature's code path, but a reviewer should see it; --strict
fails on vacuous probe queries other than those that are empty by design.
Writes <built-dir>/coverage.tsv (probe x family -> query id, rows).
"""

import json
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from probes import PROBES  # noqa: E402

# Probes whose answer is empty or false by design.
EMPTY_BY_DESIGN = {"empty-global", "empty-template", "empty-graph", "ask-offset", "absent-star", "nullable",
                   "in-list", "not-exists", "minus"}


# Standard queries whose answer is empty or false by design.
EMPTY_STANDARD = {"credentials/std-ask-false", "sp2b/std-q12c"}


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
    return {"status": "ok", "rows": len(rows), "bindings": rows}


def main(argv):
    built, cli = Path(argv[1]), argv[2]
    strict = "--strict" in argv
    families = sorted(p.parent.name for p in built.glob("*/manifest.tsv"))
    cover = [["probe", "class"] + families]
    problems = []
    per_family = {}
    for fam in families:
        root = built / fam
        rows = [l.split("\t") for l in (root / "manifest.tsv").read_text().splitlines()[1:]]
        (root / "answers").mkdir(exist_ok=True)
        results = {}
        for qid, kind, probe, cls, _src in rows:
            q = (root / "queries" / f"{qid}.rq").read_text()
            r = run(cli, root / "dataset.trig", q)
            (root / "answers" / f"{qid}.json").write_text(json.dumps(r, indent=1, ensure_ascii=False) + "\n")
            results[qid] = (kind, probe, r)
            if r["status"] != "ok":
                problems.append(f"{fam}/{qid}: reference engine error: {r['error']}")
            elif r["rows"] == 0 and kind == "standard" and f"{fam}/{qid}" not in EMPTY_STANDARD:
                problems.append(f"{fam}/{qid}: standard query has no matches")
            elif r["rows"] == 0 and probe not in EMPTY_BY_DESIGN and strict:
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
            elif r["rows"] == 0 and kind == "standard" and f"{fam}/{qid}" not in EMPTY_STANDARD:
                s["empty_standard"].append(qid)
    (built / "check.json").write_text(json.dumps({"summary": summary, "problems": problems}, indent=1) + "\n")
    print(json.dumps(summary, indent=1))
    for p in problems:
        print("PROBLEM", p)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
