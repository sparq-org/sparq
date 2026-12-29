#!/usr/bin/env python3
"""Summarise `paper_sweep --execute` records as an evidence audit record.

Usage:
  paper_executor_audit.py [--reruns RERUNS_JSONL_GZ] RECORDS_JSONL_GZ SOURCE_COMMIT IMAGE_ID PHASES_IMAGE_ID R0VM_VERSION [SOURCE_NOTE] > audit.json

RECORDS_JSONL_GZ is the gzipped stdout of
`host/examples/paper_sweep.rs --set main|sweep --execute --phases`. Executor
cycle counts are deterministic for a given guest image and input; wall-clock
fields in the records were taken on a shared container and are not summarised.
For records with the detached-signature phase, the audit reports sample counts.
No proofs were produced.

Each natively rejected run is also executed in the guest. Its `rejection_cause`
is `guest_abort` when the guest aborted with the relation's rejection. Records
that predate the harness's `guest_error` field do not say why a run did not
abort; RERUNS_JSONL_GZ holds re-executions of those runs, matched by case and
configuration, that do (the executor is deterministic for a given image and
input). A cause other than the guest abort or the session limit is an error.
"""

import gzip
import hashlib
import json
import statistics
import sys

# The prover-local session ceiling shared by the exact and authenticated-RDF provers.
SESSION_LIMIT_CYCLES = 1 << 25


def key(r):
    return (r["id"], r["suite"], r["mode"], r["n"], r["statements_per_credential"])


def validate_record(record):
    """Read legacy records and validate the additive host-measurement schema."""
    schema = record.get("schema")
    if schema in (None, "sparq.zk-paper-sweep.v1"):
        return
    if schema not in ("sparq.zk-paper-sweep.v2", "sparq.zk-paper-sweep.v3"):
        raise ValueError(f"unsupported paper-sweep schema {schema!r}")

    def integer(value):
        return type(value) is int and value >= 0

    def require(condition, message):
        if not condition:
            raise ValueError(message)

    n = record["n"]
    require(integer(n) and n > 0, "invalid credential count")
    merkle = record["suite"] == "eddsa-sha256-merkle-2026"
    require(record["mode"] in ("hidden", "revealed"), "unknown signature mode")
    hidden = record["mode"] == "hidden"
    if record.get("relation_version") == 6:
        require(record.get("wire_version") == 5, "wrong request wire version")
        execution = record.get("execution")
        if record["admitted"]:
            require(record.get("query_profile") == "accepted" and not record.get("rejection"),
                    "admission disagrees with the host profile")
            if isinstance(execution, dict) and "error" not in execution:
                require(execution.get("relation_version") == 6 and execution.get("wire_version") == 5,
                        "execution differs from the requested relation")
                require(record.get("status") in ("executed", "verified")
                        and record.get("answer_matches") is True
                        and record.get("result") is not None
                        and record["result"] == record.get("expected_answer")
                        and not record.get("guest_aborted") and not record.get("guest_error"),
                        "execution lacks a matching answer")
        else:
            require(record.get("status") == "refused" and bool(record.get("rejection"))
                    and not execution and not record.get("proofs"),
                    "refused case has contradictory evidence")
    baseline = record.get("native_evaluate_runs", [])
    if any("detached_signature_ns" in run for run in baseline):
        for run in baseline:
            require(integer(run.get("total_ns")), "native evaluation total: invalid sample")
            phases = run.get("phase_ns")
            require(isinstance(phases, dict) and all(map(integer, phases.values())),
                    "native evaluation phases: invalid sample")
            require(sum(phases.values()) <= run["total_ns"], "native phases exceed evaluation timer")
            signature = run.get("detached_signature_ns")
            require("detached_signature_ns" in run and (
                (signature is None and (hidden or not record["admitted"]))
                or (not hidden and integer(signature))
            ), "detached signature phase: invalid sample")
    require(record["credential_encoding"] == "serde-json-signed-credential-v1", "credential encoding")
    require(record["presentation_encoding"] == "serde-json-answer-presentation-v1", "presentation encoding")
    for field in ("issuer_sign_ns", "issuer_signature_primitive_ns", "issuer_merkle_tree_ns", "credential_bytes", "credential_encoded_bytes"):
        values = record[field]
        require(isinstance(values, list) and len(values) == n, f"{field}: expected one entry per credential")
        require(all(value is None if field == "issuer_merkle_tree_ns" and not merkle else integer(value) for value in values), f"{field}: invalid sample")
    for inclusive, primitive, tree, component, encoded in zip(
        record["issuer_sign_ns"], record["issuer_signature_primitive_ns"], record["issuer_merkle_tree_ns"], record["credential_bytes"], record["credential_encoded_bytes"]
    ):
        require(inclusive >= primitive + (tree or 0), "issuer intervals exceed inclusive timer")
        require(encoded > component, "complete credential must include proofValue and framing")
    if schema == "sparq.zk-paper-sweep.v3":
        require(record["credential_compact_encoding"] == "bincode-1.3.3-fixint-le-v1", "compact credential encoding")
        require(record["presentation_compact_encoding"] == "bincode-1.3.3-fixint-le-v1", "compact presentation encoding")
        sizes = record["credential_bincode_bytes"]
        require(isinstance(sizes, list) and len(sizes) == n and all(integer(size) and size > 0 for size in sizes), "complete compact credential sizes")
    proofs = record.get("proofs", [])
    require(record["verifier_split_status"] == ("measured" if proofs else "not_measured_no_receipt"), "receipt timing status")
    for proof in proofs:
        if schema == "sparq.zk-paper-sweep.v3":
            require(integer(proof["presentation_bincode_bytes"]) and proof["presentation_bincode_bytes"] > 0, "complete compact presentation size")
        for field in ("verify_ns", "verifier_receipt_ns", "verifier_request_ns", "verifier_stages_ns", "presentation_bytes", "presentation_encoded_bytes"):
            require(integer(proof[field]), f"{field}: invalid sample")
        signature = proof["verifier_signature_ns"]
        require(signature is None if hidden else integer(signature), "signature stage must be absent only in hidden mode")
        total = proof["verifier_receipt_ns"] + proof["verifier_request_ns"] + (signature or 0)
        require(total == proof["verifier_stages_ns"] <= proof["verify_ns"], "verifier stages must partition one verification")
        require(proof["presentation_encoded_bytes"] > proof["presentation_bytes"], "complete presentation must include framing")


