"""Shared package coverage rules for new crates and the full benchmark registry."""

from pathlib import Path
import tomllib


def package_info(manifest: Path, root: Path) -> tuple[str, bool]:
    package = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
    publish = package.get("publish", True)
    if publish == {"workspace": True}:
        workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]
        publish = workspace["package"]["publish"]
    return package["name"], publish is not False and publish != []


def registered_crates(registry: str, members: set[str] | None = None) -> tuple[set[str], list[str]]:
    """Return the packages with a live benchmark or a one-line exemption."""
    data = tomllib.loads(registry)
    covered = set()
    errors = []
    for suite in data.get("benchmark", []):
        crates = suite.get("crates", [])
        if not isinstance(crates, list) or not all(isinstance(c, str) for c in crates):
            errors.append(f"{suite['id']}: crates must be a list of package names")
            continue
        for name in crates:
            if members is not None and name not in members:
                errors.append(f"{suite['id']}: unknown workspace crate {name}")
            elif suite.get("id") and suite.get("status") == "ok":
                covered.add(name)

    for name, reason in data.get("crate_exemptions", {}).items():
        if members is not None and name not in members:
            errors.append(f"unknown exempt crate {name}")
        elif name in covered:
            errors.append(f"{name} is both measured and exempt")
        elif not isinstance(reason, str) or not reason.strip() or len(reason.splitlines()) != 1:
            errors.append(f"{name} needs a one-line exemption reason")
        else:
            covered.add(name)
    return covered, errors
