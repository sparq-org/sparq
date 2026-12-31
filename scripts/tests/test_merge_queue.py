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
import time
import unittest
from pathlib import Path
from unittest.mock import patch

MERGE = Path(__file__).resolve().parents[1] / "merge"
sys.path.insert(0, str(MERGE))  # As for the scripts themselves.
shared = importlib.import_module("merge_state")

spec = importlib.util.spec_from_file_location("queue_under_test", MERGE / "merge_queue.py")
q = importlib.util.module_from_spec(spec)
spec.loader.exec_module(q)
batch = importlib.import_module("batch")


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

    timeout = shared.State.timeout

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
        self.docs_reads, self.timeout = [], 60

    def pages(self, path):
        return iter(())  # No Dependabot pull request.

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

    def touched(self, s):
        return next(p["files"] for p in self.prs.values() if p["pull"]["head"]["sha"] == s)

    def clash(self, ours, theirs, shared):
        assert shared
        return self.merge(ours, theirs) is None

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

    def merge(self, a, b, message=""):
        def names(x):
            if isinstance(x, frozenset):
                return x
            x = x.rsplit("/", 1)[-1]
            return frozenset() if x == "main" else frozenset([int(x, 16) if len(x) == 40 else int(x)])

        both = names(a) | names(b) | {0}
        return None if any(set(c) <= both for c in self.conflicts) else both - {0} or frozenset([-1])

    def land(self, e, batch=""):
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
        # Without batches. The class Together has them.
        small = patch.object(batch, "SIZE", 1)
        small.start()
        self.addCleanup(small.stop)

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
        # Some were read ahead with an older main too, but the last look counts.
        self.assertEqual({head: base for base, head in seen},
                         {sha(1): "tip-0/main", sha(2): "tip-1/main", sha(3): "tip-2/main"})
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
        read = self.state.read

        def vanish():
            files = read()
            self.state.data.pop("1.json", None)
            return files

        self.gh.fetch = lambda prs: self.state.data.pop("2.json", None)
        with patch.object(self.state, "read", vanish), patch.object(q, "AGE", 0):
            self.drain(1)
        self.assertEqual((self.gh.landed, self.left()), ([3], []))

    def test_unreadable_file_list_does_not_break_every_younger_entry(self):
        self.gh.pr(1, ["crates/a/x.rs"])
        self.gh.pr(2, ["crates/b/y.rs"])
        self.add(1)
        self.add(2)
        real = self.gh.touched

        def touched(s):
            if s == sha(1):
                raise RuntimeError("offline")
            return real(s)

        self.gh.touched = touched
        self.assertIn("offline", self.drain(3))
        self.assertEqual((self.gh.landed, self.left()), ([2], [1]))

    def test_a_drain_stops_by_itself_and_says_so(self):
        for n in (1, 2):
            self.gh.pr(n, [f"crates/{n}/x.rs"])
            self.add(n, n)
        with patch.object(q, "LIMIT", -1), patch.object(self.gh, "newest_run") as asked:
            self.assertIn("Run the same command again", self.drain(3))
        self.assertEqual((self.gh.landed, self.left(), asked.call_count), ([], [1, 2], 0))
        self.assertNotIn(shared.LEASE, self.state.data)
        self.assertNotIn("Run the same command again", self.drain(4))
        self.assertEqual(self.gh.landed, [1, 2])

    def test_notes_share_a_commit_but_a_merge_and_a_rerun_are_written_at_once(self):
        for n, check in ((1, "running"), (2, "running"), (3, "success"), (4, "success"), (5, "running")):
            self.gh.pr(n, [f"crates/{n}/x.rs"], check)
            self.add(n, n)
        self.gh.stale.add(4)
        commits, change = [], self.state.change

        def count(edit):
            before = self.state.read()
            change(edit)
            commits.append(sorted(n for n in before.keys() | self.state.read().keys()
                                  if before.get(n) != self.state.read().get(n) and n != shared.LEASE))

        with patch.object(self.state, "change", count):
            self.drain(6)
        self.assertEqual([c for c in commits if c], [["1.json", "2.json", "3.json"],
                                                       ["4.json", "5.json"], ["4.json"]])
        self.assertIn("was started again", self.state.entry(4)["note"])

    def test_a_hold_during_the_drain_stops_everything_but_the_fix(self):
        for n in (1, 2, 3):
            self.gh.pr(n, [f"crates/{n}/x.rs"])
            self.add(n, n)
        with patch.dict(os.environ, {"FIXES_MAIN": "1"}):
            self.add(3, 3)
        land = self.gh.land

        def hold(entry, batch=""):
            self.state.data[q.MAIN_HOLD] = "fix #3\n"
            return land(entry)

        self.gh.land = hold
        with patch.object(q, "AGE", 0):
            self.drain(4)
        self.assertEqual((self.gh.landed, self.left()), ([1, 3], [2]))
        self.assertEqual(q.load(q.entry_path(2))["note"], "")

    def test_no_entry_expires_when_a_hold_begins_during_the_drain(self):
        for n, at in ((2, 1), (1, 12 * 60)):
            self.gh.pr(n, [f"crates/{n}/x.rs"])
            self.add(n, at)

        def hold(*args):
            self.state.data[q.MAIN_HOLD] = "main is broken\n"

        with patch.object(q, "AGE", 0), patch.object(self.gh, "fetch", hold):
            self.drain(13 * 60)
        self.assertEqual((self.gh.landed, self.left()), ([], [2, 1]))

    def test_only_a_file_that_both_change_is_compared(self):
        self.gh.pr(1, ["docs/a.md"], "running")
        self.gh.pr(2, ["docs/b.md"])
        self.gh.pr(3, ["docs/a.md", "docs/c.md"])
        for n in (1, 2, 3):
            self.add(n, n)
        with patch.object(self.gh, "clash", return_value=True) as clash:
            self.assertIn("#3 (thread cmsg_3) waiting: waits for #1, which is before it: they conflict",
                          self.drain(4))
        self.assertEqual([call.args[1:] for call in clash.call_args_list], [(sha(1), {"docs/a.md"})])
        self.assertEqual(self.gh.landed, [2])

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
                self.assertEqual((self.gh.landed, self.gh.reruns), ([], []))
                self.drain(6)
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


    def test_the_short_comparison_agrees_with_the_whole_merge(self):
        with tempfile.TemporaryDirectory() as d:
            gh, lines = q.GitHub(), [f"line {n}" for n in range(40)]
            gh.dir = d

            def g(*a):
                r = gh.git("-c", "user.name=a", "-c", "user.email=a@a", *a)
                self.assertEqual(r.returncode, 0, r.stderr)
                return r.stdout.strip()

            def branch(name, change):
                g("checkout", "-qfB", name, "main")
                change(Path(d))
                g("add", "-A")
                g("commit", "-qm", name)
                return g("rev-parse", name)

            def text(at, new, name="log.md"):
                return lambda root: (root / name).write_text(
                    "\n".join([*lines[:at], new, *lines[at:]]) + "\n")

            g("init", "-qb", "main")
            for name in ("log.md", "old.md"):
                Path(d, name).write_text("\n".join(lines) + "\n")
            Path(d, "data.bin").write_bytes(bytes(range(256)))
            Path(d, "latin.txt").write_bytes("é\n".encode("latin-1") * 40)
            g("add", ".")
            g("commit", "-qm", "0")
            gh.main = g("rev-parse", "main")
            heads = {name: branch(name.replace(" ", "-"), change) for name, change in {
                "top": text(0, "one"), "also the top": text(0, "two"), "end": text(40, "three"),
                "the same as top": text(0, "one"),
                "removed": lambda root: (root / "log.md").unlink(),
                "added": text(0, "x", "new.md"), "added too": text(3, "y", "new.md"),
                "moved": lambda root: (root / "old.md").rename(root / "moved.md"),
                "edited": text(5, "z", "old.md"),
                "not UTF-8": lambda root: (root / "latin.txt").write_bytes(b"\xe8\n" + b"\xe9\n" * 39),
                "nor this": lambda root: (root / "latin.txt").write_bytes(b"\xe9\n" * 39 + b"\xe8\n"),
                "binary": lambda root: (root / "data.bin").write_bytes(b"\0a"),
                "binary too": lambda root: (root / "data.bin").write_bytes(b"\0b"),
            }.items()}
            verdicts = {}
            for one, a in heads.items():
                after = gh.merge(gh.main, a)
                for two, b in heads.items():
                    both = set(gh.touched(a)) & set(gh.touched(b))
                    if one != two and both:
                        verdicts[one, two] = gh.clash(after, b, both)
                        self.assertEqual(verdicts[one, two], gh.merge(after, b) is None, (one, two))
            self.assertEqual(gh.touched(heads["moved"]), ["moved.md", "old.md"])
            conflicts = {frozenset(pair) for pair, found in verdicts.items() if found}
            self.assertEqual(conflicts, {frozenset(pair) for pair in (
                ("top", "also the top"), ("the same as top", "also the top"), ("removed", "top"),
                ("removed", "also the top"), ("removed", "end"), ("removed", "the same as top"),
                ("added", "added too"), ("binary", "binary too"))})
            # The usual case needs no whole merge.
            after = gh.merge(gh.main, heads["top"])
            with patch.object(gh, "merge", side_effect=AssertionError("a whole merge")):
                self.assertFalse(gh.clash(after, heads["end"], {"log.md"}))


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
import json, os, sys, time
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
if result == "STOP":  # The session stops the script that waits for this answer.
    os.kill(os.getppid(), 15)
    time.sleep(20)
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
        (cls.repo / "ci/dependabot-hold.toml").write_text(HOLD_LIST)
        (cls.repo / "Dockerfile").write_text("FROM debian:13\n")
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
        git("checkout", "-qb", "dependabot/docker/debian-14", cls.tip)
        (cls.repo / "Dockerfile").write_text("FROM debian:14\n")
        cls.debian = commit(20, "Bump debian")
        # Another pull request in the same crate, from different versions of the workflow.
        cls.sixth = []
        for start in (cls.old, cls.empty_version, cls.version, cls.tip):
            git("checkout", "-qB", "older", start)
            (cls.repo / "crates/a/kept.rs").write_text("also reviewed\n")
            cls.sixth.append(commit(20, "older pull request"))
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

    def dependabot(self):
        """Pull request 7 as Dependabot opens one."""
        bot = {"login": "dependabot[bot]", "type": "Bot"}
        self.head = self.debian
        self.pull.update(user=bot, commits=1, title="chore(deps): bump debian from 13 to 14", head={
            "sha": self.head, "ref": "dependabot/docker/debian-14", "repo": {"full_name": "sparq-org/sparq"}})
        for run in (self.run_info, self.docs):
            run.update(head_sha=self.head, head_branch=self.pull["head"]["ref"], pull_requests=[
                {"number": 7, "head": self.pull["head"], "base": self.pull["base"]}])
        self.head_runs = f"actions/runs?head_sha={self.head}&event=pull_request&per_page=100&page=1"
        self.data.update({
            "pulls": [self.pull], FAST: listing(self.run_info), DOCS: listing(self.docs),
            "pulls/7/files": [{"filename": "Dockerfile"}],
            "pulls/7/commits": [{"sha": self.head, "author": bot, "committer": {"login": "web-flow"},
                                 "commit": {"verification": {"verified": True}}}]})

    def test_a_dependabot_update_merges_through_the_real_scripts(self):
        self.dependabot()
        out = self.invoke(0, "merge_queue.py", ["dependabot"])
        self.assertEqual(out, "#7 chore(deps): bump debian from 13 to 14: eligible\n")
        self.assertEqual(self.remote.read(), {}, "a trial writes nothing")
        out = self.invoke(0, "merge_queue.py", ["drain"], put=True, SIDE_CHECK_OK="x", BUILT_WITH="y")
        self.assertIn("#7 (Dependabot) joined the queue", out)
        self.assertEqual(self.writes, [[MERGE_PR, "-X", "PUT", "-f", "merge_method=squash", "-f",
                                        f"sha={self.head}", "-f",
                                        "commit_title=chore(deps): bump debian from 13 to 14 (#7)", "-f",
                                        "commit_message=This updates debian.\n"]])

    def test_a_held_update_is_listed_and_the_checks_of_main_still_hold_the_rest(self):
        self.dependabot()
        self.data[MAIN] = listing(main_run("failure"))
        self.assertIn("ci-main is red", self.invoke(0, "merge_queue.py", ["drain"]))
        self.pull["draft"] = True
        self.invoke(0, "merge_queue.py", ["drain"])
        self.assertEqual(self.invoke(0, "merge_queue.py", ["list"]),
                         "#7 (Dependabot) not queued: it is a draft\n")
        self.assertEqual(self.requests, [])
        self.assertEqual(sorted(self.remote.read()), ["README.md", "dependabot.json"])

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

    def test_a_drain_that_is_stopped_returns_the_lease(self):
        self.data[MAIN] = "ERROR"
        self.invoke(1, "merge-clean.sh")
        self.data["pulls"] = "STOP"
        started = time.monotonic()
        self.assertIn("Stopped.", self.invoke(1, "merge_queue.py", ["drain"]))
        self.assertLess(time.monotonic() - started, 15)
        self.assertEqual(sorted(self.remote.read()), ["7.json", "README.md"])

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
        for head, (passed, allow) in zip(self.sixth, (
            (False, False),  # The step is commented out.
            (False, False),  # The step name is ambiguous.
            (True, False),   # A prior run passed on this head.
            (False, True),
        ), strict=True):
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
                self.assertEqual(sorted(reads), [[path], ["pulls/6"]])

    def test_two_old_runs_are_replaced_by_one_batch(self):
        head = self.sixth[3]  # Changes the same crate.
        sixth = {**self.pull, "number": 6, "head": {"sha": head, "ref": "older"}, "merged_at": None}
        self.pull["merged_at"] = None
        self.run_info.update(created_at=self.when(40), run_started_at=self.when(40))
        run = {**self.run_info, "id": 61, "head_sha": head, "head_branch": "older", "pull_requests": [sixth]}
        path = f"{FAST}?head_sha={head}&event=pull_request&per_page=100&page=1"
        self.data.update({"pulls": [self.pull, sixth], "pulls/6": sixth, path: listing(run),
                          "pulls/6/ccr/review_threads": []})
        with patch.object(q, "STATE", self.remote):
            q.add(None, 6, head, "older", "", self.at + MIN, sixth)
        self.remote.put("7.json", json.dumps({
            "pr": 7, "sha": self.head, "title": "first", "message": "", "thread": "", "reruns": 0,
            "joined": self.at.isoformat(), "hold_from": self.at.isoformat(), "built_with": "",
            "fixes_main": "", "note": "", "side_check_ok": ""}))
        self.addCleanup(subprocess.run, ["git", "-C", str(self.repo), "update-ref", "-d",
                                         "refs/heads/claude/merge-batch-1"], check=True)
        out = self.invoke(0, "merge_queue.py", ["drain"])
        self.assertIn("Testing #7 #6 together", out)
        self.assertEqual(self.writes, [], "no check is repeated")
        [stored] = json.loads(self.remote.read()["batches.json"])
        gh = q.GitHub()
        gh.dir = str(self.repo)
        tested = gh.output("rev-parse", "refs/heads/claude/merge-batch-1").strip()
        self.assertEqual(stored["head"], tested)
        self.assertEqual(gh.parents(tested)[0], self.tip)
        self.assertIn("is tested together with #6", self.invoke(0, "merge_queue.py", ["list"]))

        def ended(check, conclusion="success"):
            self.data[f"actions/workflows/{check}.yml/runs?head_sha={tested}&event=push&per_page=100"
                      "&page=1"] = listing({
                "head_sha": tested, "event": "push", "head_branch": "claude/merge-batch-1",
                "head_repository": {"full_name": "sparq-org/sparq"}, "run_number": 1, "run_attempt": 1,
                "status": "completed", "conclusion": conclusion})

        ended("ci-fast")
        ended("docs-quality", "failure")
        self.invoke(3, args=["7", self.head, "first"])
        self.assertIn("crates/a/", self.invoke(3, args=["7", self.head, "first"], BATCH=tested))
        ended("docs-quality")
        self.invoke(3, args=["7", self.head, "first"])
        self.invoke(0, args=["7", self.head, "first"], put=True, BATCH=tested)
        # Main here never gets number 7, so number 6 is not what the batch tested.
        out = self.invoke(0, "merge_queue.py", ["drain"], put=True)
        self.assertIn("merged #7", out)
        self.assertNotIn("merged #6", out)
        self.assertEqual([w[0] for w in self.writes], [MERGE_PR])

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


