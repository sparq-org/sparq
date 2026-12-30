"""Which Dependabot pull requests may merge without a person.

merge_queue.py asks at the start of each drain. `judge` answers for one head, and the answer stays
true for that head and these rules, so the queue keeps it. What is held, and why, is in
ci/dependabot-hold.toml. Whatever cannot be read raises, and the queue then leaves the pull request
to a person.
"""
from __future__ import annotations

from fnmatch import fnmatchcase
import json
import re
import tomllib

LOGIN = "dependabot[bot]"
BRANCH = "dependabot/"
REPOSITORY = "sparq-org/sparq"
#: Read from main, so that no pull request changes the rules for itself.
HOLD = "ci/dependabot-hold.toml"
#: As in scripts/side_checks.py, which a copied queue cannot read.
TITLE = re.compile(r"(feat|fix|docs|chore|ci|test|refactor|perf|build|style|revert)"
                   r"(\([^()]+\))?!?: \S")
#: The Python requirement files in the directories that .github/dependabot.yml covers.
PYTHON = ("crates/sparq-py/pyproject.toml",)
#: The steps of docs-quality.yml that a cargo update must have passed, and what a failure means.
GATES = {
    "Audit records of the Rust dependencies":
        "it needs an audit record in supply-chain/, which a thread has to add",
    "Licences and sources of the Rust dependencies":
        "it breaks a licence or source rule of deny.toml",
}
WORKFLOW = re.compile(r"\.github/workflows/[^/]+\.ya?ml")
USES = re.compile(r"(\s*(?:- )?uses:\s*)([^\s@#]+)@[^\s#]+(?:\s+#.*)?")
FROM = re.compile(r"(FROM\s+(?:--\S+\s+)*)([^\s@]+?)(?::[^\s@:/]+)?(?:@sha256:[0-9a-f]{64})?"
                  r"(\s+AS\s+\S+)?\s*", re.IGNORECASE)
REQUIREMENT = re.compile(r'"([A-Za-z0-9][\w.-]*)(?:\[[^\]]*\])?\s*[<>=!~]')
CARGO_TABLES = ("dependencies", "dev-dependencies", "build-dependencies")
NPM_TABLES = ("dependencies", "devDependencies", "optionalDependencies", "peerDependencies",
              "overrides")


def record(path: str) -> str:
    """The ecosystem of a dependency record, or nothing for any other file."""
    name = path.rsplit("/", 1)[-1]
    if name in ("Cargo.toml", "Cargo.lock"):
        return "cargo"
    if name in ("package.json", "package-lock.json"):
        return "npm"
    if WORKFLOW.fullmatch(path) or name in ("action.yml", "action.yaml"):
        return "actions"
    if name == "Dockerfile" or name.startswith("Dockerfile."):
        return "docker"
    return "python" if path in PYTHON else ""


def ours(row: dict) -> bool:
    """Is this one to report on? Anybody can name a branch like Dependabot's."""
    return ((row["user"] or {}).get("login") == LOGIN or row["head"]["ref"].startswith(BRANCH))


def outsider(row: dict) -> str:
    """What the listing alone says against it. All of this can change without a new head."""
    if row["user"]["login"] != LOGIN or row["user"]["type"] != "Bot":
        return "its author is not Dependabot"
    if (row["head"]["repo"] or {}).get("full_name") != REPOSITORY:
        return "its branch is in another repository"
    if not row["head"]["ref"].startswith(BRANCH):
        return f"its branch does not start with {BRANCH}"
    if row["base"]["ref"] != "main":
        return "it does not target main"
    if row["draft"] is not False:
        return "it is a draft"
    if not TITLE.match(row["title"]):
        return "its title is not a conventional commit"
    return ""


def commits(gh, pull: dict) -> str:
    found = list(gh.pages(f"pulls/{pull['number']}/commits"))
    if not found or len(found) != pull["commits"] or found[-1]["sha"] != pull["head"]["sha"]:
        raise ValueError("incomplete commit list")
    for commit in found:
        name = commit["sha"][:12]
        author, committer = commit["author"] or {}, commit["committer"] or {}
        # The author is only text that the committer wrote. GitHub commits for Dependabot.
        if (author.get("login") != LOGIN or author.get("type") != "Bot"
                or committer.get("login") not in (LOGIN, "web-flow")):
            return f"commit {name} is not by Dependabot, so a thread has to queue it"
        if commit["commit"]["verification"]["verified"] is not True:
            return f"commit {name} has no verified signature"
    return ""


# ---- What changed ----

