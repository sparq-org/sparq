"""The workspace version and whether it is already tagged on the remote.

Two scripts need the same answer and must not disagree about it: the answer-receipt pin
decides whether to enforce from it, and the release gate exits early from it. An unreadable
manifest or an unreadable tag list raises, so neither caller can read "could not tell" as
"not tagged".
"""
from __future__ import annotations

import json
from pathlib import Path
import subprocess
import tomllib

ROOT = Path(__file__).resolve().parents[2]


class Unreadable(RuntimeError):
    """Something needed here could not be read. Every caller must fail closed on it."""


def workspace_version(root: Path | None = None) -> str:
    """`[workspace.package].version` from the root manifest."""
    manifest = (root or ROOT) / "Cargo.toml"
    try:
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise Unreadable(f"{manifest}: {exc}") from exc
    version = data.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str) or not version:
        raise Unreadable(f"{manifest}: no [workspace.package].version")
    return version


def release_tag_exists(repository: str, version: str, run=None) -> bool:
    """Is there an exact `refs/tags/v<version>` on the remote?"""
    if not repository:
        raise Unreadable("no repository name, so the tag list cannot be read")
    wanted = f"refs/tags/v{version}"
    runner = run or (lambda argv: subprocess.run(
        argv, check=True, stdout=subprocess.PIPE, text=True).stdout)
    try:
        # matching-refs answers a PREFIX, so `v0.1.1` also returns `v0.1.10`.
        # Compare the whole ref: a prefix hit is not this version's tag.
        raw = runner(["gh", "api", f"repos/{repository}/git/matching-refs/tags/v{version}"])
        refs = json.loads(raw)
    except (subprocess.CalledProcessError, json.JSONDecodeError, OSError) as exc:
        raise Unreadable(f"could not read the remote tag list: {exc}") from exc
    if not isinstance(refs, list):
        raise Unreadable(f"unexpected answer for the tag list: {refs!r}")
    return any(isinstance(r, dict) and r.get("ref") == wanted for r in refs)
