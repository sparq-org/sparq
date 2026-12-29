<!-- sq-ymr2e.12 — SPARQ agent. Operational gating/probation policy for the
     deterministic site + GUI Playwright lanes. Design of record:
     research/web-gui-test-program.md §6.3 (advisory-first, promotion earned). -->

# Web + GUI E2E — gating, probation & flake-quarantine policy

> 🤖 SPARQ agent policy record. This is the **operational runbook** for promoting the
> deterministic site (`site/e2e/`) and GUI (`gui/e2e-playwright/`) Playwright lanes from
> **advisory** to **required**. The *design* rationale lives in
> [`research/web-gui-test-program.md` §6.3](../research/web-gui-test-program.md); this file
> is the checked-in policy the workflows link to, and the **probation-evidence ledger**.

## 1. The one rule everything follows

`ci-fast` is the **only** required branch-protection context
([`docs/branch-protection.md`](../docs/branch-protection.md)); no E2E lane blocks a merge.
What this policy governs is whether a lane is **hard** (its check-run goes red on a failure
and must be read and fixed before merging) or **advisory** (findings reported, check-run
stays green). That status is decided by whether the job is **declared** in
[`.github/advisory-registry.json`](advisory-registry.json), not by what it is called:

- an entry in the registry → **advisory** (in probation);
- no entry → **hard** (promoted, or never demoted).

> **History (#3773).** An earlier aggregator inferred advisory status from the job **NAME**
> matching `\b(advisory|informational)\b`, which silently neutralised four real gates. The
> name token is now diagnostic only, each declaration binds to the job's stable identity
> (workflow file + job id), and `scripts/check-advisory-registry.py` C4 REDs when a job's
> current name stops matching its declaration.

Branch protection is therefore **never edited directly** to promote a lane. Promotion is a
registry edit (§4). Adding a raw required context is forbidden.

## 2. Scope — the promotion-set lanes

| Lane (what it proves) | Workflow · job | Today |
|---|---|---|
| Home hero-runner journeys (5 P1 journeys + stress) | `site-e2e-hero.yml` · `home hero-runner journeys (advisory)` | **advisory** |
| GUI mocked-IPC desktop journeys (headless Chromium, `retries=0`) | `gui.yml` · `gui-app` | **gating** — see §6 |
| Visual key-layouts (container-pinned snapshots) | `site-visual.yml` · `visual key layouts (container-pinned, advisory)` | **advisory** (promotes **last**, §5) |

**Already gating — NOT in the promotion set** (#3773 restored these; they are hermetic or
ratcheted, and none of them is declared in the registry):

| Check | Workflow · job | Why it gates |
|---|---|---|
| Site determinism grep-gate (zero `page.waitForTimeout` under `site/e2e/`) | `site-e2e.yml` · `site-e2e` (first step) | pure grep, no npm install and no browser |
| Site chromium suite, including the foundation smoke (determinism harness + hermetic network) | `site-e2e.yml` · `site-e2e` | deterministic; it runs on the static export with the wasm bundle, except the home hero-runner journeys, which stay in their own lane above |
| Axe WCAG 2.1 AA scan + `bench/a11y-baseline.json` ratchet | `site-e2e.yml` · `site-e2e` | ratchet over axe's own rule output; non-vacuous by construction (the suite's last test injects an unlabelled icon-button and asserts axe catches it) |
| #1740 `browserName` regression guard + gui/e2e `no-sleep-gate` | `gui.yml` · `gui-app` (first steps) | find/grep over checked-in source; no webview, no driver, no toolchain |

**Never promotable** (documented so nobody wires them by accident):

- `gui.yml` · `tauri-e2e` (`GUI tauri-driver e2e (Linux, advisory)`) — WebKitWebDriver +
  `xvfb` + a real native webview. Environment-coupled by nature → **advisory forever**
  (design §5.3). Its stabilisation/flake-probe is tracked by `sq-ymr2e.6`, not here.
