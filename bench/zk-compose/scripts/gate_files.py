#!/usr/bin/env python3
# Builds every file that repeats a gate count from the one place where the counts are kept,
# crates/sparq-zk-compose/tests/gate_count_snapshot.json.
#
#   gate_files.py            write the files again
#   gate_files.py --check    fail if one of them is out of date, or if a file that names the
#                            snapshot is not built here
#   gate_files.py --measure  after an intended circuit change: count the gates again (needs
#                            nargo and bb), take the counts into the snapshot, write the files
#
# A new circuit first needs a row in the snapshot, with any number. --measure corrects it.
#
# The test `every_file_with_gate_counts_is_current` in
# crates/sparq-zk-compose/tests/gate_count.rs runs --check and --self-test. Only --measure
# needs the ZK toolchain.
#
# To add a file: build its text in `build`. The files with their own logic have their own
# module beside this one.

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import constraint_pack  # noqa: E402

ROOT = Path(__file__).resolve().parents[3]
COMMAND = "python3 bench/zk-compose/scripts/gate_files.py"

SNAPSHOT = "crates/sparq-zk-compose/tests/gate_count_snapshot.json"
LATEST = "bench/zk-compose/gate_counts_latest.json"

# Where files with gate counts are published. A data file in one of these folders that names
# the snapshot has to be built here, or say below what keeps it right.
PUBLISHED = ("bench/zk-compose", "site/src/data")
DATA_SUFFIXES = (".json", ".md")
KEPT_RIGHT_ELSEWHERE = {
    "bench/zk-compose/README.md": "prose about the files, without counts of its own",
    "site/src/data/paper-evidence.json": "scripts/verify-paper-evidence.py compares each value",
}


def build(snapshot: dict, latest: dict) -> dict[str, str]:
    """The text of every file, by its path from the root of the repository."""
    members: dict[str, int] = snapshot["members"]

    # The header (time and tool versions) stays that of the last measurement.
    latest = latest | {"benchmarks": {m: {"circuit_size": members[m]} for m in sorted(members)}}
    pack = constraint_pack.build_pack(snapshot, latest)

    return {
        LATEST: json.dumps(latest, indent=2) + "\n",
        "bench/zk-compose/constraint_counts.json": constraint_pack.render_json(pack),
        "bench/zk-compose/CONSTRAINT_COUNTS.md": constraint_pack.render_markdown(pack),
    }


def read(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def inputs() -> tuple[dict, dict]:
    return json.loads(read(SNAPSHOT)), json.loads(read(LATEST))


def not_built(names_snapshot: list[str], built: dict[str, str]) -> list[str]:
    return sorted(set(names_snapshot) - set(built) - set(KEPT_RIGHT_ELSEWHERE))


def files_naming_the_snapshot() -> list[str]:
    return [
        path.relative_to(ROOT).as_posix()
        for folder in PUBLISHED
        for path in (ROOT / folder).iterdir()
        if path.suffix in DATA_SUFFIXES
        and Path(SNAPSHOT).name in path.read_text(encoding="utf-8")
    ]


def check() -> int:
    built = build(*inputs())
    errors = [
        f"{path} is out of date. Run `{COMMAND}`"
        for path, text in built.items()
        if not (ROOT / path).exists() or read(path) != text
    ]
    errors += [
        f"{path} names the gate count snapshot, but {COMMAND.split('/')[-1]} does not build it. "
        "Build it there, or add it to KEPT_RIGHT_ELSEWHERE with what keeps it right"
        for path in not_built(files_naming_the_snapshot(), built)
    ]
    for error in errors:
        print(f"gate_files: {error}", file=sys.stderr)
    if not errors:
        print(f"gate_files: {len(built)} files agree with the snapshot")
    return 1 if errors else 0


def write() -> int:
    for path, text in build(*inputs()).items():
        if not (ROOT / path).exists() or read(path) != text:
            (ROOT / path).write_text(text, encoding="utf-8")
            print(f"gate_files: wrote {path}")
    return 0


def take_measurement(text: str, latest: dict) -> str:
    """Puts measured counts into the text of the snapshot and leaves the rest as it is."""
    new = {
        '  "bb_version_baselined": ': json.dumps(latest["bb_version"]),
        '  "nargo_version_baselined": ': json.dumps(latest["nargo_version"].split(" = ")[-1]),
    } | {
        f'    "{member}": ': str(row["circuit_size"]) for member, row in latest["benchmarks"].items()
    }
    for key, value in new.items():
        text, rows = re.subn(rf'(?m)^({re.escape(key)})("[^"]*"|\d+)', rf"\g<1>{value}", text)
        if rows != 1:
            raise SystemExit(f"{SNAPSHOT} has {rows} rows that start with {key.strip()}, not one")
    return text


def measure() -> int:
    out = subprocess.run(
        ["bash", str(ROOT / "bench/zk-compose/scripts/gate_counts.sh")],
        check=True, stdout=subprocess.PIPE, text=True,
    ).stdout
    latest = json.loads(out)
    before = json.loads(read(SNAPSHOT))["members"]
    (ROOT / SNAPSHOT).write_text(take_measurement(read(SNAPSHOT), latest), encoding="utf-8")
    (ROOT / LATEST).write_text(json.dumps(latest, indent=2) + "\n", encoding="utf-8")
    for member, row in latest["benchmarks"].items():
        if before[member] != row["circuit_size"]:
            print(f"gate_files: {member} {before[member]} -> {row['circuit_size']}")
    return write()


def self_test() -> int:
    """Shows that --check notices what it is there for."""
    snapshot, latest = inputs()
    built = build(snapshot, latest)

    # A new count has to reach every file.
    member = "holder_set_once_d4"
    measured = json.loads(json.dumps(latest))
    measured["benchmarks"][member]["circuit_size"] = 987654321
    changed = json.loads(take_measurement(read(SNAPSHOT), measured))
    assert changed == snapshot | {"members": snapshot["members"] | {member: 987654321}}
    for path, new in build(changed, latest).items():
        assert new != built[path], f"{path} does not follow the snapshot"
        assert re.search("987,?654,?321", new), f"{path} does not show the new count"

    # A new file with counts is reported until it is built here.
    new_file = "site/src/data/new.json"
    assert not_built([new_file, LATEST], built) == [new_file]
    print("gate_files: self-test passed")
    return 0


MODES = {(): write, ("--check",): check, ("--measure",): measure, ("--self-test",): self_test}

if __name__ == "__main__":
    mode = MODES.get(tuple(sys.argv[1:]))
    if mode is None:
        sys.exit(f"usage: {sys.argv[0]} [--check | --measure | --self-test]")
    sys.exit(mode())
