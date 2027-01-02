#!/usr/bin/env python3
"""Every tracked npm lock has a reason for its place in the runtime audit."""

import re
import subprocess
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]


class TestNpmAuditScope(unittest.TestCase):
    def test_every_tracked_lock_is_classified_once(self):
        record = (ROOT / "supply-chain/npm-advisories.md").read_text(encoding="utf-8")
        rows = re.findall(
            r"^\| (Covered|Excluded) \| `([^`]+)` \| \S.* \|$", record, re.MULTILINE
        )
        tracked = subprocess.check_output(
            ["git", "ls-files", "-z", "--", "package-lock.json", "*/package-lock.json"],
            cwd=ROOT, text=True,
        ).split("\0")[:-1]
        self.assertCountEqual([path for _, path in rows], tracked)

        workflow = yaml.safe_load((ROOT / ".github/workflows/supply-chain.yml").read_text())
        audited = [
            str(Path(directory) / "package-lock.json")
            for job in workflow["jobs"].values()
            for step in job.get("steps", [])
            for loop in re.findall(r'for lock in (.+); do\s+npm --prefix "\$lock" audit\b',
                                   step.get("run", ""))
            for directory in loop.split()
        ]
        self.assertCountEqual([path for scope, path in rows if scope == "Covered"], audited)


if __name__ == "__main__":
    unittest.main()
