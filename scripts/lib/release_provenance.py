"""Read public registries. Only a definitive absence permits a new upload."""

from __future__ import annotations

import base64
import hashlib
import re
import shutil
import tempfile
from pathlib import Path
from urllib.error import HTTPError
from urllib.parse import quote, unquote, urlsplit
from urllib.request import Request, urlopen

from lib import bot_issues
from lib.release_files import load_json

REPOSITORY = "sparq-org/sparq"
NPM = "https://registry.npmjs.org"
PYPI = "https://pypi.org"
SLSA = "https://slsa.dev/provenance/v1"
PUBLISH = "https://docs.pypi.org/attestations/publish/v1"


class MissingProof(ValueError):
    """A registry object exists but its provenance has not appeared."""


def require(value, reason):
    if not value:
        raise ValueError(reason)


def fetch(url):
    """Return None only for 404. Authentication, transport and parse errors propagate."""
    request = Request(url, headers={"User-Agent": "sparq-release", "Accept": "application/json"})
    try:
        with urlopen(request, timeout=30) as response:
            require(response.status == 200 and response.url == url, f"unexpected response from {url}")
            result = load_json(response.read())
            require(isinstance(result, dict), f"invalid registry document at {url}")
            return result
    except HTTPError as exc:
        if exc.code == 404 and exc.url == url:
            return None
        raise


def statement(encoded):
    return load_json(base64.b64decode(encoded, validate=True))


def npm_project(name):
    project = fetch(f"{NPM}/{quote(name, safe='@').replace('%2F', '%2f')}")
    if project is not None:
        require(
            project["name"] == name and isinstance(project["versions"], dict), f"invalid npm project {name}"
        )
        latest = project["dist-tags"]["latest"]
        require(
            isinstance(latest, str) and latest and latest in project["versions"],
            f"missing npm latest for {name}",
        )
    return project


def npm_proof(package, name, version, sha=None):
    """Require the registry's SLSA bundle for these exact bytes, workflow, tag and source."""
    require(package["name"] == name and package["version"] == version, "wrong npm version")
    dist = package["dist"]
    proof = dist.get("attestations")
    if not proof or proof.get("provenance", {}).get("predicateType") != SLSA:
        raise MissingProof(f"{name}@{version} exists without npm provenance")
    url = proof["url"]
    require(unquote(url) == f"{NPM}/-/npm/v1/attestations/{name}@{version}", "wrong npm attestation URL")
    evidence = fetch(url)
    integrity = dist["integrity"]
    require(integrity.startswith("sha512-"), "missing npm SHA-512")
    checksum = base64.b64decode(integrity[7:], validate=True)
    require(len(checksum) == 64, "invalid npm SHA-512")
    for attestation in (evidence or {}).get("attestations", []):
        if attestation["predicateType"] != SLSA:
            continue
        bundle = attestation["bundle"]
        envelope = bundle["dsseEnvelope"]
        require(bundle["verificationMaterial"] and envelope["signatures"], "unsigned npm provenance")
        data = statement(envelope["payload"])
        expected = {
            "name": f"pkg:npm/{quote(name, safe='/')}@{version}",
            "digest": {"sha512": checksum.hex()},
        }
        require(
            data["predicateType"] == SLSA and expected in data["subject"], "npm provenance subject mismatch"
        )
        definition = data["predicate"]["buildDefinition"]
        workflow = definition["externalParameters"]["workflow"]
        source, ref = f"https://github.com/{REPOSITORY}", f"refs/tags/v{version}"
        require(
            workflow["repository"] == source
            and workflow["path"] == ".github/workflows/publish.yml"
            and workflow["ref"] == ref,
            "wrong npm provenance workflow or tag",
        )
        if sha:
            require(
                any(
                    edge["uri"] == f"git+{source}@{ref}" and edge["digest"]["gitCommit"] == sha
                    for edge in definition["resolvedDependencies"]
                ),
                "wrong npm source commit",
            )
        return
    raise MissingProof(f"{name}@{version} has no SLSA bundle")


