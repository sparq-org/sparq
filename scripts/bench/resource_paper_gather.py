"""Run from resource-paper-gather-instance.sh on the instance, from repo root."""

import datetime
import hashlib
import json
import os
import platform
import random
import re
import signal
import subprocess
import tempfile
import time
from contextlib import redirect_stdout
from pathlib import Path

import tomllib
from resource_paper_http import trials
from resource_paper_summary import crosscheck, summarize

RECIPES = {
    "sparq": "sparq-server",
    "oxigraph": "oxigraph-serve",
    "fuseki": "fuseki",
    "virtuoso": "virtuoso",
    "qlever": "qlever",
}
IMAGES = {"virtuoso": "openlink/virtuoso-opensource-7", "qlever": "adfreiburg/qlever"}
OXI_SHA256 = "4be355715ba3945e8fb8c94a06662a29808683bf2ec355894dba9e82762e7cc7"
OUT = Path(os.getenv("RESULTS_DIR", "bench/competitor-results/resource-paper"))
SEED = 1
LOAD_LIMIT = 720
PROBE = {"text": "SELECT * WHERE { ?s ?p ?o } LIMIT 1", "kind": "SELECT"}


def utc():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def step(message):
    line = f"[STEP {utc()}] {message}"
    print(line, flush=True)
    with (Path(os.environ["GATHER_DIR"]) / "GATHER_STEP").open("a") as log:
        print(line, file=log)


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def machine():
    cpu = re.search(r"model name\s*:\s*(.+)", Path("/proc/cpuinfo").read_text())
    return {
        "host_label": os.environ["HOST_LABEL"],
        "hostname": platform.node(),
        "cpu": cpu[1] if cpu else platform.machine(),
        "vcpu": len(os.sched_getaffinity(0)),
        "memory_bytes": os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES"),
        "os": platform.freedesktop_os_release()["PRETTY_NAME"],
        "kernel": platform.release(),
    }


def sp2b_queries(scale):
    root = Path("bench/sp2b")
    expected = {}
    for line in (root / "expected-rows-ec2.tsv").read_text().splitlines():
        if line.startswith(f"{scale}\t"):
            _, name, rows = line.split("\t")
            expected[name] = int(rows)
    queries = []
    for path in sorted(root.glob("queries*/*.rq")):
        text = path.read_text()
        ask = bool(re.search(r"(?im)^ASK\b", text))
        ref = expected.get(path.stem)
        queries.append(
            {
                "id": path.stem,
                "template": path.stem,
                "text": text,
                "kind": "ASK" if ask else "SELECT",
                "reference": bool(ref) if ask and ref is not None else ref,
            }
        )
    if len({q["id"] for q in queries}) != 17 or (scale == 5000000 and len(expected) != 9):
        raise ValueError("incomplete SP2Bench workload or reference")
    return queries


def watdiv_queries(cache, instances):
    src = cache / "src"
    templates = sorted((src / "testsuite").glob("*.txt"))
    if len(templates) != 20 or instances < 1:
        raise ValueError("expected all Basic-Testing templates and positive instance count")
    # One seeded RNG stream across templates. Recurrence 1 still samples with
    # replacement, so retain the first distinct texts in each template block.
    draws = 64
    data = output(
        cache / "watdiv",
        "-q",
        src / "model/wsdbm-data-model.txt",
        *templates,
        str(draws),
        "1",
        cwd=src / "bin/Release",
        env=dict(os.environ, WATDIV_WORDS=str(Path("bench/watdiv/files/words.txt").resolve())),
    )
    blocks = re.split(r"\n\s*\n", data)
    if len(blocks) != draws * len(templates) or "%" in data:
        raise ValueError("incomplete WatDiv -q output")
    queries = []
    for i, template in enumerate(templates):
        n = instances if "#mapping" in template.read_text() else 1
        distinct = list(dict.fromkeys(blocks[i * draws : (i + 1) * draws]))
        if len(distinct) < n:
            raise ValueError(f"insufficient distinct draws for {template.stem}")
        for j, text in enumerate(distinct[:n], 1):
            queries.append(
                {
                    "id": f"{template.stem}-{j}",
                    "template": template.stem,
                    "text": text + "\n",
                    "kind": "SELECT",
                    "reference": None,
                }
            )
    return queries


