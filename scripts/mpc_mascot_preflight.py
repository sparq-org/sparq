"""Unaudited MP-SPDZ tooling check for the separate process in
research/mpc-dishonest-majority-design.md. Never selects a sparq backend.

Run with a trusted MP-SPDZ checkout. Only --compile-sum executes upstream
Python. The standalone example takes one integer per player and opens their
sum. It has no RDF mapping, input validation, overflow policy or output
authorization. Never supply data. No party is started.

Read JSON on stdout and compiler diagnostics on stderr. Exit 0 means the
expected files are present and any requested compilation produced outputs.
Exit 1 means at least one check failed. A missing party executable still
allows a compiler-only check via the "sum" field. Neither exit status
authorizes query execution or fallback to another backend.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

PROGRAM = "sparq_sum"
SOURCE = """left = sint.get_input_from(0)
right = sint.get_input_from(1)
print_ln('sum=%s', (left + right).reveal())
"""


def inventory(root: Path) -> dict[str, bool]:
    """Report local files only. Presence says nothing about build compatibility."""
    party = root / "mascot-party.x"
    return {
        "compiler_files_present": all(
            (root / name).is_file() and os.access(root / name, os.R_OK)
            for name in ("compile.py", "Compiler/compilerLib.py")
        ),
        "mascot_executable_present": party.is_file() and os.access(party, os.X_OK),
    }


def compile_sum(root: Path) -> bool:
    """Fresh output paths prevent stale bytecode from satisfying the check."""
    with TemporaryDirectory() as directory:
        return compile_in(root, Path(directory))


def compile_in(root: Path, directory: Path) -> bool:
    """Compile in a caller-owned fresh directory, refusing existing Programs."""
    directory = directory.resolve()
    (directory / "Programs").mkdir()
    programs = Path(directory) / "Programs"
    for part in ("Source", "Schedules", "Bytecode", "Public-Input"):
        (programs / part).mkdir(parents=True)
    source = programs / "Source" / f"{PROGRAM}.mpc"
    source.write_text(SOURCE, encoding="ascii")
    # -F specifies usable bits, not a field modulus or a sparq encoding.
    subprocess.run(
        [sys.executable, "-B", str(root.resolve() / "compile.py"), "-F", "64", str(source)],
        cwd=directory,
        stdin=subprocess.DEVNULL,
        stdout=sys.stderr,
        timeout=60,
        check=True,
    )
    outputs = (
        programs / "Schedules" / f"{PROGRAM}.sch",
        programs / "Bytecode" / f"{PROGRAM}-0.bc",
    )
    return all(path.is_file() and path.stat().st_size > 0 for path in outputs)


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("root", type=Path, help="trusted MP-SPDZ checkout")
    parser.add_argument("--compile-sum", action="store_true", help="run upstream compiler")
    args = parser.parse_args()
    files = inventory(args.root)
    status = "not_requested"
    if args.compile_sum:
        status = "compiler_missing"
        if files["compiler_files_present"]:
            try:
                status = "compiled" if compile_sum(args.root) else "missing_output"
            except (subprocess.SubprocessError, OSError) as error:
                print(error, file=sys.stderr)
                status = "failed"
    # Even a successful compilation exercises only the generic arithmetic compiler.
    print(json.dumps({**files, "sum": status, "sparq_execution_supported": False}))
    return int(not all(files.values()) or (args.compile_sum and status != "compiled"))


if __name__ == "__main__":
    sys.exit(main())