- `gui.yml` · `tauri-e2e-probe` — a `workflow_dispatch` flake probe; never a PR check.
- The nightly full-sweep lane (`sq-ymr2e.11`: cross-browser, full-surface axe/visual,
  the per-platform tauri matrix) — **nightlies stay advisory**.

> The per-platform Tauri **build + clippy** matrix (`gui.yml` · `tauri-build`) is a separate
> question governed by its own bead (`sq-var9`): it is a compile lane, not an e2e lane, and
> may earn gating once the macOS/Windows rows are proven — out of scope for *this* policy.

## 3. The probation bar (identical for every promotable lane)

A lane may be promoted only once it has, **on `main`**, accumulated:

> **50 consecutive green runs spanning ≥ 10 distinct PRs, OR two weeks — whichever is
> LONGER**, with **zero** quarantine events (§7) inside that window.

"Whichever is LONGER" is deliberate: 50 greens in three days is not enough soak, and two
green weeks with only two PRs is not enough surface coverage. Both floors must clear. The
evidence (a link to the run history / the ledger row) goes in the **promotion PR body**.

## 4. Promotion = delete the declaration (the runbook)

To promote a lane, **delete its entry from `.github/advisory-registry.json`**. Concretely,
per lane:

1. Delete the lane's entry from the registry (that is the load-bearing change — it takes the
   job out of the aggregator's exclusion set). Optionally drop the now-meaningless
   `(advisory)` token from the job `name:` in the same PR; if you do, the entry must go in
   the same commit or C4/C2 in `scripts/check-advisory-registry.py` REDs.
2. Remove the `continue-on-error: true` on the job (or on its browser/exec step) so a real failure turns
   the job red.
3. Record the evidence in the §8 ledger and cite it in the PR body.

> **#3773 correction.** The previous wording of step 2 said "*the determinism grep-gates are
> already hard; leave them*". That was **false**: those grep-gates lived inside
> advisory-named jobs, so the aggregator excluded them and they gated nothing. They now run
> as the first steps of undeclared (gating) jobs — see the second table in §2 — and step 2 no longer
> claims anything about them.

Nothing else changes — no branch-protection edit, no new required context. Deleting the
declaration alone moves the lane from "reported" to "hard". To **demote** (if a promoted lane starts flaking), do the reverse: add
an entry back with an `owner_bead` + `promotion_criteria`, so an unstable gate is never left
blocking the train while it is fixed — and, unlike the old name flip, the demotion is a
reviewable diff in one file that carries its own justification.

## 5. Promotion sequence

- **Group A — functional E2E + a11y + the GUI mocked-IPC lane** promote **first**, together,
  each on its own §3 evidence. These assert *behavioural contracts* (states, values, hrefs,
  ARIA, invoke shapes) via roles/testids that survive restyling — the non-brittle half.
- **Visual key-layouts promote SEPARATELY and LAST.** Pixel snapshots are the most
  brittleness-prone lane (font rasterising, antialiasing, masked dynamic regions), so the
  visual subset must earn its own §3 window *after* the functional lanes are stable, never
  bundled with them.

## 6. GUI mocked-IPC early promotion — RATIFIED 2026-07-06 (#1656)

The mocked-IPC suite (originally its own `gui-mock-ipc` job, now steps of `gui-app`) carries
**no registry declaration and no `continue-on-error`**, so it is **hard**. It was promoted at creation (`sq-ymr2e.5`, PR #1431) on the rationale
that it is a fully deterministic headless-Chromium lane (`retries=0`, mocked IPC). That
promotion **pre-dated this governance** and did not sit on recorded §3 probation evidence,
which the architect's plan of record (design §6.3 "everything lands advisory"; the
`sq-ymr2e.12` note classifying that lane as *in the promotion set*) says it should.

