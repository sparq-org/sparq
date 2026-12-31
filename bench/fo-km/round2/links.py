#!/usr/bin/env python3
"""The second measure of round 2: does an upper ontology help a model to find missing links?

PLAN.md fixes the rules and links.toml the graph. This program chooses the settings of each arm,
runs all arms and seeds, and gives the verdict:

    links.py run FILE     a few minutes; writes one JSON line for each arm and seed
    links.py score FILE   print the table and the verdict

`run` needs the example `kge_arms` of crates/sparq-vectors. `--runner PATH` names a finished build.
Without it cargo builds one.
"""

import argparse
import hashlib
import json
import math
import subprocess
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
from round2 import BASELINE, OVERLAYS, PlanError, holm, load, mean  # noqa: E402

CONTROL = "own-disjoint"
TREE = "target/sparq-kb/tree.ttl"
# The harness trains on 80 % of the triples and tests on 10 %.
TEST_TO_TRAIN = 0.1 / 0.8


def rules():
    """The numbers of the second measure. They stand in PLAN.md and nowhere else."""
    text = (HERE / "PLAN.md").read_text(encoding="utf-8").split("## The second measure", 1)[1]
    return tomllib.loads(text.split("```toml\n", 1)[1].split("```", 1)[0])


def arms():
    """The files of each arm. The baseline has none."""
    found = {BASELINE: []}
    for arm in load("arms.toml", "arm").values():
        if arm["id"] != BASELINE:
            found[arm["id"]] = [OVERLAYS / arm["overlay"], HERE / "links" / arm["overlay"]]
    return {**found, CONTROL: [HERE / "links" / f"{CONTROL}.ttl"]}


def digest():
    """One checksum of all that a run depends on, but for the graph itself. Comments don't count."""
    total = hashlib.sha256(json.dumps(rules(), sort_keys=True).encode())
    overlays = sorted({path for files in arms().values() for path in files})
    for path in [HERE / "links.toml", *overlays]:
        lines = path.read_text(encoding="utf-8").splitlines()
        kept = [line for line in lines if line.strip() and not line.startswith("#")]
        total.update("\n".join(["", path.name, *kept]).encode())
    return total.hexdigest()


def settings(limits):
    """Everything that an arm can choose from."""
    return [{"uniform": uniform, "l2": l2} for uniform in (False, True) for l2 in limits["l2"]]


def graph_options():
    with open(HERE / "links.toml", "rb") as handle:
        graph = tomllib.load(handle)

    def iri(name):
        prefix, local = name.split(":")
        return graph["prefixes"][prefix] + local

    options = []
    for name in [*graph["files"], TREE]:
        options += ["--graph", str(ROOT / name)]
    for name in graph["classes"]:
        options += ["--class", iri(name)]
    for relation in graph["relations"]:
        options += ["--relation", " ".join(map(iri, relation))]
    return options


def tool(path):
    if path:
        return str(Path(path).resolve())
    build = ["cargo", "build", "-q", "--release", "-p", "sparq-vectors", "--features", "kge", "--example", "kge_arms"]
    subprocess.run(build, cwd=ROOT, check=True)
    meta = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, check=True, capture_output=True, text=True
    )
    return str(Path(json.loads(meta.stdout)["target_directory"]) / "release" / "examples" / "kge_arms")


def build_tree():
    subprocess.run([sys.executable, "crates/sparq-kb/ingest/ingest_pkg.py", "--tree"], cwd=ROOT, check=True)


def measure(program, names, setting, seeds, part, limits):
    """Run some arms with one setting. Returns what the graph has, and a row for each arm and seed."""
    files = arms()
    command = [program, *graph_options(), "--part", part, "--seeds", ",".join(map(str, seeds))]
    command += ["--dim", str(limits["dim"]), "--epochs", str(limits["epochs"]), "--l2", str(setting["l2"])]
    if setting["uniform"]:
        command.append("--uniform")
    for name in names:
        command += ["--arm", f"{name}=" + ",".join(map(str, files[name]))]
    done = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if done.returncode:
        raise PlanError(done.stderr.strip()[-600:])
    graph, *rows = map(json.loads, done.stdout.splitlines())
    if len(rows) != len(names) * len(seeds):
        raise PlanError(f"{len(rows)} results for {len(names)} arms and {len(seeds)} seeds")
    return graph, rows


def choose(program, limits):
    """The best setting of each arm on the validation part. The first one wins a tie."""
    names = list(arms())
    seeds = range(1001, 1001 + limits["tuning_seeds"])
    best = {}
    for setting in settings(limits):
        _, rows = measure(program, names, setting, seeds, "valid", limits)
        for name in names:
            mrr = mean([row["mrr"] for row in rows if row["arm"] == name])
            if name not in best or mrr > best[name][0]:
                best[name] = (mrr, setting)
    return {name: setting for name, (_, setting) in best.items()}


def run(program, path):
    limits = rules()
    build_tree()
    chosen = choose(program, limits)
    lines = []
    for setting in settings(limits):
        names = [name for name, own in chosen.items() if own == setting]
        if names:
            graph, rows = measure(program, names, setting, range(1, limits["seeds"] + 1), "test", limits)
            lines += rows
    order = list(chosen)
    lines.sort(key=lambda row: (order.index(row["arm"]), row["seed"]))
    head = {"plan": digest(), "graph": graph, "settings": chosen}
    path.write_text("".join(json.dumps(line) + "\n" for line in [head, *lines]), encoding="utf-8")
    print(f"{path}: {len(chosen)} arms, {limits['seeds']} seeds")
    return 0


