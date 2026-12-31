#!/usr/bin/env python3
# [FABLE-5] sq-hmd7l.15 — bench/jsonld gather orchestrator (called by
# `run.sh --gather` AFTER the smoke gates pass; see README.md).
#
# INVARIANT (the load-bearing rule of this suite): NO throughput row is emitted
# for any engine until the OUTPUT-EQUALITY gate for that (fixture, op) pair has
# passed on this run — expand via the conformance deep-equality comparator,
# flatten/tordf via canonical-RDF-dataset equality, compact via the
# losslessness oracle (every engine's compacted output must re-parse to the
# input's dataset). Pairs that fail the gate are EXCLUDED and the exclusion is
# recorded in the envelope (never silently dropped).
#
# --products and --samples add the corpora of corpus.py. The generated documents
# come with their expected output. The real ones have none, so there two engines
# must agree on a document before it counts, and the others are left out by line.
#
# Peers are GATHER-ONLY (never committed dependencies):
#   jsonld.js  — `npm install jsonld` into a scratch dir; pass --node-path or
#                set NODE_PATH to its node_modules.
#   titanium   — set TITANIUM_CP to the pinned jars (see jsonld_adapter.py);
#                skipped (and recorded as skipped) when unset.
#
# Results land in bench/competitor-results/<engine>-jsonld-bench-<UTC>.json
# (git-ignored, regenerable) per bench/competitors.json `results_layout`.
# Every timing in the envelope is advisory wall-clock; `quiet_box` records
# whether the host gives trustworthy absolute numbers. Work-box timings are
# NON-canonical and never land in committed markdown.
import argparse
from dataclasses import dataclass, field, replace
import datetime
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

import corpus

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
FIX = Path(ROOT, "bench", "jsonld", "fixtures")
CORPUS = Path(ROOT, "bench", "jsonld", "corpus")
OUTDIR = os.path.join(ROOT, "bench", "competitor-results")
BIN = os.environ.get(
    "BENCH_JSONLD", os.path.join(ROOT, "target", "release", "examples", "bench_jsonld")
)
FIXTURES = ["wdc-product", "people-graph", "context-heavy"]
OPS = ["expand", "flatten", "compact", "tordf"]


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def sparq_bin(args_list):
    return run([BIN] + args_list)


def env_block():
    cpu = ""
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as f:
            for line in f:
                if line.startswith("model name"):
                    cpu = line.split(":", 1)[1].strip()
                    break
    except OSError:
        pass
    commit = run(["git", "-C", ROOT, "rev-parse", "--short", "HEAD"]).stdout.strip()
    return {
        "host_class": "github-runner" if os.environ.get("GITHUB_ACTIONS") == "true" else platform.node(),
        "cpu_model": cpu,
        "nproc": os.cpu_count() or 0,
        "os": platform.system(),
        "kernel": platform.release(),
        "quiet_box": bool(os.environ.get("SPARQ_QUIET_BOX")),
        "gathered_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H-%M-%SZ"),
        "git_commit": commit,
    }


@dataclass
class Case:
    """One input. `expected` has the file that each operation is judged against. It is empty
    for a corpus of real documents, where the engines are judged against each other."""
    name: str
    input: Path
    context: Path
    expected: dict = field(default_factory=dict)
    contexts: Path | None = None


def fixture(name):
    expected = FIX / "expected"
    return Case(name, FIX / f"{name}.jsonld", FIX / "contexts" / f"{name}-context.jsonld", {
        "expand": expected / f"{name}.expanded.jsonld",
        "flatten": expected / f"{name}.flattened.jsonld",
        "tordf": expected / f"{name}.nq",
        # Losslessness: the compacted output must re-parse to the INPUT's dataset.
        "compact": FIX / f"{name}.jsonld",
    })


def generated(count):
    path = corpus.generate(count, CORPUS)
    dataset = path.with_suffix(".nq")
    return Case(path.stem, path, CORPUS / "graph-context.jsonld", {
        "expand": path.with_suffix(".expanded.jsonld"),
        "flatten": dataset, "tordf": dataset, "compact": dataset,
    })


