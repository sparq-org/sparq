#!/usr/bin/env python3
"""Round 2 of the ontology comparison: does an upper ontology help an agent that asks the graph?

PLAN.md fixes the arms, the questions and the rules. This program does everything but the model
sessions:

    round2.py check                    compare every arm's queries with the right answers
    round2.py prepare RUN              write the right answers and the 306 briefs into RUN
    round2.py collect RUN TRANSCRIPTS  read answers and tokens out of the session transcripts
    round2.py score RUN                print the table and the verdicts

All but `score` and `collect` run the `pkg-query` tool of crates/sparq-kb with its `close`
feature. `--pkg-query PATH` names a finished build. Without it cargo builds one.
"""

import argparse
import hashlib
import json
import random
import re
import subprocess
import sys
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OVERLAYS = HERE.parent / "overlays"
sys.path.insert(0, str(HERE.parent))
from analyze import mine_transcript  # noqa: E402

BASELINE = "no-fo"
GROUPS = {
    "work": ["Task"],
    "claim": ["Finding"],
    "document": ["Source"],
    "method": ["Technique"],
    "content": ["Finding", "Source", "Technique"],
    "all": ["Task", "Finding", "Source", "Technique"],
}
PREFIXES = {
    "pkg": "https://sparq.dev/ns/pkg#",
    "dct": "http://purl.org/dc/terms/",
    "cito": "http://purl.org/spar/cito/",
}
SLOT = re.compile(r"\{(\w+) (\?\w+)\}")
TAG = re.compile(r"\[FOKM2 task=(\w+) arm=([\w-]+)\]")
ANSWER = re.compile(r"^\W*ANSWER:\s*(.+?)\s*$", re.M)

BRIEF = """[FOKM2 task={task} arm={arm}]
Answer one question about an RDF graph. The graph describes a software project. You can only
reach it with this command, from the root of the repository:

  {tool} --no-tree --extra-graph {overlay} --close owl-rl --sparql '<SPARQL SELECT>'

The classes of the graph are placed under the classes of {what}. First look at which classes and
properties the graph has, then query for the answer. Do not open files of the repository, and do
not use any other source.

Question: {question}

{form} If you can't find the answer, end with: ANSWER: null
"""
FORMS = {
    "count": "End with one line that has the number, like: ANSWER: 12",
    "names": 'End with one line that has the local names as a JSON list, like: ANSWER: ["a", "b"]',
    "groups": 'End with one line that has a JSON object with a number for each key{keys}, like: ANSWER: {{"a": 1, "b": 2}}',
}


class PlanError(Exception):
    """Something in the plan's files or in a run does not fit together."""


# ---- the plan's files ---------------------------------------------------------------------


def load(name, key):
    with open(HERE / name, "rb") as handle:
        entries = tomllib.load(handle)[key]
    ids = [entry["id"] for entry in entries]
    if len(set(ids)) != len(ids):
        raise PlanError(f"{name}: an id is used twice")
    return {entry["id"]: entry for entry in entries}


def rules():
    """The numbers in PLAN.md. They stand there and nowhere else."""
    text = (HERE / "PLAN.md").read_text(encoding="utf-8")
    block = re.search(r"```toml\n(.*?)```", text, re.S)
    if not block:
        raise PlanError("PLAN.md has no toml block with the rules")
    return tomllib.loads(block.group(1))


