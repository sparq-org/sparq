#!/usr/bin/env python3
"""Compare native provers on the same synthetic inputs. All artifacts are temporary."""
import argparse
import base64
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
BB = "5.0.0-nightly.20260324"
NARGO = "nargo version = 1.0.0-beta.21"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(*cmd, cwd=ROOT, env=None, reject=False):
    result = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    if reject:
        require(result.returncode == 1 and "Proof verification failed" in result.stderr,
                f"expected explicit verification failure, got {result.returncode}: {result.stderr}")
    elif result.returncode:
        raise RuntimeError(f"{cmd[0]} exited {result.returncode}: {result.stderr[-3000:]}")
    return result


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def bytecode_digest(path):
    # Nargo's debug source map contains the temporary directory name.
    encoded = json.loads(path.read_bytes())["bytecode"]
    return hashlib.sha256(base64.b64decode(encoded, validate=True)).hexdigest()


def executable(name):
    path = shutil.which(name)
    require(path, f"missing executable: {name}")
    return Path(path).resolve()


def example(package, name):
    result = run("cargo", "build", "--locked", "-j2", "-p", package,
                 "--example", name, "--message-format=json-render-diagnostics")
    return next(Path(entry["executable"]) for entry in map(json.loads, result.stdout.splitlines())
                if entry.get("executable") and entry["target"]["name"] == name)


def prepare(work):
    require(run("nargo", "--version").stdout.splitlines()[0] == NARGO, "wrong nargo version")
    # Keep mutable Nargo inputs, targets and caches out of the source tree.
    compose = work / "compose"
    shutil.copytree(ROOT / "zk/compose", compose,
                    ignore=shutil.ignore_patterns("target", "Prover*.toml"))
    (work / "dual-leaf-v2").symlink_to(ROOT / "zk/dual-leaf-v2")
    run(example("sparq-zk-compose", "gpu_inputs"), cwd=work)
    for name in ("filter_int_d1", "scan_k2_n64_r8"):
        (work / f"{name}.toml").rename(compose / name / "Prover.toml")
        run("nargo", "execute", name, "--package", name, cwd=compose)
        yield name, compose / f"target/{name}.json", compose / f"target/{name}.gz", None

    campaign = example("sparq-zk-acir", "campaign")
    case = work / "case.json"
    case.write_text(json.dumps("authenticated-smoke"))
    for name in ("noir", "acir"):
        path = work / name
        path.mkdir()
        info = json.loads(run(campaign, case, path, name).stdout)
        require("plan" in info, f"fixture failed: {info}")
        if name == "noir":
            (path / "zk").symlink_to(ROOT / "zk")
            run("nargo", "execute", "noir", "--package", info["plan"], cwd=path)
            artifact = path / "target" / (info["plan"] + ".json")
            witness = path / "target/noir.gz"
        else:
            artifact, witness = path / "direct.json", path / "direct.gz"
        yield name, artifact, witness, (path / "expected").read_bytes()


def tamper(name, witness, dest):
    # Pinned ACIR v3, one stack frame and a map16 of bin32 words. Change
    # the private digit, a graph commitment or a request digest byte.
    raw = bytearray(gzip.decompress(witness.read_bytes()))
    index = 5 if name == "filter_int_d1" else 1
    offset = 8 + index * 35
    require(raw[:6] == bytes.fromhex("0391919200de") and
            raw[offset:offset+3] == bytes([index, 0xc4, 32]), "unexpected witness encoding")
    raw[offset+34] ^= 1
    dest.write_bytes(gzip.compress(raw))


def compare(args, work, name, artifact, witness, expected, target):
    print(f"Checking {name} ({target})", flush=True)
    base = work / f"{name}-{target}"
    base.mkdir()
    flags = ["-t", target, "-c", args.crs]
    run(args.stock, "write_vk", "-b", artifact, "-o", base, *flags)
    key = base / "vk"
    pinned = key.read_bytes()
    if name == "noir" and target == "noir-recursive":
        path = ROOT / "js/zk-query/assets" / (artifact.stem.removeprefix("query_") + ".vk.hex")
        require(bytes.fromhex(path.read_text()) == pinned, "catalogue VK mismatch")
    bad = base / "bad.gz"
    tamper(name, witness, bad)
    record = dict(case=name, target=target, witness_sha256=digest(witness),
                  bytecode_sha256=bytecode_digest(artifact), vk_sha256=digest(key), samples=[])
    deterministic = target.endswith("-no-zk")
    first = None
    for attempt in range(args.repeat + 1):
        negative = attempt == args.repeat
        for label, binary in [("cpu", args.stock), (args.backend, args.prover)]:
            out = base / f"{attempt}-{label}"
            out.mkdir()
            start = time.perf_counter_ns()
            result = run(binary, "prove", "-b", artifact, "-w", bad if negative else witness,
                         "-k", key, "-o", out, *flags)
            elapsed = time.perf_counter_ns() - start
            markers = {line for line in result.stderr.splitlines() if line.startswith("sparq-msm=")}
            want = set() if label in ("cpu", "stock") else {f"sparq-msm={label}"}
            require(markers == want, f"expected MSM markers {want}, got {markers}")
            require(key.read_bytes() == pinned, "prover modified the pinned VK")
            proof, public = out / "proof", out / "public_inputs"
            run(args.stock, "verify", "-p", proof, "-i", public, "-k", key, *flags,
                reject=negative)
            if negative:
                continue
            if expected is None:
                expected = public.read_bytes()
            require(public.read_bytes() == expected, "public inputs differ")
            if deterministic:
                if first is None:
                    first = proof.read_bytes()
                require(first == proof.read_bytes(), "deterministic proof bytes differ")
            record["samples"].append(dict(backend=label, prove_ns=elapsed, verified=True,
                                          public_sha256=digest(public), proof_sha256=digest(proof)))
    return dict(record, tamper_rejected_by_both=True, byte_equality_checked=deterministic)


