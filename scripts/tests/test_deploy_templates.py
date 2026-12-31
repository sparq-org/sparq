#!/usr/bin/env python3
"""Offline checks for the deployment templates and their examples."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[2]
DEPLOY = ROOT / "deploy"
CHART = DEPLOY / "helm/sparq"
TF = DEPLOY / "terraform"


def read(path):
    return path.read_text(encoding="utf-8")


class DeploymentTests(unittest.TestCase):
    def test_new_data_volume_is_owned_by_the_image_user(self):
        dockerfile = read(ROOT / "Dockerfile")
        builder, runtime = dockerfile.split("\nFROM gcr.io/distroless/")
        self.assertIn(":nonroot@", runtime.splitlines()[0])
        self.assertIn("RUN mkdir /data", builder)
        before_volume, _ = runtime.split('VOLUME ["/data"]')
        self.assertIn("COPY --from=builder --chown=65532:65532 /data /data", before_volume)

    def test_kubernetes_name_segments(self):
        fields = json.loads(read(CHART / "values.schema.json"))["properties"]
        for group, key in (("auth", "existingSecret"), ("serviceAccount", "name"),
                           ("persistence", "existingClaim"), ("persistence", "storageClass"),
                           ("ingress", "tls.secretName")):
            field = fields[group]
            for part in key.split("."):
                field = field["properties"][part]
            with self.subTest(group=group, key=key):
                for valid in ("", "0", "my-store.example"):
                    self.assertRegex(valid, field["pattern"])
                for invalid in ("my..store", "my-.store", "my.-store"):
                    self.assertNotRegex(invalid, field["pattern"])

    def test_one_solid_server_during_ecs_replacement(self):
        template = yaml.load(read(DEPLOY / "aws/sparq-lws.yaml"), Loader=yaml.BaseLoader)
        service, = (r["Properties"] for r in template["Resources"].values()
                    if r["Type"] == "AWS::ECS::Service")
        config = service["DeploymentConfiguration"]
        self.assertEqual((config["MinimumHealthyPercent"], config["MaximumPercent"]), ("0", "100"))
        ecs = read(TF / "modules/aws/main.tf").split('resource "aws_ecs_service"')[1]
        self.assertRegex(ecs, r'minimum_healthy_percent\s*= var.server == "lws" \? 0 : 100\n')
        self.assertRegex(ecs, r'maximum_percent\s*= var.server == "lws" \? 100 : 200\n')

    def test_aws_module_limits_both_servers(self):
        ecs = read(TF / "modules/aws/main.tf").split('resource "aws_ecs_service"')[1]
        self.assertRegex(ecs, r"condition\s*= var.desired_count == 1\b")

    def test_service_waits_for_secret_contents(self):
        for target, service, version in (
            ("aws", "aws_ecs_service", "aws_secretsmanager_secret_version"),
            ("gcp", "google_cloud_run_v2_service", "google_secret_manager_secret_version"),
        ):
            with self.subTest(target=target):
                module = read(TF / f"modules/{target}/main.tf")
                body = module.split(f'resource "{service}"')[1].split('\n}')[0]
                dependencies = re.search(r"depends_on\s*=\s*\[([^]]+)\]", body)[1]
                self.assertIn(f"{version}.auth_token", dependencies)

    def test_service_account_length(self):
        module = read(TF / "modules/gcp/main.tf")
        limit = int(re.search(r'account_id\s*= "\$\{substr\(var.name, 0, (\d+)\)\}-sa"', module)[1])
        self.assertLessEqual(len("a" * limit + "-sa"), 30)

    def test_a_volume_belongs_to_one_pod(self):
        chart = read(CHART / "templates/deployment.yaml")
        self.assertRegex(chart, r"{{- if .Values.persistence.enabled }}"
                                r"\s+(?:#[^\n]*\s+)?strategy:\s+type: Recreate")

    def test_durable_sparql_example(self):
        guide = read(DEPLOY / "helm/README.md")
        samples = [yaml.safe_load(s) for s in re.findall(r"```yaml\n(.*?)```", guide, re.S)]
        self.assertIn({"persistence": {"enabled": True},
                       "sparqServer": {"extraArgs": ["--persist", "/data/store"]}}, samples)

    def test_zero_limits_reach_the_server(self):
        template = read(CHART / "templates/deployment.yaml")
        for field, env in (("maxBodyBytes", "MAX_BODY_BYTES"), ("maxConcurrent", "MAX_CONCURRENT"),
                           ("queryTimeout", "QUERY_TIMEOUT")):
            with self.subTest(field=field):
                self.assertIn(f'if and (ne .Values.sparqServer.{field} nil) '
                              f'(ne (toString .Values.sparqServer.{field}) "")', template)
                self.assertIn(f'name: SPARQ_{env}\n              value: '
                              f'{{{{ include "sparq.wholeNumber" .Values.sparqServer.{field} | quote }}}}', template)

    def test_yaml_names_are_strings(self):
        for path in (CHART / "templates").iterdir():
            for line in read(path).splitlines():
                if re.match(r'\s*(name|namespace|app.kubernetes.io/(name|instance)): {{.*}}$', line):
                    with self.subTest(path=path, field=line):
                        value = json.dumps("on") if "| quote" in line else "on"
                        self.assertEqual(yaml.safe_load(re.sub(r"{{.*}}", value, line)).popitem()[1], "on")

    def test_forward_in_install_namespace(self):
        notes = read(CHART / "templates/NOTES.txt")
        self.assertIn("kubectl port-forward -n {{ .Release.Namespace }} svc/", notes)

    def test_cloud_run_prerequisites_enable_account_creation(self):
        guide = read(DEPLOY / "gcp/README.md")
        commands = re.findall(r"gcloud services enable run[^\n]*", guide)
        self.assertEqual(len(commands), 2)
        for command in commands:
            self.assertIn("iam.googleapis.com", command)

    def test_cloud_run_issuer_is_literal(self):
        guide = read(DEPLOY / "gcp/README.md")
        section = guide.rsplit("trap 'rm -f \"${RENDERED}\"' EXIT\n", 1)[1]
        render, marker, _ = section.partition("gcloud run services replace")
        self.assertTrue(marker)
        self.assertNotIn("gcloud ", render)
        issuer = 'https://issuer.example/a&b|"test user"'
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / "service.yaml"
            subprocess.run(["bash", "-ec", render], cwd=ROOT, check=True,
                           env=dict(PATH=os.environ["PATH"], PYTHONDONTWRITEBYTECODE="1",
                                    RENDERED=str(output), PROJECT_ID="my-project",
                                    PROJECT_NUMBER="123", REGION="us-central1", TRUSTED_ISSUER=issuer))
            container, = yaml.safe_load(read(output))["spec"]["template"]["spec"]["containers"]
        env = {e["name"]: e["value"] for e in container["env"]}
        self.assertEqual(env["SOLID_SERVER_TRUSTED_ISSUER"], issuer)
        self.assertEqual(env["SOLID_SERVER_BASE_URL"], "https://sparq-lws-123.us-central1.run.app")

    def test_guide_matches_cloud_run_secret_version(self):
        spec = yaml.safe_load(read(DEPLOY / "gcp/sparq-server.yaml"))
        container, = spec["spec"]["template"]["spec"]["containers"]
        token = next(e for e in container["env"] if e["name"] == "SPARQ_AUTH_TOKEN")
        version = token["valueFrom"]["secretKeyRef"]["key"]
        self.assertIn(f"gcloud secrets versions access {version} ", read(DEPLOY / "gcp/README.md"))

    def test_service_name_for_numeric_release(self):
        helpers = read(CHART / "templates/_helpers.tpl")
        body = helpers.split('define "sparq.serviceName"')[-1].split("{{- end")[0]
        self.assertIn('regexMatch "^[0-9]"', body)
        self.assertIn('replace "." "-"', body)
        for file in ("service.yaml", "ingress.yaml", "NOTES.txt"):
            self.assertIn('include "sparq.serviceName"', read(CHART / "templates" / file))

    def test_aws_commands_from_repository_root(self):
        guide = read(DEPLOY / "aws/README.md")
        paths = re.findall(r"--template-body file://(\S+)", guide)
        self.assertEqual(len(paths), 2)
        for path in paths:
            with self.subTest(path=path):
                self.assertTrue((ROOT / path).is_file(), path)
        for snippet in re.findall(r"```bash\n(.*?)```", guide, re.S):
            if "create-stack" in snippet:
                with self.subTest(command=snippet):
                    subprocess.run(["bash", "-n"], input=snippet, text=True, check=True)
                    self.assertNotIn("ParameterValue=arn:aws:", snippet)
        self.assertNotIn(" https://<your-domain>/sparql", guide)


if __name__ == "__main__":
    unittest.main()