def pypi_project(name, version=None):
    suffix = f"/{version}" if version else ""
    project = fetch(f"{PYPI}/pypi/{name}{suffix}/json")
    if project is not None:
        info = project["info"]
        require(
            info["name"] == name
            and isinstance(info["version"], str)
            and info["version"]
            and (not version or info["version"] == version)
            and isinstance(project["urls"], list)
            and project["urls"],
            "invalid PyPI release",
        )
        seen = set()
        for row in project["urls"]:
            filename = row["filename"]
            require(
                isinstance(filename, str) and re.fullmatch(r"[\w.+-]+", filename), "invalid PyPI filename"
            )
            require(filename not in seen and row["yanked"] is False, "duplicate or yanked PyPI file")
            require(
                re.fullmatch("[a-f0-9]{64}", row["digests"]["sha256"]), f"{filename}: invalid registry digest"
            )
            seen.add(filename)
    return project


def pypi_proof(name, version, filename, checksum):
    evidence = fetch(f"{PYPI}/integrity/{name}/{version}/{quote(filename)}/provenance")
    for bundle in (evidence or {}).get("attestation_bundles", []):
        publisher = bundle["publisher"]
        if not (
            publisher["kind"] == "GitHub"
            and publisher["repository"] == REPOSITORY
            and publisher["workflow"] == "publish.yml"
            and publisher["environment"] == "pypi"
        ):
            continue
        for attestation in bundle["attestations"]:
            envelope = attestation["envelope"]
            data = statement(envelope["statement"])
            material = attestation["verification_material"]
            if (
                envelope["signature"]
                and material["certificate"]
                and material["transparency_entries"]
                and data["predicateType"] == PUBLISH
                and {"name": filename, "digest": {"sha256": checksum}} in data["subject"]
            ):
                return
    raise MissingProof(f"{filename} exists without matching PyPI publish provenance")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_original(url, filename, checksum, version, sha):
    """Byte-different rebuild: require an earlier build attestation at this exact tag."""
    location = urlsplit(url)
    require(
        location.scheme == "https"
        and location.netloc == "files.pythonhosted.org"
        and location.path.endswith("/" + filename),
        "unexpected PyPI file URL",
    )
    with tempfile.TemporaryDirectory() as tmp:
        original = Path(tmp) / filename
        with urlopen(url, timeout=90) as response, original.open("xb") as stream:
            require(response.status == 200 and response.url == url, "cannot retrieve original file")
            shutil.copyfileobj(response, stream)
        require(sha256(original) == checksum, f"{filename}: registry digest mismatch")
        bot_issues.gh(
            "attestation",
            "verify",
            str(original),
            "--repo",
            REPOSITORY,
            "--signer-workflow",
            f"{REPOSITORY}/.github/workflows/publish.yml",
            "--source-ref",
            f"refs/tags/v{version}",
            "--source-digest",
            sha,
        )


def pypi_missing(name, version, sha, files):
    """Verify every existing file before exposing any missing ones to the uploader."""
    project = pypi_project(name, version)
    existing = {row["filename"]: row for row in project["urls"]} if project else {}
    require(existing.keys() <= files.keys(), f"unexpected file(s) on PyPI: {existing.keys() - files.keys()}")
    for filename, row in existing.items():
        checksum = row["digests"]["sha256"]
        pypi_proof(name, version, filename, checksum)
        if sha256(files[filename]) != checksum:
            verify_original(row["url"], filename, checksum, version, sha)
        print(f"{filename} is already published with matching provenance")
    return files.keys() - existing.keys()


def distributions(directory, name, version, wheels):
    prefix = re.escape(name.replace("-", "_") + "-" + version)
    files = {}
    for path in directory.iterdir():
        require(
            path.is_file()
            and not path.is_symlink()
            and re.fullmatch(prefix + r"(?:-[\w.]+-[\w.]+-[\w.]+\.whl|\.tar\.gz)", path.name),
            f"unexpected distribution {path.name}",
        )
        files[path.name] = path
    require(
        len(files) == wheels + 1 and sum(n.endswith(".whl") for n in files) == wheels,
        "incomplete wheel or source distribution set",
    )
    return files
