#!/usr/bin/env python3
"""Plain query-engine baselines for the per-holder benchmark (no proofs).

usage:
  baseline.py holder FIXTURE.json... [--reps N]
      Tier (a): Oxigraph's in-memory store, called in-process (pyoxigraph),
      over the union of each query's credentials: the same statements and
      query text the proof methods take. sparq's own engine is timed the same
      way by the bench_holder example (method `engine`).
  baseline.py dataset NAME DATA.nt QUERY_DIR... --engines oxigraph,qlever,virtuoso,sparq
                     [--reps N] [--sparq-cli PATH]
      Tier (b): the original whole-dataset benchmark queries.

Prints one `SPARQ-BENCH-RESULT <json>` line per (engine, query, ...). Times
are milliseconds. Load (or index build) time is reported apart from query
time. `cold` is the first evaluation after loading; `warm` the median and
minimum of the following `reps` evaluations. QLever and Virtuoso are queried
over HTTP on the same machine (SPARQL JSON results), so their times include
the protocol and serialisation; QLever's result cache is cleared before the
cold run only. Images are pinned by digest through the environment
(QLEVER_IMAGE, VIRTUOSO_IMAGE); the resolved digests are printed in an
`SPARQ-BENCH-ENGINE` line.
"""

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path

MARK = "SPARQ-BENCH-RESULT "
QLEVER_IMAGE = os.environ.get(
    "QLEVER_IMAGE",
    "docker.io/adfreiburg/qlever@sha256:6fb9ce89e6461607e0826872369ad09c48e96b4c6faffc3f0c8133001858c29b")
VIRTUOSO_IMAGE = os.environ.get("VIRTUOSO_IMAGE", "docker.io/openlink/virtuoso-opensource-7:latest")
LABEL = os.environ.get("SPARQ_BENCH_LABEL")


def emit(line, marker=MARK):
    if LABEL:
        line["label"] = LABEL
    print(marker + json.dumps(line, sort_keys=True), flush=True)


def ms(f):
    start = time.perf_counter()
    out = f()
    return (time.perf_counter() - start) * 1e3, out


def summary(samples):
    v = sorted(samples)
    at = lambda q: v[round((len(v) - 1) * q)]
    return {"median": at(0.5), "q1": at(0.25), "q3": at(0.75), "min": v[0]}


def oxigraph_rows(result):
    if not hasattr(result, "variables"):
        return int(bool(result))
    return sum(1 for _ in result)


def queries_in(dirs):
    out = []
    for d in dirs:
        for p in sorted(Path(d).glob("*.rq")):
            out.append((p.stem, p.read_text()))
    return out


# ------------------------------------------------------------- tier (a)

def holder(args):
    import pyoxigraph as ox
    for path in args.fixtures:
        fixture = json.loads(Path(path).read_text())
        for q in fixture["queries"]:
            creds = fixture["holders"][q["holder"]]["credentials"]
            for name, idx in sorted(q["credentials"].items()):
                text = "".join(creds[i]["nquads"] for i in idx).encode()

                def load():
                    store = ox.Store()
                    store.load(text, format=ox.RdfFormat.N_TRIPLES)
                    return store

                loads = [ms(load)[0] for _ in range(args.reps)]
                store = load()
                cold, result = ms(lambda: oxigraph_rows(store.query(q["text"])))
                warm = [ms(lambda: oxigraph_rows(store.query(q["text"])))[0] for _ in range(args.reps)]
                emit({"tier": "holder", "engine": "oxigraph", "engine_version": ox.__version__,
                      "mode": "in-process, in-memory", "benchmark": fixture["benchmark"],
                      "query": q["id"], "form": q["form"], "set": name, "credentials": len(idx),
                      "statements": len(store), "reps": args.reps, "unit": "milliseconds",
                      "result_rows": result, "load": summary(loads), "cold": cold,
                      "warm": summary(warm)})


# ------------------------------------------------------------- tier (b)

def http_query(endpoint, text, extra=None, timeout=120):
    data = {"query": text, **(extra or {})}
    req = urllib.request.Request(endpoint, data=urllib.parse.urlencode(data).encode(),
                                 headers={"Accept": "application/sparql-results+json",
                                          "Content-Type": "application/x-www-form-urlencoded"})
    with urllib.request.urlopen(req, timeout=timeout) as r:
        doc = json.loads(r.read())
    return int(doc["boolean"]) if "boolean" in doc else len(doc["results"]["bindings"])


