# Facet-count benchmark gap record — 2026-07

<!-- [GPT-5.6] sq-ywe8p -->

## Evidence now available

`crates/sparq-introspect/examples/facet_bench.rs` compares `facets` with the same counts
in SPARQL, asked as one query for each distribution and as a grouped query over property and value. The
scenarios have no filter, a large class, a small class, several filters, few subjects and
selected properties. The [comparison](../bench/facets/README.md)
checks counts and rankings before timing, allowing different values only across a tied cutoff.
It excludes numeric histograms.
`tests/facets_reference.rs` compares `facets` with counting every triple by hand.

The first run showed that `facets` lost against SPARQL without a filter. It counted every
value in a hash table and built the text of each one, only to keep the most frequent. It
now counts neighbours in the POS index and builds a text only for a value that can still
be among the most frequent.

The generated dataset and scenarios are deterministic. Elapsed work-box measurements
remain non-canonical and are intentionally not copied into this record.

## Remaining comparison gap

This slice does not claim competitor parity. The external Virtuoso faceted-browse
column and its quiet-box execution remain owned by `sq-hmd7l.49`. That run must use
equivalent filters and distributions, preserve result equality as a precondition for
timing, and record its environment in the comparative envelope.
