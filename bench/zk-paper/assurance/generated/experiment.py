"""Seeded differential queries. Commit to the sample before calling any engine."""

from collections import Counter

import tomllib
from answers import controls as check_comparator
from common import example, execute, read, record, snapshot, workspace

from . import cases, controls, extra, gadgets
from .adjudicate import Arq, reductions
from .decode import PUBLIC, decode
from .host import Rust, assess, same


def witness(c, h, rust, cohort):
    v = rust.query(c, emit=True)
    assert v["plan"] == h["host"]["plan"] and same(v["answer"], h["host"]["answer"])
    root = workspace(v["files"])
    pkg = "query_" + v["plan"]
    data = tomllib.loads(v["toml"])
    answer, canonical = decode(c, v, data)
    assert canonical and same(answer, v["answer"])
    comparisons = {key: same(answer, h.get(key)) for key in ("ox", "rd")}
    assert all(agrees == h["host_" + key] for key, agrees in comparisons.items())
    result = execute(root, pkg, v["toml"])
    record(
        cohort,
        dict(
            id=c["id"],
            pair=c["pair"],
            plan=v["plan"],
            answer=answer,
            **comparisons,
            **result,
        ),
    )
    assert result["status"] == "accepted", result
    abi = read(root / "target" / (pkg + ".json"))["abi"]
    assert PUBLIC == [p["name"] for p in abi["parameters"] if p["visibility"] == "public"]
    if c["id"] == "g01465":
        controls.run(root, pkg, v["toml"])


def run(args):
    check_comparator()
    if args.smoke:
        # Preselected ASK, projection, and join with duplicate solutions.
        primary = [
            cases.draw(f"g{i:05}", cases.FAMILIES[i % 12], cases.MASTER * 100000000 + i * 1000)
            for i in (4452, 1465, 3470)
        ]
        sample = primary
        edges = [c for c in cases.boundaries() if c["id"] == "edge-join-5"]
    else:
        primary = cases.generate()
        sample = sorted((c for c in primary if "sample" in c), key=lambda c: c["sample"])
        edges = list(cases.boundaries())
    assert any(c["id"] == "g01465" for c in sample)
    assert len(edges) == (1 if args.smoke else 9)
    cohorts = [("primary", primary, sample), ("boundary", edges, [c for c in edges if c["admitted"]])]
    if not args.smoke:
        cohorts.append(("extension", *extra.extension(primary)))
    rust = Rust(example("assure_generated"))
    java = Arq(args.jena) if args.jena else None
    findings = Counter()
    try:
        for group, inputs, selected in cohorts:
            snapshot(group + "-inputs", inputs)
            snapshot(group + "-sample", selected)
            refs = {}
            counts = Counter()
            for c in inputs:
                h = assess(c, rust)
                refs[c["id"]] = h
                if java:
                    arq = java.query(c)
                    h.update(arq=arq, arq_host=same(arq, h["host"].get("answer")))
                    if "answer" in h["host"] and not h["arq_host"]:
                        findings["arq_disagree"] += 1
                record(group + "-host", h)
                counts[h["verdict"]] += 1
                if h["verdict"] not in ("agree", "expected_capacity"):
                    findings[h["verdict"]] += 1
            print(group, dict(counts), flush=True)
            assert sum(counts.values()) == len(inputs) == len(refs)
            solved = 0
            for c in selected:
                h = refs[c["id"]]
                if "answer" in h["host"]:
                    witness(c, h, rust, group + "-witness")
                    solved += 1
            print(group, "selected", len(selected), "executed", solved, flush=True)
            if solved != len(selected):
                findings["unexecuted_sample"] += len(selected) - solved
            if group == "primary" and not args.smoke:
                sampled = {c["id"] for c in selected}
                for c in inputs:
                    h = refs[c["id"]]
                    if c["id"] not in sampled and h["verdict"] == "disagree":
                        witness(c, h, rust, "disputes")
                for c in reductions(inputs, refs, rust):
                    h = assess(c, rust)
                    if java:
                        h["arq"] = java.query(c)
                    record("reductions", {"case": c, "host": h})
                    if "answer" in h["host"]:
                        witness(c, h, rust, "reduced-witness")
        if not args.smoke:
            gadgets.main()
    finally:
        rust.close()
        if java:
            java.close()
    if findings:
        raise SystemExit(f"Review differential findings (including unselected cases) {dict(findings)}")
