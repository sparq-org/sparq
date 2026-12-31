"""The benchmark registry: one reader for its files, and the crate coverage rules.

bench/benchmarks.d/ holds one TOML file per suite or small family, and
bench/dashboard/competitors.d/ holds the dashboard's comparison data the same way.
Nothing else in the repository parses these files, and no assembled copy is committed.

    python3 scripts/lib/bench_registry.py list           every suite, by category
    python3 scripts/lib/bench_registry.py invoke ID      the command of one suite
    python3 scripts/lib/bench_registry.py competitors    the comparison data as one JSON file
    python3 scripts/lib/bench_registry.py coverage       every crate and what measures it
"""

from __future__ import annotations

import argparse
import io
import json
import subprocess
import sys
import tarfile
from collections.abc import Iterable
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
REGISTRY = "bench/benchmarks.d"
COMPETITORS = "bench/dashboard/competitors.d"
#: The registry before it was split. Only a base commit can still have it.
OLD_REGISTRY = "bench/benchmarks.toml"

SUITE_FIELDS = frozenset({
    "id", "crates", "name", "category", "measures", "invoke", "source", "dataset",
    "quiet_box_sensitive", "pinning", "records_to", "status", "featured",
})
#: The comparison data that no single suite owns, and the file that holds it.
SHARED = "shared"
SHARED_FIELDS = ("schema_version", "gathered_at_utc", "gathered_by", "engines",
                 "oxigraph_compare_note")
SUITE_DATA_FIELDS = frozenset({"suite", "engines", "values", "references"})
SAME_BOX = ".same-box"


class RegistryError(ValueError):
    """The files break a rule. The message has one line per broken rule."""


def _toml(text: str) -> dict:
    # Imported here so that the site build, which needs only the JSON half, also runs
    # on a Python without tomllib.
    import tomllib

    return tomllib.loads(text)


def _read(directory: Path, suffix: str) -> dict[str, str]:
    """Name without suffix -> text, sorted by name. A stray file is an error, not a silent gap."""
    files, errors = {}, []
    for path in directory.iterdir():
        if path.name.startswith(".") or path.name == "README.md":
            continue
        if path.suffix != suffix:
            errors.append(f"{path.name}: only {suffix} files and README.md belong here")
            continue
        files[path.name[: -len(suffix)]] = path.read_text(encoding="utf-8")
    if errors:
        raise RegistryError("\n".join(sorted(errors)))
    return dict(sorted(files.items()))


# --------------------------------------------------------------------------- #
# The registry
# --------------------------------------------------------------------------- #
def load_registry(directory: Path = ROOT / REGISTRY) -> dict:
    """{"benchmark": [suite, ...], "crate_exemptions": {crate: reason}}, checked."""
    suites, exemptions, errors, seen = [], {}, [], {}
    for stem, text in _read(directory, ".toml").items():
        file = f"{stem}.toml"
        try:
            data = _toml(text)
        except ValueError as exc:
            errors.append(f"{file}: not valid TOML: {exc}")
            continue
        for key in sorted(data.keys() - {"benchmark", "crate_exemptions"}):
            errors.append(f"{file}: unknown table {key!r}")
        entries, exempt = data.get("benchmark", []), data.get("crate_exemptions", {})
        if (not isinstance(entries, list) or not isinstance(exempt, dict)
                or not all(isinstance(entry, dict) for entry in entries)):
            errors.append(f"{file}: use [[benchmark]] and [crate_exemptions]")
            continue
        if not entries and not exempt:
            errors.append(f"{file}: holds no [[benchmark]] and no [crate_exemptions]")
        for suite in entries:
            sid = suite.get("id")
            if not isinstance(sid, str) or not sid:
                errors.append(f"{file}: a suite has no id")
                continue
            for field in sorted(suite.keys() - SUITE_FIELDS):
                errors.append(f"{file}: {sid}: unknown field {field!r}")
            if sid != stem and not sid.startswith(f"{stem}-"):
                errors.append(f"{file}: {sid}: the id must be {stem!r} or start with '{stem}-'")
            if sid in seen:
                errors.append(f"{file}: duplicate id {sid!r}, also in {seen[sid]}")
            seen.setdefault(sid, file)
            suites.append(suite)
        for crate, reason in exempt.items():
            if crate != stem:
                errors.append(f"{file}: the exemption of {crate!r} belongs in {crate}.toml")
            exemptions[crate] = reason
    if errors:
        raise RegistryError("\n".join(errors))
    return {"benchmark": suites, "crate_exemptions": exemptions}


