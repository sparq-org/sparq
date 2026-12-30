# Plan: is `pkg:confidence` calibrated?

Findings in the project knowledge graph carry a `pkg:confidence` between 0 and 1. Today these
values are estimates that somebody wrote down. A confidence is **calibrated** when, of all
findings with a confidence near 0.9, about 90 % are correct. This plan says how we would find
that out. Until a run of it ends with `PASS`, no text in this repository may call the
confidence of a finding calibrated.

This file was committed before the program that applies it, and before any finding had an
audited label. The confidence values that exist were known: almost all are 0.9 or higher.
They set the bins, see below. Nobody has checked how many of those findings are correct.

After the first entry in [`RESULTS.md`](./RESULTS.md), this file does not change. `analyze.py`
reads the numbers from the block below, and each entry in `RESULTS.md` has the checksum of the
plan that it used. A better plan is a new file, for new findings.

```toml
# A bin holds confidences from its lower edge up to, but not including, the next edge.
# The last bin includes 1.
edges = [0.0, 0.3333333333333333, 0.6666666666666666, 0.8, 0.9, 1.0]
min_labels_per_bin = 100
min_bins = 3
tolerance = 0.10
max_calibration_error = 0.05
max_undecidable = 0.05
max_findings_per_source = 5
seed = "confidence-calibration-1"
```

## The findings

1. Choose one population, such as "extracted from papers by the literature pilot". Do not mix
   values that people wrote with values that a program wrote. A verdict holds only for the
   population that was measured.
2. Export **all** its findings with their confidence and their source.
3. `analyze.py sheet` draws the sample: for each source, at most five findings, chosen by a
   hash of the seed and the finding's IRI. Findings from one source tend to be right or wrong
   together, and the statistics below assume that they are independent.

## The labels

- The sheet does not show the confidence, and its order says nothing about it.
- The auditor is not the author of the finding: another person, or another model than the one
  that wrote it. The sheet names the auditor of each label.
- `correct`: the cited source supports the finding as it is written. `incorrect`: it does not,
  or only a part of it. `undecidable`: the source is not available or does not settle it.
- Every finding on the sheet gets a label. `analyze.py` refuses a sheet with a gap, with a
  finding too many, or for another sample.
- Nobody runs `analyze.py score` before the sheet is complete.

## The verdict

For each bin: `n` labels (without `undecidable`), the mean confidence, the share of correct
findings, and its 95 % Wilson interval. A bin with fewer than `min_labels_per_bin` labels is
shown but not judged. Then, in this order:

| verdict | when |
|---|---|
| `INSUFFICIENT DATA` | more than `max_undecidable` of the sample is `undecidable`, or fewer than `min_bins` bins can be judged |
| `NOT CALIBRATED` | in a judged bin, the whole interval is farther than `tolerance` from the mean confidence; or the calibration error is above `max_calibration_error` |
| `INCONCLUSIVE` | in a judged bin, a part of the interval is farther than `tolerance` from the mean confidence |
| `PASS` | otherwise: in every judged bin, the whole interval is within `tolerance` |

The calibration error is the mean distance between confidence and share of correct findings
over the judged bins, weighted by `n`. It is known as ECE.

Only `PASS` allows a claim, and only for this population and for the judged bins.

A set of findings gets one verdict. If it is not `PASS`, adding labels to the same sample and
scoring again would in the end pass by chance. A new attempt needs new findings.

## Why these numbers

- **Bins.** The answers of `sparq-nlq` print three bands with edges at 1/3 and 2/3
  (`crates/sparq-nlq/src/qualify.rs`), so a verdict must hold for those. The top band is split
  at 0.8 and 0.9, because one bin would hide the range where nearly all values are.
- **100 labels.** With fewer than 94, a bin around 0.5 can't pass: its interval is always wider
  than the tolerance. 100 is the minimum, not the aim. For a good chance that a calibrated bin
  passes, plan 400 labels around 0.5, 300 around 0.75 and 100 above 0.9.
- **Three bins.** With one or two, a constant offset looks like calibration.
- **An interval inside the tolerance**, not a test that finds no difference. Few data can't
  pass this way. A bin that is off by the whole tolerance passes in about 1 of 40 cases, and
  every judged bin has to pass.
- **Calibration error 0.05.** A large sample could pass every bin with an error just below the
  tolerance. This stops it.
