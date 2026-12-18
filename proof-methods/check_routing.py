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


def check_exact(row, expected):
    query = row["query"]
    answers = row["method_name"] == "exact-g16" and query in LICENCE
    if row.get("prover") != expected or row.get("api") != ("answers" if answers else "draft"):
        sys.exit(f"Unexpected exact prover or API for {query}")
    if not isinstance(row.get("admitted"), bool):
        sys.exit(f"Missing or invalid admission decision for {query}")
    if not row["admitted"]:
        if query == "age" and answers:
            sys.exit("Missing admitted age answer")
        reason = row.get("reason")
        if not isinstance(reason, str) or not reason.strip() or "result" in row or "draft" in row:
            sys.exit(f"Invalid exact refusal for {query}")
        return
    result = row.get("result")
    if not isinstance(result, dict) or not result or "reason" in row:
        sys.exit(f"Missing or invalid exact result for {query}")
    if query == "age" and (set(result) != {"Ask"} or result["Ask"] is not True):
        sys.exit("Expected the true age ASK")
    if answers:
        draft = row.get("draft")
        if not isinstance(draft, dict) or draft.get("api") != "draft" or draft.get("prover") != expected:
            sys.exit(f"Missing or unexpected exact draft for {query}")
        # Python considers True equal to 1. Compare JSON values with their types.
        if json.dumps(draft.get("result"), sort_keys=True) != json.dumps(result, sort_keys=True):
            sys.exit(f"Exact result and draft disagree for {query}")
    elif "draft" in row:
        sys.exit(f"Unexpected nested draft for {query}")


def queries():
    selection = os.environ.get("ROUTING_QUERIES")
    requested = {q.strip() for q in selection.split(",")} if selection else LICENCE | DRAFT
    if requested - (LICENCE | DRAFT):
        sys.exit("Unknown routing query")
    return requested


def results(step, expected, build_id):
    requested = queries()
    selected = LICENCE if step == "tee-native" else requested & LICENCE
    if step == "exact-g16":
        selected = requested
    # The optional linkable suites cannot fill an ordinary exact result slot.
    methods = {"exact-g16"} if step == "exact-g16" else METHODS[step]
    required = {(method, query) for method in methods for query in selected}
    tag = build_id.encode("ascii") + b" "
    seen = set()
    for line in sys.stdin.buffer:
        if not line.startswith(MARKER):
            continue
        payload = line[len(MARKER):]
        if not payload.startswith(tag):
            sys.exit("Routing result came from another build")
        raw = payload[len(tag):]
        row = json.loads(raw)
        method, query = row.get("method_name"), row.get("query")
        if method not in METHODS[step] or query not in selected:
            sys.exit(f"Unexpected method or query for {step}: {method}, {query}")
        if (method, query) in seen:
            sys.exit(f"Duplicate result for {method}, {query}")
        seen.add((method, query))
        if step == "exact-g16":
            check_exact(row, expected)
        # The wrapper publishes this file only after the entire step succeeds.
        sys.stdout.buffer.write(MARKER + raw)
    if missing := required - seen:
        sys.exit(f"Missing routing results for {sorted(missing)}")


if __name__ == "__main__":
    if sys.argv[1] == "artifact":
        executable(*sys.argv[2:])
    elif sys.argv[1] == "done":
        # Let the offline summary check the intended selection independently.
        print(json.dumps(dict(status="ok", reps=int(os.environ["REPS"]),
                              circuit_reps=int(os.environ["CIRCUIT_REPS"]),
                              routing_queries=sorted(queries()),
                              skip_circuit=os.environ.get("SKIP_CIRCUIT") == "1"),
                         separators=(",", ":")))
    else:
        results(*sys.argv[1:])
