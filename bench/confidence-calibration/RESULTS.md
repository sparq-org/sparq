# Results: is `pkg:confidence` calibrated?

`analyze.py score --append` adds the entries. Nobody edits or removes one: each names the
checksum of everything above it, and `scripts/tests/test_confidence_calibration.py` checks that.

No set of findings has been scored yet. Until an entry says `PASS`, the confidence of a finding
is an estimate that somebody wrote down.
