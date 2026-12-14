"""Resumable paired UltraHonk measurements. Run with Python 3.11+ and msgpack."""

import argparse
import base64
import collections
import fcntl
import gzip
import hashlib
import io
import json
import os
import re
import shutil
import statistics
import subprocess
import tempfile
import time
import zlib
from pathlib import Path

import msgpack
import tomllib
from cases import ROOT, cases

TARGET = ["-t", "noir-recursive"]
CRS = ["--crs_path", "/tmp/sparq_noir_query_crs"]
CONTROLS = ["table", "result", "request_digest", "credential"]
BIN = Path(os.environ["CARGO_TARGET_DIR"]) / "release/examples/campaign"
MANIFEST = Path(__file__).resolve().parents[1] / "coverage.json"
ENVIRONMENT = ("environment", "cpu", "nproc", "ram", "rust", "nargo", "bb", "target")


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


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def noir_sources():
    """Hash the library and its path and pinned Git dependencies as read by nargo."""
    packages = {}

    def visit(directory):
        directory = directory.resolve()
        if directory in packages:
            return packages[directory]
        manifest = directory / "Nargo.toml"
        files = [manifest, *sorted((directory / "src").rglob("*.nr"))]
        sources = {str(p.relative_to(directory)): sha256(p) for p in files}
        for name, dep in (
            tomllib.loads(manifest.read_text()).get("dependencies", {}).items()
        ):
            if "path" in dep:
                child = directory / dep["path"]
            else:
                repo = dep["git"].removeprefix("https://")
                child = (
                    Path.home() / "nargo" / repo / dep["tag"] / dep.get("directory", "")
                )
            sources[name] = visit(child)
        packages[directory] = sources
        return sources

    return visit(ROOT / "zk/noir-query/core")


def build_identity(fixtures, pinned, expected):
    # HEAD identifies an invocation. Committing an unchanged working tree
    # must not split a campaign, and editing inputs without committing must.
    inputs = {
        "binary": sha256(BIN),
        "driver": sha256(Path(__file__)),
        "tools": {tool: sha256(Path(shutil.which(tool))) for tool in ("nargo", "bb")},
        "target": TARGET,
        "noir": noir_sources(),
        "fixtures": fixtures,
        "catalogue": pinned,
        "coverage": expected,
    }
    digest = hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()
    return {"binary_sha256": inputs["binary"], "build_sha256": digest}


def invoke(directory, args, reject=False, expected=()):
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
            if not all(fragment in diagnostic for fragment in expected):
                raise RuntimeError(
                    f"wrong operator rejection, expected {expected}: {diagnostic[-800:]}"
                )
        elif process.returncode:
            raise RuntimeError(
                f"{args} failed ({process.returncode}): {diagnostic[-800:]}"
            )
        out.seek(0)
        return out.read(), elapsed, usage.ru_maxrss


def opcodes(path):
    # Do not hold both the full decompressed program and an unpacker copy
    # for the larger paper and issuer-scoped fixtures.
    compressed = base64.b64decode(json.loads(path.read_text())["bytecode"])
    with gzip.GzipFile(fileobj=io.BytesIO(compressed)) as raw:
        if raw.read(1) != b"\x03":
            raise ValueError("unexpected ACIR encoding")
        return count_opcodes(
            msgpack.Unpacker(raw, strict_map_key=False, max_buffer_size=2**31)
        )


def count_opcodes(unpacker):
    for _ in range(3):
        unpacker.read_array_header()
    unpacker.unpack()
    unpacker.unpack()
    counts = collections.Counter()
    for _ in range(unpacker.read_array_header()):
        op = unpacker.unpack()
        counts[next(iter(op.get("BlackBoxFuncCall", op)))] += 1
    return counts


def controls(directory, pkg, outputs):
    if not (directory / "target/noir.gz").is_file():
        raise RuntimeError("honest Noir execution produced no witness")
    source = (directory / pkg / "Prover.toml").read_text()

    def reject(name, prover, expected=()):
        invoke(
            directory,
            ["nargo", "execute", "bad", "--package", pkg, "--prover-name", prover],
            reject=True,
            expected=expected,
        )
        if (directory / "target/bad.gz").exists():
            raise RuntimeError(f"Noir produced a witness after altering {name}")

    # Result.toml is rendered from the same alternate answer as direct ACIR.
    # Only the result and its binding may differ from the honest inputs.
    altered = (directory / pkg / "Result.toml").read_text()
    changed = {
        a.partition(" = ")[0]
        for a, b in zip(source.splitlines(), altered.splitlines(), strict=True)
        if a != b
    }
    if changed != {"result", "statement_binding"}:
        raise ValueError(f"unexpected result control changes: {changed}")
    expected = (
        ("Assertion failed: ASK result", "ops_core.nr:")
        if re.search(r"^result = (true|false)$", source, re.MULTILINE)
        else ("Assertion failed: operator length", "table.nr:")
    )
    reject("result", "Result", expected)

    for name in ["t0", "request_digest", "credential_proof_0"]:
        match = re.search(rf"^{name} = (.*)$", source, re.MULTILINE)
        if match is None:
            raise ValueError(f"missing witness input {name}")
        old = match[1]
        if name == "request_digest":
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
        reject(name, "Bad")

    for i, label in enumerate(outputs):
        expected = (
            ("Assertion failed: operator length", "ops_path.nr:")
            if label == "negated"
            else ("Assertion failed: operator rows", "ops_closed_group.nr:")
        )
        reject(label, f"Output{i}", expected)