HOLD_LIST = """
paths = [{path = "zk/", reason = "guest images"}]
always = [{names = ["sha2", "@noir-lang/*"], reason = "proofs"}]
breaking = [{names = ["smallvec", "rustls"], reason = "hot path"}]
[pins]
reason = "it publishes"
jobs = {".github/workflows/release.yml" = ["publish"]}
"""
LOCKED = {"itertools": "0.15.0", "sha2": "0.10.9", "smallvec": "1.16.6", "rustls": "0.23.46",
          "either": "1.15.0"}
CI = """on: push
jobs:
  test:  # all of it
    steps:
      - uses: actions/checkout@{0} # v{1}
      - name: Build
        uses: owner/build@{0} # v{1}
        with:
          tool: {2}
"""
RELEASE = """jobs:
  setup:
    steps:
      - uses: actions/checkout@{0} # v1
  publish:
    steps:
      - uses: owner/publish@{1} # v1
"""
IMAGE = "FROM --platform=linux/amd64 rust:1.88-slim@sha256:{} AS build\nRUN {}\nFROM debian:{}\n"
PACKAGE = '{{"devDependencies": {{"@types/node": "^{0}"}}, "name": "x"}}\n'


def cargo_lock(uses="", **versions):
    """`uses` is the version of smallvec that the crate `a` depends on, when there are two."""
    rows = [("a", "0.1.0", f'dependencies = [\n "smallvec{uses and " " + uses}",\n]\n')]
    for name, several in {**LOCKED, **versions}.items():
        rows += [(name, v, 'source = "registry+x"\nchecksum = "c"\n') for v in several.split()]
    return "version = 4\n" + "".join(
        f'\n[[package]]\nname = "{name}"\nversion = "{version}"\n{rest}' for name, version, rest in rows)


def npm_lock(**versions):
    packages = {"": {"name": "x"}, "site": {"version": "0.0.0"}, "node_modules/x": {"link": True},
                **{f"site/node_modules/{name.replace('__', '/')}": {"version": v, "integrity": v}
                   for name, v in versions.items()}}
    return json.dumps({"packages": packages}, indent=1) + "\n"


