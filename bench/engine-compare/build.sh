#!/usr/bin/env bash
# build.sh <name> <sparq checkout>   writes out/<name>
# Build base and new one after the other with the same CARGO_TARGET_DIR.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); src=$(cd "$2" && pwd); d=$here/out/build
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$here/out/target} CARGO_INCREMENTAL=0
# The checkouts share the target folder, so make cargo look at their sources again.
touch "$src"/crates/sparq-{core,substrate,engine}/src/lib.rs "$src/vendor/spargebra/src/lib.rs"
rm -rf "$d"; mkdir -p "$d/src"
sed "s|@SPARQ@|$src|" "$here/Cargo.toml.in" > "$d/Cargo.toml"
cp "$src/Cargo.lock" "$d/"; cp "$here/src/main.rs" "$d/src/"
(cd "$d" && cargo build --release)
cp "$CARGO_TARGET_DIR/release/compare" "$here/out/$1"
