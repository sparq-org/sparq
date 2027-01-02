# Changed-package lint checks

The docs-quality quick gates check pull request merges and merge groups against their tested base.
On a refresh the first parent of the refreshed merge is the base. Both ends of a move count.
The existing Clippy and package lint jobs, including the Next.js configs, still apply separately.

Run from the checkout root. Use the pinned Rust toolchain, Python 3.11 or later and Node 22.
For Linux x86-64 the following installs the same tools outside the checkout.
Use the cargo-machete 0.10.1 binary on PATH as in docs-quality.yml.

```sh
tools=$(mktemp -d)
python3 -m pip install --target "$tools/python" --require-hashes -r .github/requirements/package-lints.txt
export PATH="$tools/python/bin:$PATH"
npm install --prefix "$tools" --ignore-scripts --no-audit --no-fund \
  eslint@9.39.2 @eslint/js@9.39.2 @typescript-eslint/parser@8.50.0 \
  @typescript-eslint/eslint-plugin@8.50.0 typescript@5.9.3 globals@16.5.0
export NODE_PATH="$tools/node_modules"
python3 scripts/tests/test_package_lints.py
python3 scripts/package_lints.py --base origin/main --plan
python3 scripts/package_lints.py --base origin/main
```

The diff compares committed trees. The tools read tracked files in the current checkout.
Use `--all` for a complete pass, including newly staged files.

- Cargo metadata checks inheritance across the resolved workspace. Standalone manifests also
  participate in cargo-machete. Crate directories and additional readers from the ownership
  map both count. Cargo accepts only whole-table inheritance, so a source check guards the
  private cfg names in the shared table. This textual check cannot expand macros.
- Ruff checks Python projects and tool directories, including their tests. Root Python files
  form their own group. Shared config changes also check descendant packages.
- ESLint checks the nearest package for each JS or TS source, including JSX, TSX and declaration
  files. The common recommended rules run independently of local plugin directives.
  Two LICENSE-N3.js files are MIT license documents. The selector checks their headers.
- Changes to the lint machinery or baseline select every package. Tool and parsing failures
  stop the check. Inspect the reported path, rule and message before changing code.
  Dependency findings are heuristic, particularly for imports renamed by a library.

## Reviewing the baseline

The initial inventory in `ci/package-lints.json` contains 18 dependency, 178 Python and
144 JavaScript or TypeScript findings. Keys group by path and rule. A dependency uses its name.
Other keys use a truncated digest of the message and trimmed source line, excluding absolute
line numbers. F401 uses the qualified import in the message so adjacent imports can change.
Counts preserve identical duplicates. Removing one finding cannot offset a different one.

Run `python3 scripts/package_lints.py --all --record` only on a reviewed checkout.
Inspect `git diff -- ci/package-lints.json`, explain any accepted additions in the PR and
rerun `python3 scripts/package_lints.py --all`. Prune resolved entries promptly.
An identical finding can recur undetected while its old allowance remains.
