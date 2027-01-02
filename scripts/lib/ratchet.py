"""Shared mechanics for gates backed by a committed JSON baseline in bench/."""

import contextlib
import io
import json
import os
import tempfile
from enum import Enum


def baseline_path(script, filename):
    # A symlinked gate scans the invoking checkout, even if its library lives elsewhere.
    # Keep scripts/../bench in the path printed by perf-gate on bootstrap.
    scripts = os.path.dirname(os.path.abspath(script))
    return os.path.join(scripts, "..", "bench", filename)


def load(path):
    with open(path) as stream:
        return json.load(stream)


def existing_crates(path):
    """Only seeding can start with an absent crate baseline."""
    return load(path)["crates"] if os.path.exists(path) else {}


def write(path, doc, *, sort_keys=False):
    with open(path, "w") as stream:
        json.dump(doc, stream, indent=2, sort_keys=sort_keys)
        stream.write("\n")


class Direction(Enum):
    FLOOR = "--allow-lower"
    CEILING = "--allow-higher"

    def regressed(self, value, bound):
        return value < bound if self is FLOOR else value > bound

    def improved(self, value, bound):
        return value > bound if self is FLOOR else value < bound


FLOOR = Direction.FLOOR
CEILING = Direction.CEILING


class Seed:
    """Select monotonic bounds and collect the changes for the seed report."""

    def __init__(self, direction, allow_regression):
        self.direction = direction
        self.allow_regression = allow_regression
        self.new = []
        self.tightened = []
        self.relaxed = []
        self.kept = 0

    def choose(self, label, previous, proposed, *, detail="", is_new=None):
        # Presence tracks the existence of the crate itself. Other gates bootstrap
        # when a particular bound (such as the nightly floor) has no value yet.
        if is_new is None:
            is_new = previous is None
        if is_new:
            self.new.append(f"{label}={proposed}{detail}")
            return proposed
        change = f"{label} {previous}->{proposed}"
        if self.direction.improved(proposed, previous):
            self.tightened.append(change)
        elif self.allow_regression and self.direction.regressed(proposed, previous):
            if self.direction is CEILING:
                change += f" ({self.direction.value})"
            self.relaxed.append(change)
        else:
            self.kept += 1
            return previous
        return proposed

    def write(self, path, doc):
        write(path, doc, sort_keys=True)
        # The two CLI reports have different column widths and label order.
        if self.direction is FLOOR:
            unit, tighter, looser = "crates", "RAISED:", "LOWERED"
        else:
            unit, tighter, looser = "crate(s) total", "LOWERED:", "RAISED"
        width = len(tighter)
        print(f"seeded {path}: {len(doc['crates'])} {unit}")
        if self.new:
            print(f"  {'NEW:':<{width}} " + ", ".join(self.new))
        if self.tightened:
            print(f"  {tighter} " + ", ".join(self.tightened))
        if self.relaxed:
            print(f"  {looser} ({self.direction.value}): " + ", ".join(self.relaxed))
        if self.kept:
            print(f"  {'kept:':<{width}} {self.kept} unchanged")
        return 0


def missing_rows(baseline, measured):
    """Return missing baseline entries in report order. Zero is a measurement."""
    return {name: entry for name, entry in sorted(baseline.items()) if measured.get(name) is None}


def raise_walk_error(error):
    """Propagate directory read failures during a source census."""
    raise error


def crates_on_disk(crates_dir):
    return [name for name in sorted(os.listdir(crates_dir))
            if os.path.exists(os.path.join(crates_dir, name, "Cargo.toml"))]


def split_rows(baseline, measured, bound):
    """Read every bound, even on partial runs. Keep the bound for missing-row reports."""
    bounds = {name: bound(entry) for name, entry in baseline.items()}
    missing = missing_rows(bounds, measured)
    present = [(name, baseline[name], bounds[name], measured[name])
               for name in sorted(bounds.keys() - missing.keys())]
    return present, missing


def diagnostic(message, *, github=True):
    """Format a gate diagnostic, preserving plain output for the perf gate."""
    return f"::error::{message}" if github else message


def error(message, *, file=None, github=True):
    print(diagnostic(message, github=github), file=file)


def report_missing(missing, require_all, description):
    """Partial runs report absent rows but only fail when all rows are required."""
    if not require_all or not missing:
        return False
    error(f"{len(missing)} {description} (--require-all): {', '.join(missing)}")
    return True


def add_modes(parser, noun=None):
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--seed", action="store_true",
                       help=f"(re)generate the {noun} file" if noun else None)
    group.add_argument("--check", action="store_true",
                       help=f"enforce the {noun} file" if noun else None)
    return group


def add_options(parser, direction, *, allow_help=None, require_help=None):
    parser.add_argument(direction.value, action="store_true", help=allow_help)
    if require_help:
        parser.add_argument("--require-all", action="store_true", help=require_help)


@contextlib.contextmanager
def fixtures(baseline, current):
    """Give a self-test private, writable JSON files for both sides of a check."""
    with tempfile.TemporaryDirectory() as td:
        base = os.path.join(td, "baseline.json")
        measurement = os.path.join(td, "current.json")
        write(base, baseline)
        write(measurement, current)
        yield base, measurement


def capture(function, *args, **kwargs):
    """Run a gate against self-test fixtures and capture its combined diagnostics."""
    output = io.StringIO()
    with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
        try:
            code = function(*args, **kwargs)
        except SystemExit as exit_status:
            code = exit_status.code
    return code, output.getvalue()
