#!/usr/bin/env python3
"""Compare a single gather, emitting coverage-first Markdown and a raw trial CSV."""

import argparse
import csv
import hashlib
import json
import re
from collections import Counter, defaultdict
from pathlib import Path
from statistics import geometric_mean, median

SP2B = Path(__file__).resolve().parents[2] / "bench/sp2b"
SEPARATE_LOADERS = {"oxigraph", "fuseki", "qlever"}


def set_sp2b_references(queries, corpus_sha256):
    """Resolve from the input bytes, including for v1 envelopes with scale-only references."""
    data = json.loads((SP2B / "expected-5m-v1.01.json").read_text())
    entries = data["queries"] if corpus_sha256 == data["corpus_sha256"] else {}
    for query in queries:
        digest = hashlib.sha256(query["text"].encode()).hexdigest()
        recorded = query.setdefault("sha256", digest)
        entry = entries.get(query["id"])
        query["reference"] = entry["reference"] if entry and entry["sha256"] == digest == recorded else None


def load_peak(engine, load):
    """Recheck both components even when an older envelope reports a combined peak."""
    if engine in SEPARATE_LOADERS:
        peaks = [load.get("offline_peak_bytes"), load.get("server_peak_bytes")]
    else:
        peaks = [load.get("server_peak_bytes", load.get("peak_bytes"))]
    return max(peaks) if all(type(p) is int and p > 0 for p in peaks) else None


def answer(query, trial):
    if query["kind"] == "ASK":
        if type(trial["boolean"]) is not bool:
            raise ValueError("missing ASK boolean")
        return trial["boolean"], None
    if type(trial["rows"]) is not int or not re.fullmatch("[0-9a-f]{64}", trial["sha256"] or ""):
        raise ValueError("missing SELECT count or hash")
    return trial["rows"], trial["sha256"]


def compare(query, trials, voters):
    """One vote per engine, only for three successful, identical timed answers."""
    checks = {}
    votes = {}
    ref = query["reference"]
    for engine, records in trials.items():
        timed = [t for t in records if t["phase"] == "timed"]
        ok = [t for t in timed if t["status"] == "ok"]
        answers = {answer(query, t) for t in ok}
        complete = len(timed) == 3 and {t["trial"] for t in ok} == {1, 2, 3}
        match = ref is not None and complete and all(a[0] == ref for a in answers)
        checks[engine] = {
            "error": any(t["status"] == "error" for t in timed),
            "timeout": any(t["status"] == "timeout" for t in timed),
            "crashed": any(t["status"] in ("crashed", "crashed-not-run") for t in records),
            "oom": any(t.get("oom") for t in records),
            "skipped-after-crashes": any(t["status"] == "skipped-after-crashes" for t in records),
            "reference_match": match,
            "disagreement": len(answers) > 1,
            "validated": False,
            "unverified": False,
            "median_ms": None,
        }
        if complete and len(answers) == 1:
            votes[engine] = answers.pop()
            checks[engine]["median_ms"] = median(t["latency_ms"] for t in ok)

    counts = Counter(votes.values())
    majority = next((a for a, n in counts.items() if n >= 2 and 2 * n > voters), None)
    # The oracle only specifies cardinality. Don't bless competing hashes for
    # that cardinality: require a majority to resolve such a conflict.
    matching = {a for a in counts if a[0] == ref}
    for engine, a in votes.items():
        check = checks[engine]
        check["same_count_or_boolean"] = [e for e, v in votes.items() if e != engine and v[0] == a[0]]
        check["same_answer"] = [e for e, v in votes.items() if e != engine and v == a]
        if ref is not None:
            valid = check["reference_match"] and (len(matching) == 1 or a == majority)
        else:
            valid = a == majority
        check["validated"] = valid
        check["disagreement"] = not valid and (ref is not None or len(counts) > 1)
        check["unverified"] = not valid and not check["disagreement"]
    return checks


