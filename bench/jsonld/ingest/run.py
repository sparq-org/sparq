"""Compare two builds of the same Graph and wasm exports. Print JSON to stdout only."""
import argparse
import json
import os
from pathlib import Path
import random
import resource
import shutil
from statistics import median
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent


def replace(path, before, after):
    source = path.read_text()
    if source.count(before) != 1:
        raise ValueError(f"parser wiring changed in {path}")
    path.write_text(source.replace(before, after))


def build(work, variant):
    target = Path(os.environ.get("CARGO_TARGET_DIR", work / "target")).resolve()
    core = work / "crates/sparq-core"
    if variant == "native":
        replace(core / "Cargo.toml", 'jsonld = ["dep:oxjsonld"]', 'jsonld = ["dep:sparq-jsonld"]')
        replace(core / "Cargo.toml", 'oxjsonld = { workspace = true, optional = true }',
                'sparq-jsonld = { path = "../sparq-jsonld", optional = true }')
        replace(core / "src/lib.rs", "use oxjsonld::JsonLdParser;",
                'mod native;\n#[cfg(feature = "jsonld")]\nuse native::JsonLdParser;')
        shutil.copy(HERE / "native.rs", core / "src")
        shutil.copy(work / "crates/sparq-conformance/tests/jsonld_suite/quad.rs", core / "src")
    cargo = ["cargo", "build", "--manifest-path", work / "Cargo.toml", "--features", "jsonld"]
    subprocess.run([*cargo, "--release", "-p", "sparq-core", "--example", "probe"], check=True)
    shutil.copy(target / "release/examples/probe", work / variant)
    subprocess.run([*cargo, "-p", "sparq-wasm", "--profile", "release-wasm",
                    "--target", "wasm32-unknown-unknown"], check=True)
    out = work / f"web-{variant}"
    subprocess.run(["wasm-bindgen", "--target", "web", "--out-dir", out,
                    target / "wasm32-unknown-unknown/release-wasm/sparq_wasm.wasm"], check=True)
    wasm = (out / "sparq_wasm_bg.wasm").stat().st_size
    return {"wasm_bytes": wasm, "web_bytes": wasm + (out / "sparq_wasm.js").stat().st_size}


def cap():
    ceiling = 16 << 30
    resource.setrlimit(resource.RLIMIT_AS, (ceiling, ceiling))


def sample(executable, path, nodes, repeats):
    run = subprocess.run([executable, path, str(nodes), str(repeats)], capture_output=True,
                         text=True, timeout=600, preexec_fn=cap, check=True)
    ns, peak = map(int, run.stdout.split())
    return {"ns_per_load": ns, "peak_kib": peak, "bytes_per_second": path.stat().st_size * 1e9 / ns}


def document(path, nodes):
    with path.open("w") as out:
        out.write('{"@context":{"name":"urn:name"},"@graph":[')
        for i in range(nodes):
            if i:
                out.write(",")
            json.dump({"@id": f"urn:s:{i}", "name": f"name{i}"}, out)
        out.write("]}")


def interval(pairs):
    rng = random.Random(7342)
    ratios = [row["native"]["ns_per_load"] / row["oxjsonld"]["ns_per_load"] for row in pairs]
    samples = sorted(median(rng.choices(ratios, k=len(ratios))) for _ in range(10000))
    return [samples[249], samples[9749]]


def measure(work, nodes):
    variants = ["oxjsonld", "native"]
    small, large = work / "small", work / "large"
    document(small, 1)
    document(large, nodes)
    sizes = {v: build(work, v) for v in variants}
    pairs = []
    for i in range(40):
        order = variants if i % 2 == 0 else variants[::-1]
        pairs.append({v: sample(work / v, small, 1, 500) for v in order})
    ci = interval(pairs)
    runs = {}
    for v in variants:
        try:
            runs[v] = sample(work / v, large, nodes, 1)
        except subprocess.CalledProcessError as error:
            runs[v] = {"exit": error.returncode, "error": error.stderr}
        except subprocess.TimeoutExpired:
            runs[v] = {"error": "timeout"}
    return {"bundle": sizes, "small_pairs": pairs, "median_ratio_ci95": ci,
            "latency_pass": ci[1] <= 1, "large_nodes": nodes, "reader": runs,
            "reader_sample_pass": all("error" not in run for run in runs.values())}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nodes", type=int, default=100000)
    args = parser.parse_args()
    if args.nodes < 1:
        parser.error("expected positive --nodes")
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy(ROOT / name, work)
        (work / "vendor").symlink_to(ROOT / "vendor")
        shutil.copytree(ROOT / "crates", work / "crates", ignore=shutil.ignore_patterns("target"))
        examples = work / "crates/sparq-core/examples"
        examples.mkdir(exist_ok=True)
        shutil.copy(HERE / "probe.rs", examples)
        print(json.dumps(measure(work, args.nodes)))
