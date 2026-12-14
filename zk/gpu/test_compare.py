import json
import subprocess
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import patch

import compare


class Controls(unittest.TestCase):
    def test_proof_comparison_rejects_mismatches_and_cpu_fallback(self):
        args = SimpleNamespace(backend="cuda", stock="bb", prover="device",
                               crs="cache", repeat=1)

        def tool(binary, command, *flags, reject=False):
            def flag(name):
                return flags[flags.index(name) + 1]

            marker = ""
            if command == "write_vk":
                self.assertEqual(binary, "bb")
                (flag("-o") / "vk").write_bytes(b"pinned")
            elif command == "prove":
                self.assertEqual(flag("-k").read_bytes(), b"pinned")
                if binary == "device":
                    marker = "sparq-msm=cuda"
                    if fault == "fallback":
                        marker = ""
                    if fault == "key":
                        flag("-k").write_bytes(b"changed")
                for name in ("public_inputs", "proof"):
                    value = b"other" if binary == "device" and fault == name else b"ok"
                    (flag("-o") / name).write_bytes(value)
            else:
                self.assertEqual((binary, command), ("bb", "verify"))
                verdicts.append(reject)
            return subprocess.CompletedProcess([], 0, "", marker)

        for fault, error in [(None, None), ("fallback", "MSM markers"), ("key", "VK"),
                             ("proof", "proof bytes"), ("public_inputs", "public inputs")]:
            with self.subTest(fault=fault), TemporaryDirectory() as directory, \
                    patch.object(compare, "run", tool), patch.object(compare, "tamper"):
                work = Path(directory)
                artifact = work / "a.json"
                artifact.write_text('{"bytecode":"AA=="}')
                witness = work / "w.gz"
                witness.write_bytes(b"test")
                verdicts = []
                inputs = (args, work, "acir", artifact, witness, b"ok", "noir-recursive-no-zk")
                if error:
                    with self.assertRaisesRegex(RuntimeError, error):
                        compare.compare(*inputs)
                else:
                    compare.compare(*inputs)
                    self.assertEqual(verdicts, [False, False, True, True])

    def test_bytecode_identity_ignores_temporary_source_paths(self):
        with TemporaryDirectory() as directory:
            path = Path(directory) / "artifact.json"

            def identify(name, bytecode):
                path.write_text(json.dumps({"source": name, "bytecode": bytecode}))
                return compare.bytecode_digest(path)

            first = identify("one", "AA==")
            self.assertEqual(first, identify("two", "AA=="))
            self.assertNotEqual(first, identify("one", "AQ=="))

    def test_rejection_requires_stock_verifier_verdict(self):
        with patch("subprocess.run") as call:
            call.return_value = subprocess.CompletedProcess([], 1, "", "Proof verification failed")
            compare.run("bb", "verify", reject=True)
            for code, err in [(0, ""), (1, "failed to open key"), (-6, "Proof verification failed")]:
                call.return_value = subprocess.CompletedProcess([], code, "", err)
                with self.assertRaises(RuntimeError):
                    compare.run("bb", "verify", reject=True)

    def test_paper_requires_proofs_matching_inputs_and_device_evidence(self):
        args = SimpleNamespace(backend="metal", r0_cpu="host", r0_gpu="device",
                               paper="paper", repeat=1)
        changes = {}

        def sample(*cmd, env):
            device = env["RISC0_SERVER_PATH"] == "device"
            self.assertEqual(env["SPARQ_R0VM_METAL"], "1" if device else "0")
            label = "metal" if device else "cpu"
            data = dict(witness_sha256="w", artifact_sha256="a", journal_sha256="j")
            row = dict(id=cmd[cmd.index("--only")+1], proofs=[{"prove_ns": 1}],
                       execution=data, witness_sha256="w", artifact_sha256="a")
            if device:
                label = changes.get("backend", label)
                row.update(changes.get("row", {}))
                data.update(changes.get("execution", {}))
            return subprocess.CompletedProcess(cmd, 0, json.dumps(row), f"sparq-hash-rows={label}")

        with patch.object(compare, "run", sample), patch.object(compare, "digest", str):
            self.assertEqual(next(compare.paper(args))["metal"]["hash_rows"], ["metal"])
            for changes in ({"backend": "cpu"}, {"row": {"proofs": []}},
                            {"row": {"artifact_sha256": "other"}},
                            {"execution": {"journal_sha256": "other"}},
                            {"row": {"witness_sha256": "other"},
                             "execution": {"witness_sha256": "other"}}):
                with self.assertRaises(RuntimeError):
                    next(compare.paper(args))


if __name__ == "__main__":
    unittest.main()
