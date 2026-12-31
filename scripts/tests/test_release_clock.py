"""The step that keeps the release train hourly when GitHub drops scheduled runs."""
from __future__ import annotations

import contextlib
import io
import sys
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release_clock as clock

NOW = datetime.now(timezone.utc)


def run(age, status="completed"):
    return {"status": status, "created_at": (NOW - age).strftime("%Y-%m-%dT%H:%M:%SZ")}


class Clock(unittest.TestCase):
    def test_overdue_only_after_a_finished_run_and_the_pause(self):
        old, new = timedelta(minutes=51), timedelta(minutes=49)
        self.assertTrue(clock.overdue([], NOW))
        self.assertTrue(clock.overdue([run(old)], NOW))
        self.assertFalse(clock.overdue([run(new)], NOW))
        self.assertFalse(clock.overdue([run(new), run(old)], NOW))
        for status in ("queued", "in_progress", "waiting", "pending"):
            self.assertFalse(clock.overdue([run(timedelta(hours=9), status)], NOW))

    def call(self, runs, *argv):
        with (
            mock.patch.object(clock.main_health, "suite_runs", side_effect=runs) as read,
            mock.patch.object(clock.main_health, "repository", return_value="sample/repo"),
            mock.patch.object(clock, "gh") as write,
            contextlib.redirect_stdout(io.StringIO()),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            code = clock.main(list(argv))
        self.assertEqual(read.call_args.args, ("release-train.yml",))
        return code, [c.args for c in write.call_args_list]

    def test_starts_exactly_one_live_run_on_main(self):
        late = [[run(timedelta(hours=7))]]
        self.assertEqual(self.call(late), (0, [(
            "api", "-X", "POST", "repos/sample/repo/actions/workflows/release-train.yml/dispatches",
            "-f", "ref=main", "-f", "inputs[dry_run]=false")]))
        self.assertEqual(self.call(late, "--dry-run"), (0, []))
        self.assertEqual(self.call([[run(timedelta(minutes=5))]]), (0, []))

    def test_an_unreadable_listing_fails_and_starts_nothing(self):
        self.assertEqual(self.call([clock.main_health.Unreadable("no answer")]), (1, []))


if __name__ == "__main__":
    unittest.main()
