"""Offline tests for the shell scripts, against a stand-in `gcloud`."""

import base64
import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).parent
sys.path.insert(0, str(HERE))
import attested_kek as shim  # noqa: E402

DIGEST = "sha256:" + "a" * 64
IMAGE = "registry.example/confidential@" + DIGEST
SETTINGS = {
    "KEY_PROJECT": "key-proj", "VM_PROJECT": "vm-proj",
    "REGION": "europe-west4", "ZONE": "europe-west4-a",
}
# What setup.sh reads back from a fresh project.
FRESH = [
    ["projectNumber", 0, "42", ""],
    ["primary.state", 0, "ENABLED", ""],
    ["value(state)", 0, "ACTIVE", ""],
]
# The first rule whose text is in the command line decides its result; the rest succeed.
GCLOUD = """#!{python}
import json, os, sys
line = " ".join(sys.argv[1:])
files = {{a: open(a).read() for a in sys.argv if a.startswith("/dev/fd/")}}
with open(os.environ["STUB_LOG"], "a") as log:
    log.write(json.dumps([line, files]) + "\\n")
for text, code, out, err in json.loads(os.environ["STUB_RULES"]):
    if text in line:
        print(out)
        sys.exit((print(err, file=sys.stderr), code)[1])
"""


class Scripts(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = pathlib.Path(directory.name)
        gcloud = self.dir / "gcloud"
        gcloud.write_text(GCLOUD.format(python=sys.executable))
        gcloud.chmod(0o755)

    def run_script(self, *command, rules=(), **settings):
        """Return (exit code, stdout + stderr, gcloud command lines)."""
        log = self.dir / "log"
        log.write_text("")
        done = subprocess.run(
            ["bash", str(HERE / command[0]), *command[1:]],
            env={
                "PATH": f"{self.dir}:{os.environ['PATH']}",
                "STUB_LOG": str(log), "STUB_RULES": json.dumps(list(rules)),
                **SETTINGS, **settings,
            },
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False,
        )
        self.log = [json.loads(line) for line in log.read_text().splitlines()]
        return done.returncode, done.stdout, [line for line, _ in self.log]

    def assert_order(self, calls, *texts):
        positions = [next((i for i, c in enumerate(calls) if t in c), None) for t in texts]
        self.assertNotIn(None, positions, calls)
        self.assertEqual(positions, sorted(positions), calls)

    def test_one_project_needs_the_demo_flag_which_says_what_is_lost(self):
        wrapped = self.dir / "wrapped"
        wrapped.write_text("c2VhbGVk")
        for command in (
            ("setup.sh", "key"), ("setup.sh", "vm"), ("policy.sh", "allow", DIGEST),
            ("run.sh", IMAGE), ("teardown.sh", "vms"), ("check-operator.sh", str(wrapped)),
        ):
            with self.subTest(command):
                code, output, calls = self.run_script(*command, VM_PROJECT="key-proj")
                self.assertEqual((code, calls), (2, []))
                self.assertIn("must differ", output)
        code, output, calls = self.run_script(
            "run.sh", IMAGE, VM_PROJECT="key-proj", ALLOW_SINGLE_PROJECT_DEMO="1")
        self.assertEqual((code, len(calls)), (0, 1))
        self.assertIn("owners can decrypt the KEK directly", output)

    def test_the_key_and_the_pool_that_guards_it_stay_in_the_key_project(self):
        code, output, calls = self.run_script("setup.sh", "key", rules=FRESH)
        self.assertEqual(code, 0, output)
        self.assertTrue(all(c.startswith("--project key-proj ") for c in calls), calls)
        self.assert_order(calls, "kms keys create", "buckets create", "pools create", "create-oidc")
        self.assertIn("WIF_PROVIDER=projects/42/", output)
        self.assertIn("KMS_KEY=projects/key-proj/", output)
        code, output, calls = self.run_script("setup.sh", "vm")
        self.assertEqual(code, 0, output)
        self.assertTrue(all(c.startswith("--project vm-proj ") for c in calls), calls)
        self.assertFalse(any(" kms " in c or "identity-pools" in c or "storage" in c for c in calls))

    def test_the_vm_joins_the_dedicated_network(self):
        _, _, calls = self.run_script("setup.sh", "vm")
        self.assert_order(calls, "networks create sparq-lws --subnet-mode custom",
                          "subnets create sparq-lws --network sparq-lws",
                          "firewall-rules create sparq-lws-iap --network sparq-lws")
        code, output, calls = self.run_script("run.sh", IMAGE)
        self.assertEqual((code, len(calls)), (0, 1), output)
        self.assertIn(" --subnet sparq-lws ", calls[0])
        self.assertIn("instances delete", output)

    def test_setup_reruns_over_existing_resources_and_applies_a_new_hwmodel(self):
        exists = [" create", 1, "", "ERROR: ALREADY_EXISTS: it already exists"]
        for half in ("key", "vm"):
            with self.subTest(half):
                code, output, calls = self.run_script(
                    "setup.sh", half, rules=[*FRESH, exists], HWMODEL="GCP_AMD_SEV")
                self.assertEqual(code, 0, output)
                self.assertNotIn("ALREADY_EXISTS", output)
        _, _, calls = self.run_script("setup.sh", "key", rules=[*FRESH, exists], HWMODEL="GCP_AMD_SEV")
        update = next(c for c in calls if "update-oidc" in c)
        self.assertIn("assertion.hwmodel == 'GCP_AMD_SEV'", update)
        self.assertFalse(any("versions create" in c or "undelete" in c for c in calls))

    def test_setup_stops_at_a_real_failure(self):
        denied = ["keyrings create", 1, "", "PERMISSION_DENIED: no"]
        code, output, calls = self.run_script("setup.sh", "key", rules=[*FRESH, denied])
        self.assertNotEqual(code, 0)
        self.assertIn("PERMISSION_DENIED", output)
        self.assertIn("keyrings create", calls[-1])

    def test_setup_refuses_a_bucket_of_another_project(self):
        foreign = ["buckets describe", 0, "7", ""]
        code, output, calls = self.run_script("setup.sh", "key", rules=[foreign, *FRESH])
        self.assertNotEqual(code, 0)
        self.assertIn("does not belong to key-proj", output)
        self.assertFalse(any("identity-pools" in c for c in calls))

    def test_setup_after_teardown_restores_the_key_and_pool(self):
        rules = [["primary.state", 0, "DESTROY_SCHEDULED", ""], ["value(state)", 0, "DELETED", ""], *FRESH]
        code, output, calls = self.run_script("setup.sh", "key", rules=rules)
        self.assertEqual(code, 0, output)
        self.assert_order(calls, "versions create", "pools undelete", "create-oidc")

    def test_revoke_reaches_the_bucket_when_the_key_binding_is_already_gone(self):
        absent = ["kms keys", 1, "", "Policy bindings with the specified principal and role not found!"]
        code, output, calls = self.run_script("policy.sh", "revoke", DIGEST, rules=[["projectNumber", 0, "42", ""], absent])
        self.assertEqual(code, 0, output)
        removals = [c for c in calls if "remove-iam-policy-binding" in c]
        self.assertEqual(len(removals), 3)
        self.assertTrue(all(f"projects/42/locations/global/workloadIdentityPools/sparq-lws/attribute.image_digest/{DIGEST}" in c for c in removals))

    def test_revoke_tries_every_step_and_reports_a_real_failure(self):
        denied = ["kms keys", 1, "", "PERMISSION_DENIED: no"]
        code, output, calls = self.run_script("policy.sh", "revoke", DIGEST, rules=[denied])
        self.assertEqual(code, 1)
        self.assertIn("PERMISSION_DENIED", output)
        self.assertEqual(sum("remove-iam-policy-binding" in c for c in calls), 3)

    def test_allow_reports_a_failure(self):
        code, _, calls = self.run_script(
            "policy.sh", "allow", DIGEST, rules=[["storage", 1, "", "not found"]])
        self.assertNotEqual(code, 0)
        self.assertEqual(sum(" add-iam-policy-binding" in c for c in calls), 2)

    def test_teardown_deletes_every_vm_stopped_or_not(self):
        vms = ["instances list", 0, "one zone-a\ntwo zone-b", ""]
        code, output, calls = self.run_script("teardown.sh", "vms", rules=[vms])
        self.assertEqual(code, 0, output)
        self.assertNotIn("status", next(c for c in calls if "instances list" in c))
        deletes = [c for c in calls if "instances delete" in c]
        self.assertEqual(len(deletes), 2)
        self.assertIn("two --zone zone-b --delete-disks all", deletes[1])

    def test_teardown_drops_grants_before_anything_else_and_destroys_versions(self):
        versions = ["versions list", 0, "1\n2", ""]
        code, output, calls = self.run_script("teardown.sh", "key", rules=[versions])
        self.assertEqual(code, 0, output)
        self.assert_order(calls, "set-iam-policy kek", "storage rm", "identity-pools delete",
                          "versions destroy 1", "versions destroy 2")
        policy = next(files for line, files in self.log if "set-iam-policy" in line)
        self.assertEqual([json.loads(text) for text in policy.values()], [{"bindings": []}])

    def test_teardown_is_rerunnable_but_reports_a_real_failure(self):
        for half, steps in (("key", 4), ("vm", 7)):
            describe = ["projects describe", 0, "", ""]
            gone = ["", 1, "", "ERROR: the resource was not found"]
            listed = ["instances list", 0, "", ""]
            with self.subTest(half):
                code, output, _ = self.run_script("teardown.sh", half, rules=[describe, listed, gone])
                self.assertEqual(code, 0, output)
                denied = ["", 1, "", "PERMISSION_DENIED: no"]
                code, output, calls = self.run_script("teardown.sh", half, rules=[describe, denied])
                self.assertEqual(code, 1)
                self.assertIn("teardown incomplete", output)
                self.assertEqual(len(calls), 1 + steps, calls)

    def test_teardown_stops_at_a_project_it_cannot_see(self):
        missing = ["projects describe", 1, "", "project not found"]
        for half in ("vms", "vm", "key"):
            with self.subTest(half):
                code, _, calls = self.run_script("teardown.sh", half, rules=[missing])
                self.assertNotEqual(code, 0)
                self.assertEqual(len(calls), 1)

    def test_operator_check_passes_only_on_three_permission_refusals(self):
        wrapped = self.dir / "wrapped"
        wrapped.write_text(base64.b64encode(b"sealed").decode())
        refusals = [
            ["kms decrypt", 1, "", "PERMISSION_DENIED: Permission 'cloudkms.cryptoKeyVersions.useToDecrypt' denied"],
            ["kms encrypt", 1, "", "PERMISSION_DENIED: Permission 'cloudkms.cryptoKeyVersions.useToEncrypt' denied"],
            ["storage cat", 1, "", "HTTPError 403: no storage.objects.get access"],
        ]
        code, output, calls = self.run_script("check-operator.sh", str(wrapped), rules=refusals)
        self.assertEqual((code, len(calls)), (0, 3), output)
        self.assertTrue(all(c.startswith("--project vm-proj ") for c in calls))
        for step in range(3):
            command = refusals[step][0]
            for result, word in (
                ([command, 0, "the plaintext KEK", ""], "NOT REFUSED"),
                ([command, 1, "", "PERMISSION_DENIED: SERVICE_DISABLED"], "INCONCLUSIVE"),
            ):
                with self.subTest(command=command, word=word):
                    code, output, calls = self.run_script(
                        "check-operator.sh", str(wrapped), rules=[result, *refusals])
                    self.assertEqual((code, len(calls)), (1, 3))
                    self.assertIn(word, output)
                    self.assertNotIn("the plaintext KEK", output)

    def test_operator_check_uses_the_shims_associated_data(self):
        text = (HERE / "check-operator.sh").read_text()
        self.assertIn(f"printf %s {base64.b64decode(shim.AAD).decode()} >", text)
        self.assertIn(f"$BUCKET/{shim.OBJECT}", text)


if __name__ == "__main__":
    unittest.main()
