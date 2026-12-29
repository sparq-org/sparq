#!/usr/bin/env python3
"""Build coverage for one authenticated-RDF guest artifact from executor records.

Usage:
  authenticated_rdf_coverage.py SWEEP_JSON COVERAGE_JSONL BLANK_FREE_JSONL > coverage-authenticated-rdf.json
  authenticated_rdf_coverage.py --audit SWEEP_AUDIT_JSON SWEEP_JSON ARCHIVE_JSONL_GZ > coverage-authenticated-rdf.json

COVERAGE_JSONL is `paper_sweep --set sweep --suite eddsa --mode hidden --n 1 --size 32
--execute`; BLANK_FREE_JSONL is the same command with `--blank-free`, run for the
cases whose admission depends on blank nodes in the credential data. Each record is
one execution of the recorded guest artifact in the RISC Zero executor: an admitted
case produced a journal, a rejected case aborted in the guest with the recorded
admission error. Executor runs are not proofs; receipt evidence is recorded
separately. Performance figures stay in the executor records, not in the manifest.
For the historical sweep, pass the complete archived record stream (gzip or
plain JSONL) with its audit. The stream is checked before selecting coverage
rows. The resulting manifest covers only the archived blank-node configuration.
"""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import sys

SPARQL = "https://www.w3.org/TR/sparql11-query/"
SPEC = {
    "bgp": SPARQL + "#BasicGraphPatterns",
    "optional": SPARQL + "#optionals",
    "union": SPARQL + "#alternatives",
    "minus": SPARQL + "#neg-minus",
    "filter-exists": SPARQL + "#neg-pattern",
    "filter-not-exists": SPARQL + "#neg-pattern",
    "bind": SPARQL + "#bind",
    "values": SPARQL + "#inline-data",
    "subquery": SPARQL + "#subqueries",
    "comparison": SPARQL + "#OperatorMapping",
    "fn": SPARQL + "#SparqlOps",
    "aggregate": SPARQL + "#aggregates",
    "modifier": SPARQL + "#solutionModifiers",
    "path": SPARQL + "#propertypaths",
    "form": SPARQL + "#QueryForms",
    "data": "https://www.w3.org/TR/rdf11-concepts/#section-blank-nodes",
    "probe-graph": SPARQL + "#queryDataset",
    "probe-from": SPARQL + "#specifyingDataset",
    "probe-from-named": SPARQL + "#specifyingDataset",
    "probe-service": "https://www.w3.org/TR/sparql11-federated-query/",
    "probe-query-blank-node": SPARQL + "#QSynBlankNodes",
    "probe-bnode-fn": SPARQL + "#func-bnode",
    "probe-now": SPARQL + "#func-now",
    "probe-rand": SPARQL + "#func-rand",
    "probe-nested-exists": SPARQL + "#neg-pattern",
    "probe-triple-term": "https://www.w3.org/TR/sparql12-query/#rdf-triple-terms",
    "probe-custom-function": SPARQL + "#extensionFunctions",
}

COMMON_NOTES = {
    "probe-query-blank-node": "A blank node in a query pattern is an existential variable; this is an ordinary basic graph pattern.",
    "blank-node-data": "Credential data containing blank nodes is supported; blank-node labels are renamed per credential so credentials never share one.",
}

# Historical default-graph artifact documented in authenticated-rdf-guest.md.
LEGACY_ARTIFACT = "c35f5e4b74169aa51b244b8feecb0c8e746296a6aa052be8c58f0190b1b10b11"
# Image ID recorded by the historical executor sweep audit.
LEGACY_IMAGE = "fbf681f7998bf23dabcc54ab0084360de3de8344e7e39a9ab02475ea0e53fd68"
LEGACY_NOTES = {
    "form-describe": "The guest evaluates DESCRIBE, but the host rejects it in the request before proving and verification.",
    "probe-graph": "Admitted and evaluated as specified: the credentials form the default graph and the dataset has no named graphs, so GRAPH matches nothing.",
    "probe-from": "The guest evaluates it as specified (FROM names a graph the dataset does not hold, so the default graph is empty), but the host rejects dataset clauses in the request before proving and verification.",
    "probe-from-named": "The guest evaluates it as specified (the named graph is absent, so GRAPH matches nothing), but the host rejects dataset clauses in the request before proving and verification.",
}

GRAPH_NOTES = {
    "form-describe": "The host and guest reject DESCRIBE at static admission.",
    "probe-graph": "GRAPH ?g evaluates the pattern in each named graph. The credential graph supplies the matching claims.",
    "probe-from": "The host and guest reject FROM at static admission.",
    "probe-from-named": "The host and guest reject FROM NAMED at static admission.",
}