def crosscheck(docs, table_v=None):
    """Refresh SP²Bench references in memory before scoring the raw trials."""
    first = next(iter(docs.values()))
    for doc in docs.values():
        if doc["suite"] == "sp2b":
            set_sp2b_references(doc["queries"], doc["corpus"].get("sha256"))
        for key in (
            "run",
            "engines",
            "git_commit",
            "machine",
            "suite",
            "scale",
            "corpus",
            "queries",
            "deadline_s",
        ):
            if first[key] != doc[key]:
                raise ValueError(f"cannot compare different {key} values")
    engines = first["engines"]
    if set(docs) - set(engines):
        raise ValueError("unexpected engine")
    voters = sum(docs.get(e, {}).get("status") != "skipped" for e in engines)
    raw = defaultdict(list)
    checks = {e: {} for e in engines}
    for engine, doc in docs.items():
        for trial in doc["trials"]:
            raw[engine, trial["instance"]].append(trial)
    for query in first["queries"]:
        key = query["id"]
        if table_v and key in table_v:
            query = dict(query, reference=table_v[key])
        votes = compare(query, {e: raw[e, key] for e in engines}, voters)
        for e in engines:
            checks[e][key] = votes[e]
    return checks


def common_instances(checks):
    return set.intersection(*({k for k, c in by_id.items() if c["validated"]} for by_id in checks.values()))


def sensitivity(docs, checks, queries, common):
    # Table V covers SELECT only. Keep the same input guards, ASK answers and voting rules.
    title = "SP²Bench sensitivity to Table V SELECT counts"
    counts = {
        k: q["reference"] for k, q in queries.items() if q["kind"] == "SELECT" and q["reference"] is not None
    }
    if not counts:
        return f"{title} is unavailable because no SELECT references matched the inputs."
    published = {}
    for line in (SP2B / "expected-rows-ec2.tsv").read_text().splitlines():
        if line.startswith("5000000\t"):
            _, key, rows = line.split("\t")
            if key in counts:
                published[key] = int(rows)
    changes = []
    alternate = crosscheck(docs, published)
    fields = {
        "validated": "validated",
        "reference_match": "reference matches",
        "disagreement": "disagreements",
    }
    for key, ref in counts.items():
        if ref == published[key]:
            continue
        groups = defaultdict(list)
        for engine, by_id in checks.items():
            before, after = by_id[key], alternate[engine][key]
            delta = [
                f"{label} {after[field] - before[field]:+d}"
                for field, label in fields.items()
                if after[field] != before[field]
            ]
            if delta:
                groups[", ".join(delta)].append(engine)
        details = " / ".join(f"{', '.join(engines)} ({d} per engine)" for d, engines in groups.items())
        changes.append(f"{key} ({ref} → {published[key]}) — {details or 'no scoring change'}")
    changed = sorted(common ^ common_instances(alternate))
    impact = f"changes for {', '.join(changed)}" if changed else "is unchanged"
    return f"{title} — {' / '.join(changes) or 'no change for matching inputs'}. The common set {impact}."


def latency_stats(valid, common, templates):
    groups = defaultdict(list)
    for key in sorted(common):
        groups[templates[key]].append(valid[key])
    times = valid.values()
    gm = geometric_mean(geometric_mean(group) for group in groups.values()) if groups else None
    return (
        median(times) if times else None,
        min(times, default=None),
        max(times, default=None),
        gm,
        len(common),
        len(groups),
    )


def fmt(value):
    if value is None:
        return "—"
    return f"{value:.1f}" if value >= 1000 else f"{value:.4g}"


def table(title, columns, rows):
    print(f"\n## {title}\n")
    print("| " + " | ".join(columns) + " |")
    print("|" + "---|" * len(columns))
    for row in rows:
        print("| " + " | ".join(map(str, row)) + " |")