**Decision (issue #1656, ratified 2026-07-06):** the early promotion is **ratified** — the
lane stays gating. Demoting a green, deterministic (`retries=0`, mocked IPC) gate on an
actively-developed surface would reduce real enforcement, so the early promotion is blessed
rather than reset under §3. The alternative (**reset** to advisory + `continue-on-error` and
re-earn gating under §3) was considered and declined for that reason. Its §8 ledger row is
backfilled to *gating — ratified 2026-07-06 (#1656)*. The decision is also recorded in the
repo decision ledger, [`docs/decisions/README.md`](../docs/decisions/README.md).

**Rollback (if the lane later flakes):** apply §4 in reverse — add a
`.github/advisory-registry.json` entry for a `gui.yml` job that holds only this suite (with
`owner_bead` + `promotion_criteria` + `job_id`; `gui-app` also holds hard checks, so split the
suite out again) **and** `continue-on-error: true` on that job; the lane then re-earns gating uniformly under §3. No
branch-protection edit is involved either way (§1). Since #3773 a name edit alone does
nothing — the declaration is what demotes.

## 7. Flake-quarantine policy (codified beside the suites)

A gate that is tolerated when flaky trains contributors to "re-run until green" and erodes
every other gate's authority. So:

- **A test that passes-on-retry twice within a 7-day window is QUARANTINED the same day**
  (`test.fixme(...)` / `test.skip(...)` with a comment linking the bead) and a **P2 fix bead
  is filed same-day**. A quarantined test cannot gate (it does not run in the gating set) and
  must be fixed or deleted, never left skipped indefinitely.
- **CI retry regime is diagnostic, not a safety net:**
  - Site lanes (`site/playwright.config.ts`): `retries: 1` in CI with `trace: on-first-retry`.
    A pass-on-retry is a **defect to fix**, not a success — the trace is the evidence.
  - GUI mocked-IPC lane (`gui/e2e-playwright/playwright.config.ts`): `retries: 0` with
    `trace: retain-on-failure` — **stricter**: a flake is an immediate hard failure, so the
    quarantine trigger there is "fails then passes on a re-push", handled the same way.
  Do not raise `retries` to hide a flake; that inverts the policy.
- **Anti-flake acceptance bar (pre-merge, before a spec is even advisory):** every new spec
  passes `--repeat-each=5 --retries=0` locally (`npm run test:e2e:stress` for the site suite).

## 8. Probation-evidence ledger

Evidence accumulates on `main`. Update the row on each green run once collection begins; a
lane is promotable only when its row clears **both** §3 floors with zero §7 quarantine events.

| Lane | Window opened | Consecutive green (on main) | Distinct PRs | Quarantine events | Promotable? | Evidence |
|---|---|---|---|---|---|---|
| home hero-runner (`site-e2e-hero`) | not yet opened | 0 — accumulating | 0 | 0 | **No** | — |
| GUI mocked-IPC (`gui-app`) | n/a (gating from creation, §6) | not tracked pre-governance | — | 0 known | **Gating — ratified 2026-07-06** | #1656 (ratified, §6); rollback = §4 reverse flip |
| visual key-layouts (`site-visual`) | not yet opened | 0 — accumulating | 0 | 0 | **No** (promotes last, §5) | — |

> The window is "opened" the first green run after the lane's spec set is considered stable;
> record the date + first run URL then. Counts reset to 0 on any red run or quarantine event
> inside the window (the "consecutive" and "zero quarantine" requirements are strict).

## 9. See also

- Design of record: [`research/web-gui-test-program.md`](../research/web-gui-test-program.md) §6.3.
- Determinism doctrine + the shared harness: [`site/e2e/support/README.md`](../site/e2e/support/README.md).
- The GUI mocked-IPC suite: [`gui/e2e-playwright/README.md`](../gui/e2e-playwright/README.md).
- The required-check posture: [`docs/branch-protection.md`](../docs/branch-protection.md).
- The declared-advisory registry + its integrity checks (C2/C3/C4):
  [`.github/advisory-registry.json`](advisory-registry.json) +
  `scripts/check-advisory-registry.py`.