def workload(suite, work):
    sp = suite == "sp2b"
    scale = int(os.getenv("SP2B_TRIPLES", "5000000") if sp else os.getenv("WATDIV_SF", "100"))
    step(f"{suite} generating scale={scale}")
    # A fresh WatDiv output forces -d even on a cache hit, so saved.txt
    # consumed immediately by -q belongs to this corpus and scale.
    # Only the corpus directory is mounted into Docker. Allow the unprivileged
    # Virtuoso process to traverse it inside the container.
    work = work / suite
    work.mkdir()
    work.chmod(0o755)
    path = work / ("sp2b.ttl" if sp else "watdiv.nt")
    subprocess.run(["bash", f"bench/{suite}/gen.sh", str(scale), path], check=True, timeout=1800)
    path.chmod(0o644)
    if sp:
        queries = sp2b_queries(scale)
    else:
        cache = Path(os.getenv("WATDIV_CACHE", "/tmp/watdiv")).resolve()
        queries = watdiv_queries(cache, int(os.getenv("WATDIV_INSTANCES", "3")))
    random.Random(SEED).shuffle(queries)
    # Both generators emit one statement per line, including any duplicates.
    with path.open("rb") as source:
        count = sum(1 for line in source if line.strip() and not line.startswith(b"@prefix"))
    if not count:
        raise ValueError(f"empty corpus {path}")
    corpus = {
        "sha256": digest(path),
        "triples": count,
        "format": path.suffix[1:],
        "generator": "sp2b_gen v1.01" if sp else "WatDiv v0.6 -d / -q (seed 1)",
    }
    step(f"{suite} {count} triples, {len(queries)} instances, sha256={corpus['sha256']}")
    return path, {
        "suite": suite,
        "scale": scale,
        "corpus": corpus,
        "queries": queries,
        "order_seed": SEED,
        "deadline_s": 30 if sp else 10,
    }


def command(engine, path):
    # The driver supplies all queries via SAME_BOX_CLIENT. Legacy positional
    # arguments (queries directory, iters and TSV) remain valid for the recipe.
    return [
        "bash",
        f"scripts/{RECIPES[engine]}-same-box.sh",
        str(path),
        path.suffix[1:],
        str(path.parent),
        "3",
        str(path.with_suffix(".tsv")),
    ]