def digest():
    """One checksum of all that a run depends on, so that old answers are not scored by new rules."""
    total = hashlib.sha256()
    files = [HERE / "PLAN.md", HERE / "arms.toml", HERE / "tasks.toml", *sorted(OVERLAYS.glob("*.ttl"))]
    for path in files:
        total.update(path.name.encode() + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    return total.hexdigest()


# ---- queries ------------------------------------------------------------------------------


def members(classes, var):
    return "{ " + " UNION ".join(f"{{ {var} a {c} }}" for c in classes) + " }"


def render(query, arm):
    """The query of a question with the terms of `arm`, or None if the arm lacks a term.

    With `arm` None the groups are the graph's own classes, which gives the right answer.
    """

    def slot(match):
        group, var = match.groups()
        if group not in GROUPS:
            raise PlanError(f"unknown group {group}")
        if arm is None:
            return members([f"pkg:{c}" for c in GROUPS[group]], var)
        term = arm["terms"][group]
        text = members([f"fo:{c}" for c in term["any"]], var)
        if term.get("but"):
            text = f"{{ {text} FILTER NOT EXISTS {members(['fo:' + c for c in term['but']], var)} }}"
        return text

    if arm is not None:
        needed = {group for group, _ in SLOT.findall(query)}
        if not needed <= set(arm.get("terms", {})):
            return None
    prefixes = dict(PREFIXES)
    if arm is not None:
        prefixes["fo"] = arm["namespace"]
    head = "".join(f"PREFIX {name}: <{iri}>\n" for name, iri in prefixes.items())
    return head + SLOT.sub(slot, query)


def tool(path):
    if path:
        return str(Path(path).resolve())
    build = ["cargo", "build", "-q", "--release", "-p", "sparq-kb", "--features", "close", "--bin", "pkg-query"]
    subprocess.run(build, cwd=ROOT, check=True)
    meta = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT, check=True, capture_output=True, text=True
    )
    return str(Path(json.loads(meta.stdout)["target_directory"]) / "release" / "pkg-query")


def ask(program, sparql, overlay):
    """Run a query and return its rows as lists of cells."""
    command = [program, "--no-tree", "--extra-graph", str(OVERLAYS / overlay), "--close", "owl-rl", "--sparql", sparql]
    done = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if done.returncode:
        raise PlanError(f"pkg-query failed with {overlay}:\n{done.stderr[-600:]}\n{sparql}")
    # A header line and a rule come before the rows.
    return [[cell.strip() for cell in line.split("  |  ")] for line in done.stdout.splitlines()[2:]]


def shape(rows, task):
    """The rows as the value that an agent has to give."""
    if task["answer"] == "count":
        return int(rows[0][0])
    if task["answer"] == "names":
        return sorted({row[0] for row in rows})
    if task["answer"] == "groups":
        return {row[0]: int(row[1]) for row in sorted(rows)}
    raise PlanError(f"{task['id']}: unknown kind of answer {task['answer']}")


def right_answers(program, tasks):
    overlay = load("arms.toml", "arm")[BASELINE]["overlay"]
    with ThreadPoolExecutor(8) as pool:
        rows = pool.map(lambda task: ask(program, render(task["query"], None), overlay), tasks.values())
        return {task["id"]: shape(found, task) for task, found in zip(tasks.values(), rows)}


# ---- check --------------------------------------------------------------------------------


def words_of(name):
    """`FormattedContent` and `Symbol_structure` as lower-case phrases."""
    return re.sub(r"(?<=[a-z])(?=[A-Z])|_", " ", name).lower().strip()


def class_names():
    """The names and labels of all classes that an arm or the graph brings along."""
    names = {words_of(c) for group in GROUPS.values() for c in group}
    for path in OVERLAYS.glob("*.ttl"):
        text = path.read_text(encoding="utf-8")
        for local, label in re.findall(r'^\w+:(\w+)\s+a owl:Class ; rdfs:label "([^"]+)"', text, re.M):
            names |= {words_of(label)} | (set() if re.search(r"\d", local) else {words_of(local)})
    return names


def leaking_words(question, names):
    """Class names that a question gives away, in the singular or with a plural s."""
    return sorted(n for n in names if re.search(rf"\b{re.escape(n)}s?\b", question.lower()))


