#!/usr/bin/env bash
# Exercise both encodings across independently linked binaries. Cargo
# overwrites the example alias when the feature set changes.
set -euo pipefail
cd "$(dirname "$0")/../.."
pair=$(mktemp -d)
trap 'rm -f "$pair/default" "$pair/ordered"; rmdir "$pair"' EXIT
build() {
  local mode=$1 path
  shift
  path=$(cargo build --release --locked --manifest-path proof-methods/Cargo.toml \
    -p sparq-zk-answers --example exact_json_exchange --message-format=json-render-diagnostics "$@" |
    jq -ers '[.[] | select(.reason == "compiler-artifact" and .target.name == "exact_json_exchange" and .executable) | .executable] | if length == 1 then .[0] else error("expected one exchange executable") end')
  cp "$path" "$pair/$mode"
}
build default
build ordered --features serde_json/preserve_order
"$pair/ordered" ordered "$pair/default"
"$pair/default" default "$pair/ordered"
