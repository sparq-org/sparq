"""Validate Cargo output and the private result streams of bench-routing.sh."""
import json
import os
from pathlib import Path
import sys


LICENCE = {"age", "flag", "flag-open", "export-select", "export-construct", "name"}
DRAFT = {
    "join-absence", "payment-bag", "group-count", "age-subject", "age-trust",
    "age-validity", "age-freshness", "age-holder", "age-status", "age-agreed",
    "age-checked", "age-multiple",
}
METHODS = {
    "tee-native": {"tee-native"},
    "disclosure-zkrdf": {"full", "ecdsa-sd", "bbs", "zkrdf"},
    "exact-g16": {"exact-g16", "exact-g16-linkable-ed25519", "exact-g16-linkable-mldsa44"},
    "circuit": {"circuit"},
}
MARKER = b"SPARQ-BENCH-RESULT "


def executable(package_dir, example):
    # Cargo can put the final executable under a target triple. Do not
    # infer its path from the host or search for previously built examples.
    manifest = Path(__file__).resolve().parent / package_dir / "Cargo.toml"
    matches = []
    for line in sys.stdin:
        event = json.loads(line)
        if event["reason"] != "compiler-artifact":
            continue
        target = event["target"]
        if (target["name"] == example and "example" in target["kind"]
                and Path(event["manifest_path"]).resolve() == manifest):
            matches.append(event.get("executable"))
    if len(matches) != 1 or not matches[0]:
        sys.exit(f"Expected one Cargo executable for {manifest} example {example}")
    print(matches[0])


def check_exact(row, expected, requested, primary):
    query = row["query"]
    if query not in requested or row.get("prover") != expected:
        sys.exit(f"Unexpected exact query or prover for {query}")
    if "draft" in row and row["draft"].get("prover") != expected:
        sys.exit(f"Missing or unexpected draft prover for {query}")
    if row["method_name"] != "exact-g16":
        if row["api"] != "draft":
            sys.exit(f"Unexpected linkable API for {query}")
        return
    if query in primary or row["api"] != ("answers" if query in LICENCE else "draft"):
        sys.exit(f"Duplicate or unexpected exact result for {query}")
    if query == "age" and row.get("admitted") is not True:
        sys.exit("Missing admitted age answer")
    if row["api"] == "answers" and row["admitted"] and "draft" not in row:
        sys.exit(f"Missing exact draft for {query}")
    primary.add(query)


def results(step, expected, build_id):
    selection = os.environ.get("ROUTING_QUERIES")
    requested = {q.strip() for q in selection.split(",")} if selection else LICENCE | DRAFT
    if requested - (LICENCE | DRAFT):
        sys.exit("Unknown routing query")
    tag = build_id.encode("ascii") + b" "
    primary = set()
    seen = False
    for line in sys.stdin.buffer:
        if not line.startswith(MARKER):
            continue
        payload = line[len(MARKER):]
        if not payload.startswith(tag):
            sys.exit("Routing result came from another build")
        raw = payload[len(tag):]
        row = json.loads(raw)
        if row["method_name"] not in METHODS[step]:
            sys.exit(f"Unexpected routing method for {step}")
        if step == "exact-g16":
            check_exact(row, expected, requested, primary)
        # The wrapper publishes this file only after the entire step succeeds.
        sys.stdout.buffer.write(MARKER + raw)
        seen = True
    if step == "exact-g16" and primary != requested:
        sys.exit(f"Missing exact-g16 results for {sorted(requested - primary)}")
    # Only the exact driver has draft-only fixtures.
    if not seen and (step == "tee-native" or requested & LICENCE):
        sys.exit(f"No routing results for {step}")


if __name__ == "__main__":
    if sys.argv[1] == "artifact":
        executable(*sys.argv[2:])
    else:
        results(*sys.argv[1:])