CONDITIONS = {
    5: [
        "FILTER EXISTS and FILTER NOT EXISTS are admitted only when no credential in the presentation contains a blank node (model/src/v3/evaluate.rs).",
        "The host rejects DESCRIBE, FROM and FROM NAMED before proving and verification. The historical guest evaluates these forms.",
        "The presented credentials form the default graph. The dataset has no named graphs.",
    ],
    6: [
        "Each credential is a named graph with a fresh blank node as its name. Blank nodes in its claims are scoped to that credential. The default graph is the RDF merge of the credential graphs.",
        "The relation writes one vcq:verifiedIssuer triple per credential in GRAPH vcq:verifiedIssuers, linking its graph name to the issuer authorized for the signing key.",
        "The method uses SPARQL 1.2 effective boolean values. The host and guest reject DESCRIBE, FROM, FROM NAMED, VERSION other than 1.2 and MINUS inside EXISTS or NOT EXISTS.",
        "EXISTS and NOT EXISTS require both a query without GRAPH and credentials without blank nodes. GROUP_CONCAT is refused if its operand may be a blank node.",
        "host_query_profile records the static host check. Evaluation also applies the bounded graph-results profile and checks the credential data.",
    ],
}


def spec(case):
    return SPEC.get(case["id"]) or SPEC.get(case["id"].split("-")[0]) or SPEC.get(case["class"])


def index_records(path, rows):
    records = {}
    for record in rows:
        case = record["id"]
        if case in records:
            sys.exit(f"{path}: duplicate record for {case}")
        records[case] = record
    return records


def load(path):
    with path.open() as handle:
        return index_records(path, map(json.loads, handle))


def artifact_profile(records):
    hashes = set()
    for record in records:
        digest = record.get("artifact_sha256")
        if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
            sys.exit(f"{record['id']}: missing or invalid artifact SHA-256")
        hashes.add(digest)
        execution = record.get("execution")
        if (
            isinstance(execution, dict)
            and "error" not in execution
            and execution.get("artifact_sha256") != digest
        ):
            sys.exit(f"{record['id']}: execution artifact differs from record artifact")
    if len(hashes) != 1:
        sys.exit("coverage requires records from one guest artifact")
    digest = hashes.pop()
    version = 5 if digest == LEGACY_ARTIFACT else 6
    executed = False
    for record in records:
        reported = record.get("relation_version", 5 if version == 5 else None)
        if reported != version:
            sys.exit(f"{record['id']}: unrecognized relation version for artifact {digest}")
        # The method revision is independent of the request and journal codec.
        if version == 6 and record.get("wire_version") != 5:
            sys.exit(f"{record['id']}: wrong authenticated-RDF request wire version")
        execution = record.get("execution")
        if record["admitted"] and isinstance(execution, dict) and "error" not in execution:
            if execution.get("relation_version", 5 if version == 5 else None) != version:
                sys.exit(f"{record['id']}: execution journal has the wrong relation version")
            if version == 6 and execution.get("wire_version") != record["wire_version"]:
                sys.exit(f"{record['id']}: execution journal has the wrong wire version")
            executed |= bool(execution.get("user_cycles"))
    if version == 6 and not executed:
        sys.exit("coverage requires a successful execution to identify the guest revision")
    return digest, version


CONFIGURATION = {"set": "sweep", "suite": "eddsa-rdfc-2022", "mode": "hidden", "n": 1, "statements_per_credential": 32}


def load_audited_archive(path, audit_path):
    audit = json.loads(audit_path.read_text())
    with (gzip.open if path.suffix == ".gz" else open)(path, "rb") as handle:
        raw = handle.read()
    digest = hashlib.sha256(raw).hexdigest()
    if digest != audit.get("records_sha256"):
        sys.exit(f"{path}: complete record stream SHA-256 does not match {audit_path}")
    image = audit.get("guest_image_id")
    if audit.get("schema") != "sparq.zk-paper-executor-audit.v1" or image != LEGACY_IMAGE:
        sys.exit(f"{audit_path}: unrecognized historical sweep image or audit schema")
    configuration = dict(CONFIGURATION, credential_blank_nodes=True)
    rows = (json.loads(line) for line in raw.splitlines() if line.strip())
    selected = (
        row for row in rows
        if all(row.get(key) == value for key, value in configuration.items())
    )
    return index_records(path, selected), {"guest_image_id": image, "records_sha256": digest}


