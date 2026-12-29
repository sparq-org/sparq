"""GitHub reads and the small set of mutations used by the release train."""

from __future__ import annotations

import json
import os
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from dataclasses import dataclass
from datetime import datetime
from urllib.parse import quote

import main_health

from lib import bot_issues
from lib.release_branch import APP, BRANCH, SHA, Foreign, title

REPO = "sparq-org/sparq"
LABEL = "release:landing"
ISSUE = "[release] Release train needs attention"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path):
    return bot_issues.api(path)


def listing(path, key=None):
    pages = json.loads(
        bot_issues.gh(
            "api", "--paginate", "--slurp", f"repos/{REPO}/{path}{'&' if '?' in path else '?'}per_page=100"
        )
    )
    require(isinstance(pages, list) and pages, f"unreadable listing: {path}")
    results = []
    for page in pages:
        rows = page[key] if key else page
        require(
            isinstance(rows, list) and all(isinstance(item, dict) for item in rows),
            f"malformed listing: {path}",
        )
        results.extend(rows)
    if key:
        require(len(results) == pages[0]["total_count"], f"incomplete listing: {path}")
    return results


@contextmanager
def app_token():
    """Only a GitHub App installation can use /installation/repositories."""
    token = os.environ.get("TRAIN_TOKEN")
    require(token and token != os.environ.get("GH_TOKEN"), "release train needs a separate App token")
    old = os.environ.get("GH_TOKEN")
    os.environ["GH_TOKEN"] = token
    try:
        yield
    finally:
        if old is None:
            os.environ.pop("GH_TOKEN")
        else:
            os.environ["GH_TOKEN"] = old


def check_app():
    require(os.environ.get("APP_SLUG", "") in ("", APP.removesuffix("[bot]")), "wrong orchestrator App")
    with app_token():
        result = json.loads(bot_issues.gh("api", "installation/repositories?per_page=1"))
        require(result["total_count"] > 0 and result["repositories"], "installation token required")


def variables():
    with app_token():
        rows = listing("actions/variables", "variables")
    values = {}
    for row in rows:
        name, value = row["name"], row["value"]
        require(
            isinstance(name, str) and isinstance(value, str) and name not in values,
            "invalid repository variables",
        )
        values[name] = value
    return values


def ref(name):
    """Only a complete, successful prefix listing may prove the ref absent."""
    rows = read(f"git/matching-refs/{name}")
    require(isinstance(rows, list), "unreadable ref list")
    found = []
    for row in rows:
        require(row["ref"].startswith("refs/" + name), "unexpected ref")
        if row["ref"] == "refs/" + name:
            sha = row["object"]["sha"]
            require(SHA.fullmatch(sha), "bad ref SHA")
            found.append(sha)
    require(len(found) <= 1, "ambiguous ref")
    return found[0] if found else ""


def pull(number, head):
    pr = read(f"pulls/{number}")
    require(
        pr["state"] == "open"
        and pr["number"] == number
        and pr["base"]["ref"] == "main"
        and pr["base"]["repo"]["full_name"] == pr["head"]["repo"]["full_name"] == REPO
        and pr["head"]["ref"] == BRANCH
        and pr["head"]["sha"] == head
        and type(pr["draft"]) is bool
        and not pr["draft"]
        and (pr["mergeable"] is None or type(pr["mergeable"]) is bool),
        "release PR changed, is a draft or is not a same-repository PR against main",
    )
    require(isinstance(pr["user"]["login"], str) and pr["user"]["login"], "unreadable PR author")
    return pr


def proposal(head):
    rows = listing(f"pulls?state=open&head=sparq-org:{BRANCH}")
    require(len(rows) <= 1, "ambiguous release PR")
    if not rows:
        return None
    require(head, "release PR without a branch")
    return pull(rows[0]["number"], head)


@dataclass(frozen=True)
class Review:
    login: str
    state: str
    commit: str
    submitted: datetime
    id: int


def reviews(number):
    result = []
    for row in listing(f"pulls/{number}/reviews"):
        state = row["state"]
        if state == "PENDING":
            continue
        require(state in {"APPROVED", "DISMISSED", "COMMENTED", "CHANGES_REQUESTED"}, "unknown review state")
        login, sha = row["user"]["login"], row["commit_id"]
        submitted = datetime.fromisoformat(row["submitted_at"])
        require(
            login and SHA.fullmatch(sha) and submitted.tzinfo and type(row["id"]) is int, "malformed review"
        )
        result.append(Review(login, state, sha, submitted, row["id"]))
    return tuple(result)


def latest_review(rows, maintainer):
    return max(
        (row for row in rows if row.login.casefold() == maintainer.casefold() and row.state != "DISMISSED"),
        key=lambda r: (r.submitted, r.id),
        default=None,
    )


def ci_fast(number, head):
    """Check the real required job of the newest PR run on this exact head."""
    runs = listing(f"actions/workflows/ci-fast.yml/runs?event=pull_request&head_sha={head}", "workflow_runs")
    relevant = [
        r
        for r in runs
        if r["event"] == "pull_request"
        and r["head_sha"] == head
        and r["head_branch"] == BRANCH
        and r["head_repository"]["full_name"] == REPO
        and any(p["number"] == number for p in r["pull_requests"])
    ]
    if not relevant:
        return False
    run = max(relevant, key=lambda r: r["id"])
    if run["status"] != "completed" or run["conclusion"] != "success":
        return False
    jobs = listing(f"actions/runs/{run['id']}/jobs", "jobs")
    checks = [j for j in jobs if j["name"] == "ci-fast"]
    return (
        len(checks) == 1
        and checks[0]["head_sha"] == head
        and checks[0]["status"] == "completed"
        and checks[0]["conclusion"] == "success"
    )


