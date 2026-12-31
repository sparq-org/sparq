#!/usr/bin/env bash
# The v1 verifier awaits external review. MPC assumes an honest majority and
# semi-honest parties. See SECURITY.md, sq-qhy4 and sq-toze.35.
#
# Research records can contain measured results (AGENTS.md), but their claims
# about privacy and soundness get the same review as outward documentation.
# Keep the audit filename exclusion and the other existing path exceptions.
# The paper and spec builds also call this gate, including for evidence notes.
#
# Run this file with bash. Exit 1 means a claim needs review. A legitimate
# use can carry an inline privacy-claims-allow: <reason> on that line.
set -euo pipefail
cd "$(dirname "$0")/.."

# Use the match offsets so a negation or citation covers just its own phrase.
exec python3 - <<'PY'
import json
import os
from pathlib import Path
import re
import subprocess

rules = json.loads(Path("scripts/honesty-phrases.json").read_text(encoding="utf-8"))
marker = rules["allowMarker"]
allow = re.compile(r"(?<![\w-])" + re.escape(marker) + r":\s*(?!-->|\*/)\S", re.I)
absolute = re.compile("|".join(rules["absoluteForbiddenPatterns"]), re.I)
negation = re.compile(rules["directNegation"], re.I)
citation = re.compile(rules["citationTitle"], re.I)
citable = re.compile(rules["citablePhrase"], re.I)
predicate = re.compile(rules["soundnessArtifact"] + "s?" + rules["soundnessCopula"] + r"\b", re.I)
hedge = re.compile(rules["negatorHedge"], re.I)
prefix = re.compile(rules["predicatePrefix"], re.I)
suffix = re.compile(rules["predicateSuffix"], re.I)


def unqualified(line):
    for hit in absolute.finditer(line):
        if negation.search(line[:hit.start()]):
            continue
        if citable.fullmatch(hit.group()):
            title = citation.match(line)
            if title and title.start(1) <= hit.start() and hit.end() <= title.end(1):
                continue
        return True
    for hit in predicate.finditer(line):
        if not (hedge.search(hit.group()) or prefix.search(line[:hit.start()])
                or suffix.match(line[hit.end():])):
            return True
    return False


paths = subprocess.check_output([
    "git", "ls-files", "-z", "--",
    "*.md", "*.mdx", "*.tsx", "*.ts",
    "site/papers/*.typ", "site/papers/**/*.typ",
    "site/specs/*.typ", "site/specs/**/*.typ",
    "site/src/data/paper-evidence.json",
    ":!:**/*audit*.md", ":!:.claude/agents/**",
    ":!:scripts/check-privacy-claims.sh", ":!:.github/workflows/docs-quality.yml",
    ":!:.git/**", ":!:target/**", ":!:**/target/**",
    ":!:**/node_modules/**", ":!:vendor/**", ":!:**/vendor/**",
])
hits = scanned = 0
for raw in paths.split(b"\0"):
    if not raw:
        continue
    path = Path(os.fsdecode(raw))
    if not path.exists():  # Deleted in the working tree.
        continue
    scanned += 1
    with path.open(encoding="utf-8") as stream:
        for number, line in enumerate(stream, 1):
            if unqualified(line) and not allow.search(line):
                if not hits:
                    print("::error::unqualified ZK/MPC privacy/soundness claim(s) found")
                print(f"  {path}:{number}:{line.rstrip()}")
                hits += 1

if hits:
    print(f"check-privacy-claims: FAILED — {hits} unqualified claim line(s) above.")
    print("The v1 ZK verifier is pending external audit. MPC requires an honest majority and semi-honest parties.")
    print(f"Correct the claim or justify the wording with an inline '{marker}: <reason>'.")
    raise SystemExit(1)
print(f"check-privacy-claims: OK — scanned {scanned} file(s); no unqualified ZK/MPC privacy/soundness claim.")
PY