def summarize(directory, csv_path):
    suites = defaultdict(dict)
    identity = None
    for path in sorted(directory.glob("*.json")):
        doc = json.loads(path.read_text())
        if doc.get("schema") != "resource-paper-v1":
            continue
        current = doc["run"], doc["machine"]["host_label"], doc["git_commit"]
        suite, engine = doc["suite"], doc["engine"]
        if (identity and identity != current) or engine in suites[suite]:
            raise ValueError("use a single gather directory without duplicate engines")
        identity = current
        suites[suite][engine] = doc
    if not suites:
        raise ValueError(f"no resource paper envelopes in {directory}")

    coverage, latencies, loads, issues = [], [], [], []
    sensitivity_line = None
    fields = [
        "run",
        "suite",
        "scale",
        "engine",
        "template",
        "instance",
        "phase",
        "trial",
        "status",
        "http_status",
        "reused",
        "latency_ms",
        "rows",
        "boolean",
        "sha256",
        "message",
        "reference",
        "reference_match",
        "disagreement",
        "validated",
        "median_ms",
        "oom",
    ]
    with csv_path.open("w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=fields, extrasaction="ignore")
        writer.writeheader()
        for suite, docs in suites.items():
            checks = crosscheck(docs)
            first = next(iter(docs.values()))
            queries = {q["id"]: q for q in first["queries"]}
            templates = {k: q["template"] for k, q in queries.items()}
            refs = sum(q["reference"] is not None for q in queries.values())
            common = common_instances(checks)
            if suite == "sp2b":
                sensitivity_line = sensitivity(docs, checks, queries, common)
            for engine, by_id in checks.items():
                doc = docs.get(engine, {})
                valid = {k: c["median_ms"] for k, c in by_id.items() if c["validated"]}
                names = [
                    "disagreement",
                    "error",
                    "timeout",
                    "crashed",
                    "oom",
                    "skipped-after-crashes",
                    "unverified",
                ]
                counts = {name: [k for k, c in by_id.items() if c[name]] for name in names}
                matched = sum(c["reference_match"] for c in by_id.values())
                label = f"{suite} ({first['scale']})"
                coverage.append(
                    [
                        label,
                        engine,
                        doc.get("status", "missing"),
                        f"{len(valid)}/{len(queries)}",
                        f"{matched}/{refs}" if refs else "—",
                        *map(len, counts.values()),
                    ]
                )
                for issue, ids in counts.items():
                    if ids:
                        issues.append(f"- {suite} {engine} {issue} — {', '.join(sorted(ids))}")
                if doc.get("message"):
                    issues.append(f"- {suite} {engine} — {doc['message']}")
                stats = latency_stats(valid, common, templates)
                latencies.append([label, engine, *map(fmt, stats[:4]), *stats[4:]])
                load = doc.get("load", {})
                peak = load_peak(engine, load)
                loads.append(
                    [
                        label,
                        engine,
                        fmt(load.get("seconds")),
                        fmt(peak / 2**20) if peak is not None else "unavailable",
                        load.get("source", "—"),
                    ]
                )
                for t in doc.get("trials", []):
                    key = t["instance"]
                    q = queries[key]
                    writer.writerow(
                        dict(
                            {**by_id[key], **t},
                            oom=t.get("oom"),  # Evidence belongs to the individual trial.
                            run=doc["run"],
                            suite=suite,
                            scale=doc["scale"],
                            engine=engine,
                            template=q["template"],
                            reference=q["reference"],
                        )
                    )

    print(f"# Resource paper gather on {identity[1]}\n\n{identity[0]} at `{identity[2]}`")
    table(
        "Coverage",
        [
            "Suite (scale)",
            "Engine",
            "Run",
            "Validated",
            "Reference matches",
            "Disagreements",
            "Errors",
            "Timeouts",
            "Crashed",
            "OOM",
            "Skipped after crashes",
            "Unverified",
        ],
        coverage,
    )
    print(
        "\nCounts are instances. Failures can overlap. Errors and timeouts cover timed trials. "
        "Crashes include warm-ups. OOM counts crashes with evidence of an out-of-memory kill. "
        "Validation requires three identical timed successes and a reference "
        "match or a strict majority of participating engines (at least two). Conflicting hashes "
        "for a reference count require a majority. A dash means unavailable."
    )
    if sensitivity_line:
        print(f"\n{sensitivity_line}")
    if issues:
        print()
        print(*issues, sep="\n")
    table(
        "Full-response latency (ms)",
        [
            "Suite (scale)",
            "Engine",
            "Median",
            "Min",
            "Max",
            "Common geometric mean",
            "Common instances",
            "Templates",
        ],
        latencies,
    )
    print(
        "\nMedian and range use each engine’s validated instance medians. The geometric mean "
        "uses only instances validated by every requested engine, with equal weight per template. "
        "This subset can favor easier queries."
    )
    table(
        "Empty store to successful probe",
        ["Suite (scale)", "Engine", "Load (s)", "Peak (MiB)", "Peak source"],
        loads,
    )
    print(
        "\nPeak is the high-water mark through readiness. Separate loaders require both "
        "loader and server readings and use the larger of the two. "
        "Container memory includes file cache."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "directory", type=Path, nargs="?", default=Path("bench/competitor-results/resource-paper")
    )
    parser.add_argument("--csv", type=Path, help="default: trials.csv in the gather directory")
    args = parser.parse_args()
    summarize(args.directory, args.csv or args.directory / "trials.csv")
