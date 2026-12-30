"""Queue ordering and the final authorization, with no live writes."""

import contextlib
import datetime as dt
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

MERGE = Path(__file__).resolve().parents[1] / "merge"
sys.path.insert(0, str(MERGE))  # As for the scripts themselves.
shared = importlib.import_module("merge_state")

spec = importlib.util.spec_from_file_location("queue_under_test", MERGE / "merge_queue.py")
q = importlib.util.module_from_spec(spec)
spec.loader.exec_module(q)


REAL_RUN = shared.State.run


def denied(*args, **kwargs):
    raise AssertionError(f"network disabled in queue tests: {args}")


# End-to-end calls use a separate interpreter with only a fake gh on PATH.
q.GitHub.api = q.GitHub.land = q.GitHub.fetch = shared.State.run = denied

T0 = dt.datetime(2026, 12, 29, 14, 0, tzinfo=dt.timezone.utc)
MIN = dt.timedelta(minutes=1)


def sha(n):
    return f"{n:040x}"


class Memory:
    """The shared state without Git."""

    def __init__(self):
        self.data = {}

    def read(self):
        return dict(self.data)

    def change(self, edit):
        for name, text in edit(self.read()).items():
            self.data.pop(name, None)
            if text is not None:
                self.data[name] = text

    def entry(self, n):
        return json.loads(self.data[f"{n}.json"])


class Fake:
    """GitHub with pull requests as data. `stale` holds those whose green run is too old."""

    def __init__(self):
        self.prs, self.landed, self.reruns, self.stale, self.conflicts = {}, [], [], set(), set()
        self.codes, self.retest, self.main = {}, True, "main"
        self.docs_reads = []

    def pr(self, n, files, check="success", **kw):
        if check == "rerun":
            self.reruns.append(n)
            check = "running"
        self.prs[n] = {
            "files": files,
            "check": check,
            "pull": {
                "state": "open",
                "draft": False,
                "merged": False,
                "changed_files": len(files),
                "head": {"sha": sha(n), "ref": f"topic-{n}"},
                "base": {"ref": "main"},
                "body": f"thread=cmsg_{n}",
                **kw,
            },
        }

    def pull(self, n):
        return self.prs[n]["pull"]

    def files(self, n, count):
        return self.prs[n]["files"]

    def docs_runs(self, head):
        self.docs_reads.append(head)
        return []

    def newest_run(self, s):
        c = next(p["check"] for p in self.prs.values() if p["pull"]["head"]["sha"] == s)
        if c == "none":
            return None
        status = {"running": "in_progress", "queued": "queued"}.get(c, "completed")
        return {
            "id": int(s, 16),
            "run_attempt": 1 + self.reruns.count(int(s, 16)),
            "repeats": self.reruns.count(int(s, 16)),
            "status": status,
            "conclusion": c if status == "completed" else None,
        }

    def can_retest(self, run):
        return self.retest

    def rerun(self, i):
        self.reruns.append(i)
        self.prs[i]["check"] = "running"
        self.stale.discard(i)

    def fetch(self, prs):
        pass

    def merge(self, a, b):
        def names(x):
            if isinstance(x, frozenset):
                return x
            x = x.rsplit("/", 1)[-1]
            return frozenset() if x == "main" else frozenset([int(x, 16) if len(x) == 40 else int(x)])

        both = names(a) | names(b) | {0}
        return None if any(set(c) <= both for c in self.conflicts) else both - {0} or frozenset([-1])

    def land(self, e):
        n = e["pr"]
        if n in self.codes:
            return self.codes[n], "code"
        if n in self.stale:
            return q.STALE, "main has changed"
        self.landed.append(n)
        self.prs[n]["pull"]["state"] = "closed"
        for m, p in self.prs.items():
            if p["pull"]["state"] == "open" and q.crates(p["files"]) & q.crates(self.prs[n]["files"]):
                self.stale.add(m)
        return 0, f"merged #{n}"


