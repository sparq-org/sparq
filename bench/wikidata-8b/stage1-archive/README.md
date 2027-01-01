# Stage-1 archive (provenance)

Originals from the 2026-06-12 stage-1 run on i-0b3e0be20affc86cf (r8g.large,
eu-west-2), copied out of the supervising machine's volatile /tmp/sparq-wdbench.
See the [stage-1 analysis](../../../research/wikidata-lowresource-stage1.md).
The original `/tmp/sparq-wdbench/results-final.tgz` with full build and query
logs is outside the repository.

- remote.sh / remote2.sh — the stage-1 on-box drivers (basis for ../scripts/remote-8b.sh)
- builds.txt — per-build rc / wall / RSS / swap-delta / index bytes / query tails
- mem-sampler.log — 15-30 s memused/swapused samples in MiB. The stage-1
  report quotes a 1B swap peak of 20.4 GiB, higher than the largest sample.
- machine.txt — lscpu/free/df/uname capture of the r8g.large
- slices.txt, sha.txt, cli-help.txt, disk-final.txt — slice sizes, engine SHA
  (4aac23af), CLI surface at the time, end-state disk
