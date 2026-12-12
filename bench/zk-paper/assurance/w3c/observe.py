"""Export V6 observations from a temporary copy of the paper's guest host."""

import json
import os
import subprocess
import tempfile
from pathlib import Path

from common import ROOT, digest, dump

from .payments import IMAGE, grid

FREEZE = "f512aa70dd0b20ab883ad159724955cd51c08256"
PIN = "d6a9eaab7681b2ccc83271c547c9591baf06e23821e6ac3c92e1a7e9adcee366"


def observer(source):
    # Preserve the archived host's issuance and execution. Only select the
    # pinned image and expose the material needed to compare presentations.
    imports = "Nonces, embedded_authrdf_artifact, embedded_authrdf_pin,"
    anchor = '"relation_version": journal.version,'
    assert source.count(imports) == source.count(anchor) == 1
    source = source.replace(imports, "Nonces, ArtifactPin,")
    source = source.replace(
        anchor,
        anchor
        + """
        "decoded_journal": &journal,
        "request": &witness.request,
        "documents": witness.dataset.credentials.iter().map(|c| &c.document).collect::<Vec<_>>(),
        "journal_hex": session.journal.bytes.iter().map(|b|format!("{b:02x}")).collect::<String>(),""",
    )
    return (
        source
        + """
fn embedded_authrdf_artifact() -> &'static [u8] {
    include_bytes!(env!("ASSURANCE_IMAGE"))
}
fn embedded_authrdf_pin() -> ArtifactPin {
    serde_json::from_slice(include_bytes!(env!("ASSURANCE_PIN"))).unwrap()
}
"""
    )


def run(args):
    image = args.image.resolve()
    pin = args.pin.resolve()
    assert digest(image) == IMAGE and digest(pin) == PIN
    env = os.environ | {"ASSURANCE_IMAGE": str(image), "ASSURANCE_PIN": str(pin)}
    env.pop("RISC0_DEV_MODE", None)
    with tempfile.TemporaryDirectory(prefix="assurance-guest-") as tmp:
        base = Path(tmp)
        # Current main and the archived guest use different relation versions.
        # Extract the guest with its locked dependencies, leaving both trees alone.
        archive = base / "guest.tar"
        subprocess.run(
            [
                "git",
                "archive",
                "--output",
                archive,
                FREEZE,
                "Cargo.toml",
                "Cargo.lock",
                "rust-toolchain.toml",
                "bench/zk-bindings/rejections.json",
                "crates",
                "vendor",
                "zk/sparql-evaluator",
            ],
            cwd=ROOT,
            check=True,
        )
        subprocess.run(["tar", "-xf", archive], cwd=base, check=True)
        guest = base / "zk/sparql-evaluator"
        examples = guest / "host/examples"
        (examples / "assurance_guest.rs").write_text(observer((examples / "paper_sweep.rs").read_text()))
        lines = subprocess.check_output(
            [
                "cargo",
                "build",
                "--locked",
                "--message-format=json-render-diagnostics",
                "--manifest-path",
                guest / "Cargo.toml",
                "-p",
                "sparq-proved-evaluator",
                "--features",
                "authenticated-rdf",
                "--example",
                "assurance_guest",
            ],
            cwd=base,
            env=env,
            text=True,
        )
        (binary,) = [r["executable"] for r in map(json.loads, lines.splitlines()) if r.get("executable")]
        for case in grid(include_guest_only=True):
            key = case["guest"]
            data = json.loads(
                subprocess.check_output(
                    [
                        binary,
                        "--set",
                        "scoped",
                        "--only",
                        key,
                        "--suite",
                        "eddsa",
                        "--mode",
                        "hidden",
                        "--execute",
                    ],
                    env=env,
                    cwd=base,
                    text=True,
                )
            )
            assert data["id"] == key
            if case["invalid"]:
                assert data["guest_aborted"] and not data["admitted"]
            else:
                assert data["execution"]["artifact_sha256"] == IMAGE
                assert data["admitted"] and data["answer_matches"]
            (args.out / (key + ".json")).write_text(dump(data) + "\n")
            print(key, flush=True)