def paper(args):
    queries = sorted((ROOT / "zk/sparql-evaluator/fixtures/paper").glob("*.rq"))
    require(queries, "no paper queries found")
    for query in queries:
        print(f"Checking {query.stem}", flush=True)
        pair = {}
        for backend, path in [("cpu", args.r0_cpu), (args.backend, args.r0_gpu)]:
            env = dict(os.environ, RISC0_SERVER_PATH=str(path), RISC0_DEV_MODE="0",
                       SPARQ_R0VM_METAL=str(int(backend == "metal")))
            result = run(args.paper, "--set", "main", "--only", query.stem, "--suite", "eddsa",
                         "--mode", "hidden", "--n", "1", "--execute", "--prove", str(args.repeat),
                         env=env)
            row = json.loads(result.stdout)
            require(row["id"] == query.stem and len(row["proofs"]) == args.repeat,
                    "missing paper proof")
            for field in ("witness_sha256", "artifact_sha256"):
                require(row["execution"][field] == row[field], f"execution {field} differs")
            observed = {line.split("=", 1)[1] for line in result.stderr.splitlines()
                        if line.startswith("sparq-hash-rows=")}
            require(backend in observed and observed <= {"cpu", backend},
                    f"expected {backend} row hashing in r0vm, got {observed}")
            pair[backend] = dict(row, hash_rows=sorted(observed), r0vm_sha256=digest(path))
        for field in ("witness_sha256", "artifact_sha256", "journal_sha256"):
            require(pair["cpu"]["execution"][field] == pair[args.backend]["execution"][field],
                    f"paper {field} differs")
        yield pair


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stock", default="bb", type=executable)
    parser.add_argument("--prover", required=True, type=executable)
    parser.add_argument("--backend", required=True, choices=["stock", "reference", "metal", "cuda"])
    parser.add_argument("--crs", type=Path, default=Path.home()/".bb-crs")
    parser.add_argument("--output", type=Path, default=Path.home()/"sparq-gpu-results")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--paper", type=executable, help="release paper_sweep executable")
    parser.add_argument("--r0-cpu", type=executable)
    parser.add_argument("--r0-gpu", type=executable)
    args = parser.parse_args()
    require(args.repeat > 0, "repeat must be positive")
    require(not args.output.resolve().is_relative_to(ROOT), "write results outside the repository")
    args.output.mkdir(parents=True, exist_ok=True)
    args.crs = args.crs.resolve()
    args.crs.mkdir(parents=True, exist_ok=True)
    for bb in (args.stock, args.prover):
        require(run(bb, "--version").stdout.strip() == BB, f"wrong bb version: {bb}")
    if args.backend == "stock":
        require(digest(args.stock) == digest(args.prover), "stock mode requires identical binaries")
    else:
        result = run(args.prover, "--msm-test")
        require("MSM differential passed" in result.stderr, "MSM test did not run")
    if args.paper or args.r0_cpu or args.r0_gpu:
        require(args.paper and args.r0_cpu and args.r0_gpu and args.backend in ("cuda", "metal"),
                "supply --paper, --r0-cpu, --r0-gpu and a device backend together")
        # paper_sweep varies a single nonce byte by attempt + 1.
        require(args.repeat <= 255, "paper_sweep supports at most 255 distinct attempts")
        for runtime in (args.r0_cpu, args.r0_gpu):
            require(run(runtime, "--version").stdout.split()[-1:] == ["3.0.6"],
                    f"expected r0vm 3.0.6: {runtime}")
    report = dict(platform=platform.platform(), stock_sha256=digest(args.stock),
                  candidate_sha256=digest(args.prover), bb=BB, cases=[], paper=[])
    output = args.output / f"{args.backend}-{time.time_ns()}.json"

    def save():
        output.write_text(json.dumps(report, indent=2) + "\n")

    with tempfile.TemporaryDirectory() as scratch:
        work = Path(scratch)
        for fixture in prepare(work):
            for target in ("noir-recursive", "noir-recursive-no-zk"):
                report["cases"].append(compare(args, work, *fixture, target))
                save()
    if args.paper:
        for row in paper(args):
            report["paper"].append(row)
            save()
    report["complete"] = True
    save()
    print(output)


if __name__ == "__main__":
    main()