def wait(probe, seconds):
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            probe()
            return True
        except Exception:
            time.sleep(1)
    return False


def sh(*cmd, timeout=None, check=True):
    return subprocess.run(cmd, check=check, timeout=timeout, capture_output=True, text=True)


def digest(image):
    try:
        return sh("docker", "inspect", "--format", "{{index .RepoDigests 0}}", image).stdout.strip()
    except Exception:
        return image


def time_queries(engine, bench, queries, run, reps, setup, extra=None):
    for name, text in queries:
        line = {"tier": "dataset", "engine": engine, "benchmark": bench, "query": name,
                "reps": reps, "unit": "milliseconds", **setup}
        try:
            if extra and "before_cold" in extra:
                extra["before_cold"]()
            line["cold"], line["result_rows"] = ms(lambda: run(text))
            line["warm"] = summary([ms(lambda: run(text))[0] for _ in range(reps)])
        except Exception as e:  # a timeout or an engine error is a result, not a crash
            line["error"] = str(e)[:300]
        emit(line)


def run_oxigraph(bench, data, queries, reps):
    import pyoxigraph as ox
    store = ox.Store()
    load, _ = ms(lambda: store.bulk_load(path=str(data), format=ox.RdfFormat.N_TRIPLES))
    emit({"tier": "dataset", "engine": "oxigraph", "benchmark": bench, "phase": "load",
          "load": load, "statements": len(store), "engine_version": ox.__version__}, "SPARQ-BENCH-ENGINE ")
    time_queries("oxigraph", bench, queries, lambda t: oxigraph_rows(store.query(t)), reps,
                 {"mode": "in-process, in-memory", "engine_version": ox.__version__})


def run_qlever(bench, data, queries, reps):
    port = 7019
    name = f"qlever-{bench}"
    work = Path(tempfile.mkdtemp(prefix="qlever-"))
    sh("docker", "pull", "-q", QLEVER_IMAGE, timeout=900)
    build, _ = ms(lambda: sh("docker", "run", "--rm", "-u", "0:0", "--entrypoint", "qlever-index",
                             "-v", f"{data.parent}:/in:ro", "-v", f"{work}:/data", QLEVER_IMAGE,
                             "-i", "/data/idx", "-F", "nt", "-f", f"/in/{data.name}", timeout=1800))
    sh("docker", "rm", "-f", name, check=False)
    sh("docker", "run", "-d", "--name", name, "-u", "0:0", "--entrypoint", "qlever-server",
       "-p", f"{port}:{port}", "-v", f"{work}:/data", QLEVER_IMAGE,
       "-i", "/data/idx", "-p", str(port), "-j", "8", "-a", "bench-token")
    endpoint = f"http://localhost:{port}"
    try:
        start, ready = ms(lambda: wait(lambda: http_query(endpoint, "ASK { ?s ?p ?o }", timeout=5), 300))
        emit({"tier": "dataset", "engine": "qlever", "benchmark": bench, "phase": "load",
              "index_build": build, "server_start": start, "ready": ready,
              "image": digest(QLEVER_IMAGE)}, "SPARQ-BENCH-ENGINE ")
        clear = lambda: urllib.request.urlopen(
            f"{endpoint}/?cmd=clear-cache&access-token=bench-token", timeout=30).read()
        time_queries("qlever", bench, queries, lambda t: http_query(endpoint, t), reps,
                     {"mode": "server over HTTP, on-disk index", "image": digest(QLEVER_IMAGE)},
                     {"before_cold": clear})
    finally:
        sh("docker", "rm", "-f", name, check=False)
        sh("rm", "-rf", str(work), check=False)