def prepare(engine, path):
    """Resolve dependencies outside the load clock. Reuse exact bits across suites."""
    if engine == "sparq":
        subprocess.run(
            ["cargo", "build", "--locked", "--release", "-p", "sparq-server"], check=True, timeout=2700
        )
        exe = Path(os.getenv("CARGO_TARGET_DIR", "target")) / "release/sparq-server"
        version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
        return {"version": version, "sha256": digest(exe)}, {"SPARQ_SERVER_BIN": str(exe)}
    if engine == "oxigraph":
        exe = Path(os.getenv("OXIGRAPH_BIN", "/tmp/resource-paper-oxigraph-v0.5.9"))
        if not exe.exists():
            url = "https://github.com/oxigraph/oxigraph/releases/download/v0.5.9/oxigraph_v0.5.9_x86_64_linux_gnu"
            subprocess.run(["curl", "-fsSL", "--retry", "2", "-o", exe, url], check=True, timeout=300)
        if digest(exe) != OXI_SHA256:
            raise ValueError("Oxigraph v0.5.9 SHA-256 mismatch")
        if not os.access(exe, os.X_OK):
            exe.chmod(0o755)
        return {"version": output(exe, "--version"), "sha256": OXI_SHA256}, {"OXIGRAPH_BIN": str(exe)}
    if engine == "fuseki":
        cache = Path(os.getenv("FUSEKI_CACHE_DIR", "/tmp/sparq-jena-cache")).resolve()
        server = cache / "apache-jena-fuseki-6.1.0/fuseki-server"
        loader = cache / "apache-jena-6.1.0/bin/tdb2.tdbloader"
        env = {
            "FUSEKI_BACKEND": "jena",
            "FUSEKI_JENA_VERSION": "6.1.0",
            "FUSEKI_FETCH": "1",
            "FUSEKI_SERVER": str(server),
            "TDBLOADER": str(loader),
        }
        java = output("java", "--version").splitlines()[0]
        subprocess.run(
            command(engine, path),
            check=True,
            timeout=900,
            env=dict(os.environ, **env, FUSEKI_PREPARE_ONLY="1"),
        )
        return {
            "version": "Apache Jena Fuseki 6.1.0",
            "java": java,
            "tdb2_sha256": digest(cache / "apache-jena-6.1.0/lib/jena-tdb2-6.1.0.jar"),
            "jar_sha256": digest(server.with_suffix(".jar")),
        }, env
    if subprocess.run(["docker", "info"], capture_output=True, check=False, timeout=15).returncode:
        raise FileNotFoundError("Docker daemon unavailable")
    tag = os.getenv(engine.upper() + "_IMAGE", "docker.io/" + IMAGES[engine] + ":latest")
    subprocess.run(["docker", "pull", "-q", tag], check=True, timeout=600)
    image = output("docker", "image", "inspect", "--format", "{{index .RepoDigests 0}}", tag, timeout=15)
    return ({"image": tag, "digest": image}, {engine.upper() + "_IMAGE": image, "SAME_BOX_PREPULLED": "1"})


def configuration(engine, seconds):
    config = {
        "connection": "HTTP/1.1 keep-alive",
        "warmups": 1,
        "timed_trials": 3,
        "server_timeout_s": seconds,
        "cache": "engine default, warm",
        "threads": "engine default",
        "heap": "native default",
        "storage": "disk",
        "row_limit": None,
        "params": {},
    }
    if engine == "sparq":
        args = f"--query-timeout {seconds} --max-results 0"
        config.update(
            storage="in memory", server_args=args, threads=os.getenv("RAYON_NUM_THREADS", "Rayon default")
        )
        env = {"SPARQ_SERVER_ARGS": args}
    elif engine == "oxigraph":
        config.update(server_args=f"serve-read-only --timeout-s {seconds}")
        env = {"OXIGRAPH_SERVER_TIMEOUT": str(seconds)}
    elif engine == "fuseki":
        heap = os.getenv("RESOURCE_PAPER_HEAP", "8G")
        config.update(
            heap=f"-Xmx{heap}",
            storage="offline tdb2.tdbloader, TDB2",
            server_args=f"--tdb2 --timeout={seconds * 1000}",
        )
        env = {"JVM_ARGS": config["heap"], "FUSEKI_SERVER_TIMEOUT_MS": str(seconds * 1000)}
    elif engine == "virtuoso":
        # Set both INI and request maxrows: the endpoint has its own default.
        graph = "http://sparq.bench/graph"
        config.update(
            MaxQueryExecutionTime=seconds,
            ResultSetMaxRows=0,
            HTTPAnytimeStatus=206,
            params={"default-graph-uri": graph, "maxrows": 0},
        )
        env = {"VIRTUOSO_SERVER_TIMEOUT": str(seconds), "VIRTUOSO_GRAPH": graph}
    else:
        jobs = int(os.getenv("QLEVER_JOBS", "4"))
        config.update(
            server_args=f"-j {jobs} --default-query-timeout {seconds}s",
            simultaneous_queries=jobs,
            cache="QLever default result cache, warm",
        )
        env = {
            "QLEVER_SERVER_TIMEOUT": str(seconds),
            "QLEVER_JOBS": str(jobs),
            "QLEVER_INDEX_NAME": f"resource-paper-index-{os.getpid()}",
        }
    return config, env


