# feature-OFF wasm-bundle change declarations

Leg 2 of `.github/workflows/vectorized-feature-off.yml` checks that no code of the opt-in
`vectorized` feature reaches the default `sparq-wasm` bundle. It runs after a merge.

## When a declaration is needed

Almost never. The check goes through these steps and stops at the first that settles it:

1. **Did vectorized code change?** Vectorized code is every module, item and statement whose
   `cfg` asks for the feature, and every manifest entry that names it. The list is read from
   the sources of both commits. If it is the same in both, that code is compiled out of both
   bundles, so any other change is an ordinary change to code that is always compiled. Nothing
   is built and nothing needs declaring. A module that cannot be resolved counts as changed.
2. **Is the default bundle the same?** Both commits are built without panic locations
   (`-Zlocation-detail=none`), because those records hold line numbers and would differ
   whenever a line moved. The same bytes pass.
3. **Is the difference declared?** If vectorized code changed and the bundle differs too, a
   person has to look, and the check is red until a declaration says that they did.

So only a change to vectorized code together with always-compiled code can need one. To find
out before merging:

```
python3 scripts/check-vectorized-feature-off.py --leg2-scope <merge-base> HEAD
gh workflow run vectorized-feature-off.yml --ref <branch> -f base_sha=<merge-base>
```

The first command answers step 1 without a build. The second runs the whole check.

## How to declare

First make sure that the difference comes from the always-compiled change and not from
vectorized code that lost its gate. Then add one file named after the pull request that made
the change:

```
bench/feature-off-declarations/<PR-number>.json
```

```json
{
  "pr": 1234,
  "date": "2026-07-07",
  "reason": "one line on what always-compiled change moves the feature-OFF bytes"
}
```

It can be part of that pull request or of a later one. A push is compared with the last commit
that passed, so the check stays red, and keeps covering every merge since, until the leak is
removed or the difference is declared. A declaration covers everything since that commit.

Only names matching `<digits>.json` or `<digits>.md` count. One file per pull request keeps two
of them from conflicting. The older scalar file `bench/feature-off-declaration.json` is retired;
do not edit it. The files already here are history: most declare ordinary changes, which no
longer need one.

## What the check does not see

New code that belongs to the feature but never had its gate, or a copy of gated code placed
elsewhere, does not change the vectorized code, so step 1 lets it pass. The cfg audit (leg 3)
catches it when it uses the columnar types in the executor. The bundle's size is governed separately, by the
`wasm_bundle_bytes` ratchet in `bench/perf-baseline.json` and `bench.yml`.
