"""Resumable paired UltraHonk measurements. Run with Python 3 and msgpack."""

import argparse
import base64
import collections
import gzip
import hashlib
import json
import os
import re
import statistics
import subprocess
import tempfile
import time
import zlib
from pathlib import Path

import msgpack
from cases import ROOT, cases

TARGET = ["-t", "noir-recursive"]
CRS = ["--crs_path", "/tmp/sparq_noir_query_crs"]
BIN = Path(os.environ["CARGO_TARGET_DIR"]) / "release/examples/campaign"


def facts():
    def run(*args):
        return subprocess.check_output(args, text=True, cwd=ROOT).strip()

    nargo = run("nargo", "--version").splitlines()[0]
    bb = run("bb", "--version")
    if nargo != "nargo version = 1.0.0-beta.21" or bb != "5.0.0-nightly.20260324":
        raise RuntimeError("wrong toolchain")
    return {
        "environment": "development, shared cloud container",
        "git": run("git", "rev-parse", "HEAD"),
        "cpu": run("grep", "-m1", "model name", "/proc/cpuinfo").split(":")[-1].strip(),
        "ram": run("head", "-1", "/proc/meminfo"),
        "nproc": int(run("nproc")),
        "rust": run("rustc", "--version"),
        "bb": bb,
        "nargo": nargo,
        "target": TARGET[-1],
    }


def invoke(directory, args, reject=False):
    start = time.monotonic()
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        with subprocess.Popen(args, cwd=directory, stdout=out, stderr=err) as process:
            _, status, usage = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.monotonic() - start
        err.seek(0)
        diagnostic = err.read().decode(errors="replace")
        if reject:
            if process.returncode <= 0 or not re.search(
                r"assertion|constraint failed", diagnostic, re.IGNORECASE
            ):
                raise RuntimeError(
                    f"missing assertion rejection {args}: {diagnostic[-800:]}"
                )
        elif process.returncode:
            raise RuntimeError(
                f"{args} failed ({process.returncode}): {diagnostic[-800:]}"
            )
        out.seek(0)
        return out.read(), elapsed, usage.ru_maxrss


def opcodes(path):
    raw = gzip.decompress(base64.b64decode(json.loads(path.read_text())["bytecode"]))
    if raw[0] != 3:
        raise ValueError("unexpected ACIR encoding")
    unpacker = msgpack.Unpacker(strict_map_key=False, max_buffer_size=2**31)
    unpacker.feed(raw[1:])
    for _ in range(3):
        unpacker.read_array_header()
    unpacker.unpack()
    unpacker.unpack()
    counts = collections.Counter()
    for _ in range(unpacker.read_array_header()):
        op = unpacker.unpack()
        counts[next(iter(op.get("BlackBoxFuncCall", op)))] += 1
    return counts


def controls(directory, pkg):
    source = (directory / pkg / "Prover.toml").read_text()
    for name in ["result", "t0", "request_digest", "credential_proof_0"]:
        match = re.search(rf"^{name} = (.*)$", source, re.MULTILINE)
        old = match[1]
        if old in ("true", "false"):
            new = "false" if old == "true" else "true"
        elif name == "request_digest":
            new = old.replace("7", "8", 1)
        elif name == "credential_proof_0":
            new = re.sub(r'\bs\s*=\s*"[^"]+"', 's = "1"', old, count=1)
        else:
            new = re.sub(
                r"\blen\s*=\s*(\d+)",
                lambda m: "len = " + str(int(m[1]) ^ 1),
                old,
                count=1,
            )
        if old == new:
            raise ValueError(f"alteration did not change {name}")
        altered = source[: match.start(1)] + new + source[match.end(1) :]
        (directory / pkg / "Bad.toml").write_text(altered)
        invoke(
            directory,
            ["nargo", "execute", "bad", "--package", pkg, "--prover-name", "Bad"],
            True,
        )


def attribution(artifact, gates, sections):
    """Assign opcode costs to native ranges or the closest Noir library frame."""
    counts = collections.Counter()
    costs = gates["gates_per_opcode"]
    if sections:
        start = 0
        for label, end in sections:
            counts[label] += sum(costs[start:end])
            start = end
        if start != len(costs):
            raise ValueError("incomplete native attribution")
    else:
        program = json.loads(artifact.read_text())
        debug = json.loads(
            zlib.decompress(base64.b64decode(program["debug_symbols"]), -15)
        )["debug_infos"][0]
        tree = debug["location_tree"]["locations"]
        for i, cost in enumerate(costs):
            location = debug["acir_locations"].get(str(i))
            label = "abi_or_unmapped"
            while location:
                node = tree[location]
                source = (
                    program["file_map"]
                    .get(str(node["value"]["file"]), {})
                    .get("path", "")
                )
                if (
                    "noir-query/core/" in source
                    or "compose_core/" in source
                    or "sha256.nr" in source
                ):
                    label = Path(source).stem
                    break
                location = node["parent"]
            counts[label] += cost
    counts["bb_overhead"] = gates["circuit_size"] - sum(counts.values())
    return counts


