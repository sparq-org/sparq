"""Compare fresh artifact and witness preparation on the same checked stock queries.

From the repository root with an absolute CARGO_TARGET_DIR exported, run

    cargo build --locked --release -p sparq-zk-acir --example campaign --example reference_cases
    python3 crates/sparq-zk-acir/examples/reference.py --rounds 2

Use measure.py's pinned dependencies and populated Nargo cache. Run this file
without arguments for a balanced pair of rounds. Output is one JSON document.
Both paths start from the same synthetic case. Direct preparation emits the
program alone and again with the witness, checking that both programs agree.
Noir preparation includes rendering inputs and forced compilation and execution.
The medians describe fresh processes with warm dependencies. Neither is a
cached witness-only measurement. This unaudited synthetic benchmark does not
prove, verify or populate coverage.json.
"""

import argparse
import gzip
import json
import statistics
import tempfile
import time
from pathlib import Path

import measure

CASES = measure.BIN.with_name("reference_cases")
PATHS = ("acir", "noir")


def sample(fixture, backend):
    # Give both paths a new directory and process. Include the common fixture
    # setup and all serialization, through writing the artifact and witness.
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        (directory / "zk").symlink_to(measure.ROOT / "zk", target_is_directory=True)
        source = directory / "case.json"
        source.write_text(json.dumps(fixture["case"]))
        start = time.monotonic()
        output, _, _ = measure.invoke(
            directory, [measure.BIN, source, directory, backend]
        )
        info = json.loads(output)
        if "error" in info:
            raise RuntimeError(f"{fixture['name']} {backend}: {info['error']}")
        package = info["plan"]
        if backend == "noir":
            measure.invoke(
                directory, ["nargo", "execute", "noir", "--package", package, "--force"]
            )
            artifact = directory / "target" / (package + ".json")
            witness = directory / "target/noir.gz"
        else:
            artifact = directory / "direct.json"
            witness = directory / "direct.gz"
        elapsed = time.monotonic() - start

        if (
            package != "query_" + fixture["plan"]
            or measure.sha256(directory / "expected") != fixture["statement_sha256"]
        ):
            raise ValueError(
                f"unexpected plan or statement for {fixture['name']} {backend}"
            )
        # Outside the timer, check both output files. This is a format and
        # opcode census check only. Proof evidence belongs to measure.py.
        if not gzip.decompress(witness.read_bytes()):
            raise ValueError("empty witness")
        output, _, _ = measure.invoke(
            directory, ["bb", "gates", "-b", artifact, *measure.TARGET]
        )
        gates = json.loads(output)["functions"][0]
        if sum(measure.opcodes(artifact).values()) != gates["acir_opcodes"]:
            raise ValueError("opcode count disagreement")
        return elapsed


def compare(fixture, rounds):
    # Discard one warm-up per path, including any first access to cached sources.
    for backend in PATHS:
        sample(fixture, backend)
    pairs = []
    for i in range(rounds):
        order = PATHS if i % 2 == 0 else PATHS[::-1]
        pairs.append({backend: sample(fixture, backend) for backend in order})
    return {
        "case": fixture["name"],
        "plan": fixture["plan"],
        "statement_sha256": fixture["statement_sha256"],
        "pairs_s": pairs,
        "median_s": {p: statistics.median(pair[p] for pair in pairs) for p in PATHS},
    }


def identity(fixtures):
    return {
        **measure.build_identity(fixtures, {}, {}),
        "cases_binary": measure.sha256(CASES),
        "reference_driver": measure.sha256(Path(__file__)),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=2)
    args = parser.parse_args()
    if args.rounds < 2 or args.rounds % 2:
        parser.error("use a positive even number of rounds to balance execution order")
    environment = measure.facts()
    fixtures = json.loads(measure.invoke(measure.ROOT, [CASES])[0])
    build = identity(fixtures)
    results = [compare(fixture, args.rounds) for fixture in fixtures]
    if build != identity(fixtures):
        raise ValueError("benchmark inputs changed during the run")
    print(json.dumps({"environment": environment, "build": build, "results": results}))


if __name__ == "__main__":
    main()
