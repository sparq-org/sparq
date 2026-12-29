#!/usr/bin/env python3
"""SDK r0vm launcher reporting Linux wait4 peak RSS for the actual prover."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys

root = Path(__file__).parent
config = json.loads((root / "config.json").read_text())
command = [config["r0vm"], *sys.argv[1:]]
if sys.argv[1:] == ["--version"]:
    os.execv(command[0], command)

# On a dedicated VM a cgroup OOM event paired with SIGKILL distinguishes
# memory exhaustion from an unexplained signal.
def oom_kills():
    try:
        group = next(
            line.split(":", 2)[2].lstrip("/")
            for line in Path("/proc/self/cgroup").read_text().splitlines()
            if line.startswith("0::")
        )
        for directory in [Path("/sys/fs/cgroup") / group, Path("/sys/fs/cgroup")]:
            events = directory / "memory.events"
            if events.is_file():
                return int(dict(line.split() for line in events.read_text().splitlines())["oom_kill"])
    except (OSError, KeyError, StopIteration, ValueError):
        pass
    return None


def expired(_signal, _frame):
    raise TimeoutError


with (root / "r0vm.log").open("wb") as log:
    before = oom_kills()
    child = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
    timed_out = False
    signal.signal(signal.SIGALRM, expired)
    try:
        signal.setitimer(signal.ITIMER_REAL, config["timeout_seconds"] or 0)
        # WNOWAIT leaves the child available for wait4 even if the alarm
        # arrives as the process exits.
        os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)
    except TimeoutError:
        timed_out = True
        try:
            os.kill(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    after = oom_kills()
    pending = root / "usage.pending"
    pending.write_text(json.dumps({
        "peak_rss_kib": usage.ru_maxrss,
        "exit_code": child.returncode,
        "timeout": timed_out,
        "oom_kill_observed": (
            child.returncode == -signal.SIGKILL
            and before is not None and after is not None and after > before
        ),
    }))
    pending.rename(root / "usage.json")

if timed_out:
    sys.exit(124)
if child.returncode < 0:
    sys.exit(128 - child.returncode)
sys.exit(child.returncode)
