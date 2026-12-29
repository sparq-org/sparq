#!/usr/bin/env python3
"""Circuit-method (UltraHonk) proofs for the per-holder benchmark queries.

usage: circuit.py FIXTURE.json... [--reps 5] [--deadline EPOCH] [--forms select,ask]
                  [--sets n1,n4] [--queries ID,...] [--paths acir,noir]

Each (query, credential set) becomes a synthetic case for the
`sparq-zk-acir` campaign example: the holder's credentials re-issued under
`schnorr-poseidon2-merkle-2026`, one key per issuer, at most 64 statements
per credential. The smallest row bucket (4 to 32) and opening profile that
admit the data are chosen first; the direct-ACIR path is tried before the
Noir path. Proving and verification reuse `measure()` of
crates/sparq-zk-acir/examples/measure.py (bb write_vk, prove, verify, with
the public inputs checked against the reconstructed statement), so the
numbers are produced exactly as the paper's direct-ACIR campaign produces
them.

Needs CARGO_TARGET_DIR with release/examples/campaign built, the pinned nargo
and bb on PATH and msgpack. Prints `SPARQ-BENCH-RESULT <json>` lines: one
admission line per (query, set) and, when admitted, one line with the
quartiles of every timed step in seconds. Stops starting new cases after
--deadline (epoch seconds).
"""

import argparse
import json
import os
import shutil
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "crates/sparq-zk-acir/examples"))
import measure as M  # noqa: E402  (the repository's campaign driver)

MARK = "SPARQ-BENCH-RESULT "
METHOD = "urn:sparq:vcq:method:noir-query:v1"
ROWS = (4, 8, 16, 32)
PROFILES = (None, "long-objects", "extended")
LABEL = os.environ.get("SPARQ_BENCH_LABEL")


def emit(line):
    if LABEL:
        line["label"] = LABEL
    print(MARK + json.dumps(line, sort_keys=True), flush=True)


def case(q, creds, idx, rows, profile):
    issuers = [creds[i]["issuer"] for i in idx]
    x = dict(
        query=q["text"],
        sources=[creds[i]["nquads"] for i in idx],
        issuers=issuers,
        methods=[f"{i}#key-1" for i in issuers],
        roster={iss: 41 + k for k, iss in enumerate(issuers)},
        bounds={"credentials": len(idx), "quadsPerCredential": 64, "rowsPerTable": rows},
    )
    if profile:
        x["envelope"] = {"openingProfile": profile}
    return x


def generate(x, path):
    """Runs the campaign example once in a fresh directory; returns (dir, info, rss)."""
    d = Path(tempfile.mkdtemp(prefix="vc-holder-circuit-"))
    (d / "zk").symlink_to(ROOT / "zk", target_is_directory=True)
    (d / "case.json").write_text(json.dumps(x))
    output, _, peak = M.invoke(d, [M.BIN, d / "case.json", d, path])
    return d, json.loads(output), peak


def admit(q, creds, idx, path):
    """The first (rows, profile) the campaign admits, or the last refusal."""
    last = None
    for profile in PROFILES:
        for rows in ROWS:
            x = case(q, creds, idx, rows, profile)
            d, info, _ = generate(x, path)
            shutil.rmtree(d, ignore_errors=True)
            if "error" not in info:
                return x, None
            last = info
            if "capacity" not in info["error"].lower():
                return None, info
    return None, last


def stats(values):
    v = sorted(values)
    at = lambda f: v[round((len(v) - 1) * f)]
    return {"median": at(0.5), "q1": at(0.25), "q3": at(0.75)}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("fixtures", nargs="+")
    p.add_argument("--reps", type=int, default=5)
    p.add_argument("--deadline", type=float, default=float("inf"))
    p.add_argument("--forms", default="select,ask")
    p.add_argument("--sets", default="n1,n4")
    p.add_argument("--queries", default="")
    p.add_argument("--paths", default="acir,noir")
    a = p.parse_args()
    Path("/tmp/sparq_noir_query_crs").mkdir(exist_ok=True)
    only = set(filter(None, a.queries.split(",")))
    work = []
    for path in a.fixtures:
        f = json.loads(Path(path).read_text())
        for q in f["queries"]:
            if q["form"] not in a.forms.split(",") or (only and q["id"] not in only):
                continue
            for s in a.sets.split(","):
                if s in q["credentials"]:
                    work.append((f, q, s))
    # n1 cases first: they are cheaper and every query has its smallest set measured
    # before any deadline.
    work.sort(key=lambda w: (w[2], w[0]["benchmark"]))
    for f, q, s in work:
        creds = f["holders"][q["holder"]]["credentials"]
        idx = q["credentials"][s]
        base = {"method": METHOD, "benchmark": f["benchmark"], "query": q["id"], "form": q["form"],
                "set": s, "credentials": len(idx), "unit": "seconds"}
        if time.time() > a.deadline:
            emit(dict(base, admitted=None, skipped="deadline"))
            continue
        chosen = None
        refusals = {}
        for path in a.paths.split(","):
            try:
                x, refusal = admit(q, creds, idx, path)
            except Exception as e:
                refusals[path] = f"failed: {str(e)[-300:]}"
                continue
            if x is not None:
                chosen = (path, x)
                break
            refusals[path] = refusal.get("error")
        if chosen is None:
            emit(dict(base, admitted=False, refusal=refusals))
            continue
        path, x = chosen
        line = dict(base, admitted=True, path=path, refusal=refusals,
                    rows_per_table=x["bounds"]["rowsPerTable"],
                    opening_profile=x.get("envelope", {}).get("openingProfile", "solid"))
        samples, error = [], None
        for rep in range(a.reps):
            if time.time() > a.deadline:
                break
            try:
                d, info, peak = generate(x, path)
                samples.append(M.measure(d, info, path, peak, False, False, False))
                shutil.rmtree(d, ignore_errors=True)
            except Exception as e:
                error = str(e)[-400:]
                break
        line["reps"] = len(samples)
        if error:
            line["error"] = error
        if samples:
            first = samples[0]
            for k in ("circuit_size", "dyadic", "proof_bytes", "vk_bytes", "plan"):
                line[k] = first.get(k)
            for k in ("generate_s", "compile_s", "witness_s", "gates_s", "write_vk_s", "prove_s",
                      "verify_s", "answer_verify_s", "peak_rss_kib"):
                if all(k in s for s in samples):
                    line[k] = stats([s[k] for s in samples])
        emit(line)


if __name__ == "__main__":
    main()
