#!/usr/bin/env bash
# run_differential_harness.sh — PROOF M1 (sq-3x7dl.14.2).
#
# Compares the noir_XPath circuits with sparq's own Rust SPARQL/XSD scalar evaluator:
#   1. Run the unit tests of the harness (zk/xpath/differential/) and build it.
#   2. Generate the oracle Noir test file, every expected value read back from the
#      evaluator, and compare it with the committed one.
#   3. `nargo test` that file against the RELEASED noir_XPath: every test must pass.
#   4. SELF-TEST, one compile each for all test functions together:
#      - `nargo test` the same file with one wrong expected value in every test function.
#        Every test must FAIL, at that value. The JSON events of nargo say so per test.
#      - `nargo info` the same tests as one program. Every test must be a circuit with
#        constraints, and not something the compiler worked out from literals.
#   5. Look for a new substring function in noir_XPath that could make the generator's
#      codepoint->byte conversion superfluous (#5347).
#
# Usage:
#   ./scripts/run_differential_harness.sh                     # full run (normal CI)
#   ./scripts/run_differential_harness.sh --oracle-only       # stop after step 3
#   ./scripts/run_differential_harness.sh --generate-only     # stop after step 2; no nargo
#   ./scripts/run_differential_harness.sh --update-committed  # step 1, then rewrite the
#                                                             # committed file; no nargo
#
# The first two steps need only cargo, so an engine change that moves an expected value is
# found without the Noir toolchain.
#
# The noir_XPath source is NOT in this repo — it was externalized to the
# sparq-org/noir_XPath face repo (sq-5reoy / #1599). Override the pinned dependency with:
#   XPATH_GIT=https://github.com/sparq-org/noir_XPath  XPATH_TAG=v0.3.0
#   XPATH_DIRECTORY=xpath                       # the PACKAGE inside that repo's workspace
#   XPATH_PATH=/local/checkout/xpath            # a local path dep instead of the git dep
#
# Requirements: cargo always; nargo for steps 3 to 5 (see
# .github/workflows/zk-toolchain.yml for the pinned toolchain install).
#
# This is VERIFICATION, not proof — see zk/xpath/differential/README.md for the TCB.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
XPATH_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
HARNESS_DIR="${XPATH_DIR}/differential"
COMMITTED_ORACLE="${XPATH_DIR}/tests/differential_oracle/src/lib.nr"

# Pinned released face repo. A floating default would silently change what is being
# verified, so both the URL and the TAG are explicit and overridable.
XPATH_GIT="${XPATH_GIT:-https://github.com/sparq-org/noir_XPath}"
XPATH_TAG="${XPATH_TAG:-v0.3.0}"
XPATH_PATH="${XPATH_PATH:-}"
# The PACKAGE within the face repo's Nargo WORKSPACE — required for the git form, see
# write_nargo_toml below.
XPATH_DIRECTORY="${XPATH_DIRECTORY:-xpath}"

ORACLE_ONLY=false
GENERATE_ONLY=false
UPDATE_COMMITTED=false
for arg in "$@"; do
    case "$arg" in
        --oracle-only) ORACLE_ONLY=true ;;
        --generate-only) GENERATE_ONLY=true ;;
        --update-committed) UPDATE_COMMITTED=true ;;
        *) echo "ERROR: unknown argument: $arg" >&2; exit 2 ;;
    esac
done

if ! command -v cargo &> /dev/null; then
    echo "ERROR: cargo not found — install the Rust toolchain first" >&2
    exit 1
fi
if [ "${GENERATE_ONLY}" = "false" ] && [ "${UPDATE_COMMITTED}" = "false" ] && ! command -v nargo &> /dev/null; then
    echo "ERROR: nargo not found — see .github/workflows/zk-toolchain.yml for the pinned install," >&2
    echo "       or pass --generate-only or --update-committed, which need only cargo." >&2
    exit 1
fi

