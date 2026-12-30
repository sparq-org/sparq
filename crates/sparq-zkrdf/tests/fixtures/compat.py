"""Exchange fresh ASK proofs with the original verifier. Run from the repository root.

Requires a checkout with the published revision. Pass --release to use release
dependencies. Both implementations are compiled in a temporary directory.
"""

import json
from pathlib import Path
import subprocess
import sys
import tempfile

PUBLISHED = "2c349fdfc"
CRATE = Path("crates/sparq-zkrdf")
FIXTURES = Path(__file__).resolve().parent


def run(*args, **options):
    subprocess.run(args, check=True, **options)


def dependencies(manifest):
    selection = ["--manifest-path", manifest, "--locked"]
    records = subprocess.check_output(
        ["cargo", "test", *selection, "-p", "sparq-zkrdf", "--lib", "--no-run",
         "--message-format=json-render-diagnostics", *sys.argv[1:]], text=True,
    )
    libs = {
        msg["package_id"]: Path(filename)
        for msg in map(json.loads, records.splitlines())
        for filename in msg.get("filenames", []) if filename.endswith(".rlib")
    }
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", *selection, "--format-version=1"], text=True,
    ))
    package = next(p["id"] for p in metadata["packages"] if p["name"] == "sparq-zkrdf")
    node = next(n for n in metadata["resolve"]["nodes"] if n["id"] == package)
    externs = {dep["name"]: libs[dep["pkg"]] for dep in node["deps"] if dep["pkg"] in libs}
    args = ["rustc", "--edition=2021", "-L", f"dependency={externs['sparq_core'].parent}"]
    for name, library in externs.items():
        args.extend(["--extern", f"{name}={library}"])
    return args


def build(args, root, version, src):
    lib = root / f"lib{version}.rlib"
    run(*args, "--crate-type=rlib", "--crate-name=sparq_zkrdf", src / "lib.rs", "-o", lib)
    run(*args, "--extern", f"sparq_zkrdf={lib}", "--cfg", f"issuer_{version}",
        FIXTURES / "issue.rs", "-o", root / version)
    return root / version


def main():
    run("sha256sum", "--check", "fixtures/SHA256SUMS", cwd=FIXTURES.parent)
    with tempfile.TemporaryDirectory() as dirname:
        root = Path(dirname)
        src = CRATE / "src"
        # The published source needs its own locked curve and digest APIs.
        with subprocess.Popen(
            ["git", "archive", PUBLISHED, "Cargo.toml", "Cargo.lock", "crates", "vendor"],
            stdout=subprocess.PIPE,
        ) as archive:
            run("tar", "xf", "-", "-C", root, stdin=archive.stdout)
            if archive.wait():
                raise subprocess.CalledProcessError(archive.returncode, archive.args)
        original = build(dependencies(root / "Cargo.toml"), root, PUBLISHED, root / src)
        current = build(dependencies("Cargo.toml"), root, "current", src)
        for verifier in [original, current]:
            run(verifier, "archive", cwd=FIXTURES.parent)
        for issuer, verifier in [(current, original), (original, current)]:
            print(f"{verifier.name} verifies {issuer.name}", flush=True)
            work = root / f"from-{issuer.name}"
            work.mkdir()
            run(issuer, cwd=work)
            run(issuer, "verify", cwd=work)
            run(verifier, "verify", cwd=work)


if __name__ == "__main__":
    main()