def measure(d, info, path, rss, check, attribute, gates_only):
    direct = path == "acir"
    pkg = info["plan"]
    artifact = d / "direct.json" if direct else d / "target" / (pkg + ".json")
    witness = d / "direct.gz" if direct else d / "target/noir.gz"
    sample = {"plan": pkg[6:], "path": path, "peak_rss_kib": rss}

    def step(name, *args):
        output, elapsed, peak = invoke(d, args)
        sample[name + "_s"] = elapsed
        sample["peak_rss_kib"] = max(sample["peak_rss_kib"], peak)
        return output

    sample["generate_s"] = info[path + "_generate_s"]
    if direct:
        sample["compile_s"] = 0
        if not gates_only:
            sample.update(witness_s=info["acir_witness_s"], sections=info["sections"])
    else:
        step("compile", "nargo", "compile", "--package", pkg, "--force")
        if not gates_only:
            step("witness", "nargo", "execute", "noir", "--package", pkg)
            sample["witness_s"] += info["noir_render_s"]
            if check:
                controls(d, pkg)
    sample["opcodes"] = opcodes(artifact)
    options = ["--include_gates_per_opcode"] if attribute and check else []
    g = json.loads(step("gates", "bb", "gates", "-b", artifact, *TARGET, *options))[
        "functions"
    ][0]
    if options:
        sample["gadget_gates"] = attribution(
            artifact, g, info["sections"] if direct else None
        )
    if sum(sample["opcodes"].values()) != g["acir_opcodes"]:
        raise ValueError("opcode count disagreement")
    sample.update(
        circuit_size=g["circuit_size"], dyadic=1 << (g["circuit_size"] - 1).bit_length()
    )
    if gates_only:
        sample["artifact_sha256"] = hashlib.sha256(artifact.read_bytes()).hexdigest()
        return sample
    dest = d / path
    dest.mkdir(exist_ok=True)
    step("write_vk", "bb", "write_vk", "-b", artifact, "-o", dest, *TARGET, *CRS)
    key = (dest / "vk").read_bytes()
    step(
        "prove",
        "bb",
        "prove",
        "-b",
        artifact,
        "-w",
        witness,
        "-o",
        dest,
        "--write_vk",
        *TARGET,
        *CRS,
    )
    if (
        key != (dest / "vk").read_bytes()
        or (dest / "public_inputs").read_bytes() != (d / "expected").read_bytes()
    ):
        raise ValueError("reconstructed statement or key mismatch")
    step(
        "verify",
        "bb",
        "verify",
        "-p",
        dest / "proof",
        "-k",
        dest / "vk",
        "-i",
        dest / "public_inputs",
        *TARGET,
        *CRS,
    )
    return dict(
        sample,
        proof_bytes=(dest / "proof").stat().st_size,
        vk_bytes=len(key),
        verified=True,
    )


