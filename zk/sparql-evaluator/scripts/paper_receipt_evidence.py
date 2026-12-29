#!/usr/bin/env python3
"""Run one October VCQ audit case with the existing genuine-receipt driver.

The sweep supplies build identity. This driver collects no native baseline samples.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys

AUDITS = {
    "ask-false-holder-declared": "genuine-ask-false-holder-declared",
    "ask-true-verifier-agreed": "genuine-ask-true-verifier-agreed",
    "construct-holder-declared": "genuine-construct-holder-declared",
    "construct-verifier-agreed": "genuine-construct-verifier-agreed",
    "select-bag-holder-declared": "genuine-select-bag-holder-declared",
    "select-bag-row-bound": "genuine-select-bag-row-bound",
    "ask-false-payment-verifier-agreed": "payment-ask",
    "ask-false-payment-holder-declared": "payment-ask-holder-declared",
}
DRIVER_TEST = "genuine_vcq_authrdf_receipts_verify_declared_cases_and_reject_controls"
AUDIT_ROOT = Path(__file__).resolve().parents[3] / "research/zk-paper-evidence"


def read(path):
    return json.loads(path.read_text())


def artifact(directory):
    directory = directory.resolve(strict=True)
    pin = directory / "pin.json"
    elfs = [file for file in directory.iterdir() if file.name != pin.name and file.is_file()]
    if len(elfs) != 1:
        raise ValueError(f"expected one guest artifact beside {pin}")
    return elfs[0], pin


def image_hex(words):
    return struct.pack("<8I", *words).hex()


def execute_driver(driver, job_path, log_path, timeout):
    def interrupted(_signal, _frame):
        raise InterruptedError("campaign terminated the receipt case")

    with log_path.open("xb") as log:
        env = os.environ | {"SPARQ_VCQ_AUTHRDF_PROOF_JOB": str(job_path)}
        process = subprocess.Popen(
            [driver.resolve(strict=True), "--ignored", "--exact", DRIVER_TEST, "--nocapture"],
            env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
        previous = signal.signal(signal.SIGTERM, interrupted)
        try:
            return process.wait(timeout), None
        except (subprocess.TimeoutExpired, InterruptedError) as error:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            return 124, str(error)
        finally:
            signal.signal(signal.SIGTERM, previous)


def regenerate(args, record):
    if "RISC0_DEV_MODE" in os.environ:
        raise ValueError("RISC0_DEV_MODE must be unset")
    guest, pin = artifact(args.authrdf_artifacts)
    exact_guest, exact_pin = artifact(args.exact_artifacts)
    if image_hex(read(pin)["image_id"]) != record["image_id"]:
        raise ValueError("exported authenticated guest does not match the sweep's embedded pin")
    case = args.case
    out = args.out.resolve()
    seed = hashlib.sha256(f"sparq-authrdf-genuine:{record['build_commit']}:{case}".encode()).hexdigest()
    job = {
        "schema": "sparq.vcq-authrdf-genuine-proof.test-job.v1",
        "guest": str(guest), "pin": str(pin),
        "exact_guest": str(exact_guest), "exact_pin": str(exact_pin),
        "cases": [case], "challenge_seed32": seed,
        "new_output_directory": str(out / "evidence"),
    }
    out.mkdir(parents=True, exist_ok=False)
    job_path = out / "job.json"
    with job_path.open("x") as handle:
        json.dump(job, handle)
    record["challenge_seed32"] = seed
    record["configured_timeout_seconds"] = args.timeout_seconds
    record["artifact_directory"] = str(out)
    status, interruption = execute_driver(args.driver, job_path, out / "driver.log", args.timeout_seconds)
    evidence = out / "evidence"
    case_dir = evidence / case
    request_path = case_dir / "request.json"
    metadata_path = evidence / "metadata.json"
    record["driver_exit_status"] = status
    try:
        if request_path.is_file():
            record["input_used"]["request"] = read(request_path)
        if metadata_path.is_file():
            source = next(
                verifier for verifier in read(metadata_path)["verifiers"]
                if verifier["dataset"] == record["input_used"]["dataset"]
            )
            record["input_used"]["fixture"] = source["fixture"]
    except (OSError, ValueError, KeyError, TypeError, StopIteration) as error:
        if status == 0:
            raise
        record["partial_evidence_error"] = str(error)
    if status != 0:
        record["status"] = "attempted_not_proved" if not (case_dir / "presentation.json").is_file() else "verification_not_completed"
        record["failure"] = {
            "reason": "timeout" if status == 124 else "driver_failed",
            "detail": interruption or "See driver.log for the genuine-receipt driver's diagnostic",
        }
        return status if status > 0 else 128 - status

    summary = read(evidence / "summary.json")
    if summary["completed_cases"] != [case] or summary["genuine_receipts"] != 1:
        raise ValueError("driver did not complete exactly the declared receipt case")
    [completed] = summary["cases"]
    details = completed["details"]
    outcome = details["outcome"]
    if (
        completed["case"] != case
        or image_hex(completed["pin"]["image_id"]) != record["image_id"]
        or details["authority"] != record["authority"]
        or details["query"] != record["input_used"]["query"]
        or details["dataset"] != record["input_used"]["dataset"]
        or outcome["status"]["inner"] != "Succinct"
        or outcome["status"]["dev_mode"] is not False
        or not request_path.is_file()
        or not metadata_path.is_file()
    ):
        raise ValueError("completed evidence differs from the declared case or image")
    # The genuine driver also compares the complete guest journal to native
    # sparq-engine evaluation. Check its hand-defined fixture before reporting.
    record["expected_answer"] = details["expected"]
    record["answer_matches"] = outcome["journal"]["result"] == details["expected"]
    if not record["answer_matches"] or details["expected"] is None:
        raise ValueError("receipt result differs from the declared fixture")
    record["receipt_verified"] = True
    record["presentation_accepted"] = outcome["protocol_accepted"]
    expected_acceptance = case != "select-bag-row-bound"
    if outcome["protocol_accepted"] is not expected_acceptance:
        raise ValueError("unexpected VCQ presentation outcome")
    if not expected_acceptance:
        rejection = outcome["rejection"]
        if (
            rejection["class"] != "Capacity"
            or rejection["phase"] != "Verify"
            or "vcq-released-rows" not in rejection["code"]
            or rejection["original_challenge_store_calls"] != 0
            or rejection.get("underlying_v5_verified_with_test_nonces") is not True
        ):
            raise ValueError("the verified receipt did not reproduce the released-row refusal")
        record["presentation_rejection"] = rejection
    record["input_used"]["challenge"] = details["challenge"]
    record["input_used"]["released_rows"] = details["released_rows"]
    record["input_used"]["request_sha256"] = completed["request_sha256"]
    record["result"] = outcome["journal"]["result"]
    record["dataset_commitment"] = outcome["journal"]["dataset_commitment"]
    record["receipt_sha256"] = completed["receipt_sha256"]
    record["journal_sha256"] = completed["journal_sha256"]
    record["status"] = "completed" if expected_acceptance else "refused"
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--only", dest="case", choices=AUDITS, required=True)
    parser.add_argument("--sweep", type=Path, required=True)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--authrdf-artifacts", type=Path, required=True)
    parser.add_argument("--exact-artifacts", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--timeout-seconds", type=int, required=True)
    args = parser.parse_args()
    if args.timeout_seconds <= 0:
        parser.error("--timeout-seconds must be positive")

    identity = json.loads(subprocess.check_output([args.sweep.resolve(strict=True), "--set", "identity"]))
    audit = read(AUDIT_ROOT / f"authenticated-vcq-{AUDITS[args.case]}-audit.json")
    record = identity | {
        "record_type": "genuine_receipt",
        "set": "receipts",
        "case": args.case,
        "suite": "eddsa-rdfc-2022",
        "mode": "hidden",
        "native_detached_signature_samples": 0,
        "authority": audit["authority"],
        "verifier_agreed": audit["authority"] == "VerifierAgreedAnchor",
        "n": 1,
        "input_used": {"query": audit["query"], "dataset": audit["dataset"]},
        "receipt_verified": None,
        "presentation_accepted": None,
        "prior_audit": {
            "completed_at": audit["completed_at"],
            "image_id": image_hex(audit["receipt"]["pin"]["image_id"]),
        },
    }
    try:
        status = regenerate(args, record)
    except (OSError, ValueError, KeyError, TypeError, StopIteration) as error:
        status = 1
        record["status"] = "failed"
        record["failure"] = {"reason": "evidence_error", "detail": str(error)}
    print(json.dumps(record), flush=True)
    return status


if __name__ == "__main__":
    sys.exit(main())