def run_virtuoso(bench, data, queries, reps):
    name = f"virtuoso-{bench}"
    graph = "http://sparq.bench/graph"
    sh("docker", "pull", "-q", VIRTUOSO_IMAGE, timeout=900)
    sh("docker", "rm", "-f", name, check=False)
    sh("docker", "run", "-d", "--name", name, "-p", "8890:8890", "-p", "1111:1111",
       "-e", "DBA_PASSWORD=dba",
       "-e", "VIRT_Parameters_DirsAllowed=., /data, /opt/virtuoso-opensource/vad, /database",
       "-e", "VIRT_Parameters_NumberOfBuffers=680000", "-e", "VIRT_Parameters_MaxDirtyBuffers=500000",
       "-e", f"VIRT_SPARQL_DefaultGraph={graph}",
       "-v", f"{data.parent}:/data:ro", VIRTUOSO_IMAGE)
    isql = lambda sql, t=1800: sh("docker", "exec", name, "isql", "1111", "dba", "dba", f"exec={sql}", timeout=t)
    try:
        start, ready = ms(lambda: wait(lambda: isql("SELECT 1;", 10), 300))
        load, _ = ms(lambda: isql(f"ld_dir('/data', '{data.name}', '{graph}'); rdf_loader_run(); checkpoint;"))
        version = isql("SELECT sys_stat('st_dbms_ver');", 30).stdout
        emit({"tier": "dataset", "engine": "virtuoso", "benchmark": bench, "phase": "load",
              "load": load, "server_start": start, "ready": ready, "image": digest(VIRTUOSO_IMAGE),
              "engine_version": " ".join(re.findall(r"\d+\.\d+\.\d+\S*", version))[:80]},
             "SPARQ-BENCH-ENGINE ")
        endpoint = "http://localhost:8890/sparql"
        # The default graph holds the data (VIRT_SPARQL_DefaultGraph); as a
        # fallback each query names it explicitly.
        run = lambda t: http_query(endpoint, t, {"default-graph-uri": graph})
        time_queries("virtuoso", bench, queries, run, reps,
                     {"mode": "server over HTTP, on-disk store", "image": digest(VIRTUOSO_IMAGE)})
    finally:
        sh("docker", "rm", "-f", name, check=False)


def run_sparq(bench, data, query_dirs, reps, cli):
    """sparq-cli bench: one load, then each query `iters` times (min reported).
    Run once with iters=1 (cold: first evaluation after load) and once with
    `reps` (warm: the minimum)."""
    for iters, key in ((1, "cold"), (reps, "warm")):
        for d in query_dirs:
            p = sh(cli, "bench", str(data), "ntriples", str(d), str(iters), "materialize", timeout=3600)
            m = re.search(r"([0-9.]+)\s*s", p.stderr)
            if key == "cold":
                emit({"tier": "dataset", "engine": "sparq", "benchmark": bench, "phase": "load",
                      "queries": str(d), "stderr": p.stderr.strip()[-300:],
                      "load": float(m.group(1)) * 1e3 if m else None}, "SPARQ-BENCH-ENGINE ")
            for row in p.stdout.splitlines():
                name, rows, value = row.split("\t")[:3]
                line = {"tier": "dataset", "engine": "sparq", "benchmark": bench, "query": name,
                        "mode": "sparq-cli bench, in-memory, materialize", "unit": "milliseconds",
                        "statistic": "min of iters"}
                if rows == "ERROR":
                    line["error"] = value
                else:
                    line["result_rows"] = int(rows)
                    line[key] = float(value) / 1e3 if key == "cold" else {"min": float(value) / 1e3}
                    line["iters"] = iters
                emit(line)


def dataset(args):
    data = Path(args.data).resolve()
    queries = queries_in(args.query_dirs)
    for engine in args.engines.split(","):
        try:
            if engine == "oxigraph":
                run_oxigraph(args.name, data, queries, args.reps)
            elif engine == "qlever":
                run_qlever(args.name, data, queries, args.reps)
            elif engine == "virtuoso":
                run_virtuoso(args.name, data, queries, args.reps)
            elif engine == "sparq":
                run_sparq(args.name, data, args.query_dirs, args.reps, args.sparq_cli)
            else:
                raise SystemExit(f"unknown engine {engine}")
        except Exception as e:
            emit({"tier": "dataset", "engine": engine, "benchmark": args.name, "phase": "failed",
                  "error": str(e)[-500:]}, "SPARQ-BENCH-ENGINE ")


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="mode", required=True)
    h = sub.add_parser("holder")
    h.add_argument("fixtures", nargs="+")
    h.add_argument("--reps", type=int, default=21)
    d = sub.add_parser("dataset")
    d.add_argument("name")
    d.add_argument("data")
    d.add_argument("query_dirs", nargs="+")
    d.add_argument("--engines", default="oxigraph,qlever,virtuoso,sparq")
    d.add_argument("--reps", type=int, default=21)
    d.add_argument("--sparq-cli", default="target/release/sparq-cli")
    args = parser.parse_args()
    holder(args) if args.mode == "holder" else dataset(args)


if __name__ == "__main__":
    main()