# The harness's OWN tests gate everything below: they pin the F&O reference
# implementations, assert the oracle still agrees with them on the edges sparq-engine
# once got wrong (#4275, #4276), and cover the checks of the self-test below.
# Deliberately NOT --locked: the harness path-deps on
# in-repo crates whose manifests bump on lanes that never run this script, so a pinned
# lock drifts silently on main and would fail an innocent PR (the sq-q134e lesson).
echo "[xpath-differential] Running harness unit tests..."
cargo test --manifest-path "${HARNESS_DIR}/Cargo.toml"

echo "[xpath-differential] Building the Rust harness..."
cargo build --manifest-path "${HARNESS_DIR}/Cargo.toml" --release
HARNESS_BIN="${CARGO_TARGET_DIR:-${HARNESS_DIR}/target}/release/sparq-xpath-differential"

if [ "${UPDATE_COMMITTED}" = "true" ]; then
    echo "[xpath-differential] Updating the committed oracle: ${COMMITTED_ORACLE}"
    "${HARNESS_BIN}" --output "${COMMITTED_ORACLE}"
    echo "[xpath-differential] Committed oracle updated. Run this script without options to compare it"
    echo "[xpath-differential] with the circuits, then commit the change."
    exit 0
fi

if [ "${GENERATE_ONLY}" = "true" ]; then
    GEN_TMP="$(mktemp "${TMPDIR:-/tmp}/sparq-xpath-oracle.XXXXXX.nr")"
    trap 'rm -f "${GEN_TMP}"' EXIT
    "${HARNESS_BIN}" --output "${GEN_TMP}"
    if ! diff -u "${COMMITTED_ORACLE}" "${GEN_TMP}"; then
        echo "ERROR: the committed oracle file has DRIFTED from the generator's output." >&2
        echo "       Regenerate with: bash zk/xpath/scripts/run_differential_harness.sh --update-committed" >&2
        exit 1
    fi
    echo "[xpath-differential] --generate-only: committed oracle matches the generator. No drift."
    exit 0
fi

# Temporary Nargo packages for the oracle and fault runs; cleaned on exit.
TMPDIR_BASE="$(mktemp -d "${TMPDIR:-/tmp}/sparq-xpath-differential.XXXXXX")"
cleanup() { rm -rf "${TMPDIR_BASE}"; }
trap cleanup EXIT

# Write a Nargo.toml for a test package depending on noir_XPath. The dependency KEY is
# the module alias the generated file imports (`use xpath::…`), so it stays `xpath`
# regardless of the face repo's own package name.
#
# `directory` is REQUIRED for the git form: the face repo's ROOT Nargo.toml is a
# `[workspace]` (members = xpath, xpath_unit_tests, test_packages/*), not a package, so a
# git dep without it fails resolution with "Unexpected workspace definition found ... you
# may need to add a `directory` field". The library package lives in `xpath/` — which is
# also why XPATH_PATH is documented as pointing at `<checkout>/xpath`, not the checkout
# root. (Contrast sparq-org/noir_IEEE754, whose package IS at the repo root; that dep in
# zk/compose/compose_core/Nargo.toml correctly needs no `directory`.)
write_nargo_toml() {
    local pkg_dir="$1"
    local pkg_name="$2"
    local pkg_type="${3:-lib}"
    mkdir -p "${pkg_dir}/src"
    {
        echo "[package]"
        echo "name = \"${pkg_name}\""
        echo "type = \"${pkg_type}\""
        echo "authors = [\"\"]"
        echo
        echo "[dependencies]"
        if [ -n "${XPATH_PATH}" ]; then
            echo "xpath = { path = \"${XPATH_PATH}\" }"
        else
            echo "xpath = { git = \"${XPATH_GIT}\", tag = \"${XPATH_TAG}\", directory = \"${XPATH_DIRECTORY}\" }"
        fi
    } > "${pkg_dir}/Nargo.toml"
}

if [ -n "${XPATH_PATH}" ]; then
    echo "[xpath-differential] noir_XPath source: local path ${XPATH_PATH}"