def load(path):
    raw = gzip.open(path, "rb").read()
    records = [json.loads(line) for line in raw.splitlines() if line.strip()]
    for record in records:
        validate_record(record)
    return raw, records


def cause(record, reruns):
    """Why a natively rejected run ended, from its own guest outcome or its re-execution."""
    if record.get("guest_aborted"):
        return "guest_abort"
    source = record if "guest_error" in record else reruns.get(key(record))
    if source is None:
        sys.exit(f"{key(record)}: did not abort in the guest and has no recorded executor error")
    if source.get("admitted") or source.get("rejection") != record["rejection"]:
        sys.exit(f"{key(record)}: re-execution disagrees with the native rejection")
    if source.get("guest_aborted"):
        sys.exit(f"{key(record)}: re-execution aborted in the guest but the record did not")
    error = source.get("guest_error", "")
    if error.startswith("Session limit exceeded"):
        return "session_limit"
    sys.exit(f"{key(record)}: unexpected executor error {error!r}")


def main():
    args = sys.argv[1:]
    reruns, reruns_raw = {}, None
    if args[:1] == ["--reruns"]:
        reruns_raw, rerun_records = load(args[1])
        reruns = {key(r): r for r in rerun_records}
        args = args[2:]
    path, source, image_id, phases_image_id, r0vm = args[:5]
    source_note = args[5] if len(args) > 5 else None
    raw, records = load(path)
    sets = {r["set"] for r in records}
    if len(sets) != 1:
        sys.exit(f"records mix sets {sorted(sets)}")
    grid = {}
    cases = {}
    for r in records:
        cases.setdefault(r["id"], r["query_profile"])
        config = (r["suite"], r["mode"], r["n"], r["statements_per_credential"])
        grid.setdefault(config, []).append(r)
    configurations = []
    for (suite, mode, n, size), rows in sorted(grid.items()):
        for r in rows:
            if r["admitted"] and not isinstance(r.get("execution"), dict):
                sys.exit(f"{r['id']}: missing guest execution")
        executed = [r for r in rows if r["admitted"] and "error" not in r["execution"]]
        over = [r["id"] for r in rows if r["admitted"] and "error" in r.get("execution", {})]
        for r in rows:
            error = r.get("execution", {}).get("error")
            if error and not error.startswith("Session limit exceeded"):
                sys.exit(f"{r['id']}: unexpected execution error {error}")
        user = [r["execution"]["user_cycles"] for r in executed]
        total = [r["execution"]["padded_cycles"] for r in executed]
        entry = {
            "suite": suite,
            "signature_mode": mode,
            "credentials": n,
            "statements_per_credential": size,
            "cases": len(rows),
            "admitted": sum(r["admitted"] for r in rows),
            "rejected": sum(not r["admitted"] for r in rows),
            "executed": len(executed),
            "over_session_limit": sorted(over),
        }
        baseline = [run for r in rows for run in r.get("native_evaluate_runs", [])]
        if any("detached_signature_ns" in run for run in baseline):
            entry["native_detached_signature_samples"] = sum(
                run.get("detached_signature_ns") is not None for run in baseline
            )
        rejected = [r for r in rows if not r["admitted"]]
        if rejected:
            entry["rejected_runs"] = [
                {"case": r["id"], "rejection": r["rejection"], "rejection_cause": cause(r, reruns)}
                for r in sorted(rejected, key=lambda r: r["id"])
            ]
        if user:
            entry["user_cycles"] = {"median": statistics.median(user), "min": min(user), "max": max(user)}
            entry["total_cycles"] = {"median": statistics.median(total), "min": min(total), "max": max(total)}
            entry["segments"] = {
                "median": statistics.median(r["execution"]["segments"] for r in executed),
                "max": max(r["execution"]["segments"] for r in executed),
            }
        configurations.append(entry)
    phases = []
    for r in records:
        if r["set"] == "main" and isinstance(r.get("phase_cycles"), dict) and "error" not in r["phase_cycles"]:
            phases.append({
                "case": r["id"],
                "suite": r["suite"],
                "signature_mode": r["mode"],
                "credentials": r["n"],
                "phase_cycles": r["phase_cycles"],
            })
    audit = {
        "schema": "sparq.zk-paper-executor-audit.v1",
        "source": source,
        **({"source_note": source_note} if source_note else {}),
        "harness": "zk/sparql-evaluator/host/examples/paper_sweep.rs",
        "generator": "zk/sparql-evaluator/scripts/paper_executor_audit.py",
        "set": sets.pop(),
        "guest_image_id": image_id,
        "phase_measurement_image_id": phases_image_id,
        "r0vm": r0vm,
        "executor_only": True,
        "proofs": 0,
        "records_sha256": hashlib.sha256(raw).hexdigest(),
        "records": len(records),
        **({
            "reruns_sha256": hashlib.sha256(reruns_raw).hexdigest(),
            "reruns": len(reruns),
        } if reruns_raw is not None else {}),
        "session_limit_cycles": SESSION_LIMIT_CYCLES,
        "note": (
            "RISC Zero executor runs of the recorded guest artifacts; user_cycles exclude padding, "
            "total_cycles are padded segment cycles. Phase cycles come from the separate "
            "phase measurement image and include its instrumentation. Wall-clock fields in "
            "the records are from a shared container and are not evidence."
        ),
        "cases": [{"id": k, "host_query_profile": v} for k, v in cases.items()],
        "configurations": configurations,
    }
    if phases:
        audit["phase_breakdown"] = phases
    json.dump(audit, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
