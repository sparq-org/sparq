"""Check affected packages against the reviewed lint inventory. Run at repository root."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

import ci_fast_scope
import ci_select
import side_checks

BASELINE = Path("ci/package-lints.json")
TOOLS = {"scripts/private_cfg.rs", "scripts/package_lints.py", "scripts/package_eslint.cjs", str(BASELINE),
         "scripts/tests/test_package_lints.py", ".github/workflows/docs-quality.yml",
         ".github/requirements/package-lints.txt", "ci/path-ownership.toml",
         "scripts/ci_select.py", "scripts/ci_fast_scope.py", "scripts/side_checks.py"}
JS = {".js", ".jsx", ".cjs", ".mjs", ".ts", ".tsx", ".mts", ".cts"}
PY = {".py", ".pyi"}
LICENSES = {"crates/sparq-n3js-wasm/LICENSE-N3.js", "packages/n3-compat/LICENSE-N3.js"}


def tracked():
    return side_checks.git("ls-files", "-z").rstrip("\0").split("\0")


def changes():
    event = os.environ["GITHUB_EVENT_NAME"]
    if event == "pull_request":
        plan = side_checks.make_plan()
        if not plan.everything:
            return set(plan.paths)
        # The docs planner also widens on unknown paths. Recover the precise
        # diff for those paths only after verifying this is the tested merge.
        commits = side_checks.git("rev-list", "--parents", "-n", "1", "HEAD").split()
        if len(commits) != 3 or commits[0] != (os.getenv("REFRESHED_MERGE") or os.getenv("GITHUB_SHA")):
            raise ValueError("cannot identify tested PR base")
        base = commits[1]
    elif event == "merge_group":
        base = os.environ["GROUP_BASE"]
        if not re.fullmatch("[0-9a-f]{40}", base) or side_checks.git("rev-parse", "HEAD").strip() != os.environ["GITHUB_SHA"]:
            raise ValueError("cannot identify tested merge group")
        # Both --plan and execution take this path. Depth two may not
        # reach the first commit of a multi-PR group. Never fetch a ref.
        try:
            side_checks.git("cat-file", "-e", f"{base}^{{commit}}")
        except side_checks.Unreadable:
            side_checks.git("fetch", "--no-tags", "--depth=1", "origin", base)
            side_checks.git("cat-file", "-e", f"{base}^{{commit}}")
    else:
        raise ValueError("use --all or --base locally")
    return diff(base)


def diff(base):
    return set(side_checks.git("diff", "--no-renames", "--name-only", "-z", base, "HEAD").split("\0")) - {""}


def owner(path, roots):
    return next((str(p) for p in Path(path).parents if str(p) in roots), ".")


def select(files, changed, ownership):
    """Return explicit manifests and files. Nested packages own their own sources."""
    roots = defaultdict(set)
    names = {}
    for path in files:
        p = Path(path)
        if p.name in {"Cargo.toml", "package.json", "pyproject.toml"}:
            directory = str(p.parent)
            roots[p.name].add(directory)
            if p.name == "Cargo.toml":
                data = tomllib.loads(p.read_text())
                if "package" in data:
                    names[directory] = data["package"]["name"]
    rust = roots["Cargo.toml"]
    js = roots["package.json"]
    py = roots["pyproject.toml"] | rust | (js - {"."})
    # Standalone Python tools share their first directory (e.g. scripts/tests
    # imports scripts). A benchmark or a proof tool owns its own subtree.
    for f in files:
        parts = Path(f).parts
        if Path(f).suffix in PY and len(parts) > 1:
            depth = 2 if parts[0] in {"bench", "proof-methods", "zk"} and len(parts) > 2 else 1
            if parts[0] not in {"crates", "packages", "gui", "js"}:
                py.add("/".join(parts[:depth]))
    full = changed is None or bool(changed & TOOLS)
    changed = changed or set()
    r, j, y = set(), set(), set()
    for path in changed:
        p = Path(path)
        if path in {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"} or path.startswith(".cargo/"):
            r.update(rust)
        readers = ci_fast_scope._attributed(path, names, ownership)
        r.update(d for d, name in names.items() if name in readers)
        directory = owner(path, rust)
        if directory != "." or p.suffix == ".rs":
            r.add(directory)
        if p.name == "Cargo.toml" and str(p.parent) not in rust:
            r.update(d for d in rust if d.startswith(str(p.parent) + "/"))
        if p.suffix in JS or p.name in {"package.json", "package-lock.json", "pnpm-lock.yaml",
                                        "yarn.lock"} or p.name.startswith(("tsconfig", "eslint.", ".eslint")):
            d = owner(path, js)
            j.add(d)
            if p.suffix not in JS or p.name.startswith(("eslint.", ".eslint")):
                j.update(k for k in js if d == "." or k.startswith(d + "/"))
        if p.suffix in PY or p.name in {"ruff.toml", ".ruff.toml", "pyproject.toml"}:
            d = owner(path, py)
            y.add(d)
            if p.suffix not in PY:
                y.update(k for k in py if d == "." or k.startswith(d + "/"))
    result = {"rust": [], "js": [], "py": []}
    for path in files:
        p = Path(path)
        if p.name == "Cargo.toml" and (full or str(p.parent) in r):
            result["rust"].append(path)
        if p.suffix in PY and (full or owner(path, py) in y):
            result["py"].append(path)
        if p.suffix in JS and (full or owner(path, js) in j):
            if path in LICENSES and p.read_text().startswith("# License\nThe MIT License"):
                continue
            result["js"].append(path)
    return result


def check_private_cfg(inputs):
    """Use a tool-only Cargo project, outside the product workspace."""
    if not inputs:
        return
    with tempfile.TemporaryDirectory(prefix="private-cfg-") as tmp:
        manifest = Path(tmp, "Cargo.toml")
        manifest.write_text("""