def t_test(differences):
    """The two-sided p-value of the corrected resampled t-test (Nadeau and Bengio 2003)."""
    n, middle = len(differences), mean(differences)
    variance = sum((d - middle) ** 2 for d in differences) / (n - 1)
    if variance == 0:
        return 1.0 if middle == 0 else 0.0
    t = abs(middle) / math.sqrt((1 / n + TEST_TO_TRAIN) * variance)
    free = n - 1
    # Student's distribution between 0 and t is a power of the cosine between 0 and this angle.
    # Simpson's rule adds it up.
    end, steps = math.atan(t / math.sqrt(free)), 1000
    heights = [math.cos(end * i / steps) ** (free - 1) for i in range(steps + 1)]
    area = (heights[0] + heights[-1] + 4 * sum(heights[1:-1:2]) + 2 * sum(heights[2:-1:2])) * end / steps / 3
    scale = math.exp(math.lgamma((free + 1) / 2) - math.lgamma(free / 2)) / math.sqrt(math.pi)
    return max(0.0, 1 - 2 * scale * area)


def read(path, limits):
    head, *rows = [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]
    if head["plan"] != digest():
        raise PlanError("the plan, the graph's definition or an overlay has changed since this run")
    found = {name: {} for name in arms()}
    for row in rows:
        found[row["arm"]][row["seed"]] = row
    for name, seeds in found.items():
        if sorted(seeds) != list(range(1, limits["seeds"] + 1)):
            raise PlanError(f"{name}: not one result for each seed")
    if len({tuple(seeds[s]["queries"] for s in sorted(seeds)) for seeds in found.values()}) != 1:
        raise PlanError("the arms did not answer the same queries")
    return head, found


def verdicts(found, limits):
    """Everything that the report prints, as plain data."""

    def compare(name, other):
        gaps = [found[name][s]["mrr"] - found[other][s]["mrr"] for s in found[name]]
        return {"gap": mean(gaps), "p": t_test(gaps)}

    def clear(numbers):
        return numbers["gap"] >= limits["gain"] and numbers["p"] < limits["alpha"]

    result = {}
    for name, seeds in found.items():
        result[name] = {k: mean([row[k] for row in seeds.values()]) for k in ("mrr", "all_candidates", "ruled_out")}
    ontologies = [name for name in found if name not in (BASELINE, CONTROL)]
    for other in (BASELINE, CONTROL):
        numbers = {name: compare(name, other) for name in ontologies}
        fixed = holm({name: n["p"] for name, n in numbers.items()})
        for name, n in numbers.items():
            n["p"] = fixed[name]
            result[name][other] = {**n, "better": clear(n)}
    own = compare(CONTROL, BASELINE)
    result[CONTROL][BASELINE] = {**own, "better": clear(own)}
    helps = [name for name in ontologies if result[name][BASELINE]["better"]]
    return {
        "arms": result,
        "helps": helps,
        "beats_control": [name for name in helps if result[name][CONTROL]["better"]],
        "control_helps": result[CONTROL][BASELINE]["better"],
    }


def score(path):
    limits = rules()
    head, found = read(path, limits)
    result = verdicts(found, limits)
    names = {arm["id"]: arm["name"] for arm in load("arms.toml", "arm").values()}
    names[CONTROL] = "none, own classes disjoint"
    print("| Ontology | MRR | Without the mask | Ruled out | Against none | p | Helps | Against own disjoint | p | Samples | l2 |")
    print("|" + "---|" * 11)
    for name, numbers in result["arms"].items():
        cells = [names[name], f"{numbers['mrr']:.3f}", f"{numbers['all_candidates']:.3f}", f"{numbers['ruled_out']:.0%}"]
        for other in (BASELINE, CONTROL):
            versus = numbers.get(other)
            cells += [f"{versus['gap']:+.3f}", f"{versus['p']:.3f}"] if versus else ["", ""]
            if other == BASELINE:
                cells.append({True: "yes", False: "no", None: ""}[versus["better"] if versus else None])
        own = head["settings"][name]
        cells += ["any type" if own["uniform"] else "right type", str(own["l2"])]
        print("| " + " | ".join(cells) + " |")
    print()
    if not result["helps"]:
        print("K3: no ontology helps to predict links.")
    elif not result["beats_control"]:
        print(f"K3: {', '.join(names[n] for n in result['helps'])} helps, but no more than our own classes when they are disjoint.")
    else:
        print(f"Helps, and more than our own disjoint classes: {', '.join(names[n] for n in result['beats_control'])}.")
    print(f"Declaring our own classes disjoint {'helps' if result['control_helps'] else 'does not help'}.")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runner", help="a finished build of the example kge_arms")
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "score"):
        commands.add_parser(name).add_argument("file", type=Path)
    args = parser.parse_args(argv)
    try:
        return run(tool(args.runner), args.file) if args.command == "run" else score(args.file)
    except PlanError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
