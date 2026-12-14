"""Entry point for the three bounded assurance experiments."""

import argparse
import importlib
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

import common


def main():
    if not __debug__:
        raise SystemExit("Python assertions are required. Run without -O or PYTHONOPTIMIZE.")
    parser = argparse.ArgumentParser(description=__doc__)
    groups = parser.add_subparsers(dest="experiment", required=True)
    for name in ("checks", "generated", "w3c"):
        group = groups.add_parser(name)
        group.add_argument("--out", type=Path, help="new or empty directory for JSONL results")
        modes = group.add_mutually_exclusive_group()
        modes.add_argument("--smoke", action="store_true")
        if name == "checks":
            modes.add_argument(
                "--wiring",
                action="store_true",
                help="check all generated mains and wiring controls without Nargo",
            )
            modes.add_argument(
                "--agreement", type=Path, metavar="CRS", help="compare ASK compilers using a local CRS"
            )
        if name == "generated":
            group.add_argument("--jena", type=Path, help="optional Apache Jena distribution")
        if name == "w3c":
            group.add_argument("--rdf-tests", type=Path, default=common.ROOT / "tests/w3c/rdf-tests")
            modes.add_argument("--corpus", action="store_true")
            modes.add_argument("--payments", action="store_true")
            group.add_argument(
                "--guest", type=Path, help="directory of pinned V6 observations for --payments"
            )
    guest = groups.add_parser("observe", help="export archived guest observations for w3c --payments")
    for path in ("image", "pin", "out"):
        guest.add_argument("--" + path, required=True, type=Path)
    args = parser.parse_args()
    if getattr(args, "guest", None) and not args.payments:
        parser.error("--guest requires --payments")
    if args.experiment != "observe" and not getattr(args, "wiring", False):
        version = subprocess.check_output(["nargo", "--version"], text=True).splitlines()[0]
        if version != "nargo version = 1.0.0-beta.21":
            parser.error(f"unexpected toolchain {version}")
    with TemporaryDirectory(prefix="query-assurance-") as tmp:
        common.WORK = Path(tmp)
        common.OUT = (args.out or common.WORK / "reports").resolve()
        common.OUT.mkdir(exist_ok=True, parents=True)
        if any(common.OUT.iterdir()):
            parser.error("--out must be empty")
        module = "w3c.observe" if args.experiment == "observe" else args.experiment + ".experiment"
        experiment = importlib.import_module(module)
        experiment.run(args)


if __name__ == "__main__":
    main()