def build_evidence(info, tree):
    run = read(f"actions/runs/{info.run}")
    if not (
        run["path"] == ".github/workflows/release-train.yml"
        and run["event"] in ("schedule", "workflow_dispatch")
        and run["head_repository"]["full_name"] == REPO
        and run["head_branch"] == "main"
        and run["head_sha"] == info.base
    ):
        raise Foreign("commit does not identify a release-train build on main")
    name = info.artifact(tree)
    rows = listing(f"actions/runs/{info.run}/artifacts?name={name}", "artifacts")
    if len(rows) != 1 or rows[0]["name"] != name or rows[0]["expired"] is not False:
        raise Foreign("no matching build artifact for the release tree and previous head")


def health(commit=None):
    """Use main_health's newest verdict for every suite, without swallowing read failures."""

    def verdict(workflow):
        runs = main_health.suite_runs(workflow, head_sha=commit)
        if not runs:
            return workflow, main_health.UNKNOWN, "no run"
        run = runs[0]
        require(
            run["head_sha"] == commit if commit else run["head_branch"] == "main",
            "run returned for a different commit or branch",
        )
        if run["conclusion"] in {"cancelled", "failure"}:
            require(main_health.job_summary(run)["readable"], "unreadable jobs or annotations")
        return workflow, main_health.run_state(run), run["conclusion"] or run["status"]

    with ThreadPoolExecutor(max_workers=8) as pool:
        results = list(pool.map(verdict, main_health.SUITES))
    state = main_health.worst(v for _, v, _ in results)
    details = ", ".join(f"{w} ({note})" for w, v, note in results if v != main_health.PASSED)
    return state, details


def tagging():
    return any(run["status"] != "completed" for run in main_health.suite_runs("release-plz.yml"))


def failure(tag, sha):
    for workflow in ("release.yml", "publish.yml"):
        runs = main_health.suite_runs(workflow, head_sha=sha)
        latest = next((r for r in runs if r["head_sha"] == sha and r["head_branch"] == tag), None)
        if (
            latest
            and latest["status"] == "completed"
            and latest["conclusion"] in main_health.RED_CONCLUSIONS | {"cancelled"}
        ):
            return f"{workflow} failed for {tag}. Inspect {latest['html_url']} before retrying failed jobs."
    return ""


def report(reason):
    body = "Automated release train report.\n\n" + reason
    existing = next((i for i in bot_issues.open_bot_issues() if i["title"] == ISSUE), None)
    if existing is None:
        bot_issues.api("issues", "POST", title=ISSUE, body=body)
    elif existing["body"] != body:
        bot_issues.api(f"issues/{existing['number']}", "PATCH", body=body)


def retry_tag():
    bot_issues.gh(
        "api", "-X", "POST", f"repos/{REPO}/actions/workflows/release-plz.yml/dispatches", "-f", "ref=main"
    )


def marker(version):
    return f"<!-- release-train:requested-v{version} -->"


def requested(pr, version):
    return marker(version) in (pr["body"] or "").splitlines()


def body(version, reason=""):
    text = (
        f"Automated release train proposal for v{version}.\n\n"
        "Review the version records, changelog and guest pin. The release train "
        "rechecks this head and main before squash-merging."
    )
    if reason:
        text += f"\n\n{marker(version)}\n{reason}"
    return text


def propose(pr, version):
    if pr is None:
        created = bot_issues.api(
            "pulls", "POST", title=title(version), body=body(version), head=BRANCH, base="main"
        )
        require(created["user"]["login"] == APP, "unexpected release PR author")
    else:
        # Keep the once-per-version request marker and its reason across refreshes.
        content = pr["body"] if requested(pr, version) else body(version)
        if pr["title"] != title(version) or pr["body"] != content:
            bot_issues.api(f"pulls/{pr['number']}", "PATCH", title=title(version), body=content)


def landing(number, enable):
    path = f"issues/{number}/labels"
    if enable:
        if not any(item["name"] == LABEL for item in listing("labels")):
            bot_issues.api(
                "labels",
                "POST",
                name=LABEL,
                color="0E8A16",
                description="Hold other merges while the release train lands this version",
            )
        labels = bot_issues.api(path, "POST", labels=[LABEL])
        require(any(label["name"] == LABEL for label in labels), "landing label was not applied")
    else:
        bot_issues.api(path + "/" + quote(LABEL, safe=""), "DELETE")


def ask(pr, version, maintainer, reason):
    path = f"pulls/{pr['number']}"
    if not any(user["login"].casefold() == maintainer.casefold() for user in pr["requested_reviewers"]):
        response = bot_issues.api(path + "/requested_reviewers", "POST", reviewers=[maintainer])
        require(
            any(u["login"].casefold() == maintainer.casefold() for u in response["requested_reviewers"]),
            "review request was not accepted",
        )
    bot_issues.api(path, "PATCH", body=body(version, reason))


def merge(pr):
    result = bot_issues.api(
        f"pulls/{pr.number}/merge",
        "PUT",
        merge_method="squash",
        commit_title=f"{title(pr.version)} (#{pr.number})",
        sha=pr.head,
    )
    require(result["merged"] is True, "GitHub did not merge the approved head")
