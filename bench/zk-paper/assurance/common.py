"""Shared Cargo, temporary Noir workspace and beta.21 witness adapters."""

import gzip
import hashlib
import json
import re
import shutil
import subprocess
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parents[3]
WORK: Path | None = None
OUT: Path | None = None
CORE = Path("zk/noir-query/core/src")
LIBS = ("zk/noir-query/core", "zk/compose/compose_core", "zk/dual-leaf-v2")


def example(name, package="sparq-zk-query"):
    # Cargo reports the executable even with a custom target directory or target triple.
    output = subprocess.check_output(
        [
            "cargo",
            "build",
            "--locked",
            "--message-format=json-render-diagnostics",
            "-p",
            package,
            "--example",
            name,
        ],
        cwd=ROOT,
        text=True,
    )
    paths = [
        r["executable"]
        for r in map(json.loads, output.splitlines())
        if r.get("executable") and r["target"]["name"] == name
    ]
    (path,) = paths
    return Path(path)


def sha(s):
    return hashlib.sha256(s.encode() if isinstance(s, str) else s).hexdigest()


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def dump(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def read(path):
    return json.loads(path.read_bytes())


def record(name, obj):
    with (OUT / (name + ".jsonl")).open("a") as stream:
        print(dump(obj), file=stream)


def snapshot(name, rows):
    (OUT / (name + ".jsonl")).write_text("".join(dump(r) + "\n" for r in rows))


def workspace(files, edit=None):
    # `edit` is the name of a core source file and its replacement text.
    # Only reuse compilations within this invocation, keyed by every generated file
    # and any library edit. Never write through a symlink for a mutation.
    root = WORK / sha(dump([files, edit]))
    if not root.exists():
        for name, text in files.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        if edit is None:
            (root / "zk").symlink_to(ROOT / "zk", target_is_directory=True)
        else:
            for lib in LIBS:
                shutil.copytree(ROOT / lib, root / lib, ignore=shutil.ignore_patterns("target"))
            name, text = edit
            (root / CORE / name).write_text(text)
    return root


def words(ty, v):
    kind = ty["kind"]
    if kind == "array":
        assert len(v) == ty["length"]
        for item in v:
            yield from words(ty["type"], item)
    elif kind == "struct":
        assert set(v) == {f["name"] for f in ty["fields"]}
        for field in ty["fields"]:
            yield from words(field["type"], v[field["name"]])
    else:
        assert kind in ("boolean", "integer", "field")
        yield int(v, 0) if isinstance(v, str) else int(v)


def audit(abi, data, witness):
    """Compare every ABI input against the contiguous prefix of the witness map."""
    params = abi["parameters"]
    assert set(data) == {p["name"] for p in params}
    result = None
    n = 0
    with gzip.open(witness, "rb") as f:
        # MessagePack version 3, singleton stack, frame 0, integer -> bin32 map.
        assert f.read(5) == bytes.fromhex("0391919200")
        size = int.from_bytes(f.read({0xDE: 2, 0xDF: 4}[f.read(1)[0]]), "big")
        for p in params:
            start = n
            name = p["name"]
            for expected in words(p["type"], data[name]):
                marker = f.read(1)[0]
                key = (
                    marker
                    if marker < 128
                    else int.from_bytes(f.read({204: 1, 205: 2, 206: 4, 207: 8}[marker]), "big")
                )
                assert n < size and key == n and f.read(2) == b"\xc4\x20"
                assert f.read(32) == expected.to_bytes(32, "big"), (name, n)
                n += 1
            if name == "result":
                assert p["visibility"] == "public" and start < n
                result = [start, n]
        assert result
        # Check gzip integrity even when the input prefix is short.
        while f.read(1 << 20):
            pass
    return {"input_fields": n, "result_range": result}


def execute(root, pkg, text):
    """Run a fresh witness and distinguish a named assertion from tool failure."""
    path = root / pkg / "Prover.toml"
    path.write_text(text)
    witness = root / "target/assurance.gz"
    witness.unlink(missing_ok=True)
    run = subprocess.run(
        ["nargo", "execute", "--package", pkg, "assurance"],
        cwd=root,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=1200,
        check=False,
    )
    artifact = root / "target" / (pkg + ".json")
    log = re.sub(r"\x1b\[[0-9;]*m", "", run.stdout)
    match = re.search(r"(?m)^\s*(?:error: )?Assertion failed:\s*([^\n]+)", log)
    info = {"input_sha256": sha(text), "assertion": None}
    if run.returncode == 0 and witness.is_file():
        info.update(
            status="accepted",
            witness_sha256=digest(witness),
            **audit(read(artifact)["abi"], tomllib.loads(text), witness),
        )
    elif run.returncode == 1 and match and not witness.exists():
        info.update(
            status="assertion",
            assertion=match[1].strip(),
            location=re.findall(r"([a-zA-Z0-9_]+\.nr:\d+:\d+)", log),
        )
    else:
        raise RuntimeError(f"Nargo exit {run.returncode}\n{log[-3000:]}")
    assert path.read_text() == text
    return dict(info, artifact_sha256=digest(artifact))
