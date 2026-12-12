"""Plan wiring, wrong releases, fixed-public controls and assertion mutations."""

import subprocess

from common import (
    ROOT,
    WORK,
    digest,
    example,
    execute,
    read,
    record,
    sha,
    workspace,
)

from . import mutations, traces, validate, witness


class Runner:
    def __init__(self):
        self.history = {}

    def execute(self, case, name, data, edit=None):
        if isinstance(data, bytes):
            data = data.decode()
        key = sha(str((case, name, sha(data), sha(edit or ""))))
        if key in self.history:
            return self.history[key]
        base = validate.FIX / case
        pkg = read(base / "plan.json")["package"]
        main = pkg + "/src/main.nr"
        files = {s: (base / s).read_text() for s in ("Nargo.toml", pkg + "/Nargo.toml", main)}
        root = workspace(files, edit)
        row = dict(
            execute(root, pkg, data),
            case=case,
            id=name,
            key=key,
            program=root.name,
            main_sha256=sha(files[main]),
        )
        record("attempts", row)
        self.history[key] = row
        print(name, row["status"], row["assertion"] or "", flush=True)
        return row


def agreement(runner, crs):
    check = ROOT / "zk/noir-query/compiler-agreement/check.mjs"
    subprocess.run(["node", check, "--self-test"], check=True)
    base = validate.FIX / "ask"
    pkg = read(base / "plan.json")["package"]
    honest = runner.execute("ask", "ask-honest", (base / "honest.toml").read_text())
    assert honest["status"] == "accepted"
    root = WORK / honest["program"]
    native = root / "target" / (pkg + ".json")
    cache = WORK / "agreement"
    subprocess.run(
        ["bb", "write_vk", "-b", native, "-o", root, "-t", "noir-recursive", "--crs_path", crs],
        check=True,
    )
    subprocess.run(["node", check, root / pkg, native, root / "vk", cache, crs], check=True)
    result = read(cache / "compiler-agreement.json")
    assert result["native_artifact_digest"] == digest(native)
    assert result["status"] == "passing" and all(
        result[k] == "identical" for k in ("abi", "bytecode", "key")
    )
    record("compiler", result)


def run(args):
    traces.BIN = example("assurance_checks")
    subprocess.run([traces.BIN, validate.FIX], check=True)
    validate.main(traces.SITES)
    runner = Runner()
    if args.wiring:
        return
    if args.agreement:
        return agreement(runner, args.agreement.resolve())
    releases = traces.variants()
    private = witness.sweep()
    if args.smoke:
        releases = (v for v in releases if v[1] in ("ground-t0-omit", "multiplicity-t2-omit"))
        private = (
            v for v in private if v[1] in ("single-private-payload", "single-private-free-target")
        )
    traces.campaign(runner, "statement", traces.statement_controls(), 2)
    traces.campaign(runner, "releases", releases, 2 if args.smoke else 21)
    traces.campaign(runner, "witness", private, 2 if args.smoke else 95)
    mutations.main(runner, args.smoke)