def vm_hwm(pid):
    try:
        match = re.search(r"VmHWM:\s+(\d+)", Path(f"/proc/{pid}/status").read_text())
        return int(match[1]) * 1024 if match else None
    except OSError:
        return None


def loader_peak(pid):
    # Include grandchildren (timeout -> tdb2.tdbloader -> java).
    try:
        children = Path(f"/proc/{pid}/task/{pid}/children").read_text().split()
        peaks = [loader_peak(child) for child in children]
        if Path(f"/proc/{pid}/comm").read_text().strip() in ("java", "oxigraph", "sparq-server"):
            peaks.append(vm_hwm(pid))
        return max((p for p in peaks if p), default=None)
    except OSError:
        return None


def docker_peak(name):
    try:
        pid = output("docker", "inspect", "-f", "{{.State.Pid}}", name, stderr=subprocess.DEVNULL, timeout=3)
        for entry in Path(f"/proc/{pid}/cgroup").read_text().splitlines():
            if entry.startswith("0::"):
                return int((Path("/sys/fs/cgroup") / entry[3:].lstrip("/") / "memory.peak").read_text())
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    return None


def docker_settings(engine, server, endpoint):
    """Record selected effective settings when exposed by the image."""
    try:
        if engine == "qlever":
            settings = json.loads(output("curl", "-fsS", "--max-time", "5", endpoint + "?cmd=get-settings"))
            return {
                k: v
                for k, v in settings.items()
                if k.startswith("cache-")
                or k in ("disable-caching", "memory-for-queries", "default-query-timeout")
            }
        ini = output("docker", "exec", server, "cat", "/database/virtuoso.ini", timeout=5)
        keys = {
            "maxqueryexecutiontime",
            "resultsetmaxrows",
            "numberofbuffers",
            "maxdirtybuffers",
            "threadsperquery",
            "asyncthreads",
            "maxclientconnections",
        }
        return {
            k.strip(): v.split(";")[0].strip()
            for k, _, v in (line.partition("=") for line in ini.splitlines())
            if k.strip().lower() in keys
        }
    except (OSError, ValueError, subprocess.SubprocessError, AttributeError):
        return None


def wait_ready(proc, ready, env, doc, start):
    engine = doc["engine"]
    peak = None
    last = "recipe did not reach server start"
    while (remaining := LOAD_LIMIT - (time.monotonic() - start)) > 0:
        if proc.poll() is not None:
            raise RuntimeError(f"recipe exited during load ({proc.returncode})")
        if ready.exists():
            endpoint, server = ready.read_text().splitlines()
            if engine not in IMAGES and not Path(f"/proc/{server}").exists():
                raise RuntimeError("server exited before probe")
            (probe,) = trials(
                endpoint, PROBE, min(remaining, doc["deadline_s"]), doc["config"]["params"], count=1
            )
            elapsed = time.monotonic() - start
            if probe["status"] == "ok" and probe["rows"] == 1:
                server_peak = docker_peak(server) if engine in IMAGES else vm_hwm(server)
                doc["load"].update(
                    seconds=elapsed,
                    peak_bytes=max(peak or 0, server_peak or 0) or None,
                    offline_peak_bytes=peak,
                    server_peak_bytes=server_peak,
                )
                if engine in IMAGES:
                    doc["config"]["observed"] = docker_settings(engine, server, endpoint)
                return endpoint
            last = probe.get("message", "probe did not return a triple")
        elif engine in ("fuseki", "oxigraph"):
            peak = max(peak or 0, loader_peak(proc.pid) or 0) or None
        elif engine == "qlever":
            peak = max(peak or 0, docker_peak(env["QLEVER_INDEX_NAME"]) or 0) or None
        time.sleep(0.1)
    raise TimeoutError(f"load exceeded {LOAD_LIMIT}s: {last}")


def save(doc, dest):
    tmp = dest.with_suffix(".tmp")
    tmp.write_text(json.dumps(doc, indent=2) + "\n")
    tmp.replace(dest)