def check(program, strict=False):
    """Compare all arms with the right answers. `strict` also wants every right answer to have something in it."""
    arms, tasks, limits = load("arms.toml", "arm"), load("tasks.toml", "task"), rules()
    problems, notes = [], []
    if len(tasks) < limits["min_tasks"]:
        problems.append(f"{len(tasks)} questions, the plan asks for {limits['min_tasks']}")
    names = class_names()
    for task in tasks.values():
        for word in leaking_words(task["question"], names):
            problems.append(f"{task['id']}: the question has the class name “{word}”")

    gold = right_answers(program, tasks)
    for task in tasks.values():
        value = gold[task["id"]]
        if not value:
            # The graph grows and shrinks. That matters when a run starts, and not on every day.
            (problems if strict else notes).append(f"{task['id']}: the right answer is empty")
        if task["answer"] == "groups" and "keys" in task and set(value) != set(task["keys"]):
            problems.append(f"{task['id']}: the keys are {sorted(value)}, the question says {sorted(task['keys'])}")

    jobs = []
    for arm in arms.values():
        for task in tasks.values() if arm.get("terms") else ():
            query = render(task["query"], arm)
            if query:
                jobs.append((arm, task, query))

    def compare(job):
        arm, task, query = job
        found = shape(ask(program, query, arm["overlay"]), task)
        return None if found == gold[task["id"]] else f"{task['id']} with {arm['id']}: got {found}, expected {gold[task['id']]}"

    def without_overlay(job):
        """The arm's terms must come from its overlay and not from the graph that we ship."""
        arm, group = job
        query = render(f"SELECT (COUNT(DISTINCT ?x) AS ?n) WHERE {{ {{{group} ?x}} }}", arm)
        count = int(ask(program, query, arms[BASELINE]["overlay"])[0][0])
        shipped = group in arm.get("shipped", [])
        return None if bool(count) == shipped else f"{arm['id']}: {group} has {count} entries without the overlay"

    terms = [(arm, group) for arm in arms.values() for group in arm.get("terms", {})]
    with ThreadPoolExecutor(8) as pool:
        problems += [p for p in pool.map(compare, jobs) if p]
        problems += [p for p in pool.map(without_overlay, terms) if p]

    print(f"{len(tasks)} questions, {len(arms)} arms. Questions that an arm's own classes can express:")
    for arm in arms.values():
        print(f"  {arm['id']:<11} {sum(1 for job in jobs if job[0] is arm):>2}")
    for note in notes:
        print(f"note: {note}")
    for problem in problems:
        print(f"error: {problem}")
    return 1 if problems else 0


# ---- prepare and collect ------------------------------------------------------------------


def brief(arm, task, program):
    keys = "".join(f" ({', '.join(task['keys'])})" if task.get("keys") else "")
    return BRIEF.format(
        task=task["id"],
        arm=arm["id"],
        tool=program,
        overlay=(OVERLAYS / arm["overlay"]).relative_to(ROOT),
        what=f"the {arm['name']} ontology" if arm.get("terms") else "well-known vocabularies",
        question=task["question"],
        form=FORMS[task["answer"]].format(keys=keys),
    )


def prepare(program, run):
    if (run / "sessions.jsonl").exists():
        raise PlanError(f"{run} already has sessions")
    if check(program, strict=True):
        raise PlanError("the plan does not hold for this graph, see above")
    arms, tasks = load("arms.toml", "arm"), load("tasks.toml", "task")
    sessions = [
        {"arm": arm["id"], "task": task["id"], "brief": brief(arm, task, program)}
        for arm in arms.values()
        for task in tasks.values()
    ]
    # A shuffled order, so that no arm gets the quiet hours to itself.
    random.Random(rules()["seed"]).shuffle(sessions)
    run.mkdir(parents=True, exist_ok=True)
    gold = {"plan": digest(), "answers": right_answers(program, tasks)}
    (run / "gold.json").write_text(json.dumps(gold, indent=1, sort_keys=True) + "\n", encoding="utf-8")
    with open(run / "sessions.jsonl", "w", encoding="utf-8") as out:
        out.writelines(json.dumps(s, ensure_ascii=False) + "\n" for s in sessions)
    print(f"{len(sessions)} sessions to run, one for each line of {run / 'sessions.jsonl'}")
    return 0


def final_answer(text):
    """The last ANSWER line as JSON. None stands for no answer, and also for one that is not JSON."""
    found = ANSWER.findall(text)
    if not found:
        return None
    try:
        return json.loads(found[-1].strip("`* "))
    except ValueError:
        return None


def collect(run, transcripts):
    rows = []
    for path in sorted(Path(transcripts).glob("**/*.jsonl")):
        tag = TAG.search(path.read_text(encoding="utf-8"))
        if tag:
            mined = mine_transcript(str(path))
            answer = final_answer(mined["answer_text"])
            rows.append({"task": tag[1], "arm": tag[2], "answer": answer, "tokens": mined["eff_input_tokens"]})
    rows.sort(key=lambda row: (row["arm"], row["task"]))
    with open(run / "answers.jsonl", "w", encoding="utf-8") as out:
        out.writelines(json.dumps(row, ensure_ascii=False) + "\n" for row in rows)
    print(f"{len(rows)} answers in {run / 'answers.jsonl'}")
    return 0