class Hub(q.GitHub):
    """The real client over a local clone. REST answers come from `routes`."""

    def __init__(self, repo):
        super().__init__()
        self.dir, self.routes = str(repo), {"pulls": []}
        self.calls, self.writes, self.landed, self.on_land = [], [], [], lambda e: None

    def api(self, path, *args):
        key = path.split("?")[0]
        if found := q.re.search(r"head_sha=(\w+)", path):
            key += "@" + found[1]
        if args:
            self.writes.append([key, *args])
            return None
        self.calls.append(key)
        answer = self.routes[key]
        if isinstance(answer, Exception):
            raise answer
        return json.loads(json.dumps(answer))

    def fetch(self, prs):
        self.main = self.output("rev-parse", "refs/heads/main").strip()

    def land(self, e):
        self.on_land(e)
        self.landed.append(e)
        self.output("update-ref", "refs/heads/main", self.merge(self.main, e["sha"]))
        self.routes[f"pulls/{e['pr']}"].update(state="closed", merged=True)
        self.routes["pulls"] = [p for p in self.routes["pulls"] if p["number"] != e["pr"]]
        return 0, f"merged #{e['pr']}"


class Dependabot(unittest.TestCase):
    """Which pull requests join by themselves, over real commits and with nothing on the network."""

    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.template = Path(tmp.name, "template")
        cls.template.mkdir()
        cls.before = {
            "Cargo.toml": '[workspace.dependencies]\nitertools = "0.15"\n',
            "Cargo.lock": cargo_lock(),
            "fuzz/Cargo.lock": cargo_lock(),
            "zk/Cargo.lock": cargo_lock(),
            "crates/a/Cargo.toml": '[dependencies]\nsmallvec = { version = "1.16", features = ["union"] }\n',
            "crates/a/lib.rs": "".join(f"line {i}\n" for i in range(20)),
            "package.json": PACKAGE.format("22.0.0"),
            "package-lock.json": npm_lock(next="16.4.3", **{"@noir-lang__acvm_js": "1.0.0"}),
            "crates/sparq-py/pyproject.toml": 'test = ["pytest>=8.4.2"]\nname = "sparq"\n',
            ".github/workflows/ci.yml": CI.format("a" * 40, 1, "nextest"),
            ".github/workflows/release.yml": RELEASE.format("a" * 40, "a" * 40),
            ".github/actions/setup/action.yml": CI.format("a" * 40, 1, "nextest"),
            "Dockerfile": IMAGE.format("a" * 64, "make", "13"),
            "docs/a.md": "text\n",
            "ci/dependabot-hold.toml": HOLD_LIST,
        }
        cls.git(cls.template, "init", "-qb", "main")
        cls.commit(cls.template, cls.before)

    @staticmethod
    def git(repo, *args):
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@invalid", "-c", "commit.gpgsign=false",
             "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout.strip()

    @classmethod
    def commit(cls, repo, changes):
        for path, text in changes.items():
            file = Path(repo, path)
            file.parent.mkdir(parents=True, exist_ok=True)
            file.unlink() if text is None else file.write_text(text)
        cls.git(repo, "add", "-A")
        cls.git(repo, "commit", "-qm", "change")
        return cls.git(repo, "rev-parse", "HEAD")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo, self.state = Path(tmp.name, "repo"), Memory()
        shutil.copytree(self.template, self.repo)
        for item in (patch.object(q, "STATE", self.state),
                     patch.dict(os.environ, {"BUILT_WITH": "", "FIXES_MAIN": ""})):
            item.start()
            self.addCleanup(item.stop)
        os.environ.pop("SIDE_CHECK_OK", None)
        self.gh = Hub(self.repo)

    # ---- What GitHub has ----

    def pull_request(self, n, changes, user, ref, hours=1):
        self.git(self.repo, "checkout", "-qfB", f"pr-{n}", "main")
        head = self.commit(self.repo, changes)
        pull = {
            "number": n, "state": "open", "draft": False, "merged": False, "title": f"chore(deps): bump {n}",
            "body": "thread=cmsg_changelog", "user": user, "commits": 1, "changed_files": len(changes),
            "head": {"ref": ref, "sha": head, "repo": {"full_name": "sparq-org/sparq"}},
            "base": {"ref": "main"}, "mergeable_state": "clean", "merged_at": None,
        }
        self.gh.routes["pulls"] = [p for p in self.gh.routes["pulls"] if p["number"] != n] + [pull]
        self.gh.routes[f"pulls/{n}"] = pull
        self.gh.routes[f"pulls/{n}/files"] = [{"filename": path} for path in changes]
        self.gh.routes[f"pulls/{n}/commits"] = [{
            "sha": head, "author": dict(user), "committer": {"login": "web-flow", "type": "User"},
            "commit": {"verification": {"verified": True, "reason": "valid"}}}]
        for check in (q.FAST, q.DOCS):
            self.run_of(n, check, hours=hours)
        return pull

    def update(self, n, changes, **options):
        return self.pull_request(n, changes, {"login": "dependabot[bot]", "type": "Bot"},
                                 f"dependabot/x/{n}", **options)

    def thread(self, n, changes, at=0, **run):
        pull = self.pull_request(n, changes, {"login": "someone", "type": "User"}, f"topic-{n}")
        if run:
            self.run_of(n, q.FAST, **run)
        q.add(self.gh, n, pull["head"]["sha"], "t", "m", T0 + at * MIN)

    def run_of(self, n, check, conclusion="success", status="completed", hours=1, attempt=1,
               started=None, **steps):
        """The newest run. `started` is when its last attempt began, and `hours` when the first did."""
        pull = self.gh.routes[f"pulls/{n}"]
        number = 10 * n + (check == q.DOCS)
        when = [(T0 - dt.timedelta(hours=h)).isoformat() for h in (hours, hours if started is None else started)]
        self.gh.routes[f"actions/workflows/{check}.yml/runs@{pull['head']['sha']}"] = listing({
            "id": number, "run_number": 1, "run_attempt": attempt, "status": status,
            "conclusion": conclusion if status == "completed" else None, "event": "pull_request",
            "head_sha": pull["head"]["sha"], "head_branch": pull["head"]["ref"],
            "pull_requests": [{"number": n, "head": pull["head"], "base": pull["base"]}],
            "created_at": when[0], "run_started_at": when[1]})
        results = {q.REFRESH: "skipped" if attempt == 1 else "success"}
        if check == q.DOCS:
            results |= dict.fromkeys(q.dependabot().GATES, "success")
        results |= {name.replace("_", " "): value for name, value in steps.items()}
        self.gh.routes[f"actions/runs/{number}/attempts/{attempt}/jobs"] = {"total_count": 1, "jobs": [{
            "name": q.JOBS[check], "conclusion": conclusion, "run_attempt": attempt,
            "steps": [{"name": name, "conclusion": value} for name, value in results.items() if value]}]}

    # ---- What the queue does ----

    def drain(self, hours=0):
        """What it prints. `self.landed` has the pull requests that merged in this drain."""
        before, out = len(self.gh.landed), io.StringIO()
        queue = q.Queue(self.gh, T0 + dt.timedelta(hours=hours))
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            queue.drain()
        self.landed = [e["pr"] for e in self.gh.landed[before:]]
        return out.getvalue() + " | ".join(queue.say)

    @staticmethod
    def waiting():
        return {e["pr"] for e in q.read_queue()}

    def shown(self):
        calls, out = len(self.gh.calls), io.StringIO()
        with contextlib.redirect_stdout(out):
            q.show()
        self.assertEqual(len(self.gh.calls), calls, "the listing reads the shared state only")
        return out.getvalue()

    def refused(self, n, reason):
        self.drain()
        self.assertEqual((self.landed, q.read_queue(), self.gh.writes), ([], [], []))
        [line] = self.shown().splitlines()
        self.assertTrue(line.startswith(f"#{n} (Dependabot) not queued: "), line)
        self.assertIn(reason, line)

    def cases(self, cases):
        for name, reason, *rest in cases:
            with self.subTest(name):
                self.setUp()
                yield reason, *rest

    ITERTOOLS = {"Cargo.lock": cargo_lock(itertools="0.16.0")}

    # ---- Eligible ----

    def test_a_green_update_of_each_kind_merges_by_itself(self):
        for name, says, changes in (
                ("cargo", "itertools", {**self.ITERTOOLS, "Cargo.toml": self.before["Cargo.toml"].replace("15", "16")}),
                ("cargo, indirect", "either and itertools", {"Cargo.lock": cargo_lock(itertools="0.16.0", either="1.16.0")}),
                ("a lock elsewhere", "smallvec", {"fuzz/Cargo.lock": cargo_lock(smallvec="1.16.7")}),
                ("npm", "next and types/node", {"package.json": PACKAGE.format("25.0.0"), "package-lock.json": npm_lock(
                    next="16.4.6", **{"@noir-lang__acvm_js": "1.0.0", "@types__node": "25.0.0"})}),
                ("python", "pytest", {"crates/sparq-py/pyproject.toml": 'test = ["pytest>=9"]\nname = "sparq"\n'}),
                ("actions", "actions/checkout and owner/build", {
                    ".github/workflows/ci.yml": CI.format("b" * 40, 2, "nextest"),
                    ".github/actions/setup/action.yml": CI.format("b" * 40, 2, "nextest")}),
                ("a release job that publishes nothing", "actions/checkout", {
                    ".github/workflows/release.yml": RELEASE.format("b" * 40, "a" * 40)}),
                ("docker", "debian and rust", {"Dockerfile": IMAGE.format("b" * 64, "make", "14")})):
            with self.subTest(name):
                self.setUp()
                self.update(7, changes)
                self.assertIn("merged #7", self.drain())
                [entry] = self.gh.landed
                self.assertEqual((entry["title"], entry["message"]),
                                 ("chore(deps): bump 7", f"This updates {says}.\n"))
                self.assertEqual((self.gh.writes, self.shown()), ([], ""))

    def test_a_drain_on_hold_does_not_look_for_updates(self):
        self.update(7, self.ITERTOOLS)
        self.state.change(lambda files: {q.MAIN_HOLD: "fix #3\n"})
        self.assertIn("Every merge waits: fix #3", self.drain())
        self.assertEqual((self.landed, q.read_queue(), self.gh.calls), ([], [], []))
        q.resume(T0)
        self.drain()
        self.assertEqual(self.landed, [7])

    def test_what_the_caller_says_about_its_own_pull_request_is_not_used(self):
        self.update(7, self.ITERTOOLS)
        with patch.dict(os.environ, {"SIDE_CHECK_OK": "x", "BUILT_WITH": "y", "FIXES_MAIN": "1"}):
            self.drain()
        [entry] = self.gh.landed
        self.assertEqual([entry[k] for k in ("side_check_ok", "built_with", "fixes_main", "thread")], [""] * 4)

    # ---- Refused ----

    def test_who_and_where(self):
        for reason, change in self.cases((
                ("person", "author is not Dependabot", lambda p: p["user"].update(login="someone")),
                ("not a bot", "author is not Dependabot", lambda p: p["user"].update(type="User")),
                ("fork", "another repository", lambda p: p["head"]["repo"].update(full_name="x/sparq")),
                ("fork that is gone", "another repository", lambda p: p["head"].update(repo=None)),
                ("branch", "does not start with", lambda p: p["head"].update(ref="topic")),
                ("base", "does not target main", lambda p: p["base"].update(ref="topic")),
                ("draft", "is a draft", lambda p: p.update(draft=True)),
                ("title", "not a conventional commit", lambda p: p.update(title="Bump x")))):
            change(self.update(7, self.ITERTOOLS))
            self.refused(7, reason)

    def test_every_commit_is_by_dependabot_and_signed(self):
        for reason, change in self.cases((
                ("another author", "not by Dependabot", lambda c: c["author"].update(login="someone")),
                ("no account", "not by Dependabot", lambda c: c.update(author=None)),
                ("somebody who writes its name", "not by Dependabot",
                 lambda c: c["committer"].update(login="someone")),
                ("no signature", "no verified signature",
                 lambda c: c["commit"]["verification"].update(verified=False)))):
            for index in (0, 1):
                self.setUp()
                pull = self.update(7, self.ITERTOOLS)
                commits = self.gh.routes["pulls/7/commits"]
                commits.insert(0, {**json.loads(json.dumps(commits[0])), "sha": sha(5)})
                pull["commits"] = 2
                change(commits[index])
                self.refused(7, reason)
        self.setUp()
        self.update(7, self.ITERTOOLS)["commits"] = 2
        self.refused(7, "incomplete commit list")

    def test_only_versions_change_in_dependency_records(self):
        ci, docker = ".github/workflows/ci.yml", "Dockerfile"
        new = CI.format("b" * 40, 2, "nextest")
        for reason, changes in self.cases((
                ("another file", "docs/a.md is not a dependency record", {**self.ITERTOOLS, "docs/a.md": "x\n"}),
                ("source", "is not a dependency record", {"crates/a/lib.rs": "x\n"}),
                ("Python elsewhere", "is not a dependency record", {"requirements.txt": "x\n"}),
                ("a new record", "is not just edited", {"crates/b/Cargo.toml": "[package]\n"}),
                ("a record that is gone", "is not just edited", {"Cargo.toml": None}),
                ("another line", "more than its pins", {ci: CI.format("b" * 40, 2, "other")}),
                ("one more line", "more than its pins", {ci: new + "      - uses: owner/new@v1\n"}),
                ("another action", "more than its pins", {ci: new.replace("owner/build", "other/build")}),
                ("a composite action", "more than its pins",
                 {".github/actions/setup/action.yml": CI.format("b" * 40, 2, "other")}),
                ("another command", "more than its pins", {docker: IMAGE.format("b" * 64, "rm", "13")}),
                ("another image", "more than its pins",
                 {docker: IMAGE.format("b" * 64, "make", "13").replace("debian", "other")}),
                ("another stage", "more than its pins",
                 {docker: IMAGE.format("b" * 64, "make", "13").replace("AS build", "AS other")}))):
            self.update(7, changes)
            self.refused(7, reason)

    def test_the_hold_list(self):
        for reason, changes in self.cases((
                ("path", "held for zk/ (guest images)", {"zk/Cargo.lock": cargo_lock(itertools="0.16.0")}),
                ("publishing job", "held for release.yml#publish (it publishes)",
                 {".github/workflows/release.yml": RELEASE.format("a" * 40, "b" * 40)}),
                ("patch of a package", "held for sha2 (proofs)", {"Cargo.lock": cargo_lock(sha2="0.10.10")}),
                ("in any lock", "held for sha2 (proofs)", {"fuzz/Cargo.lock": cargo_lock(sha2="0.10.10")}),
                ("a second version", "held for sha2 (proofs)", {"Cargo.lock": cargo_lock(sha2="0.10.9 0.11.0")}),
                ("a name with a star", "held for @noir-lang/acvm_js (proofs)",
                 {"package-lock.json": npm_lock(next="16.4.3", **{"@noir-lang__acvm_js": "1.0.1"})}),
                ("only the manifest", "held for sha2 (proofs)",
                 {"Cargo.toml": self.before["Cargo.toml"] + 'hash = { package = "sha2", version = "0.10" }\n'}),
                ("a breaking major", "held for smallvec (hot path)", {"Cargo.lock": cargo_lock(smallvec="2.0.0")}),
                ("a breaking minor of 0.x", "held for rustls (hot path)", {"Cargo.lock": cargo_lock(rustls="0.24.0")}),
                ("breaking in the manifest", "held for smallvec (hot path)",
                 {"crates/a/Cargo.toml": self.before["crates/a/Cargo.toml"].replace("1.16", "2")}),
                ("two reasons", "held for sha2 (proofs); held for smallvec (hot path)",
                 {"Cargo.lock": cargo_lock(sha2="0.11.0", smallvec="2.0.0")}))):
            self.update(7, changes)["title"] = "chore(deps): bump itertools from 0.15.0 to 0.16.0"
            self.refused(7, reason)

    def test_a_package_that_moves_between_two_known_versions_counts(self):
        both = {"smallvec": "1.16.6 2.0.0"}
        self.git(self.repo, "checkout", "-q", "main")
        self.commit(self.repo, {"Cargo.lock": cargo_lock(uses="1.16.6", **both)})
        self.update(7, {"Cargo.lock": cargo_lock(uses="2.0.0", **both)})
        self.refused(7, "held for smallvec (hot path)")

    def test_which_versions_are_compatible(self):
        family = q.dependabot().family
        for old, new, same in (("1.2.3", "1.9.0", True), ("1.2.3", "2.0.0", False), ("0.4.1", "0.4.9", True),
                               ("0.4.1", "0.5.0", False), ("0.0.1", "0.0.2", False), ("0.4.1", "1.0.0", False),
                               ("1.2.3+a", "1.2.4", True), ("2.0.0-alpha.1", "2.0.0-alpha.2", False),
                               ("1.16", "1.17.2", True), ("10.0.0", "1.0.0", False)):
            with self.subTest(old=old, new=new):
                self.assertEqual(family(old) == family(new), same)

    def test_both_checks_must_have_succeeded_on_this_head(self):
        audit, licences = (gate.replace(" ", "_") for gate in q.dependabot().GATES)
        for reason, check, run in self.cases((
                ("ci-fast", "ci-fast ended as failure", q.FAST, {"conclusion": "failure"}),
                ("docs", "docs-quality ended as failure", q.DOCS, {"conclusion": "failure"}),
                ("skipped", "docs-quality ended as skipped", q.DOCS, {"conclusion": "skipped"}),
                ("audit", "needs an audit record", q.DOCS, {"conclusion": "failure", audit: "failure"}),
                ("licence", "breaks a licence", q.DOCS, {"conclusion": "failure", licences: "failure"}),
                ("green without the audit", "did not check the audit records", q.DOCS, {audit: ""}),
                ("green with the audit left out", "did not check the audit records", q.DOCS, {audit: "skipped"}),
                ("still running", "waiting for docs-quality", q.DOCS, {"status": "in_progress"}),
                ("ci-fast running", "waiting for ci-fast", q.FAST, {"status": "queued"}))):
            self.update(7, self.ITERTOOLS)
            self.run_of(7, check, **run)
            with patch.dict(os.environ, {"SIDE_CHECK_OK": "the same on main"}):
                self.refused(7, reason)
        for name in (q.FAST, q.DOCS):
            self.setUp()
            pull = self.update(7, self.ITERTOOLS)
            self.gh.routes[f"actions/workflows/{name}.yml/runs@{pull['head']['sha']}"] = listing()
            self.refused(7, f"there is no {name} run")

    def test_an_update_of_the_actions_needs_no_audit(self):
        self.update(7, {".github/workflows/ci.yml": CI.format("b" * 40, 2, "nextest")})
        self.run_of(7, q.DOCS, **{gate.replace(" ", "_"): "skipped" for gate in q.dependabot().GATES})
        self.drain()
        self.assertEqual(self.landed, [7])

    def test_a_conflict_with_main_is_left_to_dependabot(self):
        self.update(7, self.ITERTOOLS)
        self.git(self.repo, "checkout", "-qf", "main")
        self.commit(self.repo, {"Cargo.lock": cargo_lock(itertools="0.15.1")})
        self.refused(7, "conflicts with main")

    # ---- Not readable ----

    def test_whatever_cannot_be_read_is_not_eligible_and_stops_nothing_else(self):
        self.update(7, self.ITERTOOLS)
        for route in [r for r in self.gh.routes if "7" in r.split("@")[0] and "files" not in r] + [
                r for r in self.gh.routes if "@" in r]:
            with self.subTest(route.split("@")[0]):
                self.setUp()
                pull = self.update(7, self.ITERTOOLS)
                route = f"{route.split('@')[0]}@{pull['head']['sha']}" if "@" in route else route
                if "/70/" in route:
                    continue  # The jobs of ci-fast are read for an old or a repeated run only.
                self.update(8, {".github/workflows/ci.yml": CI.format("b" * 40, 2, "nextest")})
                self.thread(9, {"docs/a.md": "new\n"})
                answer = self.gh.routes[route]
                self.gh.routes[route] = subprocess.TimeoutExpired("gh", 20)
                self.assertIn("could not be read", self.drain())
                self.assertEqual(self.landed, [9, 8])
                self.assertIn("#7 (Dependabot) not queued: it could not be read", self.shown())
                # It is read again, not remembered.
                self.gh.routes[route] = answer
                self.drain()
                self.assertEqual(self.landed, [7])

    def test_the_rest_of_the_queue_works_without_this_part(self):
        change = self.state.change

        def refuse(edit):
            if q.UPDATES in edit(self.state.read()):
                raise RuntimeError("cannot change the shared queue state")
            change(edit)

        for name, breaking in (
                ("listing", lambda: self.gh.routes.update(pulls=RuntimeError("502"))),
                ("half a listing", lambda: self.gh.routes.update(pulls={"message": "error"})),
                ("no hold list", lambda: self.hold_list(None)),
                ("a broken hold list", lambda: self.hold_list("paths = [")),
                ("a hold list without a table", lambda: self.hold_list("paths = []\n")),
                ("verdicts that cannot be saved", lambda: (
                    self.hold_list(HOLD_LIST.replace("sha2", "itertools")),
                    self.enterContext(patch.object(self.state, "change", refuse)))),
                ("no rules in the copied queue", lambda: self.enterContext(
                    patch.object(q, "dependabot", side_effect=ImportError("dependabot"))))):
            with self.subTest(name):
                self.setUp()
                change = self.state.change
                self.update(7, self.ITERTOOLS)
                self.thread(9, {"docs/a.md": "new\n"})
                breaking()
                self.assertRegex(self.drain(), "Could not look for Dependabot|could not be read")
                self.assertEqual(self.landed, [9])

    def hold_list(self, text):
        self.git(self.repo, "checkout", "-qf", "main")
        self.commit(self.repo, {"ci/dependabot-hold.toml": text})

    def test_looking_for_them_ends_after_a_while(self):
        self.update(7, self.ITERTOOLS)
        self.thread(9, {"docs/a.md": "new\n"})
        limits, read = [], self.state.read

        def timed():
            limits.append((self.gh.timeout, self.state.timeout))
            return read()

        with patch.object(q, "FINDING", -1), patch.object(self.state, "read", timed):
            self.assertIn("takes too long", self.drain())
        self.assertEqual(self.landed, [9])
        self.assertIn((q.ONE_REQUEST, q.ONE_REQUEST), limits)
        self.assertEqual((self.gh.timeout, self.state.timeout), (60, 120))

    def test_an_entry_from_an_earlier_drain_merges_only_after_a_new_look(self):
        self.update(7, self.ITERTOOLS)
        self.thread(9, {"Cargo.lock": cargo_lock(either="1.15.1")}, status="in_progress")
        self.drain()
        q.leave(9)
        rows = self.gh.routes["pulls"]
        self.gh.routes["pulls"] = RuntimeError("502")
        self.assertIn("this drain could not check whether it may still merge", self.drain())
        self.assertEqual((self.landed, self.waiting()), ([], {7}))
        self.gh.routes["pulls"] = rows
        self.drain()
        self.assertEqual(self.landed, [7])

    # ---- Order ----

    def test_it_waits_for_every_thread_with_the_same_record_or_crate(self):
        lock = {"Cargo.lock": cargo_lock(either="1.15.1")}
        for name, changes, run in (
                ("the same record, first check running", lock, {"status": "in_progress"}),
                ("the same record, failed", lock, {"conclusion": "failure"}),
                ("the same crate", {"crates/a/lib.rs": "new\n"}, {"status": "in_progress"})):
            for at in (-60, 60):
                with self.subTest(name, at=at):
                    self.setUp()
                    self.update(7, {"crates/a/Cargo.toml": self.before["crates/a/Cargo.toml"].replace("6", "7"),
                                    "Cargo.lock": cargo_lock(smallvec="1.17.0")})
                    self.thread(9, changes, at=at, **run)
                    self.assertIn("waits for #9, which a thread queued", self.drain(2))
                    self.assertEqual(self.landed, [])
                    # Longer than an entry of a thread would hold another one.
                    self.drain(4)
                    self.assertEqual(self.landed, [])
                    q.leave(9)
                    self.drain(4)
                    self.assertEqual(self.landed, [7])

    def test_it_waits_for_a_conflict_with_a_thread(self):
        self.update(7, self.ITERTOOLS)
        self.thread(9, {"docs/a.md": "new\n"}, status="in_progress")
        merge = self.gh.merge
        head = self.gh.routes["pulls/9"]["head"]["sha"]
        self.gh.merge = lambda a, b: None if b == head and a != self.gh.main else merge(a, b)
        self.assertIn("waits for #9, which a thread queued: they conflict", self.drain())
        self.assertEqual(self.landed, [])

    def test_a_thread_that_cannot_be_compared_is_waited_for(self):
        self.update(7, self.ITERTOOLS)
        self.thread(9, {"docs/a.md": "new\n"}, status="in_progress")
        touched, thread = self.gh.touched, self.gh.routes["pulls/9"]["head"]["sha"]

        def unreadable(head):
            if head == thread:
                raise RuntimeError("bad object")
            return touched(head)

        self.gh.touched = unreadable
        self.assertIn("cannot compare them", self.drain())
        self.assertEqual(self.landed, [])

    def test_a_thread_never_waits_for_it(self):
        self.update(7, self.ITERTOOLS)
        self.thread(8, {"Cargo.lock": cargo_lock(either="1.15.1")}, status="in_progress")
        self.drain()
        self.assertEqual(self.waiting(), {7, 8})
        self.thread(9, {"Cargo.lock": cargo_lock(smallvec="2.0.0")}, at=30)
        q.leave(8)
        self.drain(1)
        self.assertEqual(self.landed, [9, 7])

    def test_what_a_thread_queues_during_the_drain_comes_first(self):
        for n, action in ((5, "ci"), (7, "release")):
            self.update(n, {f".github/workflows/{action}.yml":
                            self.before[f".github/workflows/{action}.yml"].replace("checkout@a", "checkout@b")})

        def arrive(e):
            if e["pr"] == 5:
                self.thread(9, {".github/workflows/release.yml": RELEASE.format("a" * 40, "c" * 40)},
                            status="in_progress")
        self.gh.on_land = arrive
        self.assertIn("waits for #9", self.drain())
        self.assertEqual(self.landed, [5])

    def test_one_cargo_update_lands_in_a_drain(self):
        self.update(5, self.ITERTOOLS)
        self.update(6, {"fuzz/Cargo.lock": cargo_lock(itertools="0.16.0")})
        self.update(7, {"Dockerfile": IMAGE.format("b" * 64, "make", "13")})
        self.assertIn("one cargo update lands in a drain", self.drain())
        self.assertEqual(self.landed, [5, 7])
        self.drain()
        self.assertEqual(self.landed, [6])

    # ---- Old checks ----

    def test_a_check_of_an_old_main_is_repeated_once_a_day(self):
        self.update(7, self.ITERTOOLS, hours=25)
        both = [[f"actions/runs/{n}/rerun", "-X", "POST"] for n in (70, 71)]
        self.drain()
        self.assertEqual((self.landed, self.gh.writes), ([], both))
        self.assertIn("more than a day old, so it was started again", self.shown())
        # The listing can lag behind, and another drain can come before the runs start.
        self.drain(1)
        self.drain(23.9)
        self.assertEqual((self.landed, self.gh.writes), ([], both))
        for check in (q.FAST, q.DOCS):
            self.run_of(7, check, hours=25, attempt=2, started=0)
        self.drain(23)
        self.assertEqual((self.landed, self.gh.writes), ([7], both))

    def test_it_is_repeated_again_after_another_day(self):
        self.update(7, self.ITERTOOLS, hours=25)
        self.drain()
        for check in (q.FAST, q.DOCS):
            self.run_of(7, check, hours=25, attempt=2, started=0)
        self.drain(24.5)
        self.assertEqual((self.landed, len(self.gh.writes)), ([], 4))

    def test_nothing_is_repeated_before_the_state_says_so(self):
        self.update(7, self.ITERTOOLS, hours=25)
        change = self.state.change

        def refuse(edit):
            if q.UPDATES in edit(self.state.read()):
                raise RuntimeError("cannot change the shared queue state")
            change(edit)

        with patch.object(self.state, "change", refuse):
            self.drain()
        self.assertEqual(self.gh.writes, [])

    def test_only_what_is_old_is_repeated_and_a_day_is_not_old(self):
        self.update(7, self.ITERTOOLS, hours=24)
        self.drain()
        self.assertEqual((self.landed, self.gh.writes), ([7], []))
        self.setUp()
        self.update(7, self.ITERTOOLS)
        self.run_of(7, q.DOCS, hours=30)
        self.drain()
        self.assertEqual((self.landed, self.gh.writes), ([], [["actions/runs/71/rerun", "-X", "POST"]]))

    def test_a_repeat_that_did_not_refresh_is_as_old_as_its_first_run(self):
        self.update(7, self.ITERTOOLS, hours=30)
        self.run_of(7, q.FAST, hours=30, attempt=2, started=0, **{q.REFRESH.replace(" ", "_"): "skipped"})
        self.refused(7, "cannot repeat it")

    def test_a_check_that_gets_old_in_the_queue_is_repeated_before_it_merges(self):
        self.update(7, self.ITERTOOLS, hours=20)
        self.thread(9, {"Cargo.lock": cargo_lock(either="1.15.1")}, status="in_progress", at=300)
        self.drain()
        q.leave(9)
        self.assertIn("left the queue: ci-fast and docs-quality tested a main", self.drain(5))
        self.assertEqual((self.landed, self.gh.writes), ([], []))
        self.drain(5)
        self.assertEqual((self.landed, len(self.gh.writes)), ([], 2))

    def test_no_check_is_repeated_for_an_update_that_is_held(self):
        self.update(7, {"Cargo.lock": cargo_lock(sha2="0.11.0")}, hours=30)
        self.refused(7, "held for sha2")

    # ---- Memory ----

    def test_a_verdict_is_remembered_for_the_head_and_the_rules(self):
        self.update(7, {"Cargo.lock": cargo_lock(sha2="0.11.0")})
        self.refused(7, "held for sha2")
        self.gh.calls.clear()
        self.refused(7, "held for sha2")
        self.assertEqual(self.gh.calls, ["pulls"])
        # A new head.
        self.update(7, {"Cargo.lock": cargo_lock(smallvec="2.0.0")})
        self.refused(7, "held for smallvec")
        # A new hold list.
        self.hold_list(HOLD_LIST.replace("smallvec", "either"))
        self.drain()
        self.assertEqual(self.landed, [7])

    def test_all_verdicts_are_one_file_and_one_change(self):
        for n in (5, 6, 7):
            self.update(n, {"Cargo.lock": cargo_lock(sha2=f"0.11.{n}")})
        change, changes = self.state.change, []

        def count(edit):
            before = self.state.read()
            change(edit)
            changes.append([n for n in self.state.data if self.state.data[n] != before.get(n)])

        with patch.object(self.state, "change", count):
            self.drain()
            self.assertEqual(changes.count([q.UPDATES]), 1)
            self.assertEqual(list(self.state.data), [q.UPDATES])
            self.assertEqual(self.shown().count("held for sha2"), 3)
            # Nothing is new.
            self.drain()
            self.assertEqual(changes.count([q.UPDATES]), 1)

    def test_another_project_uses_the_same_verdicts(self):
        self.update(7, self.ITERTOOLS)
        self.run_of(7, q.FAST, status="in_progress")
        self.refused(7, "waiting for ci-fast")
        self.run_of(7, q.FAST)
        other, gh = self.repo.parent / "other", self.gh
        self.git(self.repo, "clone", "-q", "--single-branch", "-b", "main", self.repo.as_uri(), str(other))
        self.gh = Hub(other)
        self.gh.routes = gh.routes
        fetched = []

        def fetch(prs):
            fetched.extend(prs)
            for n in prs:
                self.git(other, "fetch", "-q", "origin", f"pr-{n}")
            Hub.fetch(self.gh, prs)

        self.gh.fetch = fetch
        self.drain()
        self.assertEqual(self.landed, [7])
        self.assertEqual(fetched[0], 7, "this clone did not have the head")
        self.assertNotIn("pulls/7/commits", self.gh.calls)

    def test_a_failure_is_looked_at_again_later(self):
        self.update(7, self.ITERTOOLS)
        self.run_of(7, q.FAST, "failure")
        self.refused(7, "ci-fast ended as failure")
        self.gh.calls.clear()
        self.drain(0.9)
        self.assertEqual(self.gh.calls, ["pulls"])
        self.assertIn("ci-fast ended as failure", self.shown())
        self.run_of(7, q.FAST, attempt=2)
        self.drain(1)
        self.assertEqual(self.landed, [7])

    def test_a_memory_that_cannot_be_read_is_written_anew(self):
        self.update(7, {"Cargo.lock": cargo_lock(sha2="0.11.0")})
        for text in ("", "[]", '{"heads": {"7": {"sha": 5}}}', '{"left": []}', "{"):
            with self.subTest(text):
                self.state.data[q.UPDATES] = text
                self.refused(7, "held for sha2")

    def test_a_closed_one_is_forgotten(self):
        pull = self.update(7, {"Cargo.lock": cargo_lock(sha2="0.11.0")})
        self.drain()
        heads = q.recall(self.state.data)[1]
        self.state.change(lambda files: q.recorded({"7": pull["head"]["sha"]}, heads))
        self.gh.routes["pulls"] = []
        self.drain()
        self.assertEqual((self.shown(), self.state.data), ("", {}))

    def test_an_entry_goes_when_it_is_no_longer_eligible(self):
        for name, change in (
                ("a new head by somebody else", lambda: self.gh.routes["pulls/7/commits"][0].update(author=None)
                 if self.update(7, self.ITERTOOLS | {"fuzz/Cargo.lock": cargo_lock(itertools="0.16.0")}) else None),
                ("a new hold list", lambda: self.hold_list(HOLD_LIST.replace("sha2", "itertools"))),
                ("a draft", lambda: self.gh.routes["pulls/7"].update(draft=True))):
            with self.subTest(name):
                self.setUp()
                self.update(7, self.ITERTOOLS)
                self.thread(9, {"Cargo.lock": cargo_lock(either="1.15.1")}, status="in_progress")
                self.drain()
                self.assertEqual(self.waiting(), {7, 9})
                change()
                self.drain()
                self.assertEqual(self.waiting(), {9})

    # ---- People ----

    def test_a_thread_can_queue_what_is_held(self):
        pull = self.update(7, {"zk/Cargo.lock": cargo_lock(sha2="0.11.0")}, hours=99)
        self.refused(7, "held for zk/")
        q.add(self.gh, 7, pull["head"]["sha"], "by hand", "m", T0)
        self.assertNotIn("not queued", self.shown())
        self.drain()
        self.assertEqual([(e["pr"], e["title"]) for e in self.gh.landed], [(7, "by hand")])

    def test_what_somebody_takes_out_stays_out_until_there_is_a_new_head(self):
        self.update(7, self.ITERTOOLS)
        self.thread(9, {"Cargo.lock": cargo_lock(either="1.15.1")}, status="in_progress")
        self.drain()
        q.leave(7)
        q.leave(9)
        self.refused(7, "took this head out")
        self.update(7, {"Cargo.lock": cargo_lock(itertools="0.17.0")})
        self.drain()
        self.assertEqual(self.landed, [7])

    def test_what_somebody_does_while_the_drain_looks_wins(self):
        for name, act in (
                ("queued by hand", lambda head: q.add(self.gh, 7, head, "by hand", "m", T0)),
                ("taken out", lambda head: self.state.change(lambda files: q.recorded({"7": head}, {})))):
            with self.subTest(name):
                self.setUp()
                head = self.update(7, self.ITERTOOLS)["head"]["sha"]
                read = self.gh.docs_runs

                def meanwhile(s, act=act, read=read):
                    self.gh.docs_runs = read
                    act(s)
                    return read(s)

                self.gh.docs_runs = meanwhile
                self.assertNotIn("joined the queue", self.drain())
                if name == "queued by hand":
                    self.assertEqual([e["title"] for e in self.gh.landed], ["by hand"])
                else:
                    self.assertEqual((self.landed, q.recall(self.state.data)[0]), ([], {"7": head}))
                    self.refused(7, "took this head out")

    def test_a_trial_changes_nothing(self):
        self.update(5, self.ITERTOOLS)
        self.update(6, {"fuzz/Cargo.lock": cargo_lock(either="1.16.0")}, hours=30)
        self.update(7, {"Dockerfile": IMAGE.format("b" * 64, "make", "13")})
        self.hold_list(None)
        hold = self.repo.parent / "hold.toml"
        hold.write_text(HOLD_LIST.replace("either", "x").replace('"zk/"', '"Dockerfile"'))
        out = io.StringIO()
        with (patch.object(q, "GitHub", return_value=self.gh), patch.object(q, "now", return_value=T0),
              patch.object(self.state, "change", side_effect=AssertionError("a trial writes")),
              contextlib.redirect_stdout(out)):
            self.assertEqual(q.main(["dependabot", str(hold)]), 0)
        first, second, third = out.getvalue().splitlines()
        self.assertEqual(first, "#5 chore(deps): bump 5: eligible")
        self.assertIn("so a drain would repeat it", second)
        self.assertIn("held for Dockerfile (guest images)", third)
        self.assertEqual((self.gh.writes, self.gh.landed, self.state.data), ([], [], {}))