def samples():
    corpus.fetch(CORPUS)
    return [Case(name, CORPUS / f"{name}.ndjson", CORPUS / "schema-org-vocab.jsonld",
                 contexts=CORPUS / "contexts.json")
            for name in ("schema-org-examples", "schema-org-vocabulary")]


def engine_command(engine, case, op, node_path):
    contexts = ["--contexts", str(case.contexts)] if case.contexts else []
    adapters = Path(ROOT, "scripts", "bench-adapters")
    options = ["--op", op, "--input", str(case.input), *contexts]
    options += ["--context", str(case.context)] if op == "compact" else []
    if engine == "jsonld-js":
        env = dict(os.environ, NODE_PATH=node_path or os.environ.get("NODE_PATH", ""))
        return ["node", str(adapters / "jsonld_adapter.mjs"), *options], env
    return [sys.executable, str(adapters / "jsonld_adapter.py"), *options], None


def output(engine, case, op, tmp, node_path):
    """The file with the engine's output for `op`, or None if it has none."""
    # dataset-equal sniffs by extension: toRdf artifacts are N-Quads, the rest JSON.
    extension = ".ndjson" if case.contexts else ".nq" if op == "tordf" else ".json"
    out = Path(tmp, f"{engine}-{case.name}-{op}{extension}")
    if engine == "sparq":
        context = [str(case.context)] if op == "compact" else []
        contexts = ["--contexts", str(case.contexts)] if case.contexts else []
        r = sparq_bin([op, str(case.input), *context, *contexts, "--out", str(out)])
    else:
        command, env = engine_command(engine, case, op, node_path)
        r = run([*command, "--iters", "0", "--out", str(out)], env=env)
    if r.returncode != 0:
        print(f"[gather] {engine} {case.name} {op}: {r.stderr.strip()[:300]}", file=sys.stderr)
        return None
    return out