def run_engine(doc, path, env, dest):
    engine = doc["engine"]
    ready = path.parent.parent / f"{doc['suite']}-{engine}.ready"
    env.update(
        SAME_BOX_CLIENT=str(Path("scripts/bench/resource-paper-gather-instance.sh").resolve()),
        RESOURCE_PAPER_READY=str(ready),
    )
    step(f"{doc['suite']} {engine} loading")
    start = time.monotonic()
    proc = subprocess.Popen(
        command(engine, path), env={**os.environ, **env}, stdin=subprocess.PIPE, start_new_session=True
    )
    try:
        endpoint = wait_ready(proc, ready, env, doc, start)
        save(doc, dest)
        step(f"{doc['suite']} {engine} ready after {doc['load']['seconds']:.3f}s")
        for q in doc["queries"]:
            step(f"{doc['suite']} {engine} {q['id']}")
            for trial in trials(endpoint, q, doc["deadline_s"], doc["config"]["params"]):
                doc["trials"].append(dict(trial, instance=q["id"]))
                save(doc, dest)
                if trial["status"] != "ok":
                    step(f"{engine} {q['id']} trial {trial['trial']} {trial['status']}")
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
        # A native server can briefly outlive the recipe's EXIT trap.
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    if proc.returncode:
        raise RuntimeError(f"recipe failed ({proc.returncode})")


def stop(*_):
    raise SystemExit("gather budget exhausted or interrupted")


def main():
    signal.signal(signal.SIGTERM, stop)
    engines = os.getenv("ENGINES", " ".join(RECIPES)).replace(",", " ").split()
    if not engines or len(set(engines)) != len(engines) or set(engines) - RECIPES.keys():
        raise ValueError(f"invalid ENGINES: {engines}")
    OUT.mkdir(parents=True, exist_ok=True)
    common = {
        "run": utc(),
        "machine": machine(),
        "git_commit": output("git", "rev-parse", "HEAD"),
        "engines": engines,
        "schema": "resource-paper-v1",
    }
    prepared = {}
    with tempfile.TemporaryDirectory(prefix="paper-") as tmp:
        for suite in ("sp2b", "watdiv"):
            path, workload_info = workload(suite, Path(tmp))
            docs = {}
            for engine in engines:
                if engine not in prepared:
                    step(f"preparing {engine}")
                    try:
                        prepared[engine] = prepare(engine, path)
                    except (OSError, ValueError, subprocess.SubprocessError) as exc:
                        prepared[engine] = str(exc)
                dest = OUT / f"{suite}-{engine}.json"
                config, env = configuration(engine, workload_info["deadline_s"])
                load = {
                    "seconds": None,
                    "peak_bytes": None,
                    "probe": PROBE["text"],
                    "source": "cgroup v2 memory.peak" if engine in IMAGES else "VmHWM",
                }
                doc = dict(
                    common,
                    **workload_info,
                    engine=engine,
                    config=config,
                    load=load,
                    status="running",
                    trials=[],
                    software=None,
                )
                if isinstance(prepared[engine], str):
                    doc.update(status="skipped", message=prepared[engine])
                else:
                    doc["software"], setup = prepared[engine]
                    save(doc, dest)
                    try:
                        run_engine(doc, path, {**setup, **env}, dest)
                        doc.update(status="ok")
                    except (SystemExit, KeyboardInterrupt):
                        doc.update(status="interrupted")
                        save(doc, dest)
                        raise
                    except (OSError, RuntimeError, subprocess.SubprocessError) as exc:
                        doc.update(status="error", message=str(exc))
                docs[engine] = doc
                save(doc, dest)
                step(f"{dest} {doc['status']} {doc.get('message', '')}")

            for engine, checks in crosscheck(docs).items():
                docs[engine]["checks"] = checks
                save(docs[engine], OUT / f"{suite}-{engine}.json")
    with (OUT / "summary.md").open("w") as report, redirect_stdout(report):
        summarize(OUT, OUT / "trials.csv")
    step(f"wrote {OUT}/summary.md and trials.csv")


if __name__ == "__main__":
    main()
