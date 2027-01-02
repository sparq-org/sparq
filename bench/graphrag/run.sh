#!/usr/bin/env bash
# Generate the company, make the vectors if `wordllama` is installed, measure, and print the table.
# Usage: run.sh [OUT_DIR]   (default: target/graphrag)   PYTHON=... picks the interpreter.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${1:-target/graphrag}
python=${PYTHON:-python3}
mkdir -p "$out"

"$python" bench/graphrag/generate.py "$out"
cp bench/graphrag/ontology.ttl "$out/"
evaluate=(cargo run --quiet --release -p sparq-rag --example evaluate -- "$out")
rm -f "$out/vectors.bin"
if "$python" -c 'import wordllama' 2>/dev/null; then
    "${evaluate[@]}" --texts | "$python" bench/graphrag/embed.py "$out/vectors.bin"
else
    echo "wordllama is not installed: only the setting without vectors runs" >&2
fi
"${evaluate[@]}" > "$out/results.jsonl"
"$python" bench/graphrag/summarize.py "$out/results.jsonl" --part "${PART:-test}"