def family(version: str) -> tuple[str, ...]:
    """The versions that Cargo and npm take as compatible with this one share its family."""
    core = version.split("+")[0]
    if "-" in core:
        return (core,)  # A pre-release promises nothing.
    parts = core.split(".")
    end = next((i for i, part in enumerate(parts) if part != "0"), len(parts))
    return tuple(parts[:end + 1])


class Moves(dict):
    """Package -> pairs of (versions before, versions after)."""

    def add(self, name: str, before: set[str], after: set[str]) -> None:
        self.setdefault(name, []).append((before, after))

    def sets(self, before: dict, after: dict, version) -> None:
        for name in before.keys() | after.keys():
            old, new = before.get(name, set()), after.get(name, set())
            if old != new:
                self.add(name, {version(x) for x in old}, {version(x) for x in new})

    def updated(self) -> set[str]:
        """All but those that are only gone."""
        return {name for name, pairs in self.items()
                if any(after or not before for before, after in pairs)}

    def breaks(self, name: str) -> bool:
        """Is there a new version that is compatible with none of the versions before?"""
        return any(family(new) not in {family(old) for old in before}
                   for before, after in self[name] for new in after)


def cargo_lock(text: str) -> tuple[dict, dict]:
    """The packages from elsewhere, and which version each package uses of each other one."""
    packages, versions, uses = tomllib.loads(text)["package"], {}, {}
    outside: dict[str, set] = {}
    for p in packages:
        versions.setdefault(p["name"], set()).add(p["version"])
        if p.get("source"):
            outside.setdefault(p["name"], set()).add((p["version"], p["source"], p.get("checksum")))
    for p in packages:
        used = uses[p["name"], p["version"], p.get("source")] = {}
        for entry in p.get("dependencies", []):
            # The lock leaves the version out when there is only one.
            name, _, rest = entry.partition(" ")
            used.setdefault(name, set()).update({rest.split(" ")[0]} if rest else versions[name])
    return outside, uses


def cargo_manifest(text: str) -> dict[str, set]:
    found: dict[str, set] = {}

    def table(entries: dict) -> None:
        for name, spec in entries.items():
            spec = spec if isinstance(spec, dict) else {"version": spec}
            found.setdefault(spec.get("package", name), set()).add(
                (spec.get("version", ""), json.dumps(spec, sort_keys=True)))

    def walk(node: dict, patch: bool = False) -> None:
        for key, value in node.items():
            if isinstance(value, dict):
                if patch or key in CARGO_TABLES:
                    table(value)
                else:
                    walk(value, key == "patch")

    walk(tomllib.loads(text))
    return found


def npm_lock(text: str) -> dict[str, set]:
    found: dict[str, set] = {}
    for path, p in json.loads(text)["packages"].items():
        # The other entries are the packages of this repository.
        if "node_modules/" in path and not p.get("link"):
            name = p.get("name") or path.rsplit("node_modules/", 1)[1]
            found.setdefault(name, set()).add((p["version"], p.get("resolved"), p.get("integrity")))
    return found


def npm_manifest(text: str) -> dict[str, set]:
    found: dict[str, set] = {}
    data = json.loads(text)
    for key in NPM_TABLES:
        for name, spec in data.get(key, {}).items():
            found.setdefault(name, set()).add((spec if isinstance(spec, str) else json.dumps(spec),))
    return found


def packages(path: str, before: str, after: str, moves: Moves) -> None:
    """What a changed manifest or lock updates, indirect packages too."""
    def required(entry: tuple) -> str:
        return re.sub(r"^[\s=^~<>v]+", "", entry[0])

    name = path.rsplit("/", 1)[-1]
    if name == "Cargo.lock":
        (old, old_uses), (new, new_uses) = cargo_lock(before), cargo_lock(after)
        moves.sets(old, new, lambda entry: entry[0])
        for user in old_uses.keys() & new_uses.keys():
            # A package can also move to another version that the lock has had all along.
            for used in old_uses[user].keys() & new_uses[user].keys() & (old.keys() | new.keys()):
                if old_uses[user][used] != new_uses[user][used]:
                    moves.add(used, old_uses[user][used], new_uses[user][used])
    elif name == "Cargo.toml":
        moves.sets(cargo_manifest(before), cargo_manifest(after), required)
    elif name == "package-lock.json":
        moves.sets(npm_lock(before), npm_lock(after), lambda entry: entry[0])
    elif name == "package.json":
        moves.sets(npm_manifest(before), npm_manifest(after), required)
    else:
        old, new = before.split("\n"), after.split("\n")
        for line in set(old) ^ set(new):
            for found in REQUIREMENT.findall(line):
                moves.add(found, set(), set())