def status(record, blank_nodes):
    """Classify one record, refusing anything that is not guest-execution evidence."""
    expected = dict(CONFIGURATION, credential_blank_nodes=blank_nodes)
    for key, value in expected.items():
        if record.get(key) != value:
            sys.exit(f"{record['id']}: {key} is {record.get(key)!r}, expected {value!r}")
    if type(record.get("admitted")) is not bool:
        sys.exit(f"{record['id']}: missing admission outcome")
    if record["admitted"]:
        if record.get("rejection") or record.get("guest_aborted") or record.get("guest_error"):
            sys.exit(f"{record['id']}: conflicting guest outcomes")
        if record.get("relation_version") == 6 and (
            record.get("query_profile") != "accepted"
            or record.get("status") not in ("executed", "verified")
            or record.get("answer_matches") is not True
            or record.get("result") is None
            or record["result"] != record.get("expected_answer")
        ):
            sys.exit(f"{record['id']}: missing admission or answer agreement")
        execution = record.get("execution")
        if not isinstance(execution, dict) or "error" in execution or not execution.get("user_cycles"):
            sys.exit(f"{record['id']}: admitted natively but has no successful guest execution")
        return "guest_executed"
    if record.get("relation_version") == 6 and (
        record.get("status") != "refused" or not record.get("rejection") or record.get("proofs")
    ):
        sys.exit(f"{record['id']}: missing or inconsistent refusal")
    if record.get("guest_aborted") is not True or record.get("execution") or record.get("guest_error"):
        sys.exit(f"{record['id']}: rejected natively but the guest did not run to an abort")
    return "rejected_in_guest"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sweep", type=Path)
    parser.add_argument("coverage", type=Path)
    parser.add_argument("blank_free", type=Path, nargs="?")
    parser.add_argument("--audit", type=Path, help="audit for a complete historical sweep archive")
    args = parser.parse_args()
    if args.audit and args.blank_free:
        parser.error("--audit covers only the archived stream")
    if not args.audit and not args.blank_free:
        parser.error("blank_free is required for per-row artifact records")
    sweep_path, coverage_path = args.sweep, args.coverage
    with open(sweep_path) as handle:
        cases = json.load(handle)["cases"]
    if args.audit:
        data, provenance = load_audited_archive(coverage_path, args.audit)
        blank_free, version = {}, 5
    else:
        data, blank_free = load(coverage_path), load(args.blank_free)
        digest, version = artifact_profile([*data.values(), *blank_free.values()])
        provenance = {"artifact_sha256": digest}
        if version == 6:
            provenance["wire_version"] = 5
    notes = COMMON_NOTES | (LEGACY_NOTES if version == 5 else GRAPH_NOTES)
    features = []
    for case in cases:
        if case["id"] not in data:
            sys.exit(f"{case['id']}: no record in {coverage_path}")
        record = data[case["id"]]
        if version == 6 and record.get("query") != case["query"]:
            sys.exit(f"{case['id']}: record has a different query")
        feature = {
            "id": case["id"],
            "class": case["class"],
            "spec": spec(case),
            "query": case["query"],
            "with_blank_node_data": status(record, True),
        }
        if record.get("rejection"):
            feature["with_blank_node_data_rejection"] = record["rejection"]
        if "query_profile" not in record:
            sys.exit(f"{case['id']}: record has no host query profile result")
        if record["query_profile"] == "accepted":
            feature["host_query_profile"] = "accepted"
        else:
            feature["host_query_profile"] = "rejected"
            feature["host_query_profile_rejection"] = record["query_profile"]
        if case["id"] in blank_free:
            other = blank_free[case["id"]]
            if version == 6 and other.get("query") != case["query"]:
                sys.exit(f"{case['id']}: blank-free record has a different query")
            feature["blank_node_free_data"] = status(other, False)
            if other.get("rejection"):
                feature["blank_node_free_data_rejection"] = other["rejection"]
        if case["id"] in notes:
            feature["note"] = notes[case["id"]]
        features.append(feature)
    manifest = {
        "schema_version": 1,
        "relation": f"authenticated RDF (V{version}): SPARQL over Data Integrity credentials",
        "dialect": "SparqSparql11GraphResultsV3",
        "evidence": {
            "layer": "guest_execution",
            **provenance,
            "relation_version": version,
            "runner": "zk/sparql-evaluator/host/examples/paper_sweep.rs",
            "cases": "zk/sparql-evaluator/fixtures/paper/sweep.json",
            "command": "cargo run --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator --example paper_sweep --features authenticated-rdf -- --set sweep --suite eddsa --mode hidden --n 1 --size 32 --execute [--blank-free]",
            "generator": "zk/sparql-evaluator/scripts/authenticated_rdf_coverage.py",
            "credential": "one eddsa-rdfc-2022 credential of 32 statements, hidden signature mode",
            "guest_proof_coverage": "not_asserted",
            "full_w3c_conformance": "not_asserted",
        },
        "conditions": CONDITIONS[version],
        "features": features,
    }
    json.dump(manifest, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