def timing(engine, case, op, args):
    # A larger input needs fewer passes: about 20 MB in all, but at least three.
    iters = max(3, min(args.iters, 20_000_000 // case.input.stat().st_size))
    options = ["--iters", str(iters), "--warmup", str(min(args.warmup, iters))]
    if engine == "sparq":
        context = [str(case.context)] if op == "compact" else []
        contexts = ["--contexts", str(case.contexts)] if case.contexts else []
        r = sparq_bin(["time", op, str(case.input), *context, *contexts, *options])
        if r.returncode != 0:
            return None
        # jsonld_<op>  file  bytes  iters  us_per_op  docs_per_s  mb_per_s
        f = r.stdout.strip().split("\t")
        return {"bytes": int(f[2]), "us_per_op": float(f[4]), "docs_per_s": float(f[5]),
                "mb_per_s": float(f[6])}
    command, env = engine_command(engine, case, op, args.node_path)
    r = run([*command, *options], env=env)
    if r.returncode != 0:
        return None
    envelope = json.loads(r.stdout.strip().splitlines()[-1])
    return {key: envelope.get(key) for key in
            ("bytes", "us_per_op", "docs_per_s", "mb_per_s", "engine_version")}


def matches(case, op, out):
    """Output-equality gate for one (case, op, engine-output). True = row may be timed."""
    command = "equal" if op == "expand" else "dataset-equal"
    return sparq_bin([command, str(out), str(case.expected[op])]).returncode == 0


def disagreements(kind, a, b):
    """The lines of two corpus outputs that are not the same, or None if they can't be compared."""
    r = sparq_bin(["agree", kind, str(a), str(b)])
    return {int(line) for line in r.stdout.split()} if r.returncode in (0, 1) else None


def judged_against_each_other(case, op, engines, tmp, args):
    """For real documents. Returns the case with the documents on which all engines agree, the
    engines that took part, and the numbers of the other documents."""
    outputs = {e: output(e, case, op, tmp, args.node_path) for e in engines}
    outputs = {e: out for e, out in outputs.items() if out}
    # A compacted document must have the dataset that sparq's toRdf gives, and that one is
    # compared with the peers under its own operation.
    reference = output("sparq", case, "tordf", tmp, None) if op == "compact" else outputs.get("sparq")
    if reference is None or len(outputs) < 2:
        return None, [], []
    differing = set()
    for engine, out in outputs.items():
        lines = disagreements("documents" if op == "expand" else "datasets", out, reference)
        if lines is None:
            return None, [], []
        differing |= lines
    kept = Path(tmp, f"{case.name}-{op}-kept.ndjson")
    documents = case.input.read_text(encoding="utf-8").splitlines()
    kept.write_text("".join(
        d + "\n" for i, d in enumerate(documents) if i not in differing), encoding="utf-8")
    agreed = replace(case, input=kept) if len(differing) < len(documents) else None
    return agreed, list(outputs), sorted(differing)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--iters", type=int, default=50)
    ap.add_argument("--warmup", type=int, default=5)
    ap.add_argument("--node-path", help="node_modules dir containing a pinned jsonld.js install")
    ap.add_argument("--products", default="", metavar="N,N",
                    help="also use generated documents with this many products")
    ap.add_argument("--samples", action="store_true",
                    help="also use the examples and the vocabulary of schema.org (downloaded)")
    args = ap.parse_args()

    os.makedirs(OUTDIR, exist_ok=True)
    engines = ["jsonld-js"] + (["titanium-json-ld"] if os.environ.get("TITANIUM_CP") else [])
    if "titanium-json-ld" not in engines:
        print("[gather] TITANIUM_CP unset — titanium-json-ld SKIPPED (recorded)", file=sys.stderr)

    env = env_block()
    stamp = env["gathered_at_utc"]
    results = {e: {"engine": e, "suite": "jsonld-bench", "env": env, "rows": [], "excluded": [],
                   "caveats": [
                       "advisory wall-clock; quiet_box=false means a shared work box (non-canonical)",
                       "compact rows compare DIFFERENT pipelines at the same task: sparq = toRdf + "
                       "RDF-writer compaction; peers = W3C document-level Compaction Algorithm. The "
                       "shared gate is round-trip dataset losslessness.",
                   ]}
               for e in ["sparq"] + engines}

    def time_row(engine, case, op, **more):
        t = timing(engine, case, op, args)
        if t:
            results[engine]["rows"].append(dict(fixture=case.name, op=op, **more, **t))
        else:
            exclude(engine, case, op, "the timed run failed")

    def exclude(engine, case, op, why, **more):
        results[engine]["excluded"].append(dict(fixture=case.name, op=op, why=why, **more))

    cases = [fixture(name) for name in FIXTURES]
    cases += [generated(int(count)) for count in args.products.split(",") if count]
    with tempfile.TemporaryDirectory(prefix="jsonld-gather-") as tmp:
        for case in cases:
            for op in OPS:
                for engine in results:
                    out = output(engine, case, op, tmp, args.node_path)
                    if out and matches(case, op, out):
                        time_row(engine, case, op)
                        continue
                    exclude(engine, case, op, "output failed the equality gate (or adapter error)")
                    if engine == "sparq":
                        break
        # The Titanium adapter reads single documents only.
        readers = [e for e in results if e != "titanium-json-ld"]
        for case in samples() if args.samples else []:
            for op in OPS:
                agreed, took_part, differing = judged_against_each_other(case, op, readers, tmp, args)
                for engine in results:
                    if engine not in took_part:
                        exclude(engine, case, op, "no output for this corpus")
                    elif differing:
                        exclude(engine, case, op, "the engines don't agree on these documents",
                                documents=differing)
                    if agreed and engine in took_part:
                        time_row(engine, agreed, op, documents=agreed.input.read_bytes().count(b"\n"))

    for e, payload in results.items():
        path = os.path.join(OUTDIR, "{}-jsonld-bench-{}.json".format(e, stamp))
        with open(path, "w", encoding="utf-8") as f:
            json.dump(payload, f, indent=1)
        print("[gather] wrote {} ({} rows, {} excluded)".format(path, len(payload["rows"]), len(payload["excluded"])))
    return 0


if __name__ == "__main__":
    sys.exit(main())
