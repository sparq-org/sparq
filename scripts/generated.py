#!/usr/bin/env python3
"""Rebuild tracked outputs, or check the ones affected by a merge. See docs/generated.md."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
from fnmatch import fnmatchcase
import hashlib
import json
import os
import re
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

import ci_select
import side_checks
import wasm_bundle

ROOT = Path(__file__).resolve().parents[1]
QUERY = "js/zk-query"
ASSETS = f"{QUERY}/assets"
CLIENT = "packages/sparq-client"
CATALOGUE = f"{ASSETS}/catalogue.json"
SHUTTLE = "crates/sparq-shaclc"
N3 = "crates/sparq-reason"
TOOLS = ("scripts/generated.py", "scripts/side_checks.py", "scripts/ci_select.py", ".github/workflows/ci-fast.yml")
CARGO = ("Cargo.toml", "Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml")


@dataclass(frozen=True)
class Target:
    name: str
    inputs: tuple[str, ...]
    outputs: tuple[str, ...]
    commands: tuple[str, ...]
    check: str = ""

    @property
    def receipt(self):
        return f"ci/generated/{self.name}.json"

    def affected(self, paths):
        patterns = (*self.inputs, *self.outputs, *TOOLS, self.receipt)
        return any(matches(path, patterns) for path in paths)


def matches(path, patterns):
    return any(fnmatchcase(path, pattern) for pattern in patterns)


def sources(crate):
    # Reuse the workspace, patch and target dependency walk used by the actual bundle.
    for directory in wasm_bundle.closure(ROOT, crate):
        for suffix in ("Cargo.toml", "build.rs", "README.md", "src/*", ".cargo/*"):
            yield f"{directory}/{suffix}"


def noir_sources():
    """Follow local Nargo dependencies. Tagged libraries are pinned by snapshotSources."""
    todo = [ROOT / "zk/noir-query/core"]
    seen = set()
    while todo:
        directory = todo.pop().resolve()
        if directory in seen:
            continue
        seen.add(directory)
        prefix = directory.relative_to(ROOT).as_posix()
        for suffix in ("*.nr", "Nargo.toml", "LICENSE", "LICENSE-MIT", "LICENSE-APACHE",
                       "COPYING", "VENDOR-PROVENANCE.md"):
            yield f"{prefix}/{suffix}"
        manifest = tomllib.loads((directory / "Nargo.toml").read_text())
        for dep in manifest.get("dependencies", {}).values():
            if "path" in dep:
                todo.append(directory / dep["path"])


def targets():
    kb = "crates/sparq-kb/ingest"
    for name in ("agents-findings", "trust-graph-findings"):
        yield Target(name, (f"{kb}/yamlld_compile.py", f"{kb}/{name}.yaml.ld"),
                     (f"{kb}/{name}.ttl",),
                     (f"python3 {kb}/yamlld_compile.py {kb}/{name}.yaml.ld --quiet --out",), "file")
    yield Target("tree", ("scripts/tests/test_ingest_pkg.py", f"{kb}/ingest_pkg.py",
                          f"{kb}/tree_readers.py", f"{kb}/yamlld_compile.py"),
                 ("crates/sparq-kb/tests/golden/tree-fixture.ttl",),
                 ("python3 scripts/tests/test_ingest_pkg.py --update-golden",),
                 "python3 scripts/tests/test_ingest_pkg.py Fixture.test_golden")
    yield Target("labels", ("scripts/gen-metric-labels.py", "bench/*/queries*/*.rq",
                            "bench/shacl/shapes/*.ttl", "bench/deep-taxonomy/expected.tsv",
                            "bench/serialize/result-rows.tsv"),
                 ("bench/dashboard/metric-labels.json",),
                 ("python3 scripts/gen-metric-labels.py",), "python3 scripts/gen-metric-labels.py --check")
    yield Target("features", ("scripts/assemble-feature-matrix.py", ".github/feature-matrix.d/*.yml"),
                 ("scripts/tests/feature-matrix-legnames.golden.txt",),
                 ("python3 scripts/assemble-feature-matrix.py --names",), "stdout")
    yield Target("requirements", ("site/scripts/gen-vcq-requirements.py", "site/scripts/vcq_typst.py",
                                  "site/specs/zk*.typ"),
                 ("site/public/ns/vcq/requirements.json",),
                 ("python3 site/scripts/gen-vcq-requirements.py",),
                 "python3 site/scripts/gen-vcq-requirements.py --check")
    yield Target("shapes", ("site/scripts/gen-vcq-shape-tables.py", "site/public/ns/vcq/shapes.ttl",
                            "site/public/ns/vcq/vcq.ttl", "site/public/ns/vcq/v1.jsonld",
                            "crates/sparq-vc/tests/api-fixtures/contexts/credentials-v2.jsonld"),
                 ("site/specs/_generated/vcq-shapes.json",),
                 ("python3 site/scripts/gen-vcq-shape-tables.py",))
    yield Target("constraints", ("bench/zk-compose/scripts/constraint_pack.py",
                                 "crates/sparq-zk-compose/tests/gate_count_snapshot.json",
                                 "bench/zk-compose/gate_counts_latest.json"),
                 ("bench/zk-compose/constraint_counts.json", "bench/zk-compose/CONSTRAINT_COUNTS.md"),
                 ("python3 bench/zk-compose/scripts/constraint_pack.py --write",),
                 "python3 bench/zk-compose/scripts/constraint_pack.py --check")
    yield Target("site-catalog", ("bench/zk-compose/sparql_feature_catalog.json",
                                  "site/scripts/sync-zk-catalog.mjs"),
                 ("site/src/data/zk-sparql-catalog.generated.json",),
                 ("node site/scripts/sync-zk-catalog.mjs",), "copy")
    yield Target("parsers", ("scripts/regen-shuttle-parsers.sh", f"{SHUTTLE}/grammar/*",
                             f"{N3}/grammar/n3.shuttle"),
                 (f"{SHUTTLE}/src/provenance.rs", f"{SHUTTLE}/src/raw/shaclc12.rs",
                  f"{SHUTTLE}/src/raw/shaclc12ext.rs", f"{N3}/src/n3/generated/provenance.rs",
                  f"{N3}/src/n3/generated/raw.rs"), ("bash scripts/regen-shuttle-parsers.sh",))
    yield Target("scoreboard", (*CARGO, "crates/sparq-conformance-floors/Cargo.toml", "crates/sparq-conformance/Cargo.toml",
                                "crates/sparq-conformance/src/bin/scoreboard.rs",
                                "crates/sparq-conformance/src/scoreboard.rs",
                                "crates/sparq-conformance/src/floors/*", "crates/sparq-conformance-floors/src/*"),
                 ("bench/conformance-scoreboard.generated.json",),
                 ("cargo run --locked -j2 -p sparq-conformance --bin sparq-conformance-scoreboard -- "
                  "--report target/conformance-scoreboard.md --json bench/conformance-scoreboard.generated.json",))
    yield Target("forms", (*CARGO, *sources("sparq-forms"), "crates/sparq-forms/tests/golden.rs",
                           "crates/sparq-forms/tests/fixtures/*.ttl"),
                 ("crates/sparq-forms/tests/fixtures/*.golden.json",),
                 ("env UPDATE_GOLDENS=1 cargo test --locked -j2 -p sparq-forms --test golden",))
    yield Target("ages", (*CARGO, *sources("sparq-zk-compose"),
                          "crates/sparq-zk-compose/examples/site_age_operand_enc.rs"),
                 ("site/src/data/zk-age-operand-enc.generated.json",),
                 ("cargo run --locked -j2 -p sparq-zk-compose --example site_age_operand_enc",))
    yield Target("wasm", (*wasm_bundle.RECIPE, ".github/actions/wasm-bundle/*",
                          *sources("sparq-wasm"), "crates/sparq-wasm/npm.toml",
                          "js/package.json", "js/scripts/copy-wasm.mjs", f"{CLIENT}/package.json",
                          f"{CLIENT}/scripts/*-wasm-types.mjs"),
                 (f"{CLIENT}/src/generated/sparq_wasm.d.ts",),
                 ("python3 scripts/wasm_bundle.py build web",
                  f"node {CLIENT}/scripts/sync-wasm-types.mjs", f"node {CLIENT}/scripts/check-wasm-types.mjs"))
    yield Target("catalogue", (*CARGO, *sources("sparq-zk-query-wasm"), "scripts/wasm_bundle.py",
                               "scripts/catalogue_inputs.mjs", "js/zk-shared/*.mjs", "js/zk-shared/package-pins.json",
                               "js/zk-result/package*.json", f"{QUERY}/native.mjs",
                               f"{QUERY}/package*.json", *(f"{QUERY}/scripts/{script}.mjs" for script in (
                                   "build", "build-circuits", "crs-input", "sources", "cache", "artifact",
                                   "catalogue-lock", "catalogue-example")), f"{ASSETS}/*.pins.json",
                               *noir_sources()),
                 (CATALOGUE, f"{ASSETS}/*.vk.hex"),
                 (f"npm ci --ignore-scripts --prefix {QUERY}", f"node {QUERY}/scripts/build.mjs",
                  f"node {QUERY}/scripts/build-circuits.mjs --write-pins", "node scripts/catalogue_inputs.mjs"))


def files():
    raw = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"])
    return sorted(set(os.fsdecode(raw).split("\0")) - {""})


def input_bytes(path):
    if path.name != "Cargo.toml":
        return path.read_bytes()
    # Keep the ordered TOML data, including all feature, dependency and profile
    # settings. Lint inheritance and lint levels only change diagnostics.
    with path.open("rb") as stream:
        manifest = tomllib.load(stream)
    manifest.pop("lints", None)
    manifest.get("workspace", {}).pop("lints", None)
    return json.dumps(manifest, ensure_ascii=False).encode()


def digest(names, patterns):
    h = hashlib.sha256()
    for name in names:
        if matches(name, patterns) and Path(name).is_file():
            h.update(os.fsencode(name) + b"\0" + hashlib.sha256(input_bytes(Path(name))).digest())
    return h.hexdigest()


def fingerprint(target):
    names = files()
    for pattern in target.outputs:
        if not any(fnmatchcase(n, pattern) and Path(n).is_file() for n in names):
            raise ValueError(f"missing output {pattern}")
    if target.name == "catalogue":
        entries = json.loads(Path(CATALOGUE).read_bytes())["entries"]
        keys = {f"{ASSETS}/{e['vk']}" for e in entries}
        if not entries or keys != {n for n in names if matches(n, target.outputs[1:])}:
            raise ValueError("catalogue key inventory differs")
        for entry in entries:
            key = bytes.fromhex(Path(ASSETS, entry["vk"]).read_text())
            if hashlib.sha256(key).hexdigest() != entry["vkSha256"]:
                raise ValueError(f"key differs for {entry['vk']}")
    return json.dumps({"commands": target.commands, "inputs": digest(names, target.inputs),
                       "outputs": digest(names, target.outputs)}, indent=2) + "\n"


def require_receipt(target):
    """Replaying plans cannot establish an initial native output baseline."""
    message = "missing or invalid catalogue receipt: a full native rebuild is required"
    try:
        old = json.loads(Path(target.receipt).read_bytes())
    except (OSError, ValueError) as exc:
        raise ValueError(message) from exc
    if (not isinstance(old, dict) or set(old) != {"commands", "inputs", "outputs"}
            or old["commands"] != list(target.commands)
            or any(not isinstance(old[k], str) or not re.fullmatch("[0-9a-f]{64}", old[k])
                   for k in ("inputs", "outputs"))):
        raise ValueError(message)
    if old["outputs"] != digest(files(), target.outputs):
        raise ValueError("changed catalogue outputs need a full native rebuild")
    subprocess.run(["git", "diff", "--quiet", "HEAD", "--", ASSETS], check=True)
    return old["outputs"]


def run(target, write, replay=False):
    path = Path(target.outputs[0])
    if target.check in ("stdout", "copy", "file"):
        if target.check != "copy":
            cmd = target.commands[0].split()
            if target.check == "file":
                with tempfile.TemporaryDirectory() as tmp:
                    generated = Path(tmp, path.name)
                    subprocess.run([*cmd, generated], check=True)
                    expected = generated.read_bytes()
            else:
                expected = subprocess.check_output(cmd)
            if write:
                path.write_bytes(expected)
        else:
            expected = Path(target.inputs[0]).read_bytes()
            if write:
                subprocess.run(target.commands[0].split(), check=True)
        if path.read_bytes() != expected:
            raise ValueError(f"{path} differs from its source")
    elif target.check:
        if write:
            subprocess.run(target.commands[0].split(), check=True)
        subprocess.run(target.check.split(), check=True)
    elif write:
        if target.name == "scoreboard":
            Path("target").mkdir(exist_ok=True)
        receipt = Path(target.receipt)
        prior_outputs = require_receipt(target) if replay else None
        before = digest(files(), target.inputs)
        # The replay reconstructs the source bundle, host plans and build-input pins.
        # It can never repair a pin or run in place of CI's native validation.
        commands = target.commands[-1:] if replay else target.commands
        for command in commands:
            subprocess.run(command.split(), check=True)
        result = fingerprint(target)
        if replay and prior_outputs != json.loads(result)["outputs"]:
            raise ValueError("catalogue outputs changed during replay")
        if before != json.loads(result)["inputs"]:
            raise ValueError("inputs changed during generation")
        receipt.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(mode="w", dir=receipt.parent, delete=False) as out:
            out.write(result)
        Path(out.name).replace(receipt)
    else:
        expected = fingerprint(target)
        if Path(target.receipt).read_text() != expected:
            raise ValueError("generator, inputs or output changed")


def main():
    os.chdir(ROOT)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("write", "check"))
    parser.add_argument("names", nargs="*")
    parser.add_argument("--offline", action="store_true", help="refuse network-dependent writes")
    parser.add_argument("--ci", action="store_true", help="use the validated CI merge diff")
    parser.add_argument("--replay-plans", action="store_true",
                        help="reproduce catalogue inputs against unchanged native pins")
    parser.add_argument("--base", help="check only changes from this merge base to HEAD")
    args = parser.parse_args()
    registry = {t.name: t for t in targets()}
    if args.replay_plans and (args.action != "write" or args.names != ["catalogue"]):
        parser.error("--replay-plans requires write catalogue")
    if (args.ci or args.base) and (args.action != "check" or args.names or (args.ci and args.base)):
        parser.error("choose --ci or --base with check and no names")
    if set(args.names) - registry.keys():
        parser.error(f"choose from {', '.join(registry)}")
    selected = args.names or list(registry)
    offline = args.offline or any(os.getenv(key, "").lower() in ("true", "1", "yes", "on")
                                  for key in ("CARGO_NET_OFFLINE", "npm_config_offline", "NPM_CONFIG_OFFLINE"))
    if offline and args.action == "write" and set(selected) & {
        "parsers", "catalogue", "wasm", "forms", "ages", "scoreboard"
    }:
        parser.error("offline request: this write may fetch tools or tagged sources. Use check instead.")
    paths = None
    if args.ci:
        plan = side_checks.make_plan(ROOT)
        if plan.everything:
            print("generated: checking all because", plan.everything)
        else:
            paths = plan.paths
    elif args.base:
        paths = ci_select.git_changed_paths(args.base, "HEAD", str(ROOT))
    if paths is not None:
        selected = [name for name, t in registry.items() if t.affected(paths)]
    print("generated:", ", ".join(selected) or "no affected outputs", flush=True)
    failed = False
    for name in selected:
        try:
            run(registry[name], args.action == "write", args.replay_plans)
        except (OSError, ValueError, subprocess.CalledProcessError, KeyError) as exc:
            print(f"{name} ({', '.join(registry[name].outputs)}): {exc}\nRun python3 scripts/generated.py write {name}", file=sys.stderr)
            failed = True
            if args.action == "write":
                break
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
