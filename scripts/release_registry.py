#!/usr/bin/env python3
"""Select changed packages at setup and verify each upload at the registry boundary.

Registry clients perform GETs only. The workflow retains the OIDC upload steps.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

import tomllib

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_content as content
from lib import bot_issues
from lib.release_files import ROOT, formatted, guard, load_json
from lib.release_provenance import (
    MissingProof,
    distributions,
    npm_project,
    npm_proof,
    pypi_missing,
    pypi_project,
    pypi_proof,
    require,
)
from release_prepare import VERSION, semver

NPM = {
    "npm": "js",
    "solid_server": "packages/solid-server",
    "eyereasoner_compat": "packages/eyereasoner-compat",
}
EDGES = ("dependencies", "peerDependencies", "optionalDependencies")
RELEASE = re.compile(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?")


@dataclass(frozen=True)
class Choice:
    publish: bool
    version: str
    reason: str


def flag(env, name):
    require(env[name] in ("true", "false"), f"missing or invalid {name}")
    return env[name] == "true"


def output(**values):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        for key, value in values.items():
            value = str(value).lower() if isinstance(value, bool) else str(value)
            require("\n" not in value and "\r" not in value, f"invalid output {key}")
            print(f"{key}={value}", file=stream)


def summary(lines):
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
        for line in lines:
            print(line)
            print(line, file=stream)


def compare(repo, product, target, latest, force=False):
    if latest is None:
        return Choice(True, target, "first publication")
    require(RELEASE.fullmatch(latest), f"invalid registry version of {product}")
    if force:
        return Choice(True, target, "publish_unchanged selected")
    try:
        here = content.fingerprints(repo, "HEAD")[product]
        old = content.fingerprints(repo, "refs/tags/v" + latest).get(product)
    except (ValueError, KeyError, TypeError, OSError, guard.GuardRefusal, subprocess.CalledProcessError):
        return Choice(True, target, f"unknown inputs or missing v{latest} tag")
    if not old or not here.value or not old.value:
        return Choice(True, target, f"unknown build inputs at this tag or v{latest}")
    if here.differs(old):
        return Choice(True, target, f"shipped content changed since v{latest}")
    return Choice(False, latest, f"shipped content unchanged since v{latest}")


def choose_npm(repo, name, version, sha, force=False, product=None):
    project = npm_project(name)
    if project is None:
        return Choice(True, version, "first publication")
    versions = project["versions"]
    if version in versions:
        npm_proof(versions[version], name, version, sha)
        return Choice(False, version, "already published with provenance")
    latest = project["dist-tags"]["latest"]
    choice = compare(repo, product or name, version, latest, force)
    if not choice.publish:
        npm_proof(versions[latest], name, latest)
    return choice


def choose_pypi(repo, name, version, force=False):
    # A version on PyPI can mean just one wheel. Always build the file list
    # and verify hashes at the upload boundary, including on a whole-run retry.
    if pypi_project(name, version) is not None:
        return Choice(True, version, "check individual files and finish any partial upload")
    project = pypi_project(name)
    latest = project["info"]["version"] if project else None
    require(latest != version, "PyPI returned contradictory version and project records")
    choice = compare(repo, name, version, latest, force)
    if not choice.publish:
        for row in project["urls"]:
            pypi_proof(name, latest, row["filename"], row["digests"]["sha256"])
    return choice


def python_name(repo):
    return tomllib.loads((repo / "crates/sparq-py/pyproject.toml").read_text())["project"]["name"]


def pin_siblings(package, versions):
    """Edit only a disposable publish checkout, after the workspace install."""
    for category in EDGES:
        for name in package.get(category, {}).keys() & versions.keys():
            require(RELEASE.fullmatch(versions[name]), "invalid sibling version")
            package[category][name] = versions[name]


def plan(repo, version, env):
    force = flag(env, "PUBLISH_UNCHANGED")
    decisions, names = {}, {}
    packages = {
        key: load_json((repo / directory / "package.json").read_bytes()) for key, directory in NPM.items()
    }
    for key, package in packages.items():
        name = package["name"]
        require(re.fullmatch("@sparq-org/[a-z0-9-]+", name), "unexpected package name")
        if flag(env, "PUBLISH_" + key.upper()):
            decisions[key] = choose_npm(repo, name, version, env["GITHUB_SHA"], force)
            names[key] = name
    if flag(env, "PUBLISH_PYPI"):
        names["pypi"] = python_name(repo)
        decisions["pypi"] = choose_pypi(repo, names["pypi"], version, force)

    versions = {names[k]: d.version for k, d in decisions.items() if k in NPM}
    # A manual subset may omit a sibling entirely. Never pin its unpublished
    # workspace version. Read that sibling's own latest published version.
    public = {p["name"] for p in packages.values()}
    for key in decisions.keys() & packages.keys():
        for category in EDGES:
            for dep in packages[key].get(category, {}).keys() & (public - versions.keys()):
                project = npm_project(dep)
                require(project, f"no published sibling {dep}")
                latest = project["dist-tags"]["latest"]
                npm_proof(project["versions"][latest], dep, latest)
                versions[dep] = latest

    if flag(env, "PUBLISH_SOLID_SERVER_NATIVE"):
        pinned = load_json((Path(env["RUNNER_TEMP"]) / "native-host.json").read_bytes())
        native = pinned["optionalDependencies"]
        require(native, "no native platform packages")
        for name in native:
            require(
                re.fullmatch(re.escape(packages["solid_server"]["name"]) + "-native-[a-z0-9-]+", name),
                "unexpected native package name",
            )
            key = name.split("/")[-1]
            names[key] = name
            decisions[key] = choose_npm(repo, name, version, env["GITHUB_SHA"], force, content.CLI)
            versions[name] = decisions[key].version
        # Native platform pins are added at publish time, outside the source manifest.
        host = decisions.get("solid_server")
        if host and not host.publish and host.version != version:
            released = npm_project(names["solid_server"])["versions"][host.version]
            pins = {n: versions[n] for n in native}
            if pins != released.get("optionalDependencies", {}):
                decisions["solid_server"] = Choice(True, version, "native sibling pins changed")
                versions[names["solid_server"]] = version

    lines = ["### Registry decisions", ""]
    for key in [*NPM, "pypi", *sorted(decisions.keys() - NPM.keys() - {"pypi"})]:
        if key in decisions:
            choice = decisions[key]
            require(RELEASE.fullmatch(choice.version), "invalid registry version")
            action = "publish or verify" if choice.publish else "keep"
            lines.append(f"- `{names[key]}` — {action} v{choice.version} ({choice.reason})")
        else:
            lines.append(f"- {key} — not selected")
    summary(lines)
    results = {names[k]: choice.version for k, choice in decisions.items()}
    output(
        **{k: k in decisions and decisions[k].publish for k in [*NPM, "pypi"]},
        versions=json.dumps(versions, sort_keys=True),
        results=json.dumps(results, sort_keys=True),
    )


def latest_image(rows):
    versions = set()
    for row in rows:
        tags = row["metadata"]["container"]["tags"]
        require(
            isinstance(tags, list) and all(isinstance(tag, str) and tag for tag in tags),
            "invalid GHCR tag list",
        )
        versions.update(tag for tag in tags if VERSION.fullmatch(tag))
    return max(versions, key=semver, default=None)


def image(repo, version, env):
    pages = load_json(
        bot_issues.gh(
            "api",
            "--paginate",
            "--slurp",
            "orgs/sparq-org/packages/container/sparq-server/versions?per_page=100",
        )
    )
    require(
        isinstance(pages, list) and pages and all(isinstance(p, list) for p in pages),
        "incomplete GHCR listing",
    )
    latest = latest_image(row for page in pages for row in page)
    choice = compare(repo, content.IMAGE, version, latest)
    if env["GITHUB_EVENT_NAME"] == "workflow_dispatch":
        # Preserve the manual dev- namespace. It never moves latest.
        tag = f"dev-v{version}" if choice.publish else choice.version
    else:
        tag = choice.version
    line = f"`{content.IMAGE}:{tag}` — {choice.reason}."
    summary([line])
    output(publish=choice.publish, note=line)


def wait_for(check):
    """Allow replication after a successful upload. Never hide an unreadable registry."""
    for attempt in range(20):
        try:
            if check():
                return
        except MissingProof:
            if attempt == 19:
                raise
        if attempt < 19:
            time.sleep(30)
    raise ValueError("publication did not become visible with provenance")


def npm(manifest, version, sha, versions, verify, native=False):
    package = load_json(manifest.read_bytes())
    name = package["name"]
    require(
        package["version"] == version and re.fullmatch("@sparq-org/[a-z0-9-]+", name),
        f"{manifest}: unexpected npm name or version",
    )
    resolved = versions[name]
    require(RELEASE.fullmatch(resolved) and (native or resolved == version), "unexpected version decision")

    def present():
        project = npm_project(name)
        if project is None or resolved not in project["versions"]:
            return False
        npm_proof(project["versions"][resolved], name, resolved, sha if resolved == version else None)
        return True

    if verify:
        wait_for(present)
        print(f"Verified {name}@{resolved}")
        return
    publish = not present()
    require(not publish or resolved == version, f"retained sibling {name}@{resolved} disappeared")
    if publish and not native:
        pin_siblings(package, versions)
        manifest.write_bytes(formatted(package))
    if native:
        print("publish" if publish else "skip")
    else:
        output(publish=publish)


def pypi(repo, directory, version, sha, verify):
    name = python_name(repo)
    files = distributions(directory, name, version, wheels=5)

    def missing():
        return pypi_missing(name, version, sha, files)

    if verify:
        wait_for(lambda: not missing())
        return
    remaining = missing()
    destination = directory.with_name("missing")
    destination.mkdir()
    for filename in sorted(remaining):
        shutil.copyfile(files[filename], destination / filename)
    output(publish=bool(remaining))


START = "<!-- release-train:registry -->"
END = "<!-- /release-train:registry -->"


def release_notes(body, version, results):
    """Update only the package changelog. Preserve results from manual subset retries."""
    require(body.count(START) == body.count(END) <= 1, "ambiguous package changelog")
    before, _, section = body.partition(START)
    table, _, after = section.partition(END)
    require(END not in before, "malformed package changelog")
    rows = dict(re.findall(r"^- `([@/\w.-]+)` — (?:published|retained) v([\w.+-]+)$", table, re.MULTILINE))
    rows.update(results)
    lines = [START, "### Package changelog", ""]
    for name, resolved in sorted(rows.items()):
        require(re.fullmatch(r"[@/\w.-]+", name) and RELEASE.fullmatch(resolved), "invalid package result")
        action = "published" if resolved == version else "retained"
        lines.append(f"- `{name}` — {action} v{resolved}")
    return before.rstrip() + "\n\n" + "\n".join(lines + [END]) + after


def report(version, results):
    tag = "v" + version
    release = bot_issues.api("releases/tags/" + tag)
    require(release["tag_name"] == tag and not release["draft"], "wrong or draft release")
    body = release_notes(release["body"], version, results)
    if body != release["body"]:
        saved = bot_issues.api(f"releases/{release['id']}", "PATCH", body=body)
        require(saved["body"] == body, "package changelog was not recorded")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("step", choices=("plan", "image", "npm", "native", "pypi", "report"))
    parser.add_argument("--manifest", default=Path("package.json"), type=Path)
    parser.add_argument("--verify", action="store_true")
    args = parser.parse_args(argv)
    try:
        env = os.environ
        version = env["GITHUB_REF"].removeprefix("refs/tags/v")
        sha = env["GITHUB_SHA"]
        require(
            env["GITHUB_REF"] == "refs/tags/v" + version
            and RELEASE.fullmatch(version)
            and re.fullmatch("[0-9a-f]{40}", sha),
            "not a release tag",
        )
        if args.step == "plan":
            plan(ROOT, version, env)
        elif args.step == "report":
            report(version, load_json(env["PACKAGE_RESULTS"]))
        elif args.step == "image":
            image(ROOT, version, env)
        elif args.step == "pypi":
            pypi(ROOT, ROOT / "dist", version, sha, args.verify)
        else:
            npm(
                args.manifest,
                version,
                sha,
                load_json(env["SIBLING_VERSIONS"]),
                args.verify,
                args.step == "native",
            )
    except (OSError, KeyError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Registry check failed: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