def attribution(artifact, gates, sections):
    """Assign opcode costs to native ranges or the closest Noir library frame."""
    counts = collections.Counter()
    costs = gates["gates_per_opcode"]
    if len(costs) != gates["acir_opcodes"]:
        raise ValueError("incomplete per-opcode costs")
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


def dyadic(size):
    # Pinned UltraZK ProverInstance adds disabled sumcheck rows and a zero
    # row for shifts after taking max(trace size, lookup table size).
    return 1 << (size + 4 + 1 - 1).bit_length()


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
    sample["answer_verify_s"] = info["answer_verify_s"]
    if direct:
        sample["compile_s"] = 0
        if not gates_only:
            sample["witness_s"] = info["acir_witness_s"]
    else:
        step("compile", "nargo", "compile", "--package", pkg, "--force")
        if not gates_only:
            step("witness", "nargo", "execute", "noir", "--package", pkg)
            sample["witness_s"] += info["noir_render_s"]
            if check:
                controls(d, pkg, info["operator_controls"])
    if check and not gates_only:
        sample["controls"] = CONTROLS
        sample["operator_controls"] = info["operator_controls"]
    sample["statement_sha256"] = hashlib.sha256(
        (d / "expected").read_bytes()
    ).hexdigest()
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
    sample.update(circuit_size=g["circuit_size"], dyadic=dyadic(g["circuit_size"]))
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
        vk_sha256=hashlib.sha256(key).hexdigest(),
        verified=True,
    )


def evidence(records, names, manifest=None):
    """Keep fixture admission, runtime failures, and measured pairs distinct."""
    result = {name: {"acir": {}, "noir": {}} for name in names}
    keys = {}
    opcodes_by_path = {}
    for row in records:
        case = result[row["case"]]
        side = case[row["path"]]
        if row.get("status") == "failed":
            side.setdefault("failures", []).append(row["error"])
            continue
        if row.get("status") == "refused":
            side["refusal"] = row["error"]
            continue
        for key in ("plan", "statement_sha256"):
            if key in row and case.setdefault(key, row[key]) != row[key]:
                raise ValueError(f"{key} mismatch for {row['case']}")
        if "vk_sha256" in row:
            index = (row["path"], row["plan"])
            if keys.setdefault(index, row["vk_sha256"]) != row["vk_sha256"]:
                raise ValueError(f"verification key changed for {index}")
        side["admitted"] = True
        if row.get("controls") == CONTROLS:
            required = (
                (manifest or {}).get(row["case"], {}).get("operator_controls", [])
            )
            if row.get("operator_controls", []) != required:
                raise ValueError(f"unexpected output controls for {row['case']}")
            side["controls"] = True
            if row.get("operator_controls"):
                side["operator_controls"] = row["operator_controls"]
        if "circuit_size" in row:
            pair = row["case"], row["path"]
            if (
                "opcodes" in row
                and opcodes_by_path.setdefault(pair, row["opcodes"]) != row["opcodes"]
            ):
                raise ValueError(f"opcodes changed for {pair}")
            if (
                side.setdefault("circuit_size", row["circuit_size"])
                != row["circuit_size"]
            ):
                raise ValueError(
                    f"circuit size changed for {row['case']}/{row['path']}"
                )
        if "gadget_gates" in row:
            if sum(row["gadget_gates"].values()) != row["circuit_size"]:
                raise ValueError(
                    f"incomplete gate attribution for {row['case']}/{row['path']}"
                )
            side["attributed"] = True
        if row.get("verified"):
            if "answer_verify_s" not in row:
                raise ValueError("missing released answer verification")
            reps = side.setdefault("verified_reps", [])
            if row["rep"] in reps:
                raise ValueError(
                    f"duplicate repetition for {row['case']}/{row['path']}"
                )
            reps.append(row["rep"])
    for case in result.values():
        sides = [case["acir"], case["noir"]]
        case["paired"] = all(
            len(side.get("verified_reps", [])) >= 5 and side.get("controls")
            for side in sides
        )
        case["complete"] = case["paired"] and all(
            side.get("attributed") for side in sides
        )
    return result


