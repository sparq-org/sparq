"""How to read a GitHub run's real outcome, shared by the scripts that judge one.

GitHub does not report a job timeout as a timeout. It stops the job and ends it — and the
run with it — as `cancelled`, exactly as it ends a run that a newer push replaced while it
waited. The difference is only in the job's annotations, so any script that treats
`cancelled` as "no verdict" has to read them or it will call a hung suite green.

`scripts/nightly_alert.py` and `scripts/main_health.py` both make that judgement, and they
must make it the same way: the alert that opens an issue and the health report the merge
script trusts cannot disagree about whether a lane is failing.
"""
from __future__ import annotations

# Annotation wording, from runs of this repository.
TIMED_OUT = "exceeded the maximum execution time"
STOPPED = ("Canceling since a higher priority", "The run was canceled by")
# A third shape of `cancelled`: nobody ever picked the job up. GitHub ends the job, and the
# run, as cancelled and says so only in this annotation. Release run 52389835922 of v0.1.10
# ended that way on two macOS jobs. It is not a verdict on the commit and not a failure of
# the code; the remedy is to run it again, which is a different instruction from either
# "fix it" or "wait".
NO_RUNNER = "was not acquired by Runner"


def job_timed_out(conclusion: str | None, notes) -> bool:
    """Did this job run out of time, whatever conclusion GitHub recorded for it?"""
    return conclusion == "timed_out" or any(TIMED_OUT in note for note in notes)


def stopped_from_outside(notes) -> bool:
    """Was this job stopped by a newer run or by a person, rather than by its own failure?"""
    return any(note.startswith(STOPPED) for note in notes)


def no_runner_took_it(notes) -> bool:
    """Was this job cancelled because no runner ever accepted it?

    True for a runner image the hosted pool no longer offers AND for a plain capacity
    shortage: the annotation does not distinguish them, and the first move is the same
    either way, so this does not pretend to tell them apart.
    """
    return any(NO_RUNNER in note for note in notes)