else
    echo "[xpath-differential] noir_XPath source: ${XPATH_GIT} @ ${XPATH_TAG}"
fi

# ---------------------------------------------------------------------------
# Step 1: oracle mode — generate the correct expected values and run nargo test.
# ---------------------------------------------------------------------------
ORACLE_DIR="${TMPDIR_BASE}/oracle"
write_nargo_toml "${ORACLE_DIR}" "sparq_xpath_differential_oracle"

echo "[xpath-differential] Generating the oracle Noir test file..."
"${HARNESS_BIN}" --output "${ORACLE_DIR}/src/lib.nr"

# Drift guard: the committed golden must equal what the generator just produced, so a
# corpus or oracle change cannot land without the reviewable diff.
if ! diff -u "${COMMITTED_ORACLE}" "${ORACLE_DIR}/src/lib.nr"; then
    echo "ERROR: the committed oracle file has DRIFTED from the generator's output." >&2
    echo "       Regenerate with: bash zk/xpath/scripts/run_differential_harness.sh --update-committed" >&2
    exit 1
fi

echo "[xpath-differential] Running nargo test (oracle mode)..."
(cd "${ORACLE_DIR}" && nargo test)

echo "[xpath-differential] Oracle mode: all differential tests passed."

if [ "${ORACLE_ONLY}" = "true" ]; then
    echo "[xpath-differential] --oracle-only: skipping the fault self-test."
    exit 0
fi

# ---------------------------------------------------------------------------
# Step 2: self-test. A green run is worthless for a test function that can't fail, or that
# the compiler decided without a circuit. Both checks judge every test function by itself:
# the exit status of `nargo test` alone says only that SOME test failed.
# ---------------------------------------------------------------------------
echo "[xpath-differential] Self-test: a wrong expected value in every test function..."
FAULT_DIR="${TMPDIR_BASE}/fault"
write_nargo_toml "${FAULT_DIR}" "sparq_xpath_differential_fault"
"${HARNESS_BIN}" --inject-fault "${FAULT_DIR}/src/lib.nr"
# This run has to fail; --check-fault-run judges how.
(cd "${FAULT_DIR}" && nargo test --format json) > "${TMPDIR_BASE}/fault.json" 2> "${TMPDIR_BASE}/fault.log" || true
if ! "${HARNESS_BIN}" --check-fault-run "${TMPDIR_BASE}/fault.json"; then
    tail -n 40 "${TMPDIR_BASE}/fault.log" >&2
    exit 1
fi

echo "[xpath-differential] Self-test: the size of every circuit..."
CIRCUIT_DIR="${TMPDIR_BASE}/circuit"
write_nargo_toml "${CIRCUIT_DIR}" "sparq_xpath_differential_circuit" bin
"${HARNESS_BIN}" --circuit "${CIRCUIT_DIR}/src/main.nr"
if ! (cd "${CIRCUIT_DIR}" && nargo info --json) > "${TMPDIR_BASE}/circuit.json" 2> "${TMPDIR_BASE}/circuit.log" \
    || ! "${HARNESS_BIN}" --check-circuit "${TMPDIR_BASE}/circuit.json"; then
    tail -n 40 "${TMPDIR_BASE}/circuit.log" >&2
    exit 1
fi

# ---------------------------------------------------------------------------
# Step 3: does noir_XPath have a substring that counts codepoints by now (#5347)?
# nargo keeps a git dependency below ~/nargo, by host, repository and tag.
# ---------------------------------------------------------------------------
if [ -n "${XPATH_PATH}" ]; then
    XPATH_LIB="${XPATH_PATH}/src/lib.nr"
else
    XPATH_LIB="${HOME}/nargo/${XPATH_GIT#*://}/${XPATH_TAG}/${XPATH_DIRECTORY}/src/lib.nr"
fi
"${HARNESS_BIN}" --check-exports "${XPATH_LIB}"

echo "[xpath-differential] Self-test PASSED: every test function runs a circuit and fails on a wrong value."
