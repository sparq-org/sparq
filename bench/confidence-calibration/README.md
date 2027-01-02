# Is the confidence of a finding calibrated?

Findings in the project knowledge graph carry a `pkg:confidence`. This directory measures
whether that number means what it says: of all findings with a confidence near 0.9, are about
90 % correct? The rules are in [`PREREG.md`](./PREREG.md), which was fixed first. The verdicts
are in [`RESULTS.md`](./RESULTS.md).

**There is no verdict yet.** The graph has too few findings, and nearly all have a confidence
above 0.9. Until an entry says `PASS`, no text may call a confidence calibrated.

## Run it

You need Python 3.11 and `sparq-cli`.

```sh
cd bench/confidence-calibration
# 1. Export the findings of one population. Edit findings.rq to select it.
sparq-cli query <graph.ttl> turtle "$(cat findings.rq)" --format json > findings.json
# 2. Draw the sample. The sheet does not show the confidences.
python3 analyze.py sheet findings.json > sheet.csv
# 3. An auditor who did not write the findings fills in `label` and `auditor` on every line.
#    A label is correct, incorrect or undecidable.
# 4. Look at the report, then add it to RESULTS.md, once.
python3 analyze.py score findings.json sheet.csv --population "..." --append
```

Commit `findings.json` and `sheet.csv` in a directory of their own beside the new entry in
`RESULTS.md`. The entry has their checksums.

`analyze.py` refuses a confidence outside 0 to 1, a finding with two confidences, a sheet with a
gap or different evidence, and a second verdict for the same sample. Keep the finding,
title, statement, source and place columns unchanged when filling the sheet.

## What is tested

`python3 scripts/tests/test_confidence_calibration.py` runs in CI. It checks each verdict on
made-up labels and the refusals above. It also checks that nobody changed an old entry of
`RESULTS.md`, or the plan after an entry was made. On a pull request, CI compares the file with the
first parent of the tested merge to catch edits to the last entry or its removal.
`fixtures/` has a small made-up example:

```sh
python3 analyze.py score fixtures/small-findings.json fixtures/small-sheet.csv --population example
```

It ends with `INSUFFICIENT DATA`, as every sample below the minimum does.
