"""Bounded PR advice. Never turn selector uncertainty into a workspace run."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import ci_fast_scope
from ci_select import SelectorError

SOURCE = re.compile(r"crates/(sparq-core|sparq-engine)/src/(?:[\w-]+/)*[\w-]+\.rs", re.ASCII)
LIMIT = 4


def git(*args):
    return subprocess.check_output(["git", *args]).decode()


def changes():
    base, paths = ci_fast_scope._diff(Path.cwd())
    if base != os.environ["PR_BASE"] or git("rev-parse", "HEAD^2").strip() != os.environ["PR_HEAD"]:
        raise ValueError("event parents differ from the checkout")
    if git("status", "--porcelain", "--untracked-files=no"):
        raise ValueError("tracked changes in checkout")
    # The selector reports both sides of renames. If a deletion could be a move,
    # exclude new files too, even for a rewrite Git would not classify as a rename.
    removed = git("diff", "--no-renames", "--diff-filter=D", "--name-only", "-z", base, "HEAD")
    allowed = "M" if removed else "AM"
    eligible = git("diff", "--no-renames", "--diff-filter=" + allowed,
                   "--name-only", "-z", base, "HEAD").split("\0")
    files = sorted(p for p in set(paths).intersection(eligible)
                   if SOURCE.fullmatch(p) and not Path(p).is_symlink())
    if len(files) > 64:
        raise ValueError("more than 64 eligible files")
    lines, patches = {}, []
    for path in files:
        patch = git("diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames",
                    "--inter-hunk-context=0", "-U0", base, "HEAD", "--", path)
        spans = []
        for start, count in re.findall(r"^@@ -[0-9,]+ \+(\d+)(?:,(\d+))? @@", patch, re.M):
            if count != "0":
                spans.append(range(int(start), int(start) + int(count or 1)))
        if spans:
            lines[path] = spans
            patches.append(patch)
    return lines, "".join(patches)


def location(row):
    span = row["span"]
    return row["file"], span["start"]["line"], span["start"]["column"]


def contained(row, lines):
    path, start, _ = location(row)
    end = row["span"]["end"]["line"]
    return (path in lines and SOURCE.fullmatch(path).group(1) == row["package"]
            and any(start in span and end in span and start <= end for span in lines[path]))


def sample(rows, lines):
    # --in-diff includes replacements of entire functions overlapping a single edit.
    # The CLI matches by source coordinate. Keep or discard all siblings together.
    groups = {}
    for row in rows:
        groups.setdefault(location(row), []).append(row)
    chosen = []
    for _, siblings in sorted(groups.items()):
        if len(chosen) + len(siblings) <= LIMIT and all(contained(r, lines) for r in siblings):
            chosen.extend(siblings)
    return chosen


def note(message):
    print(message, flush=True)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            print(message, file=summary)


def listing(cmd):
    return json.loads(subprocess.check_output([*cmd, "--list", "--json"]))


def inputs(executable, root):
    """Read only this test artifact's rustc dep-info, never a target-directory glob."""
    dep = Path(executable).with_suffix(".d")
    try:
        with dep.open(encoding="utf-8") as stream:
            target, _, files = stream.readline().partition(": ")
    except (OSError, UnicodeError):
        return None
    if target != str(dep) or "\\" in files or root not in files.split():
        return None
    return set(files.split())


def baseline(packages):
    args = ["cargo", "test", "--locked", "--lib", "--message-format=json"]
    for package in packages:
        args.extend(["-p", package])
    note("Running the unmodified library tests before sampling.")
    # Test output follows Cargo's build-finished record. A failed test still
    # makes check_output raise, even when the compilation itself succeeded.
    stdout = subprocess.check_output(args, text=True)
    evidence = {}
    for line in stdout.splitlines():
        msg = json.loads(line)
        if msg["reason"] == "build-finished":
            break
        if msg["reason"] != "compiler-artifact" or not msg.get("executable"):
            continue
        target = msg["target"]
        package = target["name"].replace("_", "-")
        root = f"crates/{package}/src/lib.rs"
        if (package in packages and target["kind"] == ["lib"] and msg["profile"]["test"]
                and Path(target["src_path"]) == Path.cwd() / root):
            if package in evidence:
                evidence[package] = None
            else:
                evidence[package] = inputs(msg["executable"], root)
    return evidence


