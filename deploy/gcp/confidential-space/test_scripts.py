"""Offline tests for the shell scripts, against a stand-in `gcloud`."""

import base64
import json
import os
import pathlib
import re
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
KEK = "projects/key-proj/locations/europe-west4/keyRings/sparq-lws/cryptoKeys/kek"
WORKLOAD = "sparq-lws-cs@vm-proj.iam.gserviceaccount.com"
MARK = "sparq-confidential-space"
NUMBER = ["projects describe", 0, "42", ""]
STATES = [["primary.state", 0, "ENABLED", ""], ["value(state)", 0, "ACTIVE", ""]]


def described(mark, project="42"):
    """Rules under which every resource exists and carries `mark`."""
    return [NUMBER, *STATES, ["buckets describe", 0, f"name\t{project}\t{mark}", ""],
            [" describe ", 0, f"name\t{mark}", ""]]


FRESH = [NUMBER, *STATES, [" describe ", 1, "", "ERROR: the resource was not found"]]
MARKED = described(MARK)
# The first rule whose text is in the command line decides its result; the rest succeed.
GCLOUD = """#!{python} -IS
import json, os, sys
line = " ".join(sys.argv[1:])
files = {{a: open(a).read() for a in sys.argv[1:] if os.path.isfile(a)}}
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
            ("run.sh", IMAGE), ("teardown.sh", "vms"), ("check-operator.sh", KEK, str(wrapped)),
        ):
            with self.subTest(command):
                code, output, calls = self.run_script(*command, VM_PROJECT="key-proj")
                self.assertEqual((code, calls), (2, []))
                self.assertIn("must differ", output)
        code, output, calls = self.run_script(
            "run.sh", IMAGE, VM_PROJECT="key-proj", ALLOW_SINGLE_PROJECT_DEMO="1")
        self.assertEqual((code, len(calls)), (0, 1))
        self.assertIn("owners can decrypt the KEK directly", output)

    def changes(self, project, calls):
        """The calls that are not lookups, without the project they must all name."""
        prefix = f"--project {project} --quiet "
        self.assertTrue(all(c.startswith(prefix) for c in calls), calls)
        return [c.removeprefix(prefix) for c in calls if " describe " not in c and " list " not in c]

    def test_setup_creates_and_marks_the_key_and_the_pool_in_the_key_project(self):
        code, output, calls = self.run_script("setup.sh", "key", rules=FRESH)
        self.assertEqual(code, 0, output)
        self.assertIn("WIF_PROVIDER=projects/42/", output)
        self.assertIn(f"KMS_KEY={KEK}\n", output)
        # Only the raw form has the project number.
        self.assertIn("--project key-proj --quiet storage buckets describe gs://key-proj-sparq-lws-kek "
                      "--raw --format value(name,projectNumber,labels.created-by)", calls)
        provider = (
            "attestation --location global --workload-identity-pool sparq-lws "
            f"--description {MARK} "
            "--issuer-uri https://confidentialcomputing.googleapis.com/ "
            "--allowed-audiences https://sts.googleapis.com "
            '--attribute-mapping google.subject="lws::" + assertion.submods.gce.project_number + "::" '
            "+ assertion.submods.gce.instance_id,"
            "attribute.image_digest=assertion.submods.container.image_digest "
            "--attribute-condition assertion.swname == 'CONFIDENTIAL_SPACE' "
            "&& 'STABLE' in assertion.submods.confidential_space.support_attributes "
            "&& assertion.dbgstat == 'disabled-since-boot' "
            "&& assertion.hwmodel == 'GCP_INTEL_TDX' "
            f"&& '{WORKLOAD}' in assertion.google_service_accounts")
        self.assertEqual(self.changes("key-proj", calls), [
            "services enable cloudkms.googleapis.com iam.googleapis.com sts.googleapis.com storage.googleapis.com",
            "kms keyrings create sparq-lws --location europe-west4",
            "kms keys create kek --keyring sparq-lws --location europe-west4 "
            f"--purpose encryption --labels created-by={MARK}",
            "storage buckets create gs://key-proj-sparq-lws-kek --location europe-west4 "
            "--uniform-bucket-level-access --public-access-prevention --soft-delete-duration 0",
            f"storage buckets update gs://key-proj-sparq-lws-kek --update-labels created-by={MARK}",
            f"iam workload-identity-pools create sparq-lws --location global --description {MARK}",
            "iam workload-identity-pools providers create-oidc " + provider,
            "iam workload-identity-pools providers update-oidc " + provider,
        ])

    def test_setup_creates_and_marks_a_network_that_admits_only_the_proxy(self):
        code, output, calls = self.run_script("setup.sh", "vm", rules=FRESH)
        self.assertEqual(code, 0, output)
        self.assertEqual(self.changes("vm-proj", calls), [
            "services enable compute.googleapis.com confidentialcomputing.googleapis.com "
            "iam.googleapis.com artifactregistry.googleapis.com",
            f"iam service-accounts create sparq-lws-cs --description {MARK} "
            "--display-name sparq LWS confidential workload",
            "projects add-iam-policy-binding vm-proj --condition=None "
            f"--member serviceAccount:{WORKLOAD} --role roles/confidentialcomputing.workloadUser",
            "artifacts repositories create sparq-lws --repository-format docker "
            f"--location europe-west4 --labels created-by={MARK}",
            "artifacts repositories add-iam-policy-binding sparq-lws --location europe-west4 "
            f"--member serviceAccount:{WORKLOAD} --role roles/artifactregistry.reader",
            f"compute networks create sparq-lws --subnet-mode custom --description {MARK}",
            "compute networks subnets create sparq-lws --network sparq-lws "
            f"--region europe-west4 --range 10.88.0.0/24 --description {MARK}",
            "compute firewall-rules create sparq-lws-iap --network sparq-lws "
            f"--description {MARK} --direction INGRESS --allow tcp:3000 "
            f"--source-ranges 35.235.240.0/20 --target-service-accounts {WORKLOAD}",
        ])

    def test_the_vm_runs_the_production_image_and_expires(self):
        code, output, calls = self.run_script("run.sh", IMAGE)
        self.assertEqual((code, len(calls)), (0, 1), output)
        name = re.search(r"instances create (sparq-lws-cs-[0-9]+) ", calls[0]).group(1)
        self.assertEqual(self.changes("vm-proj", calls), [
            f"compute instances create {name} --zone europe-west4-a --labels created-by={MARK} "
            "--subnet sparq-lws --machine-type c3-standard-4 --confidential-compute-type TDX "
            "--maintenance-policy TERMINATE --shielded-secure-boot "
            "--image-project confidential-space-images --image-family confidential-space "
            f"--boot-disk-size 50GB --service-account {WORKLOAD} --scopes cloud-platform "
            "--max-run-duration 2h --instance-termination-action DELETE "
            f"--metadata tee-image-reference={IMAGE},tee-restart-policy=Never"])
        self.assertIn(f"instances delete {name} --zone europe-west4-a", output)

    def test_run_needs_an_image_named_by_digest(self):
        code, _, calls = self.run_script("run.sh", "registry.example/confidential:latest")
        self.assertEqual((code, calls), (2, []))

    def test_setup_keeps_marked_resources_and_applies_a_new_hwmodel(self):
        for half in ("key", "vm"):
            with self.subTest(half):
                exists = ["keyrings create", 1, "", "ERROR: ALREADY_EXISTS: it already exists"]
                code, output, calls = self.run_script(
                    "setup.sh", half, rules=[exists, *MARKED], HWMODEL="GCP_AMD_SEV")
                self.assertEqual(code, 0, output)
                self.assertNotIn("ALREADY_EXISTS", output)
                self.assertEqual([c for c in calls if " create" in c and "keyrings" not in c], [])
                self.assertFalse(any("undelete" in c for c in calls))
                if half == "key":
                    update = next(c for c in calls if "update-oidc" in c)
                    self.assertIn("assertion.hwmodel == 'GCP_AMD_SEV'", update)

    def test_setup_changes_nothing_on_a_resource_without_the_mark(self):
        for half, lookup in (
            ("key", "kms keys describe"), ("key", "buckets describe"), ("key", "pools describe"),
            ("key", "providers describe"), ("vm", "service-accounts describe"),
            ("vm", "repositories describe"), ("vm", "networks describe"),
            ("vm", "subnets describe"), ("vm", "firewall-rules describe"),
        ):
            for mark in ("", "someone-else"):
                with self.subTest(lookup=lookup, mark=mark):
                    foreign = [lookup, 0, f"name\t42\t{mark}", ""]
                    code, output, calls = self.run_script(
                        "setup.sh", half, rules=[NUMBER, foreign, *FRESH])
                    self.assertEqual(code, 1)
                    self.assertIn("not marked as created by this recipe", output)
                    self.assertTrue(lookup in calls[-1] or "projects describe" in calls[-1], calls)

    def test_setup_reports_a_bucket_it_could_not_mark(self):
        code, output, calls = self.run_script(
            "setup.sh", "key", rules=[["buckets update", 1, "", "PERMISSION_DENIED: no"], *FRESH])
        self.assertEqual(code, 1)
        self.assertIn("created but not marked", output)
        self.assertIn("buckets update", calls[-1])

    def test_setup_stops_at_a_real_failure(self):
        for step in ("keyrings create", "keys describe", "keys create"):
            with self.subTest(step):
                denied = [step, 1, "", "PERMISSION_DENIED: no (or it may not exist)"]
                code, output, calls = self.run_script("setup.sh", "key", rules=[denied, *FRESH])
                self.assertEqual(code, 1)
                self.assertIn("PERMISSION_DENIED", output)
                self.assertIn(step, calls[-1])

    def test_setup_refuses_a_bucket_of_another_project(self):
        code, output, calls = self.run_script("setup.sh", "key", rules=described(MARK, project="7"))
        self.assertEqual(code, 1)
        self.assertIn("the bucket exists but is not marked", output)
        self.assertFalse(any("identity-pools" in c for c in calls))

    def test_setup_after_teardown_restores_the_key_and_pool(self):
        rules = [["primary.state", 0, "DESTROY_SCHEDULED", ""], ["value(state)", 0, "DELETED", ""], *MARKED]
        code, output, calls = self.run_script("setup.sh", "key", rules=rules)
        self.assertEqual(code, 0, output)
        self.assert_order(calls, "versions create", "pools undelete", "update-oidc")

    def test_setup_adds_no_key_version_while_digests_are_still_allowed(self):
        off = ["primary.state", 0, "DESTROY_SCHEDULED", ""]
        member = f"principalSet://iam.googleapis.com/projects/42/attribute.image_digest/{DIGEST}"
        for result, code, text in (
            ([0, json.dumps({"bindings": [{"members": [member]}]}, indent=2), ""], 1, f"image_digest/{DIGEST}\nthe key has no enabled"),
            ([1, "", "PERMISSION_DENIED: no"], 1, "PERMISSION_DENIED"),
            ([0, json.dumps({"bindings": [{"members": ["user:someone"]}]}), ""], 0, "KMS_KEY="),
        ):
            with self.subTest(text):
                done, output, calls = self.run_script(
                    "setup.sh", "key", rules=[off, ["keys get-iam-policy", *result], *MARKED])
                self.assertEqual(done, code, output)
                self.assertIn(text, output)
                self.assertEqual(any("versions create" in c for c in calls), code == 0)
                if code:
                    self.assertIn("kms keys get-iam-policy kek --keyring sparq-lws --location europe-west4", calls[-1])

    def test_revoke_reaches_the_bucket_when_the_key_binding_is_already_gone(self):
        absent = ["keys remove-iam", 1, "", "Policy bindings with the specified principal and role not found!"]
        code, output, calls = self.run_script("policy.sh", "revoke", DIGEST, rules=[absent, *MARKED])
        self.assertEqual(code, 0, output)
        removals = [c for c in calls if "remove-iam-policy-binding" in c]
        self.assertEqual(len(removals), 3)
        self.assertTrue(all(f"projects/42/locations/global/workloadIdentityPools/sparq-lws/attribute.image_digest/{DIGEST}" in c for c in removals))

    def test_revoke_tries_every_step_and_reports_a_real_failure(self):
        denied = ["keys remove-iam", 1, "", "PERMISSION_DENIED: no"]
        code, output, calls = self.run_script("policy.sh", "revoke", DIGEST, rules=[denied, *MARKED])
        self.assertEqual(code, 1)
        self.assertIn("PERMISSION_DENIED", output)
        self.assertEqual(sum("remove-iam-policy-binding" in c for c in calls), 3)

    def test_allow_binds_the_digest_and_reports_a_failure(self):
        code, output, calls = self.run_script("policy.sh", "allow", DIGEST, rules=MARKED)
        self.assertEqual(code, 0, output)
        member = ("--member principalSet://iam.googleapis.com/projects/42/locations/global/"
                  f"workloadIdentityPools/sparq-lws/attribute.image_digest/{DIGEST}")
        bucket = f"storage buckets add-iam-policy-binding gs://key-proj-sparq-lws-kek {member} --role roles/storage."
        self.assertEqual(self.changes("key-proj", calls), [
            "kms keys add-iam-policy-binding kek --keyring sparq-lws --location europe-west4 "
            f"{member} --role roles/cloudkms.cryptoKeyEncrypterDecrypter",
            bucket + "objectCreator", bucket + "objectViewer",
        ])
        code, _, calls = self.run_script(
            "policy.sh", "allow", DIGEST, rules=[["storage", 1, "", "not found"], *MARKED])
        self.assertNotEqual(code, 0)
        self.assertEqual(sum(" add-iam-policy-binding" in c for c in calls), 2)

    def test_a_region_without_the_recipes_key_stops_policy_and_teardown(self):
        for command in (("policy.sh", "revoke", DIGEST), ("policy.sh", "allow", DIGEST), ("teardown.sh", "key")):
            for key in (["keys describe", 1, "", "ERROR: NOT_FOUND: not found"], ["keys describe", 0, "kek\t", ""]):
                with self.subTest(command=command, key=key):
                    code, output, calls = self.run_script(*command, rules=[key, *MARKED])
                    self.assertEqual(code, 1)
                    self.assertIn("no key created by this recipe in key-proj, europe-west4", output)
                    self.assertIn("REGION may be wrong, or the key was deleted", output)
                    self.assertEqual(self.changes("key-proj", calls), [])

    def test_teardown_deletes_every_marked_vm_and_no_other(self):
        listed = f"one\tzone-a\t{MARK}\nother\tzone-a\t\nthird\tzone-a\tsomeone\ntwo\tzone-b\t{MARK}"
        code, output, calls = self.run_script("teardown.sh", "vms", rules=[["instances list", 0, listed, ""]])
        self.assertEqual(code, 0, output)
        self.assertIn("instances list --format value(name,zone.basename(),labels.created-by)", calls[1])
        self.assertEqual(self.changes("vm-proj", calls), [
            "compute instances delete one --zone zone-a", "compute instances delete two --zone zone-b"])

    # Each half: what it deletes, in order, and the text in those that each lookup decides.
    HALVES = {
        "vm": (
            {"firewall-rules describe": "firewall-rules delete", "subnets describe": "subnets delete",
             "networks describe": "networks delete", "repositories describe": "repositories delete",
             "service-accounts describe": f"{WORKLOAD}"},
            ["compute instances delete one --zone zone-a",
             "compute firewall-rules delete sparq-lws-iap",
             "compute networks subnets delete sparq-lws --region europe-west4",
             "compute networks delete sparq-lws",
             "artifacts repositories delete sparq-lws --location europe-west4",
             "projects remove-iam-policy-binding vm-proj --condition=None "
             f"--member serviceAccount:{WORKLOAD} --role roles/confidentialcomputing.workloadUser",
             f"iam service-accounts delete {WORKLOAD}"]),
        "key": (
            {"buckets describe": "storage rm", "pools describe": "pools delete"},
            ["kms keys set-iam-policy kek POLICY --keyring sparq-lws --location europe-west4",
             "storage rm --recursive gs://key-proj-sparq-lws-kek",
             "iam workload-identity-pools delete sparq-lws --location global",
             "kms keys versions destroy 1 --key kek --keyring sparq-lws --location europe-west4",
             "kms keys versions destroy 2 --key kek --keyring sparq-lws --location europe-west4"]),
    }
    LISTED = [["instances list", 0, f"one\tzone-a\t{MARK}", ""], ["versions list", 0, "1\n2", ""],
              ["repositories list", 0, f"europe-west4\t{MARK}\nus-east1\t\nasia\tsomeone", ""], *MARKED]

    def teardown_changes(self, half, calls):
        return [re.sub(r"kek /tmp/\S+", "kek POLICY", c) for c in self.changes(half + "-proj", calls)]

    def test_teardown_prints_the_whole_list_then_deletes_it(self):
        for half, (_, deletions) in self.HALVES.items():
            with self.subTest(half):
                code, output, calls = self.run_script("teardown.sh", half, rules=self.LISTED, LIST_ONLY="1")
                self.assertEqual((code, self.teardown_changes(half, calls)), (0, []), output)
                shown = re.sub(r"kek /tmp/\S+", "kek POLICY", output).splitlines()
                self.assertEqual([line for line in shown if line.startswith("  ")],
                                 [f"  {half} {c}" for c in deletions])
                # Listed before the first deletion, not only in the end.
                code, output, calls = self.run_script(
                    "teardown.sh", half, rules=[[" delete", 1, "", "REFUSED"], ["set-iam", 1, "", "REFUSED"], *self.LISTED])
                self.assertLess(output.index(deletions[-1]), output.index("REFUSED"))
                code, output, calls = self.run_script("teardown.sh", half, rules=self.LISTED)
                self.assertEqual((code, self.teardown_changes(half, calls)), (0, deletions), output)
        self.assertIn("versions list --key kek --keyring sparq-lws --location europe-west4 "
                      "--filter state:(ENABLED DISABLED)", next(c for c in calls if "versions list" in c))
        policy = next(files for line, files in self.log if "set-iam-policy" in line)
        self.assertEqual([json.loads(text) for text in policy.values()], [{"bindings": []}])

    def test_teardown_leaves_unmarked_resources_alone_and_says_so(self):
        for half, (lookups, deletions) in self.HALVES.items():
            for lookup, text in lookups.items():
                with self.subTest(lookup):
                    foreign = [lookup, 0, "name\t42\t", ""]
                    code, output, calls = self.run_script(
                        "teardown.sh", half, rules=[NUMBER, foreign, *self.LISTED])
                    self.assertEqual(code, 1)
                    self.assertIn("left alone: the ", output)
                    self.assertEqual(self.teardown_changes(half, calls), [c for c in deletions if text not in c])

    def test_teardown_reports_the_recipes_registry_in_another_region(self):
        elsewhere = ["repositories list", 0, f"us-east1\t{MARK}", ""]
        code, output, calls = self.run_script("teardown.sh", "vm", rules=[elsewhere, *FRESH])
        self.assertEqual(code, 1)
        self.assertIn("rerun with REGION=us-east1", output)
        self.assertEqual(self.changes("vm-proj", calls), [])
        self.assertIn("--project vm-proj --quiet artifacts repositories list --location all "
                      "--format value(name.segment(3),labels.created-by)", calls)

    def test_teardown_leaves_a_bucket_of_another_project_alone(self):
        foreign = ["buckets describe", 0, f"name\t7\t{MARK}", ""]
        code, output, calls = self.run_script("teardown.sh", "key", rules=[foreign, *self.LISTED])
        self.assertEqual(code, 1)
        self.assertIn("left alone: the bucket", output)
        self.assertFalse(any("storage rm" in c for c in calls))

    def test_teardown_is_rerunnable_but_reports_every_real_failure(self):
        # After a complete teardown Google still shows the key and the deleted pool.
        after = [["instances list", 0, "", ""], ["versions list", 0, "", ""],
                 ["value(state)", 0, "DELETED", ""], NUMBER, ["pools describe", 0, f"p\t{MARK}", ""],
                 ["keys describe", 0, f"kek\t{MARK}", ""], *FRESH]
        for half, left in (("vm", 0), ("key", 1)):
            with self.subTest(half):
                code, output, calls = self.run_script("teardown.sh", half, rules=after)
                self.assertEqual((code, len(self.changes(half + "-proj", calls))), (0, left), output)
                lookups, deletions = self.HALVES[half]
                for refused in (" delete", "destroy", "remove-iam", "set-iam", " list ", *lookups):
                    denied = [refused, 1, "", "PERMISSION_DENIED: no (or it may not exist)"]
                    code, output, calls = self.run_script(
                        "teardown.sh", half, rules=[denied, *self.LISTED])
                    if not any(refused in c for c in calls):
                        continue
                    self.assertEqual(code, 1, refused)
                    self.assertIn("PERMISSION_DENIED", output)
                    self.assertIn("teardown incomplete", output)
                    if refused not in (" list ", *lookups):
                        self.assertEqual(self.teardown_changes(half, calls), deletions)

    def test_teardown_skips_pool_when_state_lookup_fails(self):
        failed = ["value(state)", 1, "", "pool lookup failed"]
        code, output, calls = self.run_script("teardown.sh", "key", rules=[failed, *self.LISTED])
        self.assertEqual(code, 1, output)
        self.assertIn("pool lookup failed", output)
        self.assertFalse(any("pools delete" in c for c in calls))
        self.assertTrue(any("versions destroy" in c for c in calls))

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
        code, output, calls = self.run_script("check-operator.sh", KEK, str(wrapped), rules=refusals)
        self.assertEqual((code, len(calls)), (0, 3), output)
        self.assertTrue(all(c.startswith("--project vm-proj ") for c in calls))
        self.assertTrue(all(f"--key {KEK} " in c for c in calls[:2]), calls)
        self.assertIn("storage cat gs://key-proj-sparq-lws-kek/sparq-lws-kek.wrapped", calls[2])
        # Google words a missing key the same way, so the names must be shown.
        self.assertIn(f"Tested key:    {KEK}\n", output)
        self.assertIn("Tested bucket: gs://key-proj-sparq-lws-kek\n", output)
        self.assertIn("looks the same when these do not exist", output)
        for step in range(3):
            command = refusals[step][0]
            for result, word in (
                ([command, 0, "the plaintext KEK", ""], "NOT REFUSED"),
                ([command, 1, "", "PERMISSION_DENIED: SERVICE_DISABLED"], "INCONCLUSIVE"),
            ):
                with self.subTest(command=command, word=word):
                    code, output, calls = self.run_script(
                        "check-operator.sh", KEK, str(wrapped), rules=[result, *refusals])
                    self.assertEqual((code, len(calls)), (1, 3))
                    self.assertIn(word, output)
                    self.assertNotIn("the plaintext KEK", output)

    def test_operator_check_needs_the_full_name_of_a_key_in_the_key_project(self):
        wrapped = self.dir / "wrapped"
        wrapped.write_text("c2VhbGVk")
        for name in ("", "kek", KEK.replace("key-proj", "vm-proj"), KEK + "/cryptoKeyVersions/1"):
            with self.subTest(name):
                code, _, calls = self.run_script("check-operator.sh", name, str(wrapped))
                self.assertEqual((code, calls), (2, []))

    def test_operator_check_uses_the_shims_associated_data(self):
        text = (HERE / "check-operator.sh").read_text()
        self.assertIn(f"printf %s {base64.b64decode(shim.AAD).decode()} >", text)
        self.assertIn(f"$BUCKET/{shim.OBJECT}", text)


if __name__ == "__main__":
    unittest.main()
