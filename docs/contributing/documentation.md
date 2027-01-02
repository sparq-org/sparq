# Maintaining documentation

A document must never describe the code as it ISN'T. Concretely:

- **No "not implemented" / "TODO" / "future work" statements left standing in a doc when
  they describe a real gap** — that is a disguised markdown TODO. Convert it to a **bead**
  and edit the doc to either delete the claim or replace it with a forward reference to
  the bead id. (If the feature IS now implemented, the statement is stale — fix the doc.)
- **A `research/` design record is provisional.** Once its design is implemented, it should
  graduate: either rewrite it into an **architecture document** describing what the code
  actually does (and where), or fold the durable parts into the relevant crate `README.md`
  / `skills/<surface>/SKILL.md` and delete the speculative design. A research doc that
  still says "we will…" or "X is not implemented" about shipped code is a bug in the docs.
- **Cite code in `research/` by name** (`verifier.rs`, `bind_joins`), not by line number:
  an edit above the line moves it. `python3 scripts/check-research-citations.py` lists
  the citations that point past the end of a file. It is a report and never fails.
- When you touch code, check the docs that describe it; if your change makes a doc statement
  false (in either direction), update the doc in the SAME change.
- **Top-level human-facing docs (the root `README.md`) state capabilities and link the
  relevant standards + in-repo docs; they do NOT explain engine internals and do NOT enumerate
  the contents of a linked spec.** Engine internals (dictionary encoding, permutation
  indexes, join algorithms, planning, delta overlays, mmap/compression, closure maintenance,
  …) live in `research/` design docs and crate `README.md`s — link them, don't inline
  them. When a doc says it supports a standard, hyperlink the standard and stop; don't
  list what's in it (no "SELECT/ASK/CONSTRUCT/property-paths/…" after a SPARQL link).

## Repository hygiene

- **Tasks / TODOs / follow-ups / "future work" → a bead.** Never a `TODO`/`FIXME`/`XXX`
  marker in a markdown file, never a `TODO.md`, never a `- [ ]` checklist of pending work
  in a tracked doc. If you catch yourself writing "we should later…", run `bd create`
  (see [task tracking](tasks.md)) and move on. Code-comment `TODO`s are discouraged too
  — prefer a bead and reference its id.
- **Durable knowledge → `AGENTS.md` / `CLAUDE.md`, a `skills/<surface>/SKILL.md`, a crate
  `README.md`, or a `research/` design record — whichever fits.** Workspace-wide conventions
  and contributor rules belong in [the contributor map](../../AGENTS.md) or the appropriate
  guide (Claude Code also auto-reads `CLAUDE.md`, which just points here). Usage knowledge
  goes in the matching skill. Per-crate caveats go in that crate's `README.md`. Design
  rationale and measured verdicts go in `research/` — or, for the rationale behind a specific
  deferred task, in that bead's description / `--design` field.
- **Do NOT commit narrative scratch docs.** No `HANDOVER*.md`, no `SESSION*.md`, no "current
  state" / "what I'm doing now" / progress-log markdown in the repo. Session and orchestration
  state belongs in beads (for work) or in your own un-tracked notes — never in a tracked
  file. The only living operational markdown allowed is **genuine reference** (a runbook,
  the benchmark catalog) and **generated reports** (the CI-published perf/conformance
  data) — not a story about a session.

- **RDF and SPARQL terminology.** Follow [the terminology skill](../../skills/terminology/SKILL.md).
  Use RDF 1.2, SPARQL 1.2, triple term, reifier and reified triple. The hard terminology
  gate in `docs-quality.yml` runs `scripts/check-terminology.py`. Exceptions cover legitimate
  proper nouns, paper titles, external documentation and URLs.
- **Banned terms are DATA, and they are checked in CODE + VOCABULARY too.** The banned
  list lives in [`scripts/banned-terminology.json`](../../scripts/banned-terminology.json)
  — adding a maintainer-banned term is **one object**, not a code change — and each term
  declares its own file surface (`.rs` / `.ttl` / `.md` / `.typ` / manifests / workflows,
  not just markdown). This exists because a banned term once reached a merge-ready PR
  as a `pub` Rust type **and** a published `rdfs:comment` with a fully green `ci-summary / gate`,
  since the gate then scanned `*.md` only (issue #3811). Escapes are narrow and reviewed:
  the inline `terminology-allow: <why>` marker, per-term proper-noun patterns, and an
  **enumerated** `exemptPaths` list where every entry carries a `why`. Widening a path
  exclusion to make a violation pass defeats the gate — reword instead. `scripts/tests/test_banned_terminology.py`
  pins all of it (fixtures + the workflow wiring).