def suite_ids_at(ref: str, root: Path = ROOT) -> set[str]:
    """The suite ids at a commit, not checked: only what is new since then matters."""
    def git(*args: str) -> bytes:
        return subprocess.run(["git", *args], cwd=root, check=True, capture_output=True).stdout

    paths = git("ls-tree", "-r", "-z", "--name-only", ref, "--", REGISTRY, OLD_REGISTRY)
    names = [p for p in paths.decode().split("\0") if p.endswith(".toml")]
    if not names:
        return set()
    with tarfile.open(fileobj=io.BytesIO(git("archive", ref, "--", *names))) as tar:
        texts = [tar.extractfile(name).read().decode() for name in names]
    return {suite["id"] for text in texts for suite in _toml(text).get("benchmark", [])}


# --------------------------------------------------------------------------- #
# The dashboard's comparison data
# --------------------------------------------------------------------------- #
def _unique_keys(pairs: list[tuple[str, object]]) -> dict:
    """json keeps the last of two equal keys and says nothing. TOML refuses them."""
    out = dict(pairs)
    if len(out) != len(pairs):
        raise ValueError("a key is there twice")
    return out


def _same_box_order(suite: str) -> tuple[int, str]:
    """The order of the dashboard's tables: SP2Bench, WatDiv, then by name."""
    return (0 if "sp2b" in suite else 1 if "watdiv" in suite else 2), suite


def load_competitors(directory: Path = ROOT / COMPETITORS) -> dict:
    """The one object that the dashboard and the site read, checked."""
    errors, shared, same_box = [], {}, []
    engines, values, references = [], {}, []
    files = _read(directory, ".json")
    # The engines are the columns of the dashboard's tables. The shared ones come first.
    for stem in sorted(files, key=lambda s: (s != SHARED, s)):
        file = f"{stem}.json"
        try:
            data = json.loads(files[stem], object_pairs_hook=_unique_keys)
        except ValueError as exc:
            errors.append(f"{file}: not valid JSON: {exc}")
            continue
        if not isinstance(data, dict):
            errors.append(f"{file}: not a JSON object")
            continue
        if stem == SHARED:
            for field in sorted(set(SHARED_FIELDS) ^ data.keys()):
                errors.append(f"{file}: {'unknown' if field in data else 'missing'} field {field!r}")
            shared = data
            engines += data.get("engines", [])
            continue
        name = stem[: -len(SAME_BOX)] if stem.endswith(SAME_BOX) else stem
        if data.get("suite") != name:
            errors.append(f"{file}: its \"suite\" must be {name!r}, not {data.get('suite')!r}")
        if name != stem:
            same_box.append(data)
            continue
        for field in sorted(data.keys() - SUITE_DATA_FIELDS):
            errors.append(f"{file}: unknown field {field!r}")
        for metric in sorted(values.keys() & data.get("values", {}).keys()):
            errors.append(f"{file}: duplicate values for {metric!r}")
        engines += data.get("engines", [])
        values.update(data.get("values", {}))
        references += data.get("references", [])
    ids = [engine.get("id") for engine in engines]
    for engine in sorted({str(i) for i in ids if ids.count(i) > 1}):
        errors.append(f"duplicate engine id {engine!r}")
    if SHARED not in files:
        errors.append(f"{SHARED}.json is missing")
    if errors:
        raise RegistryError("\n".join(errors))
    same_box.sort(key=lambda entry: _same_box_order(entry["suite"]))
    return {**{field: shared[field] for field in SHARED_FIELDS}, "engines": engines,
            "values": values, "same_box_comparisons": same_box, "references": references}