# ---- score --------------------------------------------------------------------------------


def is_right(given, gold):
    """An exact comparison. Only the order of names is free."""
    if isinstance(gold, list):
        return isinstance(given, list) and all(isinstance(x, str) for x in given) and sorted(set(given)) == gold
    if isinstance(gold, dict):
        return isinstance(given, dict) and given == gold and not any(isinstance(v, bool) for v in given.values())
    return isinstance(given, (int, float)) and not isinstance(given, bool) and given == gold


def signed_rank(differences):
    """The exact two-sided p-value of the Wilcoxon signed-rank test, with middle ranks for ties.

    When all differences have the same size, as with right and wrong answers, this is the sign test.
    """
    values = sorted((d for d in differences if d), key=abs)
    if not values:
        return 1.0
    # Twice the rank, so that middle ranks stay whole numbers.
    ranks, start = [], 0
    while start < len(values):
        end = start
        while end < len(values) and abs(values[end]) == abs(values[start]):
            end += 1
        ranks += [start + 1 + end] * (end - start)
        start = end
    ways = [1] + [0] * sum(ranks)
    for rank in ranks:
        for total in range(len(ways) - 1, rank - 1, -1):
            ways[total] += ways[total - rank]
    positive = sum(rank for rank, value in zip(ranks, values) if value > 0)
    extreme = min(positive, sum(ranks) - positive)
    return min(1.0, 2 * sum(ways[: extreme + 1]) / 2 ** len(ranks))


def interval(values, middle, seed, resamples):
    """The 95 % bootstrap interval of `middle` over `values`."""
    rng = random.Random(seed)
    found = sorted(middle(rng.choices(values, k=len(values))) for _ in range(resamples))
    return found[int(0.025 * resamples)], found[int(0.975 * resamples)]


def holm(p_values):
    """Holm's correction for several comparisons. Keeps the keys."""
    adjusted, highest = {}, 0.0
    for step, (key, p) in enumerate(sorted(p_values.items(), key=lambda item: item[1])):
        highest = max(highest, min(1.0, p * (len(p_values) - step)))
        adjusted[key] = highest
    return adjusted


def mean(values):
    return sum(values) / len(values)


def median(values):
    ordered, half = sorted(values), len(values) // 2
    return ordered[half] if len(ordered) % 2 else (ordered[half - 1] + ordered[half]) / 2


def read_run(run, arms, tasks):
    gold = json.loads((run / "gold.json").read_text(encoding="utf-8"))
    if gold["plan"] != digest():
        raise PlanError("the plan, an overlay or a question changed after this run was prepared")
    rows = {}
    for line in (run / "answers.jsonl").read_text(encoding="utf-8").splitlines():
        row = json.loads(line)
        key = (row["arm"], row["task"])
        if key[0] not in arms or key[1] not in tasks:
            raise PlanError(f"unknown session {key}")
        if key in rows:
            raise PlanError(f"two answers for {key}")
        rows[key] = row
    missing = [(a, t) for a in arms for t in tasks if (a, t) not in rows]
    if missing:
        raise PlanError(f"{len(missing)} sessions have no answer, the first is {missing[0]}")
    return gold["answers"], rows


