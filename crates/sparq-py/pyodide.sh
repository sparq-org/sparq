#!/usr/bin/env bash
# Build the wheel for Pyodide, which is Python in a web browser, into crates/sparq-py/pyodide/:
#   (cd js && npm run build:python-wheel)
# Arguments go to `maturin build`.
#
# Pyodide loads only modules made with its own version of Emscripten, for its own platform version
# (PEP 783). Both belong to the version of `pyodide` in site/package.json, whose pyodide-lock.json
# names them; site/scripts/sync-python.mjs refuses a wheel for another platform.
#
# Needed: Emscripten from emsdk (`./emsdk install 5.0.3 && ./emsdk activate 5.0.3`), the maturin of
# .github/requirements/python-pyodide.txt, and `rustup target add wasm32-unknown-emscripten`.
set -euo pipefail
EMSCRIPTEN=5.0.3
export MATURIN_PYEMSCRIPTEN_PLATFORM_VERSION=2026_0

cd "$(dirname "$0")"
if [[ "$(emcc --version)" != *" $EMSCRIPTEN "* ]]; then
  echo "pyodide.sh: needs emcc $EMSCRIPTEN on the PATH" >&2
  exit 1
fi
rm -rf pyodide
# A side module exports what Python looks up and nothing else.
CARGO_TARGET_WASM32_UNKNOWN_EMSCRIPTEN_RUSTFLAGS="-C link-arg=-sSIDE_MODULE=2" \
  maturin build --target wasm32-unknown-emscripten -i python3.14 --out pyodide "$@"
