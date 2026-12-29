"""Expand Cargo workspace member paths for checks that run without Cargo."""

from pathlib import Path


def workspace_members(root: Path, workspace: dict) -> list[str]:
    """Return manifest directories relative to root, in declaration/glob order."""
    patterns = workspace.get("members")
    excluded = workspace.get("exclude", [])
    for key, paths in (("members", patterns), ("exclude", excluded)):
        if not isinstance(paths, list) or not all(isinstance(p, str) and p for p in paths):
            raise ValueError(f"[workspace].{key} must be a list of paths")

    # Cargo excludes literal directory prefixes, except for explicitly named members.
    explicit = {root / p for p in patterns}
    prefixes = [root / p for p in excluded]
    members = {}
    for pattern in patterns:
        matches = sorted(root.glob(pattern))
        if not matches:
            raise ValueError(f"[workspace].members pattern {pattern!r} matched nothing")
        for path in matches:
            if not path.is_dir():
                continue
            if path not in explicit and any(path.is_relative_to(p) for p in prefixes):
                continue
            if not (path / "Cargo.toml").is_file():
                raise ValueError(f"workspace member {path} has no Cargo.toml")
            members[path.relative_to(root).as_posix()] = None
    if not members:
        raise ValueError("[workspace].members resolved to no crates")
    return list(members)