def verdicts(gold, rows, arms, tasks, limits):
    """Everything that the report prints, as plain data."""
    right = {a: [is_right(rows[a, t]["answer"], gold[t]) for t in tasks] for a in arms}
    seed, resamples = limits["seed"], limits["resamples"]

    def compare(arm, other):
        gaps = [int(x) - int(y) for x, y in zip(right[arm], right[other])]
        low, high = interval(gaps, mean, seed, resamples)
        return {"gap": mean(gaps), "low": low, "high": high, "p": signed_rank(gaps)}

    others = [a for a in arms if a != BASELINE]
    result = {a: {"right": mean(right[a]), "none": sum(rows[a, t]["answer"] is None for t in tasks)} for a in arms}
    for arm in arms:
        by_kind = {}
        for task, ok in zip(tasks.values(), right[arm]):
            by_kind.setdefault(task["kind"], []).append(ok)
        result[arm]["kinds"] = {kind: mean(oks) for kind, oks in by_kind.items()}
    for against in (BASELINE, "gufo"):
        found = {a: compare(a, against) for a in others if a != against}
        fixed = holm({a: c["p"] for a, c in found.items()})
        for arm, numbers in found.items():
            numbers["p"] = fixed[arm]
            numbers["better"] = (
                numbers["gap"] >= limits["margin"] and numbers["low"] > 0 and numbers["p"] < limits["alpha"]
            )
            result[arm][against] = numbers

    tokens = {a: [rows[a, t].get("tokens") for t in tasks] for a in arms}
    if all(isinstance(n, (int, float)) and n > 0 for counts in tokens.values() for n in counts):
        saved = {a: [1 - x / y for x, y in zip(tokens[a], tokens[BASELINE])] for a in others}
        fixed = holm({a: signed_rank(s) for a, s in saved.items()})
        for arm, share in saved.items():
            low, _ = interval(share, median, seed, resamples)
            enough = median(share) >= limits["token_saving"] and low > 0 and fixed[arm] < limits["alpha"]
            result[arm]["tokens"] = {"saved": median(share), "low": low, "p": fixed[arm], "cheaper": enough}

    gist = compare("gist", "schema-org")
    return {
        "arms": result,
        "facade": any(result[a][BASELINE]["better"] for a in ("schema-org", "gist")),
        "gist": {**gist, "kept": gist["low"] >= -limits["margin"]},
    }


def score(run):
    arms, tasks, limits = load("arms.toml", "arm"), load("tasks.toml", "task"), rules()
    if len(tasks) < limits["min_tasks"]:
        raise PlanError("too few questions for a verdict")
    gold, rows = read_run(run, arms, tasks)
    found = verdicts(gold, rows, arms, tasks, limits)
    kinds = sorted({task["kind"] for task in tasks.values()})
    print(f"| Ontology | Right | {' | '.join(kinds)} | No answer | Against none | 95 % interval | p | Better |")
    print("|" + "---|" * (7 + len(kinds)))
    for arm, numbers in found["arms"].items():
        cells = [arms[arm]["name"], f"{numbers['right']:.2f}", *(f"{numbers['kinds'][k]:.2f}" for k in kinds)]
        cells.append(str(numbers["none"]))
        versus = numbers.get(BASELINE)
        if versus:
            cells += [f"{versus['gap']:+.2f}", f"{versus['low']:+.2f} to {versus['high']:+.2f}", f"{versus['p']:.3f}"]
            cells.append("yes" if versus["better"] else "no")
        else:
            cells += ["", "", "", ""]
        print("| " + " | ".join(cells) + " |")
    print()
    beats_gufo = [arms[a]["name"] for a, n in found["arms"].items() if n.get("gufo", {}).get("better")]
    print(f"Better than gUFO: {', '.join(beats_gufo) or 'none'}.")
    cheaper = [arms[a]["name"] for a, n in found["arms"].items() if n.get("tokens", {}).get("cheaper")]
    if all("tokens" in n for a, n in found["arms"].items() if a != BASELINE):
        print(f"Needs fewer tokens than no ontology: {', '.join(cheaper) or 'none'}.")
    else:
        print("No verdict on tokens: at least one session has no count.")
    if found["facade"]:
        print("K1: an ontology in everyday words helps.")
    else:
        print("K1: neither schema.org nor gist helps. Keep the graph as we ship it.")
    gist = found["gist"]
    print(
        f"K2: gist {'keeps up with' if gist['kept'] else 'falls behind'} schema.org "
        f"(gap {gist['gap']:+.2f}, interval {gist['low']:+.2f} to {gist['high']:+.2f})."
    )
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pkg-query", help="a pkg-query that was built with the close feature")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check")
    for name in ("prepare", "collect", "score"):
        command = commands.add_parser(name)
        command.add_argument("run", type=Path)
        if name == "collect":
            command.add_argument("transcripts", type=Path)
    args = parser.parse_args(argv)
    try:
        if args.command == "check":
            return check(tool(args.pkg_query))
        if args.command == "prepare":
            return prepare(tool(args.pkg_query), args.run)
        if args.command == "collect":
            return collect(args.run, args.transcripts)
        return score(args.run)
    except PlanError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