def compiled(lines, evidence):
    confirmed = {}
    for path, ranges in lines.items():
        files = evidence.get(SOURCE.fullmatch(path).group(1))
        if files is None:
            note(f"Unconfirmed: `{path}` lacks baseline dependency evidence. Skipping.")
        elif path not in files:
            note(f"Excluded: `{path}` was not built by the default library tests.")
        else:
            confirmed[path] = ranges
    return confirmed


def run(lines, patch):
    if not lines or not patch.strip():
        note("Skipped: no eligible added source lines.")
        return
    output = Path(tempfile.mkdtemp(dir=os.environ["RUNNER_TEMP"]))
    diff = output / "core-lines.diff"
    diff.write_text(patch, encoding="utf-8")
    cmd = ["cargo", "mutants", "--in-diff", str(diff), "--no-shuffle", "--in-place",
           "-C", "--locked", "-C", "--lib", "-o", str(output)]
    packages = sorted({SOURCE.fullmatch(p).group(1) for p in lines})
    for package in packages:
        cmd.extend(["-p", package, "--test-package", package])
    for path in lines:
        cmd.extend(["--file", path])
    rows = listing(cmd)
    chosen = sample(rows, lines)
    if not chosen:
        note(f"Skipped: no complete changed-line group fits the cap ({len(rows)} candidates).")
        return
    confirmed = compiled(lines, baseline(packages))
    chosen = sample(rows, confirmed)
    if not chosen:
        note("No confirmed changed-line mutations to test.")
        return
    coords = sorted({location(r) for r in chosen})
    patterns = [f"{re.escape(p)}:{line}:{col}: " for p, line, col in coords]
    cmd.extend(["--re", "^(" + "|".join(patterns) + ")"])
    if sorted(listing(cmd), key=location) != chosen:
        raise ValueError("filtered inventory differs from planned sample")
    # The same package set passed above. Reuse its build and do not run it twice.
    cmd.extend(["--cap-lints", "false", "--baseline", "skip", "--timeout", "90"])
    note(f"Testing {len(chosen)} of {len(rows)} overlapping mutations after a passing baseline. "
         "An interrupted run is incomplete.")
    for row in chosen:
        path, line, col = location(row)
        note(f"- `{path}:{line}:{col}` {row['genre']} → `{row['replacement']}`")
    result = subprocess.run(cmd, check=False)
    if result.returncode not in (0, 2, 3):
        raise ValueError(f"baseline or tool failed (exit {result.returncode})")
    totals = {}
    for key in ("caught", "missed", "timeout", "unviable"):
        entries = Path(output, "mutants.out", key + ".txt").read_text(encoding="utf-8").splitlines()
        totals[key] = len(entries)
        for entry in entries if key != "caught" else []:
            note(f"- {key}: `{entry}`")
    if sum(totals.values()) != len(chosen):
        raise ValueError("incomplete outcome inventory")
    note(f"Sample results: {totals}. A missed mutation may be equivalent, behind an inactive "
         "cfg in a compiled file, or worth a stronger assertion. Timeouts and unviable changes "
         "are inconclusive.")


def main():
    lines, patch = changes()
    if sys.argv[1:] == ["--plan"]:
        if lines:
            with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                print("eligible=true", file=output)
        else:
            note("Skipped: no eligible changed core lines.")
    elif sys.argv[1:] == ["--run"]:
        run(lines, patch)
    else:
        raise ValueError("expected --plan or --run")


if __name__ == "__main__":
    try:
        main()
    except (SelectorError, OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError) as exc:
        note(f"Mutation advice incomplete: {exc}")
        sys.exit(1)