# --------------------------------------------------------------------------- #
# Which crates are measured
# --------------------------------------------------------------------------- #
def package_info(manifest: Path, root: Path) -> tuple[str, bool]:
    package = _toml(manifest.read_text(encoding="utf-8"))["package"]
    publish = package.get("publish", True)
    if publish == {"workspace": True}:
        workspace = _toml((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
        publish = workspace["package"]["publish"]
    return package["name"], publish is not False and publish != []


def workspace_packages(root: Path = ROOT) -> set[str]:
    """The names of all workspace crates."""
    workspace = _toml((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
    paths = {p for pattern in workspace["members"] for p in root.glob(pattern)}
    for pattern in workspace.get("exclude", []):
        paths.difference_update(root.glob(pattern))
    return {package_info(p / "Cargo.toml", root)[0] for p in paths}


def registered_crates(registry: dict, members: set[str] | None = None) -> tuple[set[str], list[str]]:
    """Return the packages with a live benchmark or a one-line exemption."""
    covered = set()
    errors = []
    for suite in registry.get("benchmark", []):
        crates = suite.get("crates", [])
        if not isinstance(crates, list) or not all(isinstance(c, str) for c in crates):
            errors.append(f"{suite['id']}: crates must be a list of package names")
            continue
        for name in crates:
            if members is not None and name not in members:
                errors.append(f"{suite['id']}: unknown workspace crate {name}")
            elif suite.get("id") and suite.get("status") == "ok":
                covered.add(name)

    for name, reason in registry.get("crate_exemptions", {}).items():
        if members is not None and name not in members:
            errors.append(f"unknown exempt crate {name}")
        elif name in covered:
            errors.append(f"{name} is both measured and exempt")
        elif not isinstance(reason, str) or not reason.strip() or len(reason.splitlines()) != 1:
            errors.append(f"{name} needs a one-line exemption reason")
        else:
            covered.add(name)
    return covered, errors


def coverage_table(registry: dict, members: Iterable[str]) -> str:
    """A Markdown table: each crate with its live suites, or the reason why it has none."""
    rows = ["| crate | measured by |", "|---|---|"]
    for name in sorted(members):
        live = [f"`{suite['id']}`" for suite in registry["benchmark"]
                if suite.get("status") == "ok" and name in suite.get("crates", [])]
        reason = registry["crate_exemptions"].get(name, "**nothing, and no reason**")
        rows.append(f"| `{name}` | {', '.join(live) or reason} |")
    return "\n".join(rows)


# --------------------------------------------------------------------------- #
# Command line
# --------------------------------------------------------------------------- #
def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Read the benchmark registry.")
    sub = ap.add_subparsers(dest="command", required=True)
    sub.add_parser("list", help="every suite: category, id, status and name")
    sub.add_parser("invoke", help="the command of one suite").add_argument("id")
    sub.add_parser("competitors", help="the dashboard's comparison data as one JSON file")
    sub.add_parser("coverage", help="every crate and what measures it, as a Markdown table")
    args = ap.parse_args(argv)
    try:
        if args.command == "competitors":
            print(json.dumps(load_competitors(), indent=2))
            return 0
        registry = load_registry()
    except RegistryError as exc:
        print(exc, file=sys.stderr)
        return 1
    if args.command == "coverage":
        print(coverage_table(registry, workspace_packages()))
        return 0
    suites = registry["benchmark"]
    if args.command == "list":
        rows = [[suite.get(f, "") for f in ("category", "id", "status", "name")] for suite in suites]
        for category, sid, status, name in sorted(rows):
            print(f"{category:<12} {sid:<28} {status:<14} {name}")
        return 0
    for suite in suites:
        if suite["id"] == args.id:
            print(suite["invoke"])
            return 0
    print(f"no suite has the id {args.id!r}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