class Team(q.GitHub):
    """Real commits, with the checks as data. A tree with a file `bad` in it fails its checks."""

    def __init__(self, repo):
        super().__init__()
        self.dir, self.pulls, self.runs_of, self.reruns, self.landed = str(repo), {}, {}, [], []
        self.pushes, self.threads, self.codes, self.refuse = [], set(), {}, False

    def pages(self, path, key=None):
        if path.startswith("pulls?"):
            return iter([p["pull"] for p in self.pulls.values() if p["pull"]["state"] == "open"])
        head = q.re.search(r"head_sha=(\w+)&event=push", path)[1]
        name = path.split("/")[2].removesuffix(".yml")
        return iter([self.runs_of[head][name]] if name in self.runs_of.get(head, {}) else [])

    def pull(self, n):
        return self.pulls[n]["pull"]

    def newest_run(self, sha):
        [p] = [p for p in self.pulls.values() if p["pull"]["head"]["sha"] == sha]
        n = p["pull"]["number"]
        return {"id": n, "run_attempt": 1 + self.reruns.count(n), "repeats": self.reruns.count(n),
                "status": "completed" if p["check"] else "in_progress", "conclusion": p["check"] or None}

    def docs_runs(self, sha):
        return []

    def can_retest(self, run, check="ci-fast"):
        return True

    def unresolved(self, n):
        return n in self.threads

    def rerun(self, n):
        self.reruns.append(n)
        self.pulls[n].update(check="", main=self.main)

    def fetch(self, prs, branches=None):
        self.main = self.output("rev-parse", "refs/heads/main").strip()

    def push(self, commit, branch):
        if self.refuse:
            raise RuntimeError("refused")
        self.pushes.append(branch)
        self.runs_of[commit] = {name: {
            "head_sha": commit, "event": "push", "head_branch": branch, "run_number": 1, "run_attempt": 1,
            "head_repository": {"full_name": "sparq-org/sparq"}, "status": "in_progress",
            "conclusion": None} for name in ("ci-fast", "docs-quality")}

    def finish(self, *branches):
        """Every check that runs ends."""
        for head, runs in self.runs_of.items():
            if not branches or runs["ci-fast"]["head_branch"][-1] in branches:
                fine = "bad" not in self.output("ls-tree", "-r", "--name-only", head)
                runs["docs-quality"].update(status="completed", conclusion="success")
                runs["ci-fast"].update(status="completed", conclusion="success" if fine else "failure")
        for p in self.pulls.values():
            fine = "bad" not in self.output("ls-tree", "-r", "--name-only", p["pull"]["head"]["sha"])
            p["check"] = p["check"] or ("success" if fine or p["passed"] else "failure")
            p["passed"] = False

    def land(self, e, head=""):
        n = e["pr"]
        if codes := self.codes.get(n):
            return codes.pop(0), "not now"
        p, sha = self.pulls[n], e["sha"]
        files = self.touched(sha)
        since = self.output("diff", "--name-only", p["main"], self.main).split()
        if (q.crates(files) & q.crates(since)
                and not batch.tested(self, self.main, n, sha, files, head)):
            return q.STALE, "main changed a crate since the green run. Test with current main."
        self.output("update-ref", "refs/heads/main", self.merge(self.main, sha))
        self.landed.append(n)
        p["pull"].update(state="closed", merged=True, merged_at="now")
        return 0, f"merged #{n}"


