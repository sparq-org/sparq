#!/usr/bin/env bash
# Fetch cwm, the N3 reasoner of the W3C SWAP project, for the cwm column of eye-comparison.sh.
#
#   PYTHON2=/path/to/python2.7 bash bench/inference/get-cwm.sh <new-directory>
#   CWM=<new-directory>/cwm bench/inference/eye-comparison.sh
#
# cwm needs Python 2.7, which conda-forge still packages:
#   micromamba create -p <dir> -c conda-forge --override-channels python=2.7
# The repository's `python3` branch (86b33dcbd3) starts under Python 3, but leaves the
# variables of a rule unbound in what the rule derives. The check below refuses it.
set -euo pipefail

COMMIT=7a71cfd27e48aa79b1c111053d2ca58c2051a782 # master of the SWAP repository
PYTHON2="$(command -v "${PYTHON2:-python2.7}")" || {
  echo "error: no Python 2.7: set PYTHON2 (see the header of $0)" >&2
  exit 2
}
[ $# -eq 1 ] || { echo "usage: PYTHON2=<python2.7> $0 <new-directory>" >&2; exit 2; }
mkdir "$1"
DIR="$(cd "$1" && pwd)"

git init -q "$DIR/swap" # cwm imports its modules as the package `swap`
git -C "$DIR/swap" fetch -q --depth 1 https://github.com/linkeddata/swap "$COMMIT"
git -C "$DIR/swap" checkout -q FETCH_HEAD

printf '#!/bin/sh\nPYTHONPATH=%q exec %q %q "$@"\n' "$DIR" "$PYTHON2" "$DIR/swap/cwm.py" > "$DIR/cwm"
chmod +x "$DIR/cwm"

# One rule, one match: the conclusion must name the matched terms.
printf '@prefix : <http://example.org/> .\n{ ?x :p ?y } => { ?y :q ?x } .\n:a :p :b .\n' > "$DIR/check.n3"
derived="$("$DIR/cwm" "$DIR/check.n3" --think --ntriples)" || true
if ! grep -Eq '/b> +<[^>]*/q> +<[^>]*/a>' <<< "$derived"; then
  echo "error: $DIR/cwm did not derive the conclusion of $DIR/check.n3" >&2
  exit 1
fi
echo "$DIR/cwm"
