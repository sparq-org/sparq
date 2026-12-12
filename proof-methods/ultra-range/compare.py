"""Check the same byte relation under the CLI and two UltraCircuitBuilder paths."""

import hashlib
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from probe import TARGET, artifact, encode, facts, field, invoke
from measure import CRS, dyadic

TRIPLES = 1024


def prepare(d, bad):
    start = time.monotonic()
    ops = []
    private = []
    public = list(range(TRIPLES))
    for i in public:
        a = TRIPLES + 3 * i
        private.extend([a, a + 1, a + 2])
        terms = [
            [field(-1), i],
            [field(65536), a],
            [field(256), a + 1],
            [field(1), a + 2],
        ]
        ops.append({"AssertZero": [[], terms, field(0)]})
    ops.extend({"BlackBoxFuncCall": {"RANGE": [{"Witness": w}, 8]}} for w in private)
    path = artifact(d, [[["main", 0, ops, private, public, [], []]], []])
    generate = time.monotonic() - start
    start = time.monotonic()
    words = [0x010203] * TRIPLES + [1, 2, 3] * TRIPLES
    if bad:
        words[TRIPLES : TRIPLES + 2] = [0, 258]
    (d / "w.gz").write_bytes(
        encode([[[0, {i: field(w) for i, w in enumerate(words)}]]])
    )
    return path, generate, time.monotonic() - start


def run(d, exe, path, bad):
    if path == "acir":
        program, generate, witness = prepare(d, bad)
        out, _, rss = invoke(d, ["bb", "gates", "-b", program, *TARGET])
        size = json.loads(out)["functions"][0]["circuit_size"]
        _, prove, peak = invoke(
            d,
            [
                "bb",
                "prove",
                "-b",
                program,
                "-w",
                "w.gz",
                "--write_vk",
                "-o",
                d,
                *TARGET,
                *CRS,
            ],
        )
        data = dict(
            circuit_size=size,
            dyadic=dyadic(size),
            generate_s=generate,
            witness_s=witness,
            prove_s=prove,
            peak_rss_kib=max(rss, peak),
            opcodes={"AssertZero": TRIPLES, "RANGE": 3 * TRIPLES},
        )
    else:
        out, elapsed, rss = invoke(
            d, [exe, CRS[-1], str(TRIPLES), path, "bad" if bad else "honest"]
        )
        data = json.loads(out)
        data.update(peak_rss_kib=rss, process_s=elapsed)
    if (d / "public_inputs").read_bytes() != field(0x010203) * TRIPLES:
        raise ValueError("packed values changed")
    cmd = [
        "bb",
        "verify",
        "-p",
        "proof",
        "-k",
        "vk",
        "-i",
        "public_inputs",
        *TARGET,
        *CRS,
    ]
    if bad:
        result = subprocess.run(cmd, cwd=d, capture_output=True)
        if result.returncode != 1 or b"Proof verification failed" not in result.stderr:
            raise RuntimeError(result)
    else:
        _, verify, peak = invoke(d, cmd)
        data.update(cli_verify_s=verify, peak_rss_kib=max(peak, data["peak_rss_kib"]))
    return dict(
        data,
        path=path,
        proof_bytes=(d / "proof").stat().st_size,
        vk_bytes=(d / "vk").stat().st_size,
        vk_sha256=hashlib.sha256((d / "vk").read_bytes()).hexdigest(),
        verified=not bad,
    )


def main(exe, out):
    meta = dict(
        facts(),
        triples=TRIPLES,
        binary_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
        cxx=subprocess.check_output(["clang++", "--version"], text=True).splitlines()[
            0
        ],
    )
    paths = ["acir", "dyadic", "tagged"]
    rows = []
    keys = {}
    with (out / "packing.jsonl").open("w") as log:
        for rep in range(1, 7):
            for path in paths if rep % 2 else reversed(paths):
                with tempfile.TemporaryDirectory() as tmp:
                    row = dict(meta, rep=rep, **run(Path(tmp), exe, path, rep == 6))
                if keys.setdefault(path, row["vk_sha256"]) != row["vk_sha256"]:
                    raise ValueError("key changed across witnesses")
                print(json.dumps(row), file=log, flush=True)
                if row["verified"]:
                    rows.append(row)
    summary = {}
    for path in paths:
        subset = [r for r in rows if r["path"] == path]
        summary[path] = {}
        for k, v in subset[0].items():
            if (
                k.endswith("_s")
                or k.endswith("_bytes")
                or k in ("peak_rss_kib", "circuit_size", "dyadic")
            ):
                series = [r[k] for r in subset]
                q = statistics.quantiles(series, method="inclusive")
                summary[path][k] = dict(
                    median=statistics.median(series), iqr=q[2] - q[0]
                )
    (out / "packing.json").write_text(json.dumps(summary, indent=2) + "\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]))