class Together(unittest.TestCase):
    """Batches over real commits, with nothing on the network."""

    git, commit = staticmethod(lambda *a: Dependabot.git(*a)), Dependabot.commit

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repo, self.state, self.minutes = Path(tmp.name), Memory(), 0
        self.git(self.repo, "init", "-qb", "main")
        self.commit(self.repo, {"crates/a/0.rs": "0\n", "crates/b/0.rs": "0\n", "crates/c/0.rs": "0\n",
                                "docs/a.md": "0\n"})
        for item in (patch.object(q, "STATE", self.state), patch.object(batch.time, "sleep"),
                     patch.dict(os.environ, {"BUILT_WITH": "", "FIXES_MAIN": ""})):
            item.start()
            self.addCleanup(item.stop)
        os.environ.pop("SIDE_CHECK_OK", None)
        self.gh = Team(self.repo)

    def pr(self, n, *paths, text=None, passed=True, joined=None, **more):
        """A pull request that passed alone on the main of now."""
        main = self.git(self.repo, "rev-parse", "main")
        self.git(self.repo, "checkout", "-qfB", f"pr-{n}", main)
        head = self.commit(self.repo, {path: text or f"{n}\n" for path in paths})
        self.git(self.repo, "checkout", "-qf", "--detach", main)
        self.gh.pulls[n] = {"check": "success", "main": main, "passed": passed, "pull": {
            "number": n, "state": "open", "draft": False, "merged": False, "merged_at": None,
            "head": {"sha": head, "ref": f"topic-{n}"}, "base": {"ref": "main"}, "body": f"thread=cmsg_{n}",
            "user": {"login": "somebody"}, **more}}
        q.add(self.gh, n, head, "t", "m", T0 + (n if joined is None else joined) * dt.timedelta(seconds=1))
        return head

    def drain(self, minutes=10):
        self.minutes += minutes
        out, self.gh.landed = io.StringIO(), []
        drain = q.Queue(self.gh, T0 + self.minutes * MIN)
        at = patch.object(batch, "now", lambda: T0 + self.minutes * MIN)
        with contextlib.redirect_stdout(out), at:
            drain.drain()
        self.out = out.getvalue() + "\n".join(drain.say)
        return self.gh.landed

    def note(self, n):
        return self.state.entry(n)["note"]

    def batches(self):
        return [[m["pr"] for m in b["members"]] for b in json.loads(self.state.data.get(batch.STORE, "[]"))]

    def main_files(self):
        return self.git(self.repo, "ls-tree", "-r", "--name-only", "main").split()

    def test_a_chain_needs_one_more_check_and_no_repeats(self):
        for n in range(1, 7):
            self.pr(n, f"crates/a/{n}.rs")
        self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3, 4, 5, 6]]))
        self.assertIn("is tested together with #2 #4 #5 #6: https://github.com/", self.note(3))
        [head] = self.gh.runs_of
        main, last = self.gh.parents(head)
        self.assertEqual(main, self.git(self.repo, "rev-parse", "main"), "both checks read HEAD^1")
        self.assertEqual(self.gh.tree(head), self.gh.tree(last))
        self.assertEqual((self.drain(), self.gh.pushes), ([], ["claude/merge-batch-1"]))
        self.gh.finish()
        self.assertEqual((self.drain(), self.batches()), ([2, 3, 4, 5, 6], []))
        self.assertEqual((self.gh.reruns, len(self.gh.pushes)), ([], 1))
        self.assertEqual(self.gh.tree(head), self.gh.tree("main"), "main has what the batch tested")
        self.assertEqual(q.read_queue(), [])

    def test_a_fault_is_found_by_halves_and_the_others_merge(self):
        self.pr(9, "crates/a/first.rs", joined=0)
        for n in range(1, 9):
            self.pr(n, "crates/a/bad" if n == 3 else f"crates/a/{n}.txt", f"crates/a/{n}.rs")
        landed = self.drain()
        for _ in range(12):
            self.gh.finish()
            landed += self.drain()
        self.assertEqual(sorted(landed), [1, 2, 4, 5, 6, 7, 8, 9])
        self.assertEqual([(e["pr"], e["state"]) for e in q.read_queue()], [(3, "stuck")])
        self.assertIn("ci-fast ended as failure", self.note(3))
        self.assertLess(len(self.gh.pushes) + len(self.gh.reruns), 10)

    def test_the_next_batch_starts_from_the_end_of_the_one_before(self):
        with patch.object(batch, "SIZE", 2):
            for n in range(1, 10):
                self.pr(n, f"crates/a/{n}.rs")
            self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3], [4, 5], [6, 7]]))
            self.assertIn("waits for #2, which is being tested", self.drain() or self.note(8))
            # A pull request in another crate merges meanwhile, and the next batch has it too.
            self.pr(20, "crates/b/20.rs")
            self.pr(21, "crates/b/21.rs", "crates/a/21.rs")
            self.assertEqual(self.drain(), [20])
            self.gh.finish("1")
            self.assertEqual((self.drain(), self.batches()), ([2, 3], [[4, 5], [6, 7], [8, 9]]))
            self.gh.finish("2")
            self.assertEqual((self.drain(), self.batches()), ([4, 5], [[6, 7], [8, 9]]))
            self.gh.finish()
            self.assertEqual((self.drain(), self.batches()), ([6, 7, 8, 9], []))
            self.assertEqual(self.gh.reruns, [21])

    def test_a_batch_that_passed_waits_for_the_one_before_it(self):
        with patch.object(batch, "SIZE", 2):
            for n in range(1, 6):
                self.pr(n, f"crates/a/{n}.rs")
            self.drain()
            self.gh.finish("2")
            self.assertEqual((self.drain(), self.batches()), ([], [[2, 3], [4, 5]]))
            self.gh.finish("1")
            self.assertEqual((self.drain(), self.batches()), ([2, 3, 4, 5], []))

    def test_a_batch_on_top_of_one_that_failed_is_tested_again(self):
        with patch.object(batch, "SIZE", 2):
            for n, crate in ((1, "a"), (2, "a"), (3, "a"), (4, "a"), (5, "a"), (6, "b"), (7, "b"), (8, "b")):
                self.pr(n, f"crates/{crate}/{n}.rs", *(["crates/a/bad"] if n == 2 else []))
            self.assertEqual((self.drain(), self.batches()), ([1, 6], [[2, 3], [4, 5], [7, 8]]))
            for runs in self.gh.runs_of.values():
                failed = runs["ci-fast"]["head_branch"].endswith("1")
                for run in runs.values():
                    run.update(status="completed", conclusion="failure" if failed else "success")
            # The third shares no crate with the first two, so it can merge.
            self.assertEqual(self.drain(), [7, 8])
            self.assertIn("The batch #2 #3 failed: ci-fast ended as failure", self.out)
            self.assertEqual((self.gh.reruns, self.batches()), ([2], []))
            self.assertEqual([e.get("together") for e in q.read_queue()], [1, 1, None, None])

    def test_a_change_of_main_makes_a_batch_too_old(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs", *(["crates/b/2.rs"] if n == 2 else []))
        self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3]]))
        self.gh.finish()
        # Somebody repairs crate b, which only #2 changes. #3 was tested on top of #2.
        self.pr(9, "crates/b/fix.rs")
        self.gh.land(self.state.entry(9))
        self.assertEqual((self.drain(), self.batches()), ([], [[2, 3]]))
        self.gh.finish()
        self.assertEqual(self.drain(), [2, 3])

    def test_a_member_that_changed_takes_only_the_ones_after_it_along(self):
        for case in ("moved", "left"):
            with self.subTest(case):
                self.setUp()
                self.pr(1, "crates/a/1.rs", "crates/b/1.rs")
                for n, crate in ((2, "a"), (3, "a"), (4, "b"), (5, "a")):
                    self.pr(n, f"crates/{crate}/{n}.rs")
                self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3, 4, 5]]))
                self.gh.finish()
                if case == "moved":
                    self.pr(3, "crates/a/3.rs", text="another head\n")
                else:
                    q.leave(3)
                self.drain()
                self.assertEqual(self.gh.landed[:2], [2, 4])
                self.assertNotIn(5, self.gh.landed)

    def test_a_head_that_was_replaced_does_not_stop_the_drain(self):
        for n in range(1, 5):
            self.pr(n, f"crates/a/{n}.rs")
        self.drain()
        self.pr(5, "crates/b/5.rs")
        gone, touched = self.gh.pulls[3]["pull"]["head"]["sha"], self.gh.touched

        def without(sha):
            """A new clone doesn't have the commit that a force-push replaced."""
            if sha == gone:
                raise RuntimeError(f"git merge-base: Not a valid object name {sha}")
            return touched(sha)

        with patch.object(self.gh, "touched", without):
            self.assertEqual((self.drain(), self.batches()), ([5], [[2, 3, 4]]))
            self.gh.finish()
            self.gh.codes = {3: [1]}
            self.assertEqual(self.drain()[:1], [2])

    def test_an_older_pull_request_waits_for_a_batch_in_its_crate(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs")
        self.gh.pulls[9] = None
        self.pr(9, "crates/a/9.rs", joined=0)
        self.gh.pulls[9]["check"] = ""
        self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3]]))
        self.gh.pulls[9]["check"] = "success"
        self.assertEqual(self.drain(), [])
        self.assertIn("waits for #2, which is being tested: both change crates/a/", self.note(9))

    def test_what_cannot_merge_is_not_tested_with_the_others(self):
        self.pr(1, "crates/a/1.rs")
        self.pr(2, "crates/a/2.rs")
        self.pr(3, "crates/a/2.rs", text="the same file\n")
        self.pr(4, "crates/a/4.rs")
        self.pr(5, "crates/a/5.rs")
        self.gh.threads.add(4)
        self.pr(6, "docs/a.md")
        self.pr(7, "docs/a.md", text="another\n")
        self.drain()
        self.assertEqual(self.gh.landed, [1, 6])
        # Number 3 will conflict once 2 is merged, so it does not stand in the way of 5.
        # Number 4 needs its thread, but it only keeps its crate until the next drain.
        self.assertEqual(self.batches(), [])
        self.assertIn("unresolved or unreadable review threads", self.note(4))
        self.gh.pulls[4]["pull"]["draft"] = True
        self.gh.finish()
        self.assertEqual(self.drain(), [2])
        self.assertEqual(self.state.entry(3)["state"], "stuck")

    def test_a_change_of_the_check_itself_is_tested_alone(self):
        self.pr(1, "crates/a/1.rs", "scripts/x.py")
        self.pr(2, "crates/a/2.rs", "scripts/ci_fast_scope.py")
        self.pr(3, "crates/a/3.rs")
        self.assertEqual((self.drain(), self.gh.reruns, self.batches()), ([1], [2], []))

    def test_nothing_starts_or_merges_during_a_hold(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs")
        self.drain()
        self.gh.finish()
        self.state.data[q.MAIN_HOLD] = "main is broken\n"
        self.assertEqual((self.drain(), self.batches()), ([], [[2, 3]]))
        q.resume(T0)
        self.assertEqual(self.drain(), [2, 3])

    def test_a_hold_during_the_drain_starts_nothing(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs")
        with patch.object(q.Queue, "drain_all", lambda queue, holders, real=q.Queue.drain_all: (
                real(queue, holders), self.state.data.update({q.MAIN_HOLD: "broken\n"}))):
            self.drain()
        self.assertEqual((self.gh.pushes, self.gh.reruns), ([], []))

    def test_a_hold_after_the_first_batch_stops_the_second(self):
        for n in range(1, 6):
            self.pr(n, f"crates/a/{n}.rs")
        push = self.gh.push

        def hold(*args):
            push(*args)
            self.state.data[q.MAIN_HOLD] = "broken\n"

        with patch.object(batch, "SIZE", 2), patch.object(self.gh, "push", hold):
            self.assertEqual((self.drain(), self.batches()), ([1], [[2, 3]]))

    def test_without_batches_each_one_repeats_its_own_check(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs")
        self.gh.refuse = True
        self.assertEqual((self.drain(), self.gh.reruns), ([1], [2]))
        self.assertIn("Cannot start a batch: refused", self.out)

    def test_checks_that_never_start_or_end_count_as_failed(self):
        for hours in (0, 4):
            with self.subTest(hours=hours):
                self.setUp()
                for n in range(1, 6):
                    self.pr(n, f"crates/a/{n}.rs")
                self.drain()
                if not hours:
                    self.gh.runs_of.clear()
                    self.assertEqual((self.drain(), self.batches()), ([], [[2, 3, 4, 5]]))
                self.drain(20 + 60 * hours)
                # If GitHub starts nothing for a batch, half of it would not start either.
                self.assertEqual((self.gh.reruns, len(self.gh.pushes)), ([], 2) if hours else ([2], 1))

    def test_the_rest_of_a_batch_waits_for_the_next_drain(self):
        for n in range(1, 5):
            self.pr(n, f"crates/a/{n}.rs")
        self.drain()
        self.gh.finish()
        self.gh.codes = {2: [q.RUNNING], 3: [q.RUNNING] * 4}
        self.assertEqual((self.drain(), self.batches()), ([2], [[2, 3, 4]]))
        self.assertIn("passed together with #2 #3, but it has to wait: not now", self.note(4))
        self.gh.codes = {3: [q.WAITS]}
        self.assertEqual((self.drain(), self.batches()), ([], [[2, 3, 4]]))
        self.assertEqual((self.drain(), self.batches(), self.gh.reruns), ([3, 4], [], []))

    def test_unreadable_answers_leave_the_batches_alone(self):
        for n in range(1, 5):
            self.pr(n, f"crates/a/{n}.rs")
        self.drain()
        with patch.object(self.gh, "pages", side_effect=RuntimeError("no answer")):
            self.assertEqual((self.drain(), self.batches()), ([], [[2, 3, 4]]))
        self.assertIn("Cannot look at the batches", self.out)
        # Without the shared state nobody knows what is being tested, so the drain ends.
        look, answers = q.Queue.look, [RuntimeError("no state")]

        def fails_once(queue):
            if answers:
                raise answers.pop()
            return look(queue)

        with patch.object(q.Queue, "look", fails_once), self.assertRaisesRegex(RuntimeError, "no state"):
            self.drain()
        self.assertEqual(self.batches(), [[2, 3, 4]])
        self.state.data[batch.STORE] = "broken"
        self.drain()
        self.assertEqual((self.batches(), len(self.gh.pushes)), ([[2, 3, 4]], 2))

    def test_the_last_step_believes_only_git_and_the_runs(self):
        for n in range(1, 4):
            self.pr(n, f"crates/a/{n}.rs", *(["scripts/three.py"] if n == 3 else []))
        self.drain()
        [head] = self.gh.runs_of
        self.gh.finish()
        base, last = self.gh.parents(head)
        shas = {n: self.gh.pulls[n]["pull"]["head"]["sha"] for n in (1, 2, 3)}

        def tested(n, main=base, batch_head=head, files=(), sha=""):
            return batch.tested(self.gh, main, n, sha or shas[n], [f"crates/a/{n}.rs", *files],
                                batch_head)

        two = self.gh.merge(base, shas[2])
        self.assertTrue(tested(2))
        self.assertTrue(tested(3, two))
        self.assertFalse(tested(3), "without number 2")
        self.assertFalse(tested(2, batch_head=""))
        # A change of another crate or of a document does not matter, one of the same script does.
        for path, good in (("crates/b/new.rs", True), ("crates/a/README.md", True),
                           ("scripts/three.py", False), ("scripts/four.py", True)):
            self.git(self.repo, "checkout", "-qf", "--detach", two)
            main = self.commit(self.repo, {path: "new\n"})
            with self.subTest(path):
                self.assertIs(tested(3, main, files=["scripts/three.py"]), good)
        with self.assertRaises(ValueError):
            tested(1)
        with self.assertRaises(ValueError):
            tested(2, sha=shas[3])
        # A commit that names a head but has something else in it.
        wrong = self.gh.commit(self.gh.tree(self.gh.merge(base, shas[3])), f"#2 {shas[2]}", base)
        forged = self.gh.commit(self.gh.tree(wrong), "x", base, wrong)
        with self.assertRaises(ValueError):
            tested(2, batch_head=forged)
        with self.assertRaises(ValueError):
            tested(2, batch_head=self.gh.commit(self.gh.tree(base), "x", base, last))
        runs = self.gh.runs_of[head]
        for name, change in (("docs-quality", {"conclusion": "failure"}), ("ci-fast", {"status": "queued"})):
            with patch.dict(runs[name], change):
                self.assertFalse(tested(2))
        with patch.dict(runs, clear=True):
            self.assertFalse(tested(2))
        for change in ({"head_branch": "topic"}, {"event": "pull_request"}, {"head_sha": last},
                       {"head_repository": {"full_name": "someone/sparq"}}):
            with patch.dict(runs["ci-fast"], change), self.assertRaises(ValueError):
                tested(2)


if __name__ == "__main__":
    unittest.main()