def summary(records, out):
    groups = collections.defaultdict(list)
    for x in records:
        if x.get("verified"):
            groups[x["case"], x["path"]].append(x)
    result = []
    for (name, path), rows in sorted(groups.items()):
        data = {"case": name, "path": path, "repetitions": len(rows)}
        for key in (
            "environment",
            "cpu",
            "nproc",
            "ram",
            "rust",
            "nargo",
            "bb",
            "target",
            "git",
            "plan",
        ):
            data[key] = rows[0][key]
            if any(r[key] != data[key] for r in rows):
                raise ValueError(
                    f"inconsistent {key} in measurement group {name}/{path}"
                )
        for key in [
            "generate_s",
            "gates_s",
            "compile_s",
            "witness_s",
            "write_vk_s",
            "prove_s",
            "verify_s",
            "proof_bytes",
            "vk_bytes",
            "peak_rss_kib",
            "circuit_size",
            "dyadic",
        ]:
            values = [r[key] for r in rows]
            q = (
                statistics.quantiles(values, method="inclusive")
                if len(values) > 1
                else None
            )
            data[key] = {
                "median": statistics.median(values),
                "iqr": q[2] - q[0] if q else None,
            }
        data["opcodes"] = rows[0]["opcodes"]
        if any(r["opcodes"] != data["opcodes"] for r in rows):
            raise ValueError("different artifacts in a measurement group")
        result.append(data)
    (out / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    lines = [
        "# Direct ACIR and Noir",
        "",
        (
            "Development runs on a shared four-vCPU cloud container. "
            "See raw.jsonl for machine and version information and summary.json for medians and inclusive IQRs. "
            "RSS is the maximum child process high-water mark including the common input generator. "
            "Witness timing includes serialization. Noir compilation is forced. "
            "Direct generation emits the circuit, so no separate compilation is required."
        ),
        "",
        "| Case | Path | Samples | Gates | Dyadic | Prove s (IQR) | Verify s (IQR) |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for x in result:

        def metric(k, x=x):
            return (
                f"{x[k]['median']:.4g} ({x[k]['iqr']:.3g})"
                if x[k]["iqr"] is not None
                else "incomplete"
            )

        lines.append(
            f"| {x['case']} | {x['path']} | {x['repetitions']} | {x['circuit_size']['median']} "
            f"| {x['dyadic']['median']} | {metric('prove_s')} | {metric('verify_s')} |"
        )
    (out / "summary.md").write_text("\n".join(lines) + "\n")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    parser.add_argument("--cases", default=".")
    parser.add_argument("--reps", type=int, default=5)
    parser.add_argument(
        "--attribute",
        action="store_true",
        help="collect the slow per-opcode gate report on the first repetition",
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--admission", action="store_true")
    mode.add_argument(
        "--gates-only",
        action="store_true",
        help="collect a single deterministic gate report per path without proving",
    )
    mode.add_argument(
        "--controls",
        action="store_true",
        help="native constraints and negative controls, without proving",
    )
    parser.add_argument("--path", choices=["noir", "acir", "both"], default="both")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(exist_ok=True, parents=True)
    meta = facts()
    meta["binary_sha256"] = hashlib.sha256(BIN.read_bytes()).hexdigest()
    probes = args.admission or args.controls
    once = probes or args.gates_only
    paths = ("acir", "noir") if args.path == "both" else (args.path,)
    raw = out / (
        "admission.jsonl"
        if args.admission
        else "controls.jsonl"
        if args.controls
        else "gates.jsonl"
        if args.gates_only
        else "raw.jsonl"
    )
    rows = [json.loads(x) for x in raw.read_text().splitlines()] if raw.exists() else []
    if any(row.get("binary_sha256") != meta["binary_sha256"] for row in rows):
        raise ValueError(
            "resume with the original binary or use a fresh results directory"
        )
    done = {
        (x["case"], x["rep"], x.get("path"))
        for x in rows
        if x.get("verified") or "error" in x or once
    }

    def save(row):
        rows.append(dict(meta, case=name, rep=rep, **row))
        with raw.open("a") as f:
            print(json.dumps(rows[-1]), file=f)
        if not once:
            summary(rows, out)

    catalogue = json.loads((ROOT / "js/zk-query/assets/catalogue.json").read_text())
    pinned = {x["example"]["name"]: x["planHash"] for x in catalogue["entries"]}
    manifest = Path(__file__).resolve().parents[1] / "coverage.json"
    expected = (
        {r["id"]: r for r in json.loads(manifest.read_text())["cases"]}
        if manifest.exists()
        else {}
    )
    fixtures = dict(cases())
    if expected and fixtures.keys() != expected.keys():
        raise ValueError("coverage inventory and benchmark fixtures differ")
    for name, case in fixtures.items():
        if not re.search(args.cases, name):
            continue
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            (d / "zk").symlink_to(ROOT / "zk", target_is_directory=True)
            (d / "case.json").write_text(json.dumps(case))
            for rep in range(1, 2 if once else args.reps + 1):
                todo = [p for p in paths if (name, rep, p) not in done]
                if not todo or (name, rep, None) in done:
                    continue
                print(name, rep, flush=True)
                cmd = [BIN, d / "case.json", d]
                if rep == 1 and not (args.admission or args.gates_only):
                    cmd.append("controls")
                output, _, peak = invoke(d, cmd)
                info = json.loads(output)
                if name in expected:
                    reason = expected[name].get("reason")
                    if reason != info.get("error"):
                        raise ValueError(
                            f"admission changed for {name}: {info.get('error')}"
                        )
                    if not reason and expected[name]["plan"] != info["plan"][6:]:
                        raise ValueError(f"plan changed for {name}")
                if (
                    "error" not in info
                    and name in pinned
                    and info["plan"][6:] != pinned[name]
                ):
                    raise ValueError(f"catalogue plan mismatch for {name}")
                if "error" in info or probes:
                    if args.controls and "error" not in info:
                        info["controls"] = [
                            "table",
                            "result",
                            "request_digest",
                            "credential",
                        ]
                    if probes:
                        info.pop("sections", None)
                    save(info)
                    break
                for p in todo:
                    save(
                        measure(
                            d, info, p, peak, rep == 1, args.attribute, args.gates_only
                        )
                    )


if __name__ == "__main__":
    main()