[workspace]
[package]
name = "check-private-cfg"
edition = "2021"
[[bin]]
name = "check-private-cfg"
path = "main.rs"
[dependencies]
proc-macro2 = { version = "=1.0.106", features = ["span-locations"] }
syn = { version = "=2.0.117", default-features = false, features = ["parsing"] }
unicode-ident = "=1.0.24"
""")
        Path(tmp, "main.rs").write_bytes(Path(__file__).with_name("private_cfg.rs").read_bytes())
        flags = ["--quiet", "--manifest-path", str(manifest)]
        subprocess.run(["cargo", "test", *flags], check=True)
        output = subprocess.check_output(["cargo", "run", "--locked", *flags],
                                         input="\0".join(inputs), text=True)
    paths = list(inputs)
    for row in output.splitlines():
        index, line, name = row.split()
        path = paths[int(index)]
        if name not in inputs[path]:
            raise ValueError(f"{path}:{line}: private cfg {name} outside its declaring crate")


def check_members(paths, files):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"]))
    members = set(meta["workspace_members"])
    dirs = {}
    for pkg in meta["packages"]:
        if pkg["id"] not in members:
            continue
        path = Path(pkg["manifest_path"]).relative_to(Path.cwd())
        data = tomllib.loads(path.read_text())
        if data.get("lints") != {"workspace": True}:
            raise ValueError(f"{path}: use [lints] workspace = true")
        dirs[str(path.parent)] = (pkg["name"], set(pkg["features"]))
    if len(dirs) != len(members):
        raise ValueError("incomplete workspace metadata")
    kani = {"sparq-core", "sparq-engine", "sparq-solid", "sparq-substrate",
            "sparq-vectors", "sparq-wac-oracle"}
    selected = {str(Path(p).parent) for p in paths}
    inputs = {}
    for f in files:
        if not f.endswith(".rs"):
            continue
        d = owner(f, dirs)
        if d not in dirs or d not in selected:
            continue
        name, features = dirs[d]
        allowed = set(features) & {"log", "earl-reporting"}
        if name in kani:
            allowed.add("kani")
        if name == "sparq-core":
            allowed.add("sparq_backing")
        if name == "sparq-canon":
            allowed.update({"log", "earl-reporting"})
        inputs[f] = allowed
    check_private_cfg(inputs)


def command(argv):
    run = subprocess.run(argv, capture_output=True, text=True)
    if run.returncode not in (0, 1) or run.stderr.strip():
        raise ValueError(f"{argv[0]} failed ({run.returncode}): {run.stderr or run.stdout}")
    return run.returncode, run.stdout


def findings(plan, files):
    if paths := plan["rust"]:
        check_members(paths, files)
        status, raw = command(["cargo-machete", "--json", *paths])
        rows = raw.splitlines()
        if len(rows) != len(paths):
            raise ValueError("cargo-machete did not report every manifest")
        found = False
        for path, row in zip(paths, rows):
            report = json.loads(row)
            if set(report) - {"crates"}:
                raise ValueError(row)
            for crate in report.get("crates", []):
                if crate["manifest_path"] != path:
                    raise ValueError(row)
                for dependency in crate["unused"]:
                    found = True
                    yield path, "unused-dependency", 0, 0, dependency
        if status != int(found):
            raise ValueError("cargo-machete status disagrees with results")
    if paths := plan["py"]:
        status, raw = command(["ruff", "check", "--no-cache", "--no-respect-gitignore",
                               "--output-format=json", "--", *paths])
        rows = json.loads(raw)
        if not isinstance(rows, list) or status != int(bool(rows)):
            raise ValueError("Ruff status disagrees with results")
        for item in rows:
            if item["code"] in (None, "invalid-syntax", "E902"):
                raise ValueError(str(item))
            yield (str(Path(item["filename"]).relative_to(Path.cwd())), item["code"],
                   item["location"]["row"], item["location"]["column"], item["message"])
    if paths := plan["js"]:
        output = subprocess.check_output(["node", "scripts/package_eslint.cjs"],
                                         input=json.dumps(paths), text=True)
        for row in output.splitlines():
            yield json.loads(row)


def key(rule, message, source):
    # Count duplicates, but do not encode absolute line numbers.
    # Ruff names the fully qualified unused import. An adjacent import in
    # the same statement can change without changing this diagnostic.
    if rule == "F401":
        source = ""
    if rule == "unused-dependency":
        return f"{rule} {message}"
    message = re.sub(r"line \d+", "line #", message)
    digest = hashlib.sha256((message + "\n" + source.strip()).encode()).hexdigest()[:20]
    return f"{rule} {digest}"


def compare(rows, previous):
    current = defaultdict(Counter)
    sources = {}
    errors = []
    for path, rule, line, column, message in rows:
        if line and path not in sources:
            sources[path] = Path(path).read_text().splitlines()
        identity = key(rule, message, sources[path][line - 1] if line else "")
        current[path][identity] += 1
        if current[path][identity] > previous.get(path, {}).get(identity, 0):
            errors.append(f"{path}:{line or 1}:{column or 1}: {rule} {message}")
    return current, errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--all", action="store_true")
    group.add_argument("--base")
    group.add_argument("--ci", action="store_true")
    parser.add_argument("--record", action="store_true")
    parser.add_argument("--plan", action="store_true")
    args = parser.parse_args()
    if args.record and not args.all:
        parser.error("--record requires --all")
    files = tracked()
    paths = None if args.all else changes() if args.ci else diff(args.base)
    plan = select(files, paths, ci_select.load_ownership_map("ci/path-ownership.toml"))
    print("Selected", {lang: len(paths) for lang, paths in plan.items()}, flush=True)
    if args.plan:
        if args.ci:
            with open(os.environ["GITHUB_OUTPUT"], "a") as output:
                for lang, selected in plan.items():
                    print(f"{lang}={str(bool(selected)).lower()}", file=output)
        else:
            print(json.dumps(plan))
        return 0
    previous = {} if args.record else json.loads(BASELINE.read_text())
    current, errors = compare(findings(plan, files), previous)
    print("Findings:", sum(sum(c.values()) for c in current.values()))
    if args.record:
        BASELINE.write_text(json.dumps(current, sort_keys=True, indent=2) + "\n")
        return 0
    for error in errors:
        print(error, file=sys.stderr)
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
