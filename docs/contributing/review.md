# Review evidence

These are the review reflexes that caught **real** defects at the verdict gate (2026-07-06).
Apply each as a PASS/FAIL check, never a vibe; each cites the PR whose defect motivated
it. The unifying failure mode: *green-and-configured is not the same as executed-and-gating*
— trust the live evidence, not the shape of the config.

- **EFFECT-EVIDENCE RULE — never accept "the config looks right"; open the live check-run
  log and confirm the new tests EXECUTED and the enclosing JOB is required.** A green
  PR whose new tests never ran, ran in a non-required job, or exercised nothing the engine
  consumed is **vacuous**. Read the actual run (`gh run view <id> --log` / the check-run
  output), see the assertions print, and confirm the job is not advisory. (Caught: EL
  abox tests compiled-but-ungated #1672; an ACP "coverage" benchmark the engine consumed
  **none** of the emitted policy shape #1650; a step "gating" from inside an advisory
  job #1679.)
- **DELETION-EVIDENCE RULE — a green suite after a REMOVAL proves nothing about what the
  removal took with it.** A guard nested inside the region it protects is deleted along
  with that region, and the diff looks like a coherent feature removal, so review and
  CI both miss it. The signature is a mutant moving **`KILLED` → `SURVIVED` when a feature
  is removed** (its target still exists, so it did not merely leave the spec) — i.e. **diff
  the mutation kill set across the deletion**, and report the transitions, not just the
  post-deletion total. For a contract crossing a module or repo boundary the mutant must
  instead be a **symmetric rename** (rename the symbol in production *and* its own tests
  together; if nothing reds, no assertion checks the name the CONSUMER resolves). (Caught:
  a `fetch_lanes` guard deleted with the queue-wait region it was nested inside, #4810
  / registry #1031; an enrichment call site deletable with the suite green, same PRs;
  an inertness contract bound to the defining module instead of the one the consumer loads,
  #4823 / registry #1032.) Full class, detection method, worked instances and limits:
  `research/guard-mortality-and-kill-set-diffing.md`.
- **FEATURE-LEG PAIRING RULE — a new feature is not done until it has all three: (a) its
  own CI feature-matrix leg, (b) an `LC_ALL=C`-sorted golden-fixture line, and (c) an
  assemble/self-test that goes RED when the leg or the line is missing.** Compiling under
  `--all-features` is NOT execution; a feature with no dedicated leg is silently never
  run, and a golden fixture without the deterministic-locale sort flaps. (Caught: EL abox
  — missing matrix leg, then missing golden line, **TWICE**, #1672.)
- **ORACLE-STRENGTH RULE — a differential/conformance oracle compares term structure and
  full answer SETS, never row COUNTS.** A count-equal oracle silently passes a shared-blank-node
  cartesian product, a duplicated-binding blow-up, or a wrong-term / same-cardinality
  answer. Strengthen to set/term-structure equality before trusting any "matches the reference
  engine" claim. (Caught: a QL shared-blank-node cartesian product exposed **only** by
  strengthening the oracle to term-structure equality #1653.)
- **FAIL-CLOSED-BRANCH RULE — every multi-branch operator (UNION / OPTIONAL / FILTER combinations)
  must fail CLOSED, and the oracle must include a case where exactly ONE branch is permissive.**
  A filter dropped on a single UNION arm "fails open" and leaks rows; a single-branch
  happy-path test never sees it. (Caught: QL multi-branch UNION+FILTER fail-open #1647.)
- **GRADUATION-EVIDENCE RULE — a ratchet floor moves only with per-CASE oracle evidence
  for each newly-passing case; never force-pin or hand-edit a floor to turn a ratchet
  green.** When a feature genuinely graduates cases the floor rises **legitimately** —
  but prove it case-by-case; a pinned floor hides a regression behind a passing ratchet.
  (Caught: QL graduation-floor gap where the feature really did graduate cases yet the
  ratchet arm tripped #1653.)
- **DOCS-HONESTY RULE — a doc that asserts a soundness / correctness property IS itself
  a soundness surface; review it as adversarially as code.** "Feature X supports Y" in
  a README / SKILL / rustdoc is a claim that must trace to a passing test on the REAL
  path; if the code is unsound for that case the doc is a false soundness claim, not a
  cosmetic nit. (Caught: RIF docs claiming variable-equality works when it is unsound
  #1651.)
- **REACHABILITY-SEEDING RULE — a reachability-pruned / orphan-dropping validator must
  not seed its reach set from anything the validated data controls (e.g. declaration-typing).**
  Declaration-typing reachability lets an orphan node re-enter the reach set and bypass
  the validator; confirm the seed set is closed over TRUSTED roots only. (Caught: DL orphan-validator
  bypass via declaration-typing reachability seeding #1652.)
- **LANE-ISOLATION RULE — prove a per-PR lane and a nightly / heavy lane are disjoint
  by running the selector (`--list` / `testMatch`) in BOTH env-flag states and diffing
  the two lists.** An unfiltered `testMatch` leaks nightly visual specs into the per-PR
  lane (slow, flaky, wrong gate). Env-gate the selector and show the two lists differ
  by exactly the intended set. (Caught: nightly visual specs leaking into the per-PR lane
  via an unfiltered `testMatch` #1676.)
- **ADVISORY-vs-HARD RULE — "does it fail?" keys on the enclosing JOB, not on a step's
  wording.** A load-bearing step inside an advisory job (declared in `.github/advisory-registry.json`,
  `continue-on-error`, or findings swallowed at the step) does NOT fail anything, however
  authoritative its `run:` reads — put hermetic checks in their own hard job. The converse
  is checked: in an undeclared job, `check-advisory-registry.py` rejects `continue-on-error`,
  `|| true` and an unread `set +e` unless a `# swallow-ok: <reason>` comment stands on
  the line or directly above it. Distinguish the required branch check from the queue’s docs-quality
  check. Read the other signals too. (Caught: a CI step that claimed to gate while running in an
  advisory job #1679; then #3773 — the name rule itself neutralising four real gates.)
- **MISSING-LEG-ATTRIBUTION RULE — a missing check is not a failing check: when one `opt-in *`
  leg looks red or blocking on MULTIPLE unrelated PRs at once, check the `assemble feature matrix`
  job FIRST.** If that `setup` job fails (golden leg-name drift in `scripts/tests/feature-matrix-legnames.golden.txt`
  after a branch adds a new opt-in leg, the C1 feature-gated-test-execution guard, the
  tier ratchet, or a malformed `.github/feature-matrix.d/` fragment), the whole opt-in
  matrix is never generated and **every** `opt-in *` check goes unreported — which masquerades
  as a single-leg cross-PR main regression. The job emits a loud `::error` + job-summary
  attribution on failure (pinned by `test_feature_matrix_assemble.py`); triage the assemble
  job's own failing step, never the phantom leg. (Caught: the false 'spqv-provenance regression'
  drain-blocker alarm — three unrelated PRs, zero actual leg failures, 2026-07-11.)

## Author checks

The rules above are the *reviewer's*. This list is the **author's**, and it exists because
on 2026-07-27/28 essentially every PR that went through independent adversarial review
here and in the sibling `jeswr/agent-account-registry` **failed its first review** — not
on design, on this small repeating set. Running them yourself costs one pass and saves
a whole review round. Each cites the PR that earned it (`reg #N` = the registry).

This is the canonical author checklist. When changing a rule, mirror it in
`jeswr/agent-account-registry`’s `AGENTS.md` in the same wave or explain why you
cannot. Keep repository-specific tooling and examples local.

1. **Line coverage FIRST — and read it LINE-granular, not function-granular.** Run the
   module's own `--self-test` / test binary under coverage (`python3 -m trace --count …`;
   stdlib, no install needed — or `cargo llvm-cov`) and list the **never-executed LINES**
   before you mutate anything. Four for four as a predictor of where mutants survive:
   `reg #756` (`cmd_record` + `_read_json` never executed → the shipped tree printed `planned_rows=4`
   where the mutant printed `0`), `reg #956` (the module's **only two write methods**
   had never executed anywhere), `reg #937` (`main` + `_gh_readers` at 0 % → **13 of 13**
   one-line edits there survived a **248**-check suite, including an `apply=false` "census-only
   preview" that writes real ledger records), `#4743` (**17 of 29** functions at 0 %;
   `main` at 55 % with its whole `sweep` branch unexecuted, so `return 1 if …sweep else 0`
   → `return 0` survived all **111** tests). Helpers get tested because they are easy
   to call; **entry points get skipped because the test has to construct the real world
   — which is exactly where a *fabricating* bug survives.** ⚠️ **"Nothing at 0 %" does
   NOT clear you.** The function-granular headline is the weak form and it misses the
   worst regions: `reg #956`'s `main` is at **8/18**, not 0 %, and a fresh sweep of exactly
   that region found **10 survivors out of 10**; `reg #941`'s `_escalate_two_head` had
   **1 of 3 call sites covered at 3/3 confidence**, which `reg #945` re-derived as **3
   of 4 site lines never executed while the enclosing functions read 75 %**. ⚠️ **Validate
   the coverage instrument against a function you know is never called**: `reg #756`'s
   counted docstring lines as covered, scored a never-called function at 6.2 %, and printed
   *"no code unit is entirely unexecuted"*; `reg #956`'s reported zero uncovered lines
   from a mode that **cannot emit one**. An instrument that cannot fail has told you nothing.
2. **Ask FOUR independent questions of every assertion** — none subsumes another, and
   each found holes the others swept past (`reg #941`). (a) Does the **call site** recompute
   or re-wire this value? (`reg #937` `Z6`: dropping one argument at the single production
   call site bound the wrong issue with a 219-check suite green.) (b) Does my **expected**
   value come from the same place the code reads it? (`reg #958`: `review:parked` defined
   four times — every assertion compared what a module wrote against the constant it writes
   from, a tautology that cannot fail.) (c) Does my **input** derive from the same constant
   the code reads? (`reg #941`: every over-cap input derived from `STUCK_UNPARK_MAX`,
   so setting `STUCK_UNPARK_MAX = 999` left 76/76 green.) (d) Does this control ever **execute**,
   and does the check test the flag's **value** or merely its **presence**? (`reg #941`:
   `--stuck-grace-hours 6` → `100000` survived 76/76.)
3. **Two mutants per guard: DELETE it, and separately make it conditionally inert** —
   in a **non-crashing** form. They are different experiments. `reg #938`: deleting a
   census emission was caught; wrapping it in `if census.get("total")` was **not**, so
   it would have vanished on exactly the quiet tick an operator interrogates. ⚠️ **One-at-a-time
   is structurally blind to a DUPLICATED guard** — see item 4's fourth outcome; that experiment
   needs both copies gone at once.
4. **FIVE false mutation outcomes — say which one you have.** *False kill*: an exception
   raised **by the mutated line itself** is malformedness, not detection (`reg #956`:
   two mutants "died" to an `IndexError` that aborted the suite before any row printed).
   *Equivalent survivor*: declare it and show it unreachable (`reg #937` `D1-default`).
   *Value-identical survivor*: the substituted value collides with one the fixture already
   uses (`reg #941` pins a fixture head as `'b'*40`) — **choose mutant values that appear
   nowhere in the harness.** *Mutually-masking duplicates*: two copies of one guard make
   **each copy individually unkillable** — three of `reg #945`'s four survivors were a
   single `MIN_ARG_TOKEN` floor written at both the producer and the consumer, where *"removing
   either copy alone left the suite green."* Item 3's one-at-a-time protocol **cannot
   see this**: find it by asking whether the value is written twice, and by deleting **both**
   copies as one mutant. *Crash-after-partial-run*: a mutant that reds some rows and then
   **aborts** the suite records as KILLED while every check below it never ran (`reg #945`:
   an emission block raising `IndexError` after three named `FAIL` rows). Require the
   mutant run's **total check count** to equal the pristine run's before you call it a
   kill.
5. **Ask of every control: WHO can write the thing this reads?** Three arm-capable holes
   in one night, all from evidence read out of **author-controlled** text with no author
   filter: `reg #681` (per-provider review markers parsed from `pull["body"]` → the required-review
   count goes **2 → 1** and the surviving lone review arms it), `reg #937` (closing-reference
   declarations from title/body), `#4743` (a marker in **any** comment, with no `login`
   / `author_association` check, on a **public** repo → a drive-by comment forges `route=preserve`
   and re-arms). Evidence *about* a review must be written by the party that did it, filtered
   by author, and read with **quoted contexts stripped** — a marker inside a fenced block
   otherwise self-marks (`reg #937` `Z1`–`Z5`).
6. **The YAML seam is where the vacuity lives** — every uncaught mutant measured that
   night sat at a workflow `if:`, a step, or a call site, never in the module logic. **Pin
   exact-match, not containment**: `reg #956`'s `--apply-DROPPED` and `--reconcile-max-DROPPED`
   both survived a substring check; `reg #941`'s `if: false` on the resolver **step**
   and on the whole **job** each survived 76/76; `#4743`'s `route != 'preserve' && false`
   satisfies a substring assertion while killing the lane.
7. **Never substring-grep for a kill.** These suites print each row's name on the **pass**
   path too — extract kills line-anchored (`^FAIL:` / `^\s+FAIL\b`) or from the traceback
   frame. Measured on one real 6100-line gate log: **62** lines contained `FAIL` as a
   substring, **44 of them passing `ok` rows**; the anchored form extracted **1** (`reg #949`).
8. **A census must always emit, including a zero row.** Ask: *would this alarm fire if
   this branch took 100 % of the population?* (`reg #938`: the reservation census never
   zero-sealed.) And **a residual computed from rows that ENTERED a pipeline cannot see
   a loss that prevented entry** — `reg #756`'s `chain_unaccounted` read 0 in both the
   shipped and the mutant tree, so its own missing-edge detector was structurally blind
   to the break.
9. **Verify the marquee claim against the EVIDENCE path, not the object it names.** `reg #681`'s
   headline held for the *record* and failed for the *review-set evidence* it is actually
   enforced through. The feature in the **title** is disproportionately the one with no
   red test — mutate it first.
10. **Publish corrected counts.** Four headline numbers moved that night once someone
    asked a specific question of every row: `reg #941` 22/22 → **21/22** then 26/26 →
    **25/26**; `reg #937` 48/48 → **48/56**; `reg #956`'s "52 mutants, 52 killed, 0 survivors"
    → six reproducible survivors. **A downward correction is what makes the rest of the
    report trustworthy** — the counts that never moved are the ones a reviewer rejects.
11. **Check what the transition DELIVERS INTO.** A park exit that re-admits into an unchanged
    tree, a mint that yields no review, or a fix that lands one layer short of the binding
    layer has produced nothing (`reg #956`; `reg #937`'s root cause was swept only as
    far as `sweep`'s call sites and stopped one layer short).
12. **Do not "re-run your sweep" — ask a NAMED question.** A re-sweep returns the same
    answer. One precise question — *"which of my assertions reads its expected value from
    the code under test?"* — is what turned up real defects in the same authors' own patches
    that night, including one author catching its **own fix** one layer short.

## Hermetic tests

A "hermetic" test suite that merely *intends* to inject fakes is not hermetic. `def __init__(self, ..., gh=run_gh)`
binds the runner **at definition time**, so patching `module.run_gh` from a test cannot
reach it — and a suite
whose reads were faked while its writes were real posted **567 real comments to a production
PR** across a
mutation sweep (#4652). Two rules follow:

- **Late-bind injected collaborators** (`gh=None` → resolve inside `__init__`), never
  a module-level default arg.
- **Poison the real runners at test-module import** so any path that forgets to inject
  raises instead of
  reaching the network, and add a test asserting the poison is in place. Restore **every**
  patched name in
  `finally` — a block that restored one of two leaked a stale fake into every later test.

**Never exercise a write path against a live production PR/issue.** Use a scratch object
you own, or a fixture;
if a test needs a real remote value, *read* it. And when a probe reports hostile input,
**verify the author
before reporting an exploit** — a false attack report costs twice: unwarranted alarm now,
and a discounted
warning when the real thing arrives.

**Mutation harnesses need a preflight.** A greedy edit silently deleted 15 mutants and
the harness reported a
clean total — a dropped mutant is indistinguishable from a killed one, so the number improves
as coverage
disappears. Fail the sweep outright on a duplicate id or an anchor that no longer exists
in the tree, count a
`SyntaxError` as a broken mutant rather than a kill, and prefer a test-file traceback
frame over a crash frame
(the first failure is arbitrary).