class Order(unittest.TestCase):
    def setUp(self):
        self.state = Memory()
        for item in (
            patch.object(q, "STATE", self.state),
            patch.dict(os.environ, {"BUILT_WITH": "", "FIXES_MAIN": ""}),
        ):
            item.start()
            self.addCleanup(item.stop)
        os.environ.pop("SIDE_CHECK_OK", None)
        self.gh = Fake()

    def add(self, n, at=0):
        return q.add(self.gh, n, sha(n), "t", "m", T0 + at * MIN)

    def drain(self, at, asked=None):
        d = q.Queue(self.gh, T0 + at * MIN, asked)
        with contextlib.redirect_stdout(io.StringIO()):
            d.drain()
        return " | ".join(d.say)

    def left(self):
        return [e["pr"] for e in q.read_queue()]

    def test_only_ready_entries_cost_a_docs_listing(self):
        for n, crate, check in ((1, "a", "rerun"), (2, "a", "success"),
                                (3, "b", "failure"), (4, "c", "success")):
            self.gh.pr(n, [f"crates/{crate}/x.rs"], check)
            self.add(n, n)
        self.drain(5)
        self.assertEqual(self.gh.docs_reads, [sha(4)])
        self.assertEqual(self.gh.landed, [4])

    def test_side_check_reason_belongs_to_one_reviewed_head(self):
        self.gh.pr(1, ["docs/x"])
        with patch.dict(os.environ, {"SIDE_CHECK_OK": "same spelling failure on main"}):
            self.add(1)
        self.assertEqual(self.add(1, 1).get("side_check_ok"), "same spelling failure on main")
        self.gh.prs[1]["pull"]["head"]["sha"] = sha(2)
        changed = q.add(self.gh, 1, sha(2), "t", "m", T0 + 2 * MIN)
        self.assertFalse(changed.get("side_check_ok"))

    def test_unrelated_green_ones_merge_at_once_past_a_running_check(self):
        self.gh.pr(1, ["crates/a/x.rs"], "running")
        self.gh.pr(2, ["crates/b/x.rs"])
        self.add(1)
        self.add(2, 1)
        self.drain(2)
        self.assertEqual((self.gh.landed, self.left()), ([2], [1]))

    def test_each_merge_refreshes_main_before_the_next_simulation(self):
        for n in (1, 2, 3):
            self.gh.pr(n, [f"crates/{n}/file.rs"])
            self.add(n, n)
        seen = []
        merge = self.gh.merge

        def fetch(prs):
            self.gh.main = f"tip-{len(self.gh.landed)}/main"

        def simulate(base, head):
            seen.append((base, head))
            return merge(base, head)

        self.gh.fetch, self.gh.merge = fetch, simulate
        self.drain(4)
        self.assertEqual(seen, [("tip-0/main", sha(1)), ("tip-1/main", sha(2)), ("tip-2/main", sha(3))])
        self.assertEqual(self.gh.landed, [1, 2, 3])

    def test_ready_entry_passes_first_check_then_older_entry_retests_and_merges(self):
        self.gh.pr(1, ["crates/a/x.rs"], "running")
        self.gh.pr(2, ["crates/a/y.rs"])
        self.add(1)
        self.add(2, 1)
        self.drain(2)
        self.assertEqual((self.gh.landed, self.left()), ([2], [1]))
        self.gh.prs[1]["check"] = "success"
        self.drain(20)
        self.assertEqual((self.gh.landed, self.gh.reruns, self.left()), ([2], [1], [1]))
        self.gh.prs[1]["check"] = "success"
        self.drain(40)
        self.assertEqual((self.gh.landed, self.left()), ([2, 1], []))

    def test_first_check_still_blocks_a_conflict_in_the_same_crate(self):
        self.gh.pr(1, ["crates/a/x.rs"], "running")
        self.gh.pr(2, ["crates/a/x.rs"])
        self.gh.conflicts.add((1, 2))
        self.add(1)
        self.add(2, 1)
        self.assertIn("they conflict", self.drain(2))
        self.assertEqual(self.gh.landed, [])

    def test_a_queued_check_that_cannot_refresh_reserves_its_crate(self):
        self.gh.pr(1, ["crates/a/x.rs"], "queued")
        self.gh.pr(2, ["crates/a/y.rs"])
        self.add(1)
        self.add(2, 1)
        self.gh.retest = False
        self.assertIn("both change crates/a/", self.drain(2))
        self.assertEqual(self.gh.landed, [])
        self.gh.retest = True
        self.drain(3)
        self.assertEqual(self.gh.landed, [2])

    def test_a_busy_entry_reports_its_own_check_and_only_holds_conflicts(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.gh.codes[1] = q.WAITS
        self.gh.pr(2, ["crates/a/y.rs", "crates/b/y.rs"], "running")
        self.gh.pr(3, ["crates/b/z.rs"])
        for n in (1, 2, 3):
            self.add(n, n)
        self.drain(4)
        self.assertEqual((self.gh.landed, self.left()), ([3], [1, 2]))
        self.assertEqual(q.load(q.entry_path(2))["note"], "waiting for ci-fast to finish")
        self.gh.prs[2]["check"] = "success"
        self.gh.pr(4, ["crates/b/x.rs"])
        self.add(4, 5)
        self.drain(6)
        self.assertEqual((self.gh.landed, self.left()), ([3], [1, 2, 4]))
        self.assertIn("waits for #1", q.load(q.entry_path(2))["note"])
        self.assertIn("waits for #2", q.load(q.entry_path(4))["note"])

    def test_the_one_being_tested_again_is_protected(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.gh.pr(2, ["crates/a/y.rs"])
        self.gh.stale.add(1)
        self.add(1)
        self.add(2, 1)
        self.assertIn("waits for #1", self.drain(2))
        self.assertIn("waits for #1", self.drain(3))
        self.assertEqual((self.gh.landed, self.gh.reruns), ([], [1]))
        # The queue knows it requested a repeat even if the run listing lags.
        with patch.object(self.gh, "reruns", []):
            self.assertIn("waits for #1", self.drain(4))

    def test_a_conflict_with_an_older_one_waits(self):
        self.gh.pr(1, ["README.md"], "running")
        self.gh.pr(2, ["README.md"])
        self.gh.conflicts = {(1, 2)}
        self.add(1)
        self.add(2, 1)
        self.assertIn("they conflict", self.drain(2))
        self.gh.conflicts = set()
        self.drain(3)
        self.assertEqual(self.gh.landed, [2])

    def test_failed_moved_draft_and_conflicting_ones_hold_nothing(self):
        for kind in ("failure", "moved", "draft", "conflict", "dirty", "blocked"):
            with self.subTest(kind):
                self.setUp()
                self.gh.pr(1, ["crates/a/x.rs"])
                self.gh.pr(2, ["crates/a/y.rs"])
                self.add(1)
                self.add(2, 1)
                if kind == "failure":
                    self.gh.prs[1]["check"] = "failure"
                if kind == "moved":
                    self.gh.prs[1]["pull"]["head"] = {"sha": sha(99)}
                if kind == "draft":
                    self.gh.prs[1]["pull"]["draft"] = True
                if kind == "conflict":
                    self.gh.conflicts = {(1,)}
                if kind == "dirty":
                    self.gh.prs[1]["pull"]["mergeable_state"] = "dirty"
                if kind == "blocked":
                    self.gh.codes[1] = 1
                said = self.drain(2)
                self.assertEqual((self.gh.landed, self.left()), ([2], [1]))
                self.assertIn("cmsg_1", said)

    def test_the_hold_ends_but_the_place_stays(self):
        self.gh.pr(1, ["crates/a/x.rs"], "rerun")
        self.gh.pr(2, ["crates/a/y.rs"])
        self.add(1)
        self.add(2, 1)
        self.drain(100)
        self.assertEqual(self.gh.landed, [])
        self.drain(101)
        self.assertEqual((self.gh.landed, self.left()), ([2], [1]))

    def test_a_drain_on_hold_checks_only_the_fix_and_the_callers_entry(self):
        for n in (1, 2, 3):
            self.gh.pr(n, [f"crates/{n}/x.rs"])
            self.add(n, n)
        with patch.dict(os.environ, {"FIXES_MAIN": "1"}):
            self.add(3, 3)
        self.gh.codes[2] = q.WAITS
        self.state.change(lambda files: {q.MAIN_HOLD: "fix #3\n"})
        self.assertIn("Every merge waits: fix #3", self.drain(4, asked=2))
        self.assertEqual(self.gh.docs_reads, [sha(2), sha(3)])
        self.assertEqual((self.gh.landed, self.left()), ([3], [1, 2]))

    def test_time_on_hold_does_not_count(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.add(1)
        self.state.change(lambda files: {q.MAIN_HOLD: "fix #3\n"})
        self.drain(13 * 60)
        self.assertEqual(self.left(), [1])
        q.resume(T0 + 14 * 60 * MIN)
        self.assertEqual(q.held(), "")
        e = q.read_queue()[0]
        self.assertEqual((e["joined"], e["hold_from"]),
                         (T0.isoformat(), (T0 + 14 * 60 * MIN).isoformat()))
        self.drain(15 * 60)
        self.assertEqual(self.gh.landed, [1])

    def test_resume_without_a_hold_changes_no_entry(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        before = self.add(1)
        q.resume(T0 + 5 * MIN)
        self.assertEqual(q.read_queue(), [before])

    def test_calling_again_earns_no_new_time_but_a_new_head_does(self):
        self.gh.pr(1, ["crates/a/x.rs"], "running")
        self.add(1)
        e = self.add(1, 60)
        self.assertEqual(e["hold_from"], T0.isoformat())
        self.gh.prs[1]["pull"]["head"]["sha"] = sha(77)
        e = q.add(self.gh, 1, sha(77), "t", "m", T0 + 60 * MIN)
        self.assertEqual((e["joined"], e["hold_from"]), (T0.isoformat(), (T0 + 60 * MIN).isoformat()))

    def test_reruns_are_limited_and_need_a_check_that_can(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.add(1)
        self.gh.codes[1] = q.STALE
        for i in range(6):
            self.drain(i)
            self.gh.prs[1]["check"] = "success"
        self.assertEqual(len(self.gh.reruns), 3)
        self.setUp()
        self.gh.retest = False
        self.gh.pr(1, ["crates/a/x.rs"])
        self.add(1)
        self.gh.stale.add(1)
        self.assertIn("stuck", self.drain(1))
        self.assertEqual(self.gh.reruns, [])

    def test_the_fix_of_main_passes_everyone(self):
        self.gh.pr(1, ["crates/a/x.rs"], "rerun")
        self.add(1)
        os.environ["FIXES_MAIN"] = "1"
        self.gh.pr(2, ["crates/a/y.rs"])
        self.add(2, 1)
        self.drain(2)
        self.assertEqual(self.gh.landed, [2])

    def test_an_unreadable_run_keeps_its_crate_and_allows_unrelated_work(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.gh.pr(2, ["crates/b/y.rs"])
        self.gh.pr(3, ["crates/a/z.rs"])
        self.add(1)
        self.add(2, 1)
        self.add(3, 2)
        real = self.gh.newest_run

        def broken(s):
            if s == sha(1):
                raise RuntimeError("502")
            return real(s)

        self.gh.newest_run = broken
        said = self.drain(3)
        self.assertIn("502", said)
        self.assertIn("waits for #1", said)
        self.assertEqual((self.gh.landed, self.left()), ([2], [1, 3]))

    def test_closed_and_forgotten_ones_leave(self):
        self.gh.pr(1, ["a.md"], state="open")
        self.gh.pr(2, ["b.md"], "failure")
        self.add(1)
        self.add(2)
        self.gh.prs[1]["pull"]["state"] = "closed"
        self.drain(1)
        self.assertEqual(self.left(), [2])
        self.drain(60 * 13)
        self.assertEqual(self.left(), [])

    def test_only_the_open_reviewed_head_joins(self):
        self.gh.pr(1, ["a.md"])
        with self.assertRaises(SystemExit):
            q.add(self.gh, 1, sha(5), "t", "m", T0)
        self.gh.prs[1]["pull"]["draft"] = True
        with self.assertRaises(SystemExit):
            self.add(1)
        self.assertEqual(self.left(), [])

    def test_only_exact_one_bypasses_queue_order_and_time_is_join_time_not_pr_number(self):
        self.gh.pr(90, ["crates/a/x.rs"], "rerun")
        self.gh.pr(2, ["crates/a/y.rs"])
        self.add(90)
        os.environ["FIXES_MAIN"] = "0"
        self.add(2, 1)
        self.assertIn("waits for #90", self.drain(2))
        self.assertEqual((self.left(), self.gh.landed), ([90, 2], []))

    def test_a_chain_of_reservations_is_bounded_even_with_repeated_drains(self):
        for n, paths in (
            (1, ["crates/a/x.rs"]),
            (2, ["crates/a/x.rs", "crates/b/y.rs"]),
            (3, ["crates/b/y.rs"]),
        ):
            self.gh.pr(n, paths, "rerun" if n < 3 else "success")
            self.add(n, n)
        for minute in (10, 50, 100):
            self.assertIn("waits for #2", self.drain(minute))
        self.drain(103)
        self.assertEqual(self.gh.landed, [3])

    def test_new_arrival_during_drain_is_seen_without_rechecking_every_waiter(self):
        self.gh.pr(1, ["crates/a/x.rs"], "running")
        self.gh.pr(2, ["crates/b/y.rs"])
        self.add(1)
        real = self.gh.newest_run
        checks = []

        def arrive(s):
            checks.append(s)
            if len(checks) == 1:
                self.add(2, 2)
            return real(s)

        self.gh.newest_run = arrive
        self.drain(3)
        self.assertEqual((checks, self.gh.landed), ([sha(1), sha(2)], [2]))

    def test_old_drain_cannot_overwrite_a_replacement_or_revive_a_withdrawal(self):
        self.gh.pr(1, ["README.md"], "running")
        self.gh.pr(2, ["docs.md"], "running")
        self.add(1)
        self.add(2)
        real = self.gh.newest_run

        def change(s):
            run = real(s)
            if s == sha(1):
                self.gh.pull(1)["head"]["sha"] = sha(33)
                q.add(self.gh, 1, sha(33), "new", "different", T0 + MIN)
            if s == sha(2):
                q.main(["leave", "2"])
            return run

        self.gh.newest_run = change
        self.drain(2)
        self.assertEqual(
            [(e["pr"], e["sha"], e["message"]) for e in q.read_queue()], [(1, sha(33), "different")]
        )

    def test_a_file_disappearing_during_listing_or_fetch_is_no_authorization(self):
        for n in (1, 2, 3):
            self.gh.pr(n, ["a.md"])
            self.add(n)
        load = q.load

        def vanish(name):
            if name == q.entry_path(1):
                self.state.data.pop(name, None)
            return load(name)

        self.gh.fetch = lambda prs: self.state.data.pop("2.json", None)
        with patch.object(q, "load", vanish):
            self.drain(1)
        self.assertEqual((self.gh.landed, self.left()), ([3], []))

    def test_unreadable_file_list_does_not_break_every_younger_entry(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.gh.pr(2, ["crates/b/y.rs"])
        self.add(1)
        self.add(2)
        real = self.gh.files

        def files(n, count):
            if n == 1:
                raise RuntimeError("offline")
            return real(n, count)

        self.gh.files = files
        self.assertIn("offline", self.drain(3))
        self.assertEqual((self.gh.landed, self.left()), ([2], [1]))

    def test_each_stuck_thread_and_its_next_action_are_shown_even_when_another_merges(self):
        for n in (1, 2, 3):
            self.gh.pr(n, ["docs.md"], "success" if n == 1 else "failure")
        self.add(1)
        self.add(2)
        out = io.StringIO()
        with (
            patch.object(q, "GitHub", return_value=self.gh),
            patch.object(q, "now", return_value=T0),
            contextlib.redirect_stdout(out),
        ):
            self.assertEqual(q.main(["add", "3", sha(3), "third"]), 1)
        self.assertEqual(self.gh.landed, [1])
        self.assertIn("#2 (thread cmsg_2) stuck", out.getvalue())
        self.assertIn("#3 (thread cmsg_3) stuck", out.getvalue())
        self.assertIn("#3 needs your attention", out.getvalue())
        self.assertIn("inspect the run and fix it", out.getvalue())

    def test_moved_head_before_a_repeat_is_not_restarted(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.add(1)

        def move(entry):
            self.gh.pull(1)["head"]["sha"] = sha(22)
            return 3, "stale"

        self.gh.land = move
        self.gh.newest_run = lambda s: {
            "id": 1,
            "run_attempt": 1,
            "repeats": 0,
            "status": "completed",
            "conclusion": "success",
        }
        self.assertIn("stuck: head moved", self.drain(5))
        self.assertEqual(self.gh.reruns, [])

    def test_a_late_failure_or_withdrawal_frees_the_crate_and_never_restarts(self):
        for action in ("failure", "withdraw"):
            with self.subTest(action=action):
                self.setUp()
                for n in (1, 2):
                    self.gh.pr(n, ["crates/a/x.rs"])
                    self.add(n, n)
                land = self.gh.land

                def change(entry, action=action, land=land):
                    if entry["pr"] == 2:
                        return land(entry)
                    if action == "failure":
                        self.gh.prs[1]["check"] = "failure"
                    else:
                        q.main(["leave", str(entry["pr"])])
                    return 3, "stale"

                self.gh.land = change
                self.drain(5)
                self.assertEqual((self.gh.landed, self.gh.reruns), ([2], []))

    def test_a_check_that_started_during_the_drain_does_not_get_repeated(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.add(1)

        def start(entry):
            self.gh.prs[1]["check"] = "running"
            return 3, "stale"

        self.gh.land = start
        self.assertIn("check changed", self.drain(5))
        self.assertEqual(self.gh.reruns, [])

    def test_no_check_yet_reserves_a_turn_and_corrupt_files_do_not_break_the_listing(self):
        self.gh.pr(1, ["crates/a/x.rs"], "none")
        self.gh.pr(2, ["crates/a/y.rs"])
        oldest = self.add(1)
        self.add(2, 1)
        for wrong in ({"pr": 3, "sha": "broken"}, {"pr": 4, "joined": "2026-12-29"}):
            self.state.data[f"{wrong['pr']}.json"] = json.dumps({**oldest, **wrong})
        errors = io.StringIO()
        with contextlib.redirect_stderr(errors):
            self.assertIn("waits for #1", self.drain(3))
            self.assertEqual(self.left(), [1, 2])
        for number in (3, 4):
            self.assertIn(f"Cannot read {number}.json", errors.getvalue())
        self.assertEqual(self.gh.landed, [])

    def test_all_source_families_reserve_only_their_own_crate(self):
        roots = ["crates", "vendor", "gui", "bindings", "js", "zk", "proof-methods"]
        names = [
            f"{root}/a/file.{ext}"
            for root, ext in zip(roots, ("rs", "toml", "ts", "tsx", "js", "nr", "rs"))
        ]
        self.assertEqual(
            q.crates([*names, "crates/b/readme.md", "docs/y/p.rs", "a.rs"]),
            {f"{root}/a/" for root in roots},
        )


class Git(unittest.TestCase):
    def test_the_real_remote_runners_are_poisoned(self):
        gh = q.GitHub()
        for call in (gh.api, gh.land, gh.fetch):
            with self.assertRaises(AssertionError):
                call("forbidden")

    def test_merge_reads_conflicts_without_touching_the_clone(self):
        with tempfile.TemporaryDirectory() as d:
            gh = q.GitHub()
            gh.dir = d

            def g(*a):
                r = gh.git("-c", "user.name=a", "-c", "user.email=a@a", *a)
                self.assertEqual(r.returncode, 0, r.stderr)
                return r.stdout.strip()

            def branch(name, text, file="f"):
                g("checkout", "-qB", name, "main")
                Path(d, file).write_text(text)
                g("add", ".")
                g("commit", "-qm", name)

            g("init", "-qb", "main")
            Path(d, "f").write_text("0\n")
            g("add", ".")
            g("commit", "-qm", "0")
            branch("a", "1\n")
            branch("b", "2\n")
            branch("c", "x\n", "g")
            head = g("rev-parse", "HEAD")
            after = gh.merge("main", "a")
            self.assertIsNone(gh.merge(after, "b"))
            self.assertIsNotNone(gh.merge(after, "c"))
            self.assertEqual((g("rev-parse", "HEAD"), g("status", "--short")), (head, ""))
            with self.assertRaises(RuntimeError):
                gh.merge("main", "nothing")
            self.assertEqual(g("show", "-s", "--format=%P", after), g("rev-parse", "main"))


class Shared(unittest.TestCase):
    """Two projects, each with a clone of one remote."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.bare = root / "github"
        origin = "https://github.com/sparq-org/sparq"

        def git(*args):
            subprocess.run(["git", *map(str, args)], check=True, capture_output=True)

        git("init", "-q", "--bare", self.bare)
        self.clones = []
        for name in ("one", "two"):
            git("init", "-q", root / name)
            git("-C", root / name, "remote", "add", "origin", origin)
            git("-C", root / name, "config", f"url.{self.bare.as_uri()}.insteadOf", origin)
            self.clones.append(Remote(root / name))
        self.one, self.two = self.clones

    def test_each_sees_the_other_and_no_update_is_lost(self):
        self.assertEqual(self.one.read(), {})
        self.one.put("1.json", "one")
        self.assertEqual(self.two.read(), {"1.json": "one", "README.md": shared.README})
        tries = []

        def edit(files):
            tries.append(sorted(files))
            if len(tries) == 1:
                self.one.put("2.json", "between")
            return {"3.json": "two", "1.json": None}

        with patch.object(shared.time, "sleep"):
            self.two.change(edit)
        self.assertEqual(tries, [["1.json", "README.md"], ["1.json", "2.json", "README.md"]])
        self.assertEqual(sorted(self.one.read()), ["2.json", "3.json", "README.md"])

    def test_two_first_changes_both_count(self):
        def edit(files):
            if not files:
                self.one.put("1.json", "one")
            return {"2.json": "two"}

        with patch.object(shared.time, "sleep"):
            self.two.change(edit)
        self.assertEqual(sorted(self.one.read()), ["1.json", "2.json", "README.md"])

    def test_no_change_makes_no_commit(self):
        self.one.put("1.json", "one")
        tip = self.one.look()[0]
        self.two.put("1.json", "one")
        self.two.put("9.json", None)
        self.assertEqual(self.one.look()[0], tip)

    def test_only_one_gets_the_lease(self):
        a, b = shared.Lease(self.one), shared.Lease(self.two)

        def late(files, edit):
            if shared.LEASE not in files:
                a.take()
            return edit(files)

        change = self.two.change
        with patch.object(self.two, "change", lambda edit: change(lambda files: late(files, edit))), \
                patch.object(shared.time, "sleep"), self.assertRaises(shared.Busy):
            b.take()
        a.confirm(self.one.read())
        b.release()
        a.confirm(self.one.read())
        a.release()
        b.take()
        with self.assertRaises(shared.Busy):
            a.confirm(self.one.read())

    def test_a_refused_push_is_an_error_and_a_lost_answer_is_not(self):
        real = self.one.run

        def lost(*args, **kwargs):
            done = real(*args, **kwargs)
            if args[0] == "push":
                done.returncode = 1
            return done

        with patch.object(self.one, "run", lost):
            self.one.put("1.json", "one")
        self.assertIn("1.json", self.two.read())
        hook = self.bare / "hooks/pre-receive"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text("#!/bin/sh\necho not allowed >&2\nexit 1\n")
        hook.chmod(0o755)
        with patch.object(shared.time, "sleep"), self.assertRaisesRegex(RuntimeError, "not allowed"):
            shared.Lease(self.one).take()

    def test_another_remote_is_never_read_or_changed(self):
        self.one.git("remote", "set-url", "origin", self.bare.as_uri())
        with self.assertRaisesRegex(RuntimeError, "clone of sparq-org/sparq"):
            self.one.put("1.json", "one")
        self.assertEqual(self.two.read(), {})


# A different process per REST call, as in production. All writes stop in the log.
FAKE_GH = r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

assert sys.argv[1] == "api" and sys.argv[2].startswith("repos/sparq-org/sparq/"), sys.argv
path = sys.argv[2].removeprefix("repos/sparq-org/sparq/")
key = path.split("?")[0]
log = Path(os.environ["CALLS"])
previous = sum(json.loads(line)[0].split("?")[0] == key for line in log.read_text().splitlines())
with log.open("a") as out:
    print(json.dumps([path, *sys.argv[3:]]), file=out)
routes = json.loads(Path(os.environ["ROUTES"]).read_text())
result = routes.get(path, routes.get(key, "ERROR"))
if isinstance(result, dict) and "then" in result:
    result = result["then"][min(previous, len(result["then"]) - 1)]
if result == "ERROR":
    sys.exit(f"cannot read {path}")
if result is not None:
    print(json.dumps(result))
"""

FAST = "actions/workflows/ci-fast.yml/runs"
DOCS = "actions/workflows/docs-quality.yml/runs"
MAIN = "actions/workflows/ci-main.yml/runs"
REVIEWS = "pulls/7/ccr/review_threads"
TIP = "git/ref/heads/main"
TAG = "git/matching-refs/tags/v0.1.1"
MERGE_PR = "pulls/7/merge"
STEP = "A re-run tests main as it is now"


def listing(*runs):
    return {"total_count": len(runs), "workflow_runs": list(runs)}


def main_run(conclusion="success"):
    return {
        "status": "completed",
        "conclusion": conclusion,
        "head_branch": "main",
        "event": "workflow_dispatch",
        "head_repository": {"full_name": "sparq-org/sparq"},
    }


def ref(oid):
    return {"ref": "refs/heads/main", "object": {"type": "commit", "sha": oid}}


def names_test(name, *added):
    """Changes at its two ends never conflict in Git."""
    return "\n".join([f"NAMES = [{name!r}]", *["#"] * 9, *added, ""])


class Remote(shared.State):
    """The shared state as another project's clone sees it."""

    run = REAL_RUN

    def __init__(self, directory):
        self.dir = str(directory)

    def put(self, name, text):
        self.change(lambda files: {name: text})


class Guard(unittest.TestCase):
    """Run both copied shell entry points against a real clone and a fake gh on PATH."""

    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        cls.repo, cls.bin = cls.root / "repo", cls.root / "bin"
        cls.repo.mkdir()
        cls.bin.mkdir()
        for command in ("git", "python3", "dirname", "bash"):
            (cls.bin / command).symlink_to(shutil.which(command))
        (cls.bin / "gh").write_text(FAKE_GH)
        (cls.bin / "gh").chmod(0o755)
        cls.env = {
            "PATH": str(cls.bin),
            "SPARQ_CLONE": str(cls.repo),
            "GIT_ALLOW_PROTOCOL": "file",
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "HOME": str(cls.root),
            "LC_ALL": "C.UTF-8",
        }
        cls.at = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)

        def git(*args, **env):
            return subprocess.run(
                ["git", "-c", "user.name=test", "-c", "user.email=t@invalid", *args],
                cwd=cls.repo,
                env={**cls.env, **env},
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()

        def commit(minutes, label):
            git("add", ".")
            date = (cls.at - minutes * MIN).isoformat()
            git("commit", "-qm", label, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)
            return git("rev-parse", "HEAD")

        git("init", "-qb", "main")
        for directory in ("ci", "scripts", "crates/a"):
            (cls.repo / directory).mkdir(parents=True)
        (cls.repo / "ci/post-merge.toml").write_text(
            '[[suite]]\nworkflow="one.yml"\n[[suite]]\nworkflow="two.yml"\n'
            '[[suite]]\nworkflow="optional.yml"\n'
        )
        (cls.repo / "scripts/main_health.py").write_text(
            'SUITES = ("one.yml", "two.yml")\nraise SystemExit("never import this")\n'
        )
        manifest = cls.repo / "Cargo.toml"
        manifest.write_text('[workspace.package]\nversion = "0.1.0"\n')
        (cls.repo / "crates/a/old.rs").write_text("same source\n")
        (cls.repo / "crates/a/kept.rs").write_text("keep the directory\n")
        for path in ("scripts/other.py", "ci/table.toml", "docs/shared.md", "CHANGELOG.md",
                     ".github/shared.yml", ".config/shared.toml", "tools/shared.py"):
            (cls.repo / path).parent.mkdir(parents=True, exist_ok=True)
            (cls.repo / path).write_text("old\n")
        # The test of a script, as in the real case.
        cls.names = cls.repo / "scripts/names.py"
        cls.names.write_text(names_test("old name"))
        workflow = cls.repo / ".github/workflows/ci-fast.yml"
        workflow.parent.mkdir(parents=True)
        workflow.write_text(f"      # - name: {STEP}\n")
        cls.old = commit(241, "earlier version")
        workflow.write_text(f"      - name: {STEP}\n")
        manifest.write_text('[workspace.package]\nversion = "0.1.1"\n')
        cls.version = commit(75, "recent version")
        (cls.repo / "ci/table.toml").write_text("new\n")
        commit(45, "change a table")
        (cls.repo / "ci/table.toml").write_text("old\n")
        commit(42, "revert it")
        git("mv", "crates/a/old.rs", "moved.txt")
        for path in ("docs/shared.md", "CHANGELOG.md", ".github/shared.yml", ".config/shared.toml",
                     "tools/shared.py"):
            (cls.repo / path).write_text("new\n")
        cls.names.write_text(names_test("new name"))
        cls.tip = commit(30, "rename a source away")
        git("checkout", "-qb", "bad-release")
        workflow.write_text(f"      - name: {STEP}\n" * 2)
        manifest.write_text('[workspace.package]\nversion = ""\n')
        cls.empty_version = commit(25, "unreadable version")
        manifest.write_text('[workspace.package]\nversion = "0.1.2"\n')
        (cls.repo / "scripts/main_health.py").write_text('SUITES = ("absent.yml",)\n')
        cls.bad_list = commit(24, "release suite missing from the dispatch table")
        git("checkout", "-q", "--orphan", "no-version-commit")
        manifest.write_text('[workspace.package]\nversion="0.1.2"\n')
        cls.unknown_commit = commit(23, "no version line matching the dispatch rule")
        git("checkout", "-qb", "topic", cls.version)
        (cls.repo / "crates/a/mine.rs").write_text("reviewed")
        cls.names.write_text(names_test("old name", 'assert "old name" in NAMES'))
        cls.head = commit(25, "pull request")
        git("update-ref", "refs/pull/7/head", cls.head)
        origin = "https://github.com/sparq-org/sparq"
        git("remote", "add", "origin", origin)
        git("config", f"url.{cls.repo.as_uri()}.insteadOf", origin)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=self.root)
        self.addCleanup(tmp.cleanup)
        self.cwd = Path(tmp.name)
        self.copy = self.cwd / "queue tools"
        ignored = shutil.ignore_patterns("__pycache__", "cancel-stale-runs.py")
        shutil.copytree(MERGE, self.copy, ignore=ignored)
        # The origin of the clone is the clone itself, so this is GitHub's branch.
        self.remote = Remote(self.repo)
        subprocess.run(["git", "-C", str(self.repo), "update-ref", "-d", shared.BRANCH], check=True)
        self.calls, self.routes = self.cwd / "requests", self.cwd / "routes"
        self.pull = {
            "number": 7,
            "state": "open",
            "head": {"sha": self.head, "ref": "topic"},
            "base": {"ref": "main"},
            "draft": False,
            "merged": False,
            "mergeable": True,
            "mergeable_state": "clean",
            "changed_files": 1,
            "body": "thread=cmsg_seven",
        }
        self.run_info = {
            "id": 81,
            "run_number": 9,
            "status": "completed",
            "conclusion": "success",
            "event": "pull_request",
            "head_sha": self.head,
            "head_branch": "topic",
            "pull_requests": [{"number": 7, "head": self.pull["head"], "base": self.pull["base"]}],
            "run_attempt": 1,
            "created_at": self.when(10),
            "run_started_at": self.when(5),
        }
        self.docs = {**self.run_info, "id": 99, "path": ".github/workflows/docs-quality.yml"}
        self.head_runs = f"actions/runs?head_sha={self.head}&event=pull_request&per_page=100&page=1"
        self.data = {
            DOCS: listing(),
            "pulls/7": self.pull,
            FAST: listing(self.run_info),
            "pulls/7/files": [{"filename": "crates/a/mine.rs"}],
            REVIEWS: [],
            MAIN: listing(main_run()),
            TIP: ref(self.tip),
            "issues": [],
            TAG: [{"ref": "refs/tags/v0.1.1"}],
            MERGE_PR: {"merged": True, "sha": sha(789)},
        }
        self.msg = self.cwd / "a message"
        self.msg.write_text("first line\n\nMore body text.\n")
        self.args = ["7", self.head, "Title with $ and spaces", str(self.msg)]

    def when(self, minutes):
        return (self.at - minutes * MIN).isoformat()

    def invoke(self, code, script="merge-now.sh", args=None, put=False, **env):
        self.calls.write_text("")
        routes = self.data.copy()
        if self.head_runs not in routes:
            docs = routes[DOCS].get("workflow_runs", []) if isinstance(routes[DOCS], dict) else []
            routes[self.head_runs] = listing(
                {**self.run_info, "path": ".github/workflows/ci-fast.yml"},
                *docs)
        self.routes.write_text(json.dumps(routes))
        result = subprocess.run(
            [str(self.copy / script), *(args if args is not None else self.args)],
            cwd=self.cwd,
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
            env={**self.env, "ROUTES": str(self.routes), "CALLS": str(self.calls), **env},
        )
        self.requests = [json.loads(line) for line in self.calls.read_text().splitlines()]
        self.writes = [x for x in self.requests if "-X" in x]
        msg = result.stdout + result.stderr
        self.assertEqual(result.returncode, code, msg)
        self.assertEqual([w[0] for w in self.writes if "PUT" in w], [MERGE_PR] if put else [], msg)
        return msg

    def test_already_merged_on_arrival_only_succeeds_at_the_reviewed_head(self):
        self.pull.update(state="closed", merged=True)
        self.assertIn("already merged", self.invoke(0, "merge-clean.sh"))
        self.assertIn("not open", self.invoke(1, "merge-clean.sh", ["7", sha(95), "wrong"]))
        self.assertFalse(self.writes)

    def test_usage_and_invalid_inputs_do_not_merge(self):
        self.assertIn("Use merge-clean.sh", self.invoke(1, args=[]))
        self.assertIn("merge-clean.sh", self.invoke(2, "merge-clean.sh", []))
        self.assertIn("NOT QUEUED", self.invoke(1, "merge-clean.sh", ["7", self.head, " "]))
        self.assertIn("NOT MERGED", self.invoke(1, args=["7", self.head, "title", "no-such-file"]))
        self.assertEqual(self.requests, [])

    def test_an_already_merged_caller_also_sees_who_needs_to_act(self):
        self.run_info["conclusion"] = "failure"
        self.invoke(1, "merge-clean.sh")
        self.data["pulls/8"] = {**self.pull, "number": 8, "state": "closed", "merged": True}
        result = self.invoke(0, "merge-clean.sh", ["8", self.head, "other"])
        self.assertIn("#8 was already merged", result)
        self.assertIn("#7 (thread cmsg_seven) stuck", result)

    def test_a_busy_drain_leaves_a_complete_entry_and_says_how_to_check_it(self):
        other = shared.Lease(self.remote)
        other.take()
        self.assertIn("Run the same command", self.invoke(1, "merge-clean.sh"))
        self.assertIn("cmsg_seven", self.invoke(0, "merge_queue.py", ["list"]))
        self.invoke(0, "merge_queue.py", ["leave", "7"])
        self.assertNotIn("7.json", self.remote.read())
        other.confirm(self.remote.read())

    def test_a_missing_pull_ref_does_not_stop_the_next_pr(self):
        self.data["pulls/8"] = {**self.pull, "number": 8}
        other = shared.Lease(self.remote)
        other.take()
        self.invoke(1, "merge-clean.sh", ["8", self.head, "later closed"])
        other.release()
        self.data["pulls/8"]["state"] = "closed"
        self.assertIn("closed without merging", self.invoke(0, "merge-clean.sh", put=True))
        self.assertEqual(list(self.remote.read()), ["README.md"])

    def test_docs_success_skip_or_absence_allows_the_squash(self):
        for result in ("success", "skipped", None):
            with self.subTest(result=result):
                self.data[DOCS] = listing({**self.docs, "conclusion": result}) if result else listing()
                self.invoke(0, "merge-clean.sh", put=True)
                self.assertEqual([r for r in self.requests if r[0].startswith(DOCS)], [
                    [f"{DOCS}?head_sha={self.head}&event=pull_request&per_page=100&page=1"]])
                self.assertEqual(self.requests[-3], [self.head_runs])
                self.assertFalse(any("/jobs" in r[0] for r in self.requests))

    def test_docs_waits_even_with_a_reason_but_a_main_fix_can_pass(self):
        for status in ("queued", "in_progress"):
            self.data[DOCS] = listing({**self.docs, "status": status, "conclusion": None})
            options = {"SIDE_CHECK_OK": "same on main"} if status == "queued" else {}
            out = self.invoke(1, "merge-clean.sh", **options)
            self.assertIn("waiting for docs-quality", out)
            self.assertFalse(self.writes)
            self.assertNotIn([self.head_runs], self.requests)
            self.invoke(0, "merge-clean.sh", FIXES_MAIN="1", put=True)

    def test_docs_failure_timeout_and_cancellation_need_a_fix_even_for_main(self):
        for result in ("failure", "timed_out", "cancelled"):
            self.data[DOCS] = listing({**self.docs, "conclusion": result})
            for fixes in ("", "1"):
                with self.subTest(result=result, fixes=fixes):
                    out = self.invoke(1, "merge-clean.sh", FIXES_MAIN=fixes)
                    self.assertIn(f"stuck: docs-quality ended as {result}", out)
                    self.assertIn("fix it", out)
                    self.assertFalse(self.writes)
                    self.assertNotIn([self.head_runs], self.requests)

    def test_only_the_newest_docs_run_and_attempt_decide(self):
        old = {**self.docs, "conclusion": "cancelled"}
        for new in ({**self.docs, "run_number": 10, "id": 100},
                    {**self.docs, "run_attempt": 2}):
            self.data[DOCS] = listing(new, old)
            self.invoke(0, "merge-clean.sh", put=True)
            self.data[DOCS] = listing(self.docs, {**new, "conclusion": "cancelled"})
            self.assertIn("ended as cancelled", self.invoke(1, "merge-clean.sh"))

    def test_only_the_stored_reason_can_authorize_another_drain(self):
        self.data[DOCS] = listing({**self.docs, "conclusion": "failure"})
        for blank in ("", "   "):
            self.assertIn("SIDE_CHECK_OK", self.invoke(1, "merge-clean.sh", SIDE_CHECK_OK=blank))
            self.assertNotIn("7.json", self.remote.read())
        self.invoke(1, "merge-clean.sh")
        self.invoke(0, "merge_queue.py", ["drain"], SIDE_CHECK_OK="some other PR")
        self.assertFalse(self.writes)
        self.run_info.update(status="queued", conclusion=None)
        reason = "same broken link on main"
        self.invoke(1, "merge-clean.sh", SIDE_CHECK_OK=reason, FIXES_MAIN="1")
        self.run_info.update(status="completed", conclusion="success")
        out = self.invoke(0, "merge_queue.py", ["drain"], put=True, SIDE_CHECK_OK="other reason")
        self.assertIn(reason, out)
        self.assertNotIn("other reason", out)

    def test_docs_exception_does_not_require_fixes_main(self):
        self.data[DOCS] = listing({**self.docs, "conclusion": "failure"})
        reason = "the same link is broken on main"
        self.assertIn(reason, self.invoke(0, "merge-clean.sh", SIDE_CHECK_OK=reason, put=True))

    def test_docs_result_is_checked_again_under_the_landing_lock(self):
        fast = {**self.run_info, "path": ".github/workflows/ci-fast.yml"}
        self.data[DOCS] = listing(self.docs)
        for change, why in (({"conclusion": "failure"}, "fix it"),
                            ({"status": "queued", "conclusion": None}, "waiting for docs-quality")):
            self.data[self.head_runs] = listing(fast, {**self.docs, **change})
            self.assertIn(why, self.invoke(1, "merge-clean.sh"))
            self.assertFalse(self.writes)
        self.data[self.head_runs] = listing(fast, {**self.docs, "conclusion": "failure"})
        self.assertIn("fix it", self.invoke(1, "merge-clean.sh", FIXES_MAIN="1"))
        self.data[self.head_runs] = "ERROR"
        self.invoke(1, "merge-clean.sh", SIDE_CHECK_OK="main", FIXES_MAIN="1")

    def test_unreadable_docs_runs_cannot_be_waived(self):
        for bad in ("ERROR", {**listing(), "total_count": 1},
                    listing({**self.docs, "head_sha": sha(12)}),
                    listing({**self.docs, "pull_requests": []}),
                    listing(self.docs, self.docs),
                    listing({**self.docs, "conclusion": None})):
            self.data[DOCS] = bad
            self.invoke(1, "merge-clean.sh", SIDE_CHECK_OK="main", FIXES_MAIN="1")
            self.assertFalse(self.writes)
            self.assertNotIn([self.head_runs], self.requests)

    def test_ci_fast_refresh_keeps_the_existing_docs_result(self):
        self.data[DOCS] = listing(self.docs)
        self.job(1, conclusion="skipped")
        self.data["actions/runs/81/rerun"] = None
        self.invoke(1, "merge-clean.sh")
        self.assertEqual(self.writes, [["actions/runs/81/rerun", "-X", "POST"]])
        self.job(2)
        self.invoke(0, "merge_queue.py", ["drain"], put=True)
        self.assertEqual(self.requests[-3], [self.head_runs])

    def test_no_ci_run_waits_without_any_write(self):
        self.data[FAST] = listing()
        self.assertIn("waiting for ci-fast", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, [])

    def test_first_check_uses_the_reviewed_workflow_and_one_run_listing(self):
        self.data["pulls/6/files"] = [{"filename": "crates/a/kept.rs"}]
        for head, passed, allow in (
            (self.old, False, False),            # The step is commented out.
            (self.empty_version, False, False),  # The step name is ambiguous.
            (self.version, True, False),         # A prior run passed on this head.
            (self.tip, False, True),
        ):
            with self.subTest(head=head), patch.object(q, "STATE", self.remote):
                pull = {**self.pull, "number": 6, "head": {"sha": head, "ref": "older"}}
                self.data["pulls/6"] = pull
                q.add(None, 6, head, "older", "", self.at, pull)
                path = f"{FAST}?head_sha={head}&event=pull_request&per_page=100&page=1"
                run = {**self.run_info, "head_sha": head, "head_branch": "older",
                       "pull_requests": [pull], "id": 62, "status": "queued", "conclusion": None}
                prior = {**run, "id": 61, "run_number": 8, "status": "completed", "conclusion": "success"}
                self.data[path] = listing(run, prior) if passed else listing(run)
                out = self.invoke(0 if allow else 1, "merge-clean.sh", put=allow)
                if not allow:
                    self.assertIn("waits for #6", out)
                reads = [r for r in self.requests
                         if head in r[0] or r[0].startswith(("pulls/6", "actions/runs/"))]
                self.assertEqual(reads, [["pulls/6"], ["pulls/6/files?per_page=100&page=1"], [path]])

    def test_a_missing_or_unrelated_origin_cannot_be_used(self):
        other = self.cwd / "other-clone"
        subprocess.run(["git", "init", "-q", str(other)], check=True, env=self.env)
        self.assertIn("Queue stopped", self.invoke(1, "merge-clean.sh", SPARQ_CLONE=str(other)))
        subprocess.run(
            ["git", "-C", str(other), "remote", "add", "origin", self.repo.as_uri()],
            check=True,
            env=self.env,
        )
        self.assertIn("clone of sparq-org/sparq", self.invoke(1, "merge-clean.sh", SPARQ_CLONE=str(other)))
        self.assertEqual(self.writes, [])

    def test_the_remote_retry_cap_survives_a_missing_queue_file_and_multiple_runs(self):
        self.job(1, conclusion="skipped")
        self.data[FAST] = listing(
            self.run_info, {**self.run_info, "id": 50, "run_attempt": 4, "run_number": 1}
        )
        output = self.invoke(1, "merge-clean.sh")
        self.assertIn("three retries", output)
        self.assertEqual(self.writes, [])

    def test_cannot_land_against_a_stale_fetch_or_a_withdrawn_entry(self):
        self.assertIn("main moved", self.invoke(5, QUEUE_MAIN=self.version))
        self.assertIn("withdrawn", self.invoke(1, QUEUE_MAIN=self.tip))

    def test_main_must_be_verifiable_even_for_a_fix(self):
        self.data[MAIN] = listing()
        self.assertIn("verdict", self.invoke(5))
        for change in (
            {"conclusion": "unknown"},
            {"event": "pull_request"},
            {"head_repository": {"full_name": "someone/fork"}},
        ):
            self.data[MAIN] = listing({**main_run(), **change})
            self.assertIn("verify ci-main", self.invoke(1, FIXES_MAIN="1"))

    def test_wrong_refresh_job_and_future_timestamp_cannot_authorize_a_merge(self):
        self.job(2, name="other")
        self.assertIn("verify the ci-fast job", self.invoke(1))
        self.job(2)
        self.run_info["run_started_at"] = self.when(-90)
        self.assertIn("invalid time", self.invoke(1))

    def test_rename_chain_and_late_review_threads_cannot_be_truncated(self):
        self.data[REVIEWS] = [{"resolved": True} for _ in range(100)]
        self.data[f"{REVIEWS}?per_page=100&page=2"] = [{"resolved": False}]
        self.assertIn("review threads", self.invoke(1))
        self.data[REVIEWS] = []
        self.data["pulls/7/files"] = [{"filename": f"docs/{n}.md"} for n in range(100)]
        self.data["pulls/7/files?per_page=100&page=2"] = [
            {"filename": "docs/x", "previous_filename": "crates/a/other.rs"}
        ]
        self.pull["changed_files"] = 101
        self.run_info["created_at"] = self.when(45)
        self.assertIn("crates/a", self.invoke(3))

    def test_exact_squash_and_cancel_beside_the_copy(self):
        (self.copy / "cancel-stale-runs.py").write_text(
            "import sys\nfrom pathlib import Path\n"
            'Path(__file__).with_suffix(".called").write_text(" ".join(sys.argv[1:]))\n'
        )
        self.data[REVIEWS] = [{"resolved": True}, {"isResolved": True}, {"is_resolved": True}]
        output = self.invoke(0, "merge-clean.sh", put=True)
        self.assertIn("merged #7", output)
        self.assertEqual(
            self.writes,
            [
                [
                    MERGE_PR,
                    "-X",
                    "PUT",
                    "-f",
                    "merge_method=squash",
                    "-f",
                    f"sha={self.head}",
                    "-f",
                    "commit_title=Title with $ and spaces (#7)",
                    "-f",
                    f"commit_message={self.msg.read_text()}",
                ]
            ],
        )
        self.assertEqual(self.requests[-2], [TIP])
        receipt = self.copy / "cancel-stale-runs.called"
        self.assertTrue(receipt.is_file(), "the adjacent cancellation helper did not run")
        self.assertEqual(receipt.read_text(), "--cancel")
        self.assertEqual(list(self.remote.read()), ["README.md"])

    def test_queue_uses_each_callers_message_and_exceptions_when_drained_elsewhere(self):
        self.run_info.update(status="in_progress", conclusion=None)
        output = self.invoke(1, "merge-clean.sh", BUILT_WITH=self.tip, FIXES_MAIN="1")
        self.assertIn("#7 is queued", output)
        self.assertIn("Run the same command", output)
        self.assertEqual(sorted(self.remote.read()), ["7.json", "README.md"])
        row = json.loads(self.remote.read()["7.json"])
        self.assertEqual(
            (row["sha"], row["message"], row["built_with"], row["fixes_main"]),
            (self.head, self.msg.read_text(), self.tip, "1"),
        )
        self.msg.unlink()
        self.run_info.update(status="completed", conclusion="success", created_at=self.when(50))
        self.remote.put(shared.HOLD, "waiting for #7")
        self.data[MAIN] = listing(main_run("failure"))
        self.invoke(0, "merge_queue.py", ["drain"], put=True)
        self.assertIn("commit_message=first line\n\nMore body text.\n", self.writes[0])
        self.assertNotIn("7.json", self.remote.read())

    def test_missing_cancel_script_and_optional_message_do_not_prevent_success(self):
        self.invoke(0, "merge-clean.sh", self.args[:3], put=True)
        self.assertIn("commit_message=", self.writes[0])

    def test_closed_and_removed_is_not_a_merge(self):
        closed = {**self.pull, "state": "closed"}
        self.data["pulls/7"] = {"then": [self.pull, closed]}
        output = self.invoke(1, "merge-clean.sh")
        self.assertIn("closed without merging", output)
        self.assertIn("#7 did not merge", output)
        self.assertNotIn("7.json", self.remote.read())
        closed["merged"] = True
        self.assertIn("merged by another thread", self.invoke(0, "merge-clean.sh"))

    def test_no_head_other_than_the_full_reviewed_sha_can_join_or_merge(self):
        for change in (
            {"state": "closed"},
            {"draft": True},
            {"head": {"sha": sha(90)}},
            {"head": {"ref": "release-plz-2026", "sha": self.head}},
            {"base": {"ref": "stacked"}},
        ):
            self.data["pulls/7"] = {**self.pull, **change}
            for script in ("merge-clean.sh", "merge-now.sh"):
                with self.subTest(change=change, script=script):
                    self.invoke(1, script, FIXES_MAIN="1")
                    self.assertFalse((self.copy / "queue/7.json").exists())
        self.invoke(1, args=["7", self.head[:8], "short"])
        self.assertEqual(self.requests, [])

    def test_every_ci_fast_run_must_finish_and_the_newest_must_succeed(self):
        old = {**self.run_info, "run_number": 1, "id": 2}
        self.data[FAST] = listing(self.run_info, {**old, "status": "queued", "conclusion": None})
        self.assertIn("still going", self.invoke(4))
        self.data[FAST] = listing({**self.run_info, "conclusion": "failure"}, old)
        self.assertIn("did not succeed", self.invoke(1, FIXES_MAIN="1"))
        self.data[FAST] = listing()
        self.assertIn("no ci-fast", self.invoke(1))
        link = self.run_info["pull_requests"][0]
        for change in (
            {"head_sha": sha(11)},
            {"event": "push"},
            {"head_branch": "other"},
            {"pull_requests": []},
            {"pull_requests": [{**link, "number": 8}]},
            {"pull_requests": [{**link, "base": {"ref": "other"}}]},
            {"pull_requests": [{**link, "head": {"sha": sha(10)}}]},
            {"run_attempt": 0},
        ):
            with self.subTest(change=change):
                self.data[FAST] = listing({**self.run_info, **change})
                self.invoke(1)

    def test_one_unresolved_thread_in_any_spelling_is_a_refusal(self):
        for field in ("resolved", "isResolved", "is_resolved", "unknown"):
            with self.subTest(field=field):
                self.data[REVIEWS] = [{"resolved": True}, {field: False}]
                self.assertIn("review threads", self.invoke(1, FIXES_MAIN="1"))

    def test_a_missing_or_incomplete_read_stops_the_admin_merge(self):
        for route in (MAIN, REVIEWS, TAG, TIP, "pulls/7/files", "issues", FAST):
            with self.subTest(route=route), patch.dict(self.data, {route: "ERROR"}):
                self.assertIn("could not verify", self.invoke(1))
        self.pull["changed_files"] = 2
        self.assertIn("incomplete", self.invoke(1))

    def test_a_wrong_ref_pr_or_malformed_page_is_not_permission(self):
        for route, bad, why in (
            (TIP, {**ref(self.tip), "ref": "refs/heads/topic"}, "verify main"),
            ("pulls/7", {**self.pull, "number": 90}, "wrong pull request"),
            (REVIEWS, {}, "unreadable listing"),
            (FAST, {**listing(self.run_info), "total_count": 2}, "incomplete listing"),
            (FAST, listing(self.run_info, self.run_info), "listing changed"),
            (TAG, {}, "read the release tags"),
            ("issues", [{"state": "open", "pull_request": None}], "release label listing"),
        ):
            with self.subTest(route=route, why=why), patch.dict(self.data, {route: bad}):
                self.assertIn(why, self.invoke(1, FIXES_MAIN="1"))

    def test_unverifiable_committed_release_data_stops_the_merge(self):
        self.data["git/matching-refs/tags/v0.1.2"] = []
        for commit, why in (
            (self.bad_list, "release suite list"),
            (self.empty_version, "workspace version"),
            (self.unknown_commit, "version commit"),
        ):
            with self.subTest(commit=commit):
                self.data[TIP] = ref(commit)
                self.assertIn(why, self.invoke(1))

    def test_a_shallow_clone_must_go_back_before_the_run(self):
        clone = self.cwd / "shallow"
        subprocess.run(
            ["git", "clone", "-q", "--depth=1", "-b", "main", self.repo.as_uri(), str(clone)],
            check=True,
            env=self.env,
        )
        origin = "https://github.com/sparq-org/sparq"
        for args in (["remote", "set-url", "origin", origin],
                     ["config", f"url.{self.repo.as_uri()}.insteadOf", origin]):
            subprocess.run(["git", "-C", str(clone), *args], check=True, env=self.env)
        self.run_info["created_at"] = self.when(40)
        self.assertIn("too shallow", self.invoke(1, SPARQ_CLONE=str(clone)))
        self.data["pulls/7/files"] = [{"filename": "docs/help.md"}]
        self.invoke(0, put=True, SPARQ_CLONE=str(clone))

    def test_red_main_and_main_hold_refuse_except_for_the_fix(self):
        self.data[MAIN] = listing(main_run("cancelled"), main_run("failure"), main_run())
        self.assertIn("ci-main is red", self.invoke(5, FIXES_MAIN="0"))
        self.invoke(0, FIXES_MAIN="1", put=True)
        self.data[MAIN] = listing(main_run())
        self.invoke(0, "merge_queue.py", ["hold", "fix #92"])
        self.assertIn("fix #92", self.invoke(5))
        self.assertIn("fix #92", self.invoke(0, "merge_queue.py", ["list"]))
        self.invoke(0, FIXES_MAIN="1", put=True)
        self.assertIn("fix #92", self.invoke(5))
        self.invoke(0, "merge_queue.py", ["resume"])
        self.invoke(0, put=True)

    def test_stale_green_uses_rename_sources_on_both_sides_and_a_verified_built_with(self):
        self.run_info["created_at"] = self.when(40)
        self.data["pulls/7/files"] = [{"filename": "docs/x", "previous_filename": "crates/a/test.rs"}]
        self.assertIn("crates/a/", self.invoke(3, FIXES_MAIN="1"))
        self.invoke(3, BUILT_WITH=self.version)
        self.invoke(0, BUILT_WITH=self.tip, put=True)
        for invalid in ("main", sha(45), self.head):
            with self.subTest(invalid=invalid):
                self.assertIn("BUILT_WITH", self.invoke(1, BUILT_WITH=invalid))
        self.data["pulls/7/files"] = [{"filename": "crates/b/src/lib.rs"}]
        self.invoke(0, put=True)

    def job(self, attempt, step=STEP, conclusion="success", **extra):
        self.run_info.update(run_attempt=attempt, created_at=self.when(50))
        path = f"actions/runs/81/attempts/{attempt}/jobs"
        self.data[path] = {
            "total_count": 1,
            "jobs": [
                {
                    "name": "ci-fast",
                    "conclusion": "success",
                    "run_attempt": attempt,
                    "steps": [{"name": step, "conclusion": conclusion}],
                    **extra,
                }
            ],
        }

    def docs_job(self, attempt, conclusion="success", step=STEP):
        """The newest docs-quality attempt, on the main of before the shared file changed."""
        self.docs.update(run_attempt=attempt, created_at=self.when(50), conclusion=conclusion)
        self.data[DOCS] = listing(self.docs)
        self.data[f"actions/runs/99/attempts/{attempt}/jobs"] = {"total_count": 1, "jobs": [{
            "name": "docs-quality quick-gates", "conclusion": conclusion, "run_attempt": attempt,
            "steps": [{"name": step, "conclusion": "skipped" if attempt == 1 else "success"}]}]}

    def shared_file(self, *names):
        """Main changed this file since both checks passed."""
        self.data["pulls/7/files"] = [{"filename": n} for n in names or ("scripts/names.py",)]
        self.pull["changed_files"] = len(self.data["pulls/7/files"])
        self.job(1, conclusion="skipped")
        self.docs_job(1)
        self.data["actions/runs/81/rerun"] = self.data["actions/runs/99/rerun"] = None

    RERUNS = [["actions/runs/81/rerun", "-X", "POST"], ["actions/runs/99/rerun", "-X", "POST"]]

    def test_only_the_same_file_of_the_ci_scripts_and_settings_makes_a_green_run_stale(self):
        for path in ("scripts/names.py", ".github/shared.yml", ".config/shared.toml",
                     "ci/table.toml"):  # The last one was reverted.
            with self.subTest(path):
                self.shared_file(path)
                self.assertIn(f"main changed {path} since", self.invoke(6, FIXES_MAIN="1"))
                self.invoke(6, BUILT_WITH=self.version)
                self.invoke(0, BUILT_WITH=self.tip, put=True)
        self.shared_file("docs/x")
        self.data["pulls/7/files"][0]["previous_filename"] = "scripts/names.py"
        self.assertIn("scripts/names.py", self.invoke(6))
        for path in ("scripts/other.py", "scripts/names", "docs/shared.md", "CHANGELOG.md",
                     "tools/shared.py"):
            with self.subTest(path):
                self.shared_file(path)
                self.invoke(0, put=True)
        self.shared_file("scripts/names.py", "crates/a/mine.rs", ".github/shared.yml")
        self.assertIn("main changed .github/shared.yml crates/a/ scripts/names.py since",
                      self.invoke(6))

    def test_two_green_pull_requests_that_break_a_test_together_are_both_checks_again(self):
        def script(commit):
            text = subprocess.run(["git", "show", f"{commit}:scripts/names.py"], cwd=self.repo,
                                  env=self.env, capture_output=True, text=True, check=True).stdout
            return subprocess.run([shutil.which("python3"), "-c", text],
                                  capture_output=True, check=False).returncode

        merged = subprocess.run(["git", "merge-tree", "--write-tree", self.tip, self.head],
                                cwd=self.repo, env=self.env, capture_output=True, text=True, check=True)
        self.assertEqual([script(self.tip), script(self.head)], [0, 0])
        self.assertNotEqual(script(merged.stdout.strip()), 0, "Git merges them and the test fails")
        self.shared_file()
        out = self.invoke(1, "merge-clean.sh")
        self.assertIn("main changed scripts/names.py since the green run, "
                      "so ci-fast and docs-quality were started again", out)
        self.assertEqual(self.writes, self.RERUNS)
        # The listing can lag behind the requests.
        self.assertIn("already requested ci-fast and docs-quality again", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, [])
        self.job(2)
        self.assertIn("already requested docs-quality again", self.invoke(1, "merge-clean.sh"))
        self.docs_job(2, None)
        self.docs["status"] = "in_progress"
        self.assertIn("waiting for docs-quality", self.invoke(1, "merge-clean.sh"))
        self.docs["status"] = "completed"
        self.docs_job(2, "failure")
        self.assertIn("docs-quality ended as failure", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, [])
        self.docs_job(2)
        self.invoke(0, "merge-clean.sh", put=True)

    def test_a_refresh_from_before_the_change_of_the_file_is_stale_again(self):
        self.shared_file()
        self.job(2)
        self.docs_job(2)
        self.run_info["run_started_at"] = self.when(35)
        self.invoke(6)
        # Only docs-quality is behind: ci-fast passed on the refreshed merge.
        self.run_info["run_started_at"] = self.when(5)
        self.docs["run_started_at"] = self.when(35)
        self.assertIn("scripts/names.py", self.invoke(7))
        self.assertIn("so docs-quality was started again", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, self.RERUNS[1:])
        # A changed crate then asks for ci-fast too.
        self.data["pulls/7/files"].append({"filename": "crates/a/mine.rs"})
        self.pull["changed_files"] = 2
        self.docs["run_started_at"] = self.when(29)
        self.invoke(0, put=True)
        self.docs["run_started_at"] = self.when(35)
        self.run_info.update(run_attempt=1)
        self.run_info["created_at"] = self.when(35)
        self.invoke(6)

    def test_an_older_branch_repeats_ci_fast_only_and_the_note_says_so(self):
        for attempt in (1, 2):
            with self.subTest(attempt=attempt):
                self.shared_file()
                self.docs_job(attempt, step="another step")
                out = self.invoke(1, "merge-clean.sh")
                self.assertIn("so ci-fast was started again. docs-quality was not repeated", out)
                self.assertEqual(self.writes, self.RERUNS[:1])
                self.job(2)
                self.invoke(0, "merge-clean.sh", put=True)

    def test_a_head_without_a_completed_docs_run_repeats_ci_fast_only(self):
        self.shared_file()
        self.data[DOCS] = listing()
        self.assertIn("so ci-fast was started again.", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, self.RERUNS[:1])
        self.job(2)
        self.data[DOCS] = listing({**self.docs, "status": "queued", "conclusion": None})
        self.invoke(0, "merge-clean.sh", FIXES_MAIN="1", put=True)

    def test_a_docs_failure_with_a_reason_is_repeated_too(self):
        self.shared_file()
        self.docs_job(1, "failure")
        self.invoke(1, "merge-clean.sh", SIDE_CHECK_OK="same on main")
        self.assertEqual(self.writes, self.RERUNS)

    def test_a_request_that_failed_is_made_again_without_the_other(self):
        self.shared_file()
        self.data["actions/runs/99/rerun"] = "ERROR"
        self.assertIn("could not check it", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, self.RERUNS)
        self.data["actions/runs/99/rerun"] = None
        self.assertIn("so docs-quality was started again", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, self.RERUNS[1:])

    def test_the_limit_on_repeats_counts_the_attempts_of_docs_quality_too(self):
        self.shared_file()
        self.docs_job(4)
        self.docs["run_started_at"] = self.when(35)
        out = self.invoke(1, "merge-clean.sh")
        self.assertIn("main changed scripts/names.py since", out)
        self.assertIn("three retries", out)
        self.assertEqual(self.writes, [])
        # They do not count when only a crate changed.
        self.shared_file("crates/a/mine.rs")
        self.docs_job(4)
        self.invoke(1, "merge-clean.sh")
        self.assertEqual(self.writes, self.RERUNS[:1])

    def test_a_docs_run_that_changed_meanwhile_is_not_repeated(self):
        self.shared_file()
        newer = {**self.docs, "run_attempt": 2, "status": "in_progress", "conclusion": None}
        for later, why in ((newer, "waiting for docs-quality"),
                           ({**newer, "status": "completed", "conclusion": "success"}, "check changed"),
                           ({**newer, "status": "completed", "conclusion": "failure"}, "ended as failure")):
            with self.subTest(why):
                self.data[DOCS] = {"then": [listing(self.docs), listing(later)]}
                self.data[self.head_runs] = listing()
                self.assertIn(why, self.invoke(1, "merge-clean.sh"))
                self.assertEqual(self.writes, [])

    def test_the_note_of_a_failure_says_when_a_rerun_tests_current_main(self):
        hint = "If main caused it and main is fixed, re-run the failed job, which tests current main."
        for attempt in (1, 2):
            for step, there in ((STEP, True), ("another step", False)):
                with self.subTest(attempt=attempt, step=step):
                    self.shared_file()
                    self.docs_job(attempt, "failure", step)
                    out = self.invoke(1, "merge-clean.sh")
                    self.assertIn("stuck: docs-quality ended as failure, inspect the run and fix it.", out)
                    self.assertEqual(hint in out, there)
                    self.docs_job(1)
                    self.job(attempt, step, "skipped" if attempt == 1 else "success")
                    self.run_info["conclusion"] = "failure"
                    self.data[f"actions/runs/81/attempts/{attempt}/jobs"]["jobs"][0]["conclusion"] = "failure"
                    out = self.invoke(1, "merge-clean.sh")
                    self.assertIn("stuck: ci-fast ended as failure, inspect the run and fix it.", out)
                    self.assertEqual(hint in out, there)
                    self.run_info["conclusion"] = "success"
        # A hint that cannot be read changes no verdict.
        self.run_info["conclusion"] = "failure"
        self.data["actions/runs/81/attempts/2/jobs"] = "ERROR"
        out = self.invoke(1, "merge-clean.sh")
        self.assertIn("stuck: ci-fast ended as failure", out)
        self.assertNotIn(hint, out)

    def test_only_the_named_successful_step_of_this_attempt_moves_the_freshness_date(self):
        self.job(2, step="another step")
        self.invoke(3)
        self.job(2, conclusion="skipped")
        self.invoke(3)
        self.job(2, run_attempt=1)
        self.invoke(1)
        self.job(2)
        self.invoke(0, put=True)
        self.run_info["run_started_at"] = self.when(35)
        self.invoke(3)

    def test_a_merge_before_run_registration_is_detected_from_the_original_base(self):
        link = self.run_info["pull_requests"][0]
        link["base"] = {"ref": "main", "sha": self.head}
        self.assertIn("verify the base", self.invoke(1))
        link["base"]["sha"] = self.version
        self.run_info["created_at"] = self.when(10)
        self.assertIn("crates/a/", self.invoke(3))
        self.job(2)
        self.invoke(0, put=True)

    def test_a_stale_check_restarts_the_same_run_once_even_with_a_delayed_read(self):
        self.job(1, conclusion="skipped")
        self.data["actions/runs/81/rerun"] = None
        self.assertIn("started again", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, [["actions/runs/81/rerun", "-X", "POST"]])
        self.assertIn("already requested", self.invoke(1, "merge-clean.sh"))
        self.assertEqual(self.writes, [])
        self.job(2)
        self.invoke(0, "merge-clean.sh", put=True)

    def test_a_fresh_rerun_supersedes_a_stale_local_build_without_repeating_again(self):
        self.job(1, conclusion="skipped")
        self.data["actions/runs/81/rerun"] = None
        self.invoke(1, "merge-clean.sh", BUILT_WITH=self.version)
        self.assertEqual(self.writes, [["actions/runs/81/rerun", "-X", "POST"]])
        self.job(2)
        self.invoke(0, "merge_queue.py", ["drain"], put=True)
        self.assertEqual(len(self.writes), 1)
        self.invoke(1, BUILT_WITH=self.head)
        self.job(2, conclusion="skipped")
        # Even a recent run cannot supersede a stale local build if it skipped the refresh.
        self.run_info["created_at"] = self.run_info["run_started_at"]
        self.invoke(3, BUILT_WITH=self.version)

    def test_the_final_pull_must_still_be_open_reviewed_ready_and_mergeable(self):
        for change, code in [
            ({"state": "closed"}, 1),
            ({"draft": True}, 1),
            ({"head": {"sha": sha(98)}}, 1),
            ({"base": {"ref": "other"}}, 1),
            ({"mergeable_state": "unknown"}, 4),
            ({"mergeable_state": "blocked"}, 1),
            ({"mergeable_state": "surprise"}, 1),
            ({"mergeable": None}, 1),
        ]:
            with self.subTest(change=change):
                self.data["pulls/7"] = {"then": [self.pull, {**self.pull, **change}]}
                self.invoke(code, FIXES_MAIN="1")
        for state in ("clean", "unstable", "has_hooks"):
            with self.subTest(state=state):
                self.data["pulls/7"] = {**self.pull, "mergeable_state": state}
                self.invoke(0, put=True)

    def test_change_of_main_or_check_just_before_put_cannot_land(self):
        self.data[TIP] = {"then": [ref(self.tip), ref(sha(95))]}
        self.assertIn("main moved", self.invoke(5, FIXES_MAIN="1"))
        self.data[TIP] = ref(self.tip)
        self.data[self.head_runs] = listing(
            {**self.run_info, "id": 83, "path": ".github/workflows/ci-fast.yml"})
        self.assertIn("ci-fast changed", self.invoke(4))

    def test_nobody_merges_during_the_lease_of_another_project(self):
        other = shared.Lease(self.remote)
        other.take()
        self.assertIn("another merge", self.invoke(5))
        self.invoke(0, QUEUE_LEASE=other.token, put=True)
        # A drain keeps its lease for its next merge, and a single merge returns its own.
        other.confirm(self.remote.read())
        other.release()
        self.invoke(0, put=True)
        self.assertNotIn(shared.LEASE, self.remote.read())

    def test_a_dead_session_does_not_keep_the_lease(self):
        dead = shared.Lease(self.remote)
        with patch.object(shared, "now", return_value=shared.now() - shared.LENGTH):
            dead.take()
        self.invoke(0, "merge-clean.sh", put=True)
        with self.assertRaises(shared.Busy):
            dead.confirm(self.remote.read())

    def test_a_refused_merge_returns_the_lease(self):
        self.data["pulls/7"] = {"then": [self.pull, {**self.pull, "mergeable_state": "blocked"}]}
        self.invoke(1)
        self.assertNotIn(shared.LEASE, self.remote.read())

    def test_no_merge_without_the_shared_state(self):
        for bad in ("not json", '{"token": "x"}'):
            self.remote.put(shared.LEASE, bad)
            self.invoke(1, FIXES_MAIN="1")
            self.invoke(1, "merge-clean.sh")
            self.assertFalse(self.writes)

    def test_the_merge_response_must_confirm_it(self):
        self.data[MERGE_PR] = {"merged": False, "sha": sha(200)}
        self.assertIn("did not confirm", self.invoke(1, put=True))
        self.data[MERGE_PR] = {"merged": True, "sha": None}
        self.invoke(1, put=True)

    def test_failure_to_cancel_after_a_confirmed_merge_is_reported(self):
        (self.copy / "cancel-stale-runs.py").write_text("raise SystemExit(1)\n")
        self.assertIn("Could not cancel", self.invoke(0, put=True))

    def test_release_label_uses_the_last_application_and_expires_loudly(self):
        self.data["issues"] = [{"number": 123}, {"number": 88, "pull_request": {}, "state": "open"}]

        def label(age):
            return {"event": "labeled", "label": {"name": "release:landing"}, "created_at": self.when(age)}

        self.data["issues/88/events"] = [label(400), label(120)]
        self.assertIn("release:landing", self.invoke(5, FIXES_MAIN="1"))
        self.assertIn(["issues?state=open&labels=release%3Alanding&per_page=100&page=1"], self.requests)
        self.data["issues/88/events"] = []
        self.invoke(1)
        self.data["issues/88/events"] = [label(181)]
        self.assertIn("WARNING", self.invoke(0, put=True))

    def test_untagged_version_needs_every_release_suite_on_the_version_commit(self):
        self.data[TAG] = [{"ref": "refs/tags/v0.1.10"}]
        run = {
            "path": ".github/workflows/one.yml",
            "head_sha": self.version,
            "head_branch": "main",
            "status": "queued",
            "event": "workflow_dispatch",
            "head_repository": {"full_name": "sparq-org/sparq"},
        }
        two = {**run, "path": ".github/workflows/two.yml"}
        self.data["actions/runs"] = listing(
            run,
            {**two, "head_sha": self.tip},
            {**two, "event": "pull_request"},
            {**two, "head_repository": {"full_name": "other/fork"}},
        )
        self.assertIn("two.yml", self.invoke(5, FIXES_MAIN="1"))
        self.assertIn(
            [f"actions/runs?head_sha={self.version}&branch=main&per_page=100&page=1"], self.requests
        )
        self.data["actions/runs"] = listing(run, two)
        self.invoke(0, put=True)
        self.data["actions/runs"] = listing()
        self.data[TAG] = [{"ref": "refs/tags/v0.1.1"}]
        self.invoke(0, put=True)

    def test_version_hold_also_expires_loudly(self):
        self.data[TIP] = ref(self.old)
        self.data["git/matching-refs/tags/v0.1.0"] = []
        self.data["actions/runs"] = listing()
        output = self.invoke(0, put=True)
        self.assertIn("WARNING", output)
        self.assertIn("3 HOURS", output)


if __name__ == "__main__":
    unittest.main()
