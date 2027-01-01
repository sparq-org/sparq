<!-- #3767 — advisory-disposition record for the npm graph (the tracked
     repo-root `package-lock.json`). No measured performance numbers baked here. The fenced block under
     "Machine-readable record" is parsed by scripts/check-npm-advisory-record.py —
     edit the block and the prose together. -->

# npm graph — advisory disposition (repo-root `package-lock.json`)

> 🤖 SPARQ agent. This records the disposition of the **npm** advisories that have no
> non-breaking fix reachable from this repo's lock, and — unlike a
> `dependabot.yml` `ignore:` entry — it suppresses **nothing**. The alerts stay open, the
> GitHub-managed `Dependabot` check keeps reporting, and the check below REDs the moment
> the lock moves off the state recorded here. Historical tracking: **#3767** (closed).

## Why this file exists (and why not the VEX)

`supply-chain/vex.cdx.json` is held in **set equality** with `deny.toml [advisories].ignore`
by the GATING `scripts/check-vex-deny-drift.py`. That pair is structurally a **cargo/RustSec**
artifact — every id in it is a crate advisory. Putting an npm GHSA there would red that gate
as unjustified drift. So the npm graph needs its own record, and this file is it, following
the markdown precedent set by [`supply-chain/gui-tauri-advisories.md`](./gui-tauri-advisories.md)
for the excluded Tauri workspace.

**Scope.** `supply-chain.yml` runs `npm audit --omit=dev --audit-level=high` over the locks
of the shipped packages, so a high or critical advisory in a *runtime* package fails that
workflow. Dev-only packages never fail it: Dependabot alerts report them, and this file
records the ones with no reachable fix. The audit has no ignore list; a runtime advisory
without an upstream fix needs a root `overrides` entry or another dependency.

## Runtime audit coverage

| Scope | Lock file | Reason |
|---|---|---|
| Covered | `package-lock.json` | The workspace shares runtime dependencies across the published packages, site and GUI. |
| Covered | `js/zk-query/package-lock.json` | The query proof package ships its own bundled dependencies. |
| Covered | `js/zk-result/package-lock.json` | The result proof package ships its own bundled dependencies. |
| Excluded | `bench/wasm-compare/browser/package-lock.json` | The browser benchmark installs its own comparison engines. |
| Excluded | `crates/sparq-lws-core/tests/fixtures/crdt-interop/package-lock.json` | Only the interoperability fixture uses these peer clients. |
| Excluded | `crates/sparq-shacl/tests/diff_fuzz/package-lock.json` | The differential tests use these reference implementations. |
| Excluded | `packages/comunica-compat/suite/package-lock.json` | Only the test run against Comunica's own tests uses these packages. |
| Excluded | `scripts/js-sbom/package-lock.json` | The build uses these dependencies to generate software bills of materials. |
| Excluded | `zk/noir-query/compiler-agreement/package-lock.json` | Only the compiler agreement check uses this installation. |

## The findings

### Resolved (2026-10-08)

The earlier entries are closed. `brace-expansion` (alerts #25/#26/#27/#46) moved to
patched 1.1.21 / 2.1.7 / 5.0.12 with #6676. `postcss` (#45) moved to 8.5.29 through the
root override, and `sharp` (#32) to 0.35.5 under next 15.5.27, both in #6692. `basic-ftp`
(GHSA-c475-qrg2-pj4r) moved to patched 6.2.2 through a root override in #6751.

`extract-zip` (GHSA-jmr9-qjv8-65gv, GHSA-7pqw-9j4j-h8q3) is no longer in the lock:
`@puppeteer/browsers` 3 does not depend on it.

### Open, dev-only: no non-breaking fix upstream

Each remaining instance is reached only from lint or end-to-end test tooling, never from a
published package or a built site/GUI bundle. Every row is asserted against the live lock:

| package | lock path | version | pinned by | advisories |
|---|---|---|---|---|
| `braces` | `node_modules/braces` | 3.0.3 | `node_modules/micromatch` 4.0.8 (`^3.0.3`), via `fast-glob` ← `@next/eslint-plugin-next` ← `eslint-config-next` | GHSA-vfj7-8cjw-p6xm |

`braces` 3.0.3 is the latest release, so no resolver move can fix it.

## Do NOT add `dependabot.yml` `ignore:` entries

An `ignore:` entry for these packages would suppress the **future patch notification** too.
The alerts are deliberately left open and noisy-but-honest. The GitHub-managed `Dependabot`
check-run is not a required check (the only one is `ci-fast`), so it blocks nothing — and
leaving it red suppresses no alert and no scanner.

## The monitor

`scripts/check-npm-advisory-record.py` (GATING, wired into `supply-chain.yml`) asserts the
machine-readable record below against the live `package-lock.json`:

- the set of lock paths for each recorded package is **exactly** the recorded set — a new
  second copy of a recorded package, or a removed one, REDs;
- each instance resolves at the recorded version;
- each recorded pin still holds — for a `package` pin, the pinning entry exists at the
  recorded version and still declares the recorded range **in the recorded manifest field**
  (`dependencies` by default); for a `root_override`
  pin, the root `overrides` entry still carries the recorded value.

It reads only checked-in files (`package-lock.json`, `package.json`, this record) and has no
network and no advisory feed, so it can tell you the picture is **stale** — never that a
package is **vulnerable**.

**If this check REDs, that is usually the good news.** It means the graph moved — most likely
a patch became reachable and Dependabot opened its PR. The response is to re-check
`gh api repos/sparq-org/sparq/dependabot/alerts?state=open`, update or delete the entry, and
close the finding — *not* to relax the check.

## Machine-readable record

<!-- npm-advisory-record:begin -->
```json
{
  "lock": "package-lock.json",
  "tracking_issue": 3767,
  "packages": [
    {
      "name": "braces",
      "advisories": [
        "GHSA-vfj7-8cjw-p6xm"
      ],
      "instances": [
        {
          "path": "node_modules/braces",
          "version": "3.0.3",
          "pinned_by": {
            "kind": "package",
            "path": "node_modules/micromatch",
            "version": "4.0.8",
            "range": "^3.0.3"
          }
        }
      ]
    }
  ]
}
```
<!-- npm-advisory-record:end -->