def pins(path: str, before: str, after: str) -> list[tuple[int, str]] | None:
    """The changed pins as (line index, name), or None when anything else differs."""
    old, new = before.split("\n"), after.split("\n")
    pattern = USES if record(path) == "actions" else FROM
    if len(old) != len(new):
        return None
    changed = []
    for index, (a, b) in enumerate(zip(old, new)):
        if a != b:
            x, y = pattern.fullmatch(a), pattern.fullmatch(b)
            # Only the version moves: not the action or image, nor the name of a build stage.
            if not x or not y or x.groups() != y.groups():
                return None
            changed.append((index, x[2]))
    return changed


def job_of(lines: list[str], index: int) -> str:
    """The job of a workflow that holds this line. Nothing when that cannot be told."""
    job = ""
    for line in reversed(lines[:index]):
        if not job and (found := re.fullmatch(r"  ([\w-]+):\s*(?:#.*)?", line)):
            job = found[1]
        elif re.match(r"\w", line):
            return job if line.startswith("jobs:") else ""
    return ""


def changed_files(gh, base: str, head: str, count: int) -> list[str] | str:
    fields = gh.output("diff", "--raw", "-z", "--no-renames", "--no-abbrev", base, head,
                       "--").split("\0")
    entries, files = fields[:-1:2], fields[1::2]
    # A clone without the whole history can find another base.
    if not files or len(entries) != len(files) or len(files) != count:
        raise ValueError("the changed files differ from what GitHub lists")
    for entry, path in zip(entries, files):
        if not record(path):
            return f"{path} is not a dependency record"
        if not re.fullmatch(r":100644 100644 [0-9a-f]+ [0-9a-f]+ M", entry):
            return f"{path} is not just edited"
    return files


# ---- The hold list ----

def held(hold: dict, files: list[str], moves: Moves, publishing: list[str]) -> str:
    """Every reason of ci/dependabot-hold.toml that applies, in one line."""
    why: dict[str, list[str]] = {}
    for entry in hold["paths"]:
        if any(path.startswith(entry["path"]) for path in files):
            why.setdefault(entry["reason"], []).append(entry["path"])
    if publishing:
        why[hold["pins"]["reason"]] = publishing
    for table in ("always", "breaking"):
        for entry in hold[table]:
            names = [name for name in sorted(moves)
                     if any(fnmatchcase(name, pattern) for pattern in entry["names"])
                     and (table == "always" or moves.breaks(name))]
            if names:
                why.setdefault(entry["reason"], []).extend(names)
    return "; ".join(f"held for {', '.join(names)} ({reason})" for reason, names in why.items())


def message(updated: set[str]) -> str:
    """The commit message. No colon, which would make it a trailer, and no `@`, which would
    mention somebody."""
    names = sorted(name.removeprefix("@") for name in updated)
    listed = " and ".join(filter(None, [", ".join(names[:-1]), names[-1]]))
    return f"This updates {listed}.\n"


def judge(gh, pull: dict, hold_text: str) -> dict:
    """The verdict on a head: `reason` is empty when nothing but its checks can stand in the way."""
    verdict = {"reason": "", "message": "", "cargo": False}

    def refuse(reason: str) -> dict:
        return {**verdict, "reason": reason}

    if reason := commits(gh, pull):
        return refuse(reason)
    head = pull["head"]["sha"]
    bases = gh.output("merge-base", "--all", gh.main, head).split()
    if len(bases) != 1:
        raise ValueError("cannot tell where the branch left main")
    files = changed_files(gh, bases[0], head, pull["changed_files"])
    if isinstance(files, str):
        return refuse(files)
    hold, moves, names, publishing = tomllib.loads(hold_text), Moves(), set(), []
    for path in files:
        before, after = (gh.output("show", f"{commit}:{path}") for commit in (bases[0], head))
        if record(path) not in ("actions", "docker"):
            packages(path, before, after, moves)
            continue
        changed = pins(path, before, after)
        if changed is None:
            return refuse(f"{path} changes more than its pins")
        names.update(name for _, name in changed)
        jobs = hold["pins"]["jobs"].get(path)
        if jobs is not None:
            lines = before.split("\n")
            found = {job_of(lines, index) for index, _ in changed}
            publishing += [f"{path.rsplit('/', 1)[-1]}#{job or 'unknown job'}"
                           for job in sorted(found) if not job or job in jobs]
    if reason := held(hold, files, moves, publishing):
        return refuse(reason)
    names |= moves.updated()
    if not names:
        raise ValueError("it updates no package")
    return {**verdict, "message": message(names),
            "cargo": any(record(path) == "cargo" for path in files)}
