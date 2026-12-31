"""Check the actual workflow commands, token boundaries and publication dependencies."""

import json
import shlex
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/tests"))
from _yaml_seam import yaml_or_local_skip

yaml = yaml_or_local_skip()


def workflow(name):
    return yaml.safe_load((ROOT / f".github/workflows/{name}.yml").read_text())


def events(doc):
    return doc.get("on", doc.get(True))  # PyYAML reads the bare key as YAML 1.1.


def step(job, **fields):
    (item,) = [s for s in job["steps"] if all(s.get(k) == v for k, v in fields.items())]
    return item


def flat(text):
    return " ".join(text.split())


class ReleaseWorkflows(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.train = workflow("release-train")
        cls.release = workflow("release")
        cls.publish = workflow("publish")

    def unconditional(self, item):
        self.assertNotIn("if", item)
        self.assertNotIn("continue-on-error", item)

    def test_release_suites_are_hard_gates(self):
        job = workflow("docs-quality")["jobs"]["quick-gates"]
        self.unconditional(job)
        (checks,) = [s for s in job["steps"] if "side_checks.py run" in s.get("shell", "")]
        self.unconditional(checks)
        for name in ("prepare", "content", "train", "registry", "workflows"):
            command = f"python3 scripts/tests/test_release_{name}.py"
            with self.subTest(command=command):
                self.assertEqual(checks["run"].splitlines().count(command), 1)

    def test_main_only_dispatch_and_schedule(self):
        triggers = events(self.train)
        self.assertEqual(set(triggers), {"schedule", "workflow_dispatch"})
        self.assertEqual(triggers["schedule"], [{"cron": "43 * * * *"}])
        for entry in events(workflow("post-merge"))["schedule"]:
            self.assertNotEqual(entry["cron"].split()[0], "43")
        inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertEqual(
            {key: (i["type"], i["default"]) for key, i in inputs.items()},
            {"dry_run": ("boolean", True), "version": ("string", ""), "now": ("boolean", False)},
        )
        self.assertEqual(self.train["concurrency"], {"group": "release-train", "cancel-in-progress": False})
        self.assertEqual(self.train["permissions"], {"contents": "read"})
        self.assertEqual(set(self.train["jobs"]), {"decide", "build", "propose", "merge", "again"})
        job = self.train["jobs"]["decide"]
        self.assertEqual(
            job["if"], "github.repository == 'sparq-org/sparq' && github.ref == 'refs/heads/main'"
        )
        self.assertEqual(
            job["permissions"],
            {"contents": "read", "actions": "read", "checks": "read", "pull-requests": "read"},
        )
        checkout = job["steps"][0]
        self.unconditional(checkout)
        self.assertEqual(checkout["uses"].split("@")[0], "actions/checkout")
        self.assertEqual(checkout["with"], {"ref": "main", "fetch-depth": 0, "persist-credentials": False})
        decision = step(job, id="decision")
        self.unconditional(decision)
        self.assertEqual(decision["run"], "python3 scripts/release_train.py decide")
        self.assertEqual(
            decision["env"]["DRY_RUN"], "${{ github.event_name == 'workflow_dispatch' && inputs.dry_run }}"
        )
        for key in ("RELEASE_TRAIN", "RELEASE_MAINTAINER"):
            self.assertEqual(decision["env"][key], "${{ vars." + key + " }}")
        for key in ("action", "dry_run", "base", "previous", "act", "again", "stamp", "version"):
            self.assertEqual(job["outputs"][key], "${{ steps.decision.outputs." + key + " }}")

    def test_build_is_unprivileged_and_exports_one_patch_from_bumped_workspace(self):
        build = self.train["jobs"]["build"]
        self.assertEqual(build["needs"], "decide")
        self.assertEqual(build["if"], "needs.decide.outputs.action == 'REFRESH'")
        self.assertEqual(build["permissions"], {"contents": "read"})
        self.assertNotRegex(str(build).lower(), r"secrets|github\.token|gh_token|train_token")
        self.assertEqual(build["env"]["BASE"], "${{ needs.decide.outputs.base }}")
        steps = build["steps"]
        for item in steps:
            self.unconditional(item)
        self.assertEqual(
            steps[0]["with"],
            {"ref": "${{ needs.decide.outputs.base }}", "fetch-depth": 0, "persist-credentials": False},
        )
        self.assertEqual(
            steps[1]["run"],
            'python3 scripts/release_prepare.py --version "$VERSION" --date "$(date -u -d "@$STAMP" +%F)"',
        )
        self.assertEqual(steps[2]["uses"], "./.github/actions/zk-exact-setup")
        self.assertEqual(
            steps[3]["run"].splitlines(),
            [
                "set -euo pipefail",
                (
                    "cargo run --locked --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator "
                    '--features authenticated-rdf --example export_authrdf_guest -- "$RUNNER_TEMP/authrdf-export"'
                ),
                'python3 scripts/release_prepare.py --pin "$RUNNER_TEMP/authrdf-export/pin.json"',
            ],
        )
        self.assertEqual(steps[4], {"id": "patch", "run": "python3 scripts/release_train.py patch"})
        self.assertEqual(len(steps), 6)
        self.assertEqual(steps[5]["uses"].split("@")[0], "actions/upload-artifact")
        self.assertEqual(steps[5]["with"]["path"], "${{ runner.temp }}/release.patch")
        self.assertEqual(steps[5]["with"]["name"], "${{ steps.patch.outputs.artifact }}")
        self.assertEqual(steps[5]["with"]["if-no-files-found"], "error")

    def test_writers_need_live_run_and_app_never_workflow_fallback(self):
        proposal = self.train["jobs"]["propose"]
        self.assertEqual(
            proposal["permissions"], {"contents": "read", "actions": "read", "pull-requests": "read"}
        )
        self.assertEqual(proposal["needs"], ["decide", "build", "merge"])
        self.assertEqual(proposal["if"], "needs.decide.outputs.action == 'REFRESH'")
        self.assertEqual(self.train["jobs"]["merge"]["needs"], "decide")
        for name in ("propose", "merge"):
            job = self.train["jobs"][name]
            live = "needs.decide.outputs.dry_run == 'false'"
            if name == "merge":
                live += " && needs.decide.outputs.act == 'true'"
            self.assertEqual(job["permissions"]["contents"], "read")
            self.assertEqual(job["permissions"]["pull-requests"], "read")
            writer = job["steps"][-1]
            self.assertEqual(writer["run"], f"python3 scripts/release_train.py {name}")
            self.assertEqual(
                writer["env"]["TRAIN_TOKEN"],
                "${{ steps.app-token.outputs.token || secrets.RELEASE_PLZ_TOKEN }}",
            )
            self.assertEqual(writer["env"]["DRY_RUN"], "${{ needs.decide.outputs.dry_run }}")
            self.assertEqual(
                job["steps"][1]["with"],
                {"ref": "${{ needs.decide.outputs.base }}", "fetch-depth": 0, "persist-credentials": False},
            )
            self.assertEqual(writer["env"]["BASE"], "${{ needs.decide.outputs.base }}")
            for key in ("RELEASE_TRAIN", "RELEASE_MAINTAINER"):
                self.assertEqual(writer["env"][key], "${{ vars." + key + " }}")
            for item in job["steps"][1:]:
                cond = live
                if item.get("id") == "app-token":
                    self.assertEqual(item["uses"].split("@")[0], "actions/create-github-app-token")
                    if name == "merge":
                        cond += " && needs.decide.outputs.action != 'WAIT_PENDING'"
                    cond += " && env.ORCHESTRATOR_APP_ID != ''"
                self.assertEqual(item["if"], cond)
        self.assertEqual(proposal["steps"][2]["with"]["name"], "${{ needs.build.outputs.artifact }}")

    def test_the_next_look_needs_a_live_release_and_can_only_start_workflows(self):
        job = self.train["jobs"]["again"]
        self.assertEqual(job["needs"], ["decide", "build", "merge", "propose"])
        self.assertEqual(
            " ".join(job["if"].split()),
            "!cancelled() && needs.decide.outputs.again == 'true' && needs.decide.outputs.dry_run == 'false' "
            "&& (needs.decide.outputs.action != 'REFRESH' || !failure())",
        )
        self.assertEqual(job["permissions"], {"actions": "write"})
        (item,) = job["steps"]
        self.assertEqual(item["env"], {"GH_TOKEN": "${{ github.token }}"})
        script = "sleep() { :; }\ngh() { echo \"$@\"; }\n" + item["run"]
        result = subprocess.run(
            ["bash", "-ec", script], env={"GITHUB_REPOSITORY": "o/r"}, capture_output=True, text=True, check=True
        )
        call = "api -X POST repos/o/r/actions/workflows/{}/dispatches -f ref=main"
        self.assertEqual(
            result.stdout.splitlines(),
            [call.format("release-train.yml") + " -f inputs[dry_run]=false", call.format("post-merge.yml")],
        )

    def test_new_actions_are_pinned_and_no_train_step_can_swallow_failure(self):
        for doc in (self.train, self.publish, {"jobs": {"publish": self.release["jobs"]["publish"]}}):
            for job in doc["jobs"].values():
                self.assertNotIn("continue-on-error", job)
                for item in job["steps"]:
                    self.assertNotIn("continue-on-error", item)
                    if "uses" in item and not item["uses"].startswith("./"):
                        self.assertRegex(item["uses"], r"^[^@]+@[0-9a-f]{40}$")

    def test_only_guarded_tag_job_remains(self):
        plz = workflow("release-plz")
        self.assertEqual(events(plz), {"push": {"branches": ["main"]}, "workflow_dispatch": None})
        self.assertEqual(list(plz["jobs"]), ["release-plz-release"])
        first = plz["jobs"]["release-plz-release"]["steps"][0]
        self.unconditional(first)
        self.assertEqual(first["run"], 'test "$GITHUB_REF" = refs/heads/main')
        registry = json.loads((ROOT / ".github/advisory-registry.json").read_text())
        self.assertFalse(any(job["workflow"] == "release-plz.yml" for job in registry["jobs"].values()))

    def test_release_waits_for_all_provenance_or_explicitly_retained_image(self):
        jobs = self.release["jobs"]
        selector = step(jobs["setup"], id="container")
        self.unconditional(selector)
        self.assertEqual(selector["run"], "python3 scripts/release_registry.py image")
        self.assertEqual(jobs["setup"]["outputs"]["image"], "${{ steps.container.outputs.publish }}")
        self.assertEqual(jobs["docker"]["if"], "needs.setup.outputs.image == 'true'")
        self.assertEqual(jobs["provenance-container"]["needs"], ["docker"])
        self.unconditional(jobs["provenance-container"])
        self.assertEqual(
            [n for n, j in jobs.items() if j.get("permissions", {}).get("actions") == "write"], ["publish"]
        )
        handoff = jobs["publish"]
        self.assertEqual(
            handoff["needs"], ["setup", "release", "verify-provenance", "docker", "provenance-container"]
        )
        self.assertEqual(
            flat(handoff["if"]),
            (
                "!cancelled() && github.event_name == 'push' && github.ref_type == 'tag' && "
                "startsWith(github.ref, 'refs/tags/v') && !contains(github.ref_name, '-') && !contains(github.ref_name, '+') && "
                "needs.setup.result == 'success' && needs.release.result == 'success' && needs.verify-provenance.result == 'success' && "
                "((needs.setup.outputs.image == 'true' && needs.docker.result == 'success' && needs.provenance-container.result == 'success') || "
                "(needs.setup.outputs.image == 'false' && needs.docker.result == 'skipped' && needs.provenance-container.result == 'skipped'))"
            ),
        )

    def test_dispatch_checks_exact_final_tag_and_all_flags(self):
        send = self.release["jobs"]["publish"]["steps"][-1]
        self.unconditional(send)
        self.assertEqual(send["env"]["RELEASE_TAG"], "${{ needs.setup.outputs.version }}")
        lines = send["run"].replace("\\\n", " ").splitlines()
        self.assertEqual(
            lines[:-1],
            [
                "set -euo pipefail",
                r'[[ "$RELEASE_TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]',
                'test "$GITHUB_REF" = "refs/tags/$RELEASE_TAG"',
                'python3 scripts/check-release-source.py --tag "$RELEASE_TAG" --remote-tag origin',
            ],
        )
        flags = {
            "publish_npm": True,
            "publish_solid_server": True,
            "publish_eyereasoner_compat": True,
            "publish_solid_server_native": False,
            "publish_pypi": True,
            "attest_crates": True,
            "publish_unchanged": False,
        }
        args = ["gh", "workflow", "run", "publish.yml", "--ref", "$RELEASE_TAG"]
        for key, enabled in flags.items():
            args.extend(("-f", f"{key}={str(enabled).lower()}"))
        self.assertEqual(shlex.split(lines[-1]), args)
        self.assertEqual(set(events(self.publish)), {"workflow_dispatch"})
        inputs = events(self.publish)["workflow_dispatch"]["inputs"]
        self.assertEqual(set(inputs), set(flags))
        self.assertIs(inputs["publish_unchanged"]["default"], False)
        self.assertIs(inputs["publish_solid_server_native"]["default"], False)
        self.assertEqual(
            self.publish["concurrency"], {"group": "publish-${{ github.ref }}", "cancel-in-progress": False}
        )

    def test_publish_decisions_control_the_registry_writes(self):
        jobs = self.publish["jobs"]
        plan = step(jobs["setup"], id="plan")
        self.unconditional(plan)
        self.assertEqual(plan["run"], "python3 scripts/release_registry.py plan")
        self.assertEqual(plan["env"]["PUBLISH_UNCHANGED"], "${{ inputs.publish_unchanged }}")
        for name, output in (
            ("npm", "npm"),
            ("npm-solid-server", "solid_server"),
            ("npm-eyereasoner-compat", "eyereasoner_compat"),
        ):
            job = jobs[name]
            cond = f"needs.setup.outputs.{output} == 'true'"
            if name == "npm-solid-server":
                cond = (
                    "!cancelled() && needs.setup.result == 'success' && "
                    'contains(fromJSON(\'["success", "skipped"]\'), needs.npm-solid-server-native.result) && '
                    + cond
                )
            self.assertEqual(flat(job["if"]), cond)
            check, tag, upload, verify = job["steps"][-4:]
            for item in (check, tag, verify):
                self.unconditional(item)
            self.assertEqual(check["id"], "registry")
            self.assertEqual(check["env"]["SIBLING_VERSIONS"], "${{ needs.setup.outputs.versions }}")
            self.assertEqual(check["run"], 'python3 "$GITHUB_WORKSPACE/scripts/release_registry.py" npm')
            self.assertEqual(verify["run"], check["run"] + " --verify")
            self.assertEqual(upload["if"], "steps.registry.outputs.publish == 'true'")
            self.assertEqual(upload["run"], "npm publish --provenance --access public")
        self.assertEqual(jobs["crates"]["if"], "inputs.attest_crates")
        self.assertEqual(jobs["report"]["permissions"], {"contents": "write"})
        self.assertEqual(jobs["report"]["steps"][-1]["run"], "python3 scripts/release_registry.py report")

    def test_wheels_and_sdist_resume_from_the_verified_missing_files(self):
        jobs = self.publish["jobs"]
        for name in ("pypi-build", "pypi-sdist"):
            self.assertEqual(jobs[name]["if"], "needs.setup.outputs.pypi == 'true'")
            self.assertIs(jobs[name]["steps"][-1]["with"]["overwrite"], True)
        job = jobs["pypi-publish"]
        self.assertEqual(job["needs"], ["pypi-build", "pypi-sdist"])
        check, tag1, attest, tag2, upload, verify = job["steps"][-6:]
        for item in (check, tag1, tag2, verify):
            self.unconditional(item)
        self.assertEqual(check["id"], "registry")
        self.assertEqual(check["run"], "python3 scripts/release_registry.py pypi")
        self.assertEqual(verify["run"], check["run"] + " --verify")
        self.assertEqual(attest["if"], "steps.registry.outputs.publish == 'true'")
        self.assertEqual(attest["uses"].split("@")[0], "actions/attest-build-provenance")
        self.assertEqual(attest["with"]["subject-path"], "missing/*")
        self.assertEqual(upload["if"], "steps.registry.outputs.publish == 'true'")
        self.assertEqual(upload["uses"].split("@")[0], "pypa/gh-action-pypi-publish")
        self.assertEqual(
            upload["with"], {"attestations": True, "print-hash": True, "packages-dir": "missing/"}
        )
        self.assertEqual(tag1["run"], tag2["run"])
        self.assertEqual(
            tag2["run"], 'python3 scripts/check-release-source.py --tag "$RELEASE_TAG" --remote-tag origin'
        )

    def test_failed_job_retries_keep_prior_verification_logs_and_replace_intermediate_pairs(self):
        uploads = [
            s
            for job in self.release["jobs"].values()
            for s in job.get("steps", [])
            if s.get("uses", "").startswith("actions/upload-artifact@")
        ]
        self.assertEqual(len(uploads), 9)
        archive = [
            s
            for s in workflow("build-matrix")["jobs"]["build"]["steps"]
            if s.get("uses", "").startswith("actions/upload-artifact@")
            and s.get("if") == "inputs.mode == 'archive'"
        ]
        self.assertEqual(len(archive), 2)
        for item in uploads + archive:
            self.assertEqual(item["with"]["overwrite"], "${{ github.run_attempt != '1' }}")
            self.assertEqual(item["with"]["if-no-files-found"], "error")
        log = workflow("release-verify")["jobs"]["verify"]["steps"][-1]
        self.assertEqual(log["if"], "always()")
        self.assertEqual(
            log["with"]["name"],
            "provenance-verification-${{ inputs.tag || github.event.release.tag_name }}"
            "-attempt-${{ github.run_attempt }}",
        )


if __name__ == "__main__":
    unittest.main()
