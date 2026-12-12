"""Independent manifest inventory, published results, corpus and payment controls."""

import json
import subprocess
from collections import Counter

import tomllib
from answers import check_cells, controls, matches, release
from common import ROOT, dump, example, execute, read, record, workspace

from .compare_check import compare, crosscheck


def corpus():
    folder = ROOT / "zk/sparql-evaluator/fixtures/conformance"
    default = (folder / "core.nt").read_text()
    for case in read(folder / "cases.json")["cases"]:
        source = case.get("dataset", default)
        lines = list(dict.fromkeys(s for s in source.splitlines() if s.strip()))
        result = case["expected"].get("result", {})
        expected = result.get("Ask", result.get("Select"))
        yield {
            "id": case["id"],
            "corpus": True,
            "query": case["query"],
            "bounds": [1, 16, 4],
            "quads": len(lines),
            "nt": "".join(s + "\n" for s in lines),
            "expected": expected,
        }


def solve(c, host):
    assert host["status"] == "ready", (c["id"], host.get("stage"), host.get("reason"))
    text = host["toml"]
    data = tomllib.loads(text)
    assert data["bounds"] == c.get("bounds", host.get("bounds"))
    assert data["request_digest"] == [7] * 32 and data["presentation_salt"] == [3] * 32
    assert all(n <= cap for n, cap in zip(host["tables"], host["capacities"], strict=True))
    answer, canonical = release(data["result"], host["variables"], host["dictionary"])
    assert canonical, (c["id"], answer)
    if "control" in c:
        assert data["signature_mode"] == 1 and matches(answer, host["expected"])
    else:
        assert data["signature_mode"] == 0
        check_cells(c, data, host["dictionary"], c["nt"])
        if c["expected"] is not None:
            assert matches(answer, c["expected"]), (c["id"], answer, c["expected"])
        if c.get("corpus"):
            assert matches(answer, host["engine"]), (c["id"], answer, host["engine"])
    result = execute(workspace(host["files"]), host["package"], text)
    assert result["status"] == "accepted", (c["id"], result)
    return dict(result, actual=answer, package=host["package"])


def run(args):
    controls()
    binary = example("assurance_cells")
    comparator = example("assurance_compare", "sparq-conformance")
    if args.corpus:
        group = "corpus"
        jobs = list(corpus())
    elif args.payments:
        from .payments import grid, match

        group = "payments"
        jobs = list(grid())
    else:
        from .classify import inventory

        group = "w3c"
        cases = inventory(args.rdf_tests)
        jobs = [cases[i] for i in ((140, 141, 164) if args.smoke else sorted(cases))]
    assert jobs and len({c["id"] for c in jobs}) == len(jobs)
    counts = Counter()
    for c in jobs:
        host = json.loads(subprocess.check_output([binary], input=dump(c), text=True))
        if args.corpus and host["status"] == "refused":
            assert host["stage"] in ("lower", "evaluate", "serialize", "codegen")
            row = {"status": "refused", "reason": host["reason"], "stage": host["stage"]}
        elif args.payments and c["invalid"]:
            assert (
                host["stage"] == "admit"
                and host.get("reason") == "invalid query-method input: issuer authorization set"
            ), host
            row = {"status": "refused", "reason": host["reason"]}
        else:
            row = solve(c, host)
            if group == "w3c":
                crosscheck(c, row["actual"])
                compare(comparator, result_file=c["result_file"], actual=row["actual"])
        if args.guest:
            row["guest"] = match(args.guest, c, host, row, comparator)
        record(group, dict(id=c["id"], **row))
        counts[row["status"]] += 1
        print(c["id"], row["status"], row.get("reason", ""), flush=True)
    assert counts["accepted"] and sum(counts.values()) == len(jobs)
    print(group, dict(counts))