def summary(records, out, inventory):
    groups = collections.defaultdict(list)
    for x in records:
        if x.get("verified"):
            groups[x["case"], x["path"]].append(x)
    result = []
    for (name, path), rows in sorted(groups.items()):
        data = {
            "case": name,
            "path": path,
            "repetitions": len(rows),
            "paired": inventory[name]["paired"],
            "complete": inventory[name]["complete"],
        }
        data["invocation_commits"] = sorted({r["git"] for r in rows})
        for key in (
            *ENVIRONMENT,
            "binary_sha256",
            "build_sha256",
            "statement_sha256",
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
            "answer_verify_s",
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
        result.append(data)
    (out / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    lines = [
        "# Direct ACIR and Noir",
        "",
        (
            "Research grade and externally unaudited. Development runs on a shared cloud container. "
            "See inventory.json for admission, refusals, failed attempts, controls and attribution by path. "
            "Only pairs with at least five verified repetitions and all required rejections per path meet the timing criterion. "
            "See raw.jsonl for machine and version information and summary.json for medians and inclusive IQRs. "
            "RSS is the maximum child process high-water mark including the common input generator. "
            "Witness timing includes serialization. Answer verification covers RDF checks and statement reconstruction. "
            "Proof verification times bb separately. Noir compilation is forced. "
            "Direct generation emits the circuit, so no separate compilation is required."
        ),
        "",
        "| Case | Path | Samples | Gates | Dyadic | Prove s (IQR) | bb verify s (IQR) | Answer verify s (IQR) |",
        "|---|---|---:|---:|---:|---:|---:|---:|",
    ]
    for x in result:

        def metric(k, x=x):
            return (
                f"{x[k]['median']:.4g} ({x[k]['iqr']:.3g})"
                if x["paired"]
                else "incomplete"
            )

        lines.append(
            f"| {x['case']} | {x['path']} | {x['repetitions']} | {x['circuit_size']['median']} "
            f"| {x['dyadic']['median']} | {metric('prove_s')} | {metric('verify_s')} "
            f"| {metric('answer_verify_s')} |"
        )
    lines += ["", "## Named refusals", "", "| Case | Path | Reason |", "|---|---|---|"]
    for name, case in inventory.items():
        for path in ("acir", "noir"):
            if reason := case[path].get("refusal"):
                lines.append(f"| {name} | {path} | {reason.replace('|', '&#124;')} |")
    (out / "summary.md").write_text("\n".join(lines) + "\n")


def attempt(d, case, path, rep, args, expected, pinned):
    (d / "zk").symlink_to(ROOT / "zk", target_is_directory=True)
    (d / "case.json").write_text(json.dumps(case))
    cmd = [BIN, d / "case.json", d, path]
    check = rep == 1 and not (args.admission or args.gates_only)
    if check:
        cmd.append("controls")
    output, _, peak = invoke(d, cmd)
    info = json.loads(output)
    if info.get("status") == "failed":
        raise RuntimeError(info["error"])
    # coverage.json describes the direct profile only.
    if path == "acir" and expected and expected.get("reason") != info.get("error"):
        raise ValueError(f"direct admission changed: {info.get('error')}")
    if "error" in info:
        return dict(info, path=path)

    if check and info["operator_controls"] != expected.get("operator_controls", []):
        raise ValueError(f"unexpected output controls: {info['operator_controls']}")
    plan = info["plan"][6:]
    if pinned and plan != pinned:
        raise ValueError("catalogue plan mismatch")
    if expected.get("plan", plan) != plan:
        raise ValueError("plan changed")
    if not (args.admission or args.controls):
        return measure(d, info, path, peak, rep == 1, args.attribute, args.gates_only)
    if args.controls:
        if path == "noir":
            invoke(d, ["nargo", "execute", "noir", "--package", info["plan"]])
            controls(d, info["plan"], info["operator_controls"])
        info["controls"] = CONTROLS
    info.pop("sections", None)
    return dict(
        info,
        path=path,
        plan=plan,
        status="admitted",
        statement_sha256=hashlib.sha256((d / "expected").read_bytes()).hexdigest(),
    )


def read_run(out, meta):
    records = {}
    for name in ("raw", "admission", "controls", "gates"):
        path = out / (name + ".jsonl")
        rows = (
            [json.loads(line) for line in path.read_text().splitlines()]
            if path.exists()
            else []
        )
        for key in ("build_sha256", "binary_sha256", *ENVIRONMENT):
            if any(row.get(key) != meta[key] for row in rows):
                raise ValueError(
                    f"incompatible {key} in {path}, use a fresh results directory"
                )
        records[name] = rows
    return records


def inventory_for(records, names, manifest):
    return evidence((row for rows in records.values() for row in rows), names, manifest)


def report(out, records, inventory):
    (out / "inventory.json").write_text(json.dumps(inventory, indent=2) + "\n")
    if records["raw"]:
        summary(records["raw"], out, inventory)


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
    mode.add_argument(
        "--report", action="store_true", help="rebuild summaries from existing records"
    )
    mode.add_argument("--admission", action="store_true")
    mode.add_argument(
        "--gates-only",
        action="store_true",
        help="collect a single deterministic gate report per path without proving",
    )
    mode.add_argument(
        "--controls",
        action="store_true",
        help="check honest and altered witnesses on each selected path, without proving",
    )
    parser.add_argument("--path", choices=["noir", "acir", "both"], default="both")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(exist_ok=True, parents=True)
    # All checkpoint files and reports share one snapshot for this invocation.
    directory = os.open(out, os.O_RDONLY | os.O_DIRECTORY)
    try:
        try:
            fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"campaign directory is busy: {out}") from None
        run_campaign(args, out)
    finally:
        os.close(directory)


def run_campaign(args, out):
    meta = facts()
    catalogue = json.loads((ROOT / "js/zk-query/assets/catalogue.json").read_text())
    pinned = {x["example"]["name"]: x["planHash"] for x in catalogue["entries"]}
    expected = (
        {r["id"]: r for r in json.loads(MANIFEST.read_text())["cases"]}
        if MANIFEST.exists()
        else {}
    )
    fixtures = dict(cases())
    if expected and fixtures.keys() != expected.keys():
        raise ValueError("coverage inventory and benchmark fixtures differ")
    build = build_identity(fixtures, pinned, expected)
    meta.update(build)
    paths = ("acir", "noir") if args.path == "both" else (args.path,)
    records = read_run(out, meta)
    inventory = inventory_for(records, fixtures, expected)
    if args.report:
        report(out, records, inventory)
        return
    kind = "raw"
    if args.admission:
        kind = "admission"
    elif args.controls:
        kind = "controls"
    elif args.gates_only:
        kind = "gates"
    raw = out / (kind + ".jsonl")
    rows = records[kind]
    once = kind != "raw"
    done = {
        (x["case"], x["rep"], x["path"])
        for x in rows
        if x.get("verified")
        or (
            once
            and "error" not in x
            and not (args.gates_only and args.attribute and "gadget_gates" not in x)
        )
    }
    stopped = {(x["case"], x["path"]) for x in rows if x.get("status") == "refused"}
    failed = False

    selected = [name for name in fixtures if re.search(args.cases, name)]
    if not selected or args.reps < 1:
        raise SystemExit("select at least one fixture and a positive repetition count")
    for name in selected:
        case = fixtures[name]
        for rep in range(1, 2 if once else args.reps + 1):
            for path in paths if rep % 2 else reversed(paths):
                if (name, rep, path) in done or (name, path) in stopped:
                    continue
                print(name, rep, path, flush=True)
                try:
                    with tempfile.TemporaryDirectory() as tmp:
                        row = attempt(
                            Path(tmp),
                            case,
                            path,
                            rep,
                            args,
                            expected.get(name, {}),
                            pinned.get(name),
                        )
                except (OSError, RuntimeError, ValueError) as error:
                    # A failed attempt can be retried on resume. It neither
                    # refuses this input nor suppresses the other backend.
                    failed = True
                    row = {"path": path, "status": "failed", "error": str(error)}
                    print(error, flush=True)
                if "error" in row:
                    stopped.add((name, path))
                # A long job can span a rebuild. Check both the inputs and
                # the resulting statement before persisting a new checkpoint.
                if build_identity(fixtures, pinned, expected) != build:
                    raise ValueError("campaign build changed during measurement")
                rows.append(dict(meta, case=name, rep=rep, **row))
                inventory = inventory_for(records, fixtures, expected)
                # Publish whole JSONL checkpoints. An interruption leaves
                # the preceding checkpoint readable, even during a write.
                pending = raw.with_suffix(".part")
                with pending.open("w") as f:
                    for record in rows:
                        print(json.dumps(record), file=f)
                pending.replace(raw)
        report(out, records, inventory)
    if failed:
        raise SystemExit("one or more attempts failed, see " + str(raw))


if __name__ == "__main__":
    main()
