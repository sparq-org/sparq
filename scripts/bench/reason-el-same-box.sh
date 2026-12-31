#!/usr/bin/env bash
# sq-hmd7l.8 (epic sq-hmd7l) — same-box OWL 2 EL CLASSIFICATION comparison:
# sparq-reason-el vs ELK (the canonical consequence-based EL classifier, Apache-2.0) on
# real ontologies (Gene Ontology, a part of ChEBI), emitting one competitor-results ENVELOPE
# per ontology. Mirrors scripts/bench/shacl-same-box.sh (the SHACL gather recipe) and the
# canonical-competitor-results JSON shape.
#
# ORACLE-BEFORE-TIMING (the sq-hmd7l.8 INVARIANT). For every ontology BOTH engines' proper
# named subsumption PAIRS are compared one by one FIRST (scripts/bench/el_ontology.py); a
# timing row is emitted ONLY when both counts are present. NEITHER engine is ground truth —
# a disagreement is recorded with `pairs_agree=false`, the first pairs that only one engine
# has are printed, and it is investigated, NEVER silently adjusted. Work-box timings are
# NON-canonical (canonical:false always) — the harness is the durable deliverable; a future
# dedicated quiet-box run sets CANONICAL=1.
#
# METRIC. "proper named subsumption pairs" = the COMPLETE transitive closure of C ⊑ D over
# named classes (C ≠ D, D ≠ owl:Thing, both named IRIs). sparq reports it directly
# (examples/reason_el_real_bench GATHER mode); ELK's inferred DIRECT taxonomy is transitively
# closed in the comparison so both engines are compared on the SAME closure notion.
#
# SAME AXIOMS. The ELK command line reads OWL functional syntax only. el_ontology.py writes the
# OBO sources as functional syntax for ELK and as N-Triples for sparq, from one set of axioms.
#
# --smoke  (ONLY=sparq): the fast, hermetic ACCEPTANCE path — build + run the sparq example
#          on the small VENDORED fixture (crates/sparq-reason-el/examples/data/el_smoke.ttl),
#          asserting its pinned subsumption count. NO downloads, NO JVM, NO network.
#              ONLY=sparq bash scripts/bench/reason-el-same-box.sh --smoke
#
# FULL MODE (gather; needs network + a JRE with 5 GB of memory for ELK):
#              bash scripts/bench/reason-el-same-box.sh            # all three, both engines
#              REASON_EL_ONTOLOGIES=go ONLY=sparq  bash scripts/bench/reason-el-same-box.sh
#
# ONTOLOGY KEYS, all from the repository of the Gene Ontology at one commit (GO_COMMIT):
#   go          the Gene Ontology itself
#   chebi       the part of ChEBI that it imports
#   go-imports  the Gene Ontology with all its imports: also Uberon, the Cell Ontology, the
#               Relation Ontology with its role chains, domains and ranges, …
#   opengalen   OpenGALEN, an RDF/XML file: sparq only, since the ELK command line can't read it
#
# TUNABLES (env; all have safe defaults):
#   REASON_EL_ONTOLOGIES  space list of ontology keys        (default "go chebi go-imports")
#   ONLY                  engine subset of "sparq elk"       (default "sparq elk")
#   OUT_DIR               envelope dir (default /tmp/reason-el-same-box-results; a canonical
#                         run points this at bench/canonical-competitor-results/<date>/)
#   CANONICAL             1 = dedicated quiet-box run        (default 0: NON-canonical)
#   TIMEOUT_S             per-engine classify cap, seconds   (default 1800)
#   ELK_VERSION           ELK CLI distribution version       (default 0.6.0)
#   ELK_JAR               path to elk.jar (auto-downloaded to /tmp if unset)
#   GO_COMMIT             commit of geneontology/go-ontology (default: pinned below)
#   JENA_VERSION          apache-jena for `riot`, opengalen only (default 5.4.0)
#   JENA_HOME             jena dist root (auto-downloaded to /tmp if unset)
#   OPENGALEN_OWL_URL     OpenGALEN OWL URL                  (default OpenGALEN 8 full)
#
# Ontology OWL + the ELK/Jena jars are gather-only deps under /tmp — NOT committed (engines
# + big corpora stay out of git per AGENTS.md). Delete when done:
#   rm -rf /tmp/reason-el-gather /tmp/elk-cli /tmp/jena-riot
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
cd "$ROOT"
# shellcheck source=scripts/lib/same-box.sh
source "$HERE/../lib/same-box.sh"
sb_init reason-el-same-box

ONLY="${ONLY:-sparq elk}"
OUT_DIR="${OUT_DIR:-/tmp/reason-el-same-box-results}"
CANONICAL="${CANONICAL:-0}"
TIMEOUT_S="${TIMEOUT_S:-1800}"
REASON_EL_ONTOLOGIES="${REASON_EL_ONTOLOGIES:-go chebi go-imports}"
ELK_VERSION="${ELK_VERSION:-0.6.0}"
JENA_VERSION="${JENA_VERSION:-5.4.0}"
JENA_HOME="${JENA_HOME:-/tmp/jena-riot/apache-jena-$JENA_VERSION}"
GO_REPOSITORY="https://github.com/geneontology/go-ontology"
GO_COMMIT="${GO_COMMIT:-9d4a3804399d78c3f32e35e1753158f2453f2089}"
OPENGALEN_OWL_URL="${OPENGALEN_OWL_URL:-https://www.opengalen.org/download/OpenGALEN8-OWL.zip}"

SPARQ_BIN="${CARGO_TARGET_DIR:-$ROOT/target}/release/examples/reason_el_real_bench"

# ---- --smoke: the hermetic, sparq-only acceptance path -----------------------
if [[ "${1:-}" == "--smoke" ]]; then
  log "SMOKE: sparq-only, pinned vendored fixture (no network/JVM)"
  cargo build --release -p sparq-reason-el --example reason_el_real_bench
  "$SPARQ_BIN" --smoke
  log "SMOKE OK"
  exit 0
fi

mkdir -p "$OUT_DIR"
GATHER="/tmp/reason-el-gather"
mkdir -p "$GATHER"
sb_scratch reason-el-same-box 1 "$GATHER"
GIT_COMMIT="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"

# ---- 0. engines --------------------------------------------------------------
if want sparq; then
  log "building sparq reason_el_real_bench (--features rbox for real role chains)"
  # rbox: real biomedical ontologies (GO part_of, SNOMED-style chains) need the role box for a
  # complete closure. The example's metric is unchanged in feature-OFF; rbox only ADDS edges the
  # ontology's role axioms entail. Built with rbox so the real-ontology count is faithful.
  cargo build --release -p sparq-reason-el --features rbox --example reason_el_real_bench
fi

if want elk; then
  ELK_JAR="${ELK_JAR:-/tmp/elk-cli/elk-distribution-cli-$ELK_VERSION/elk.jar}"
  if [ ! -f "$ELK_JAR" ]; then
    mkdir -p /tmp/elk-cli
    log "downloading ELK $ELK_VERSION CLI to /tmp/elk-cli (Apache-2.0, gather-only)"
    curl -fsSL --retry 4 -o /tmp/elk-cli/elk.zip \
      "https://repo1.maven.org/maven2/io/github/liveontologies/elk-distribution-cli/$ELK_VERSION/elk-distribution-cli-$ELK_VERSION.zip" &&
      unzip -oq /tmp/elk-cli/elk.zip -d /tmp/elk-cli ||
      log "ELK download failed — set ELK_JAR to a local elk.jar and rerun"
  fi
  if [ ! -f "$ELK_JAR" ]; then
    log "ELK jar unavailable ($ELK_JAR) — ELK columns will record an honest ERROR"
  else
    ELK_VER="$(java -jar "$ELK_JAR" --version 2>/dev/null | grep -m1 '^ELK' || echo "elk-$ELK_VERSION")"
    log "ELK: $ELK_VER"
  fi
fi

# riot (Apache Jena) converts an RDF/XML ontology → N-Triples for sparq's parser.
RIOT="$JENA_HOME/bin/riot"
fetch_riot() {
  [ -x "$RIOT" ] && return
  log "downloading apache-jena $JENA_VERSION to /tmp/jena-riot (for riot OWL→NT, gather-only)"
  mkdir -p /tmp/jena-riot
  curl -sSL -o "/tmp/jena-riot/apache-jena-$JENA_VERSION.tar.gz" \
    "https://archive.apache.org/dist/jena/binaries/apache-jena-$JENA_VERSION.tar.gz"
  tar xzf "/tmp/jena-riot/apache-jena-$JENA_VERSION.tar.gz" -C /tmp/jena-riot
}

# The OBO sources of the Gene Ontology at GO_COMMIT, without the rest of its repository.
GO_SRC="$GATHER/go-$GO_COMMIT"
fetch_go() {
  [ -f "$GO_SRC/src/ontology/go-edit.obo" ] && return
  log "fetching the Gene Ontology at $GO_COMMIT (gather-only)"
  rm -rf "$GO_SRC"
  git init -q "$GO_SRC"
  git -C "$GO_SRC" config gc.auto 0
  git -C "$GO_SRC" remote add origin "$GO_REPOSITORY"
  git -C "$GO_SRC" fetch -q --depth 1 --filter=blob:none origin "$GO_COMMIT"
  git -C "$GO_SRC" checkout -q FETCH_HEAD -- src/ontology/imports src/ontology/go-edit.obo
}

# ---- 1. each ontology as N-Triples for sparq and functional syntax for ELK ----
for ONT in $REASON_EL_ONTOLOGIES; do
  log "=== ontology: $ONT ==="
  NT="$GATHER/$ONT.nt"
  OFN="$GATHER/$ONT.ofn"
  case "$ONT" in
    go | chebi | go-imports)
      URL="$GO_REPOSITORY/tree/$GO_COMMIT/src/ontology"
      fetch_go
      OBO=("$GO_SRC/src/ontology/go-edit.obo")
      [ "$ONT" = chebi ] && OBO=("$GO_SRC/src/ontology/imports/chebi_import.obo")
      [ "$ONT" = go-imports ] && OBO+=("$GO_SRC"/src/ontology/imports/*.obo)
      log "$ONT: $(python3 "$HERE/el_ontology.py" convert "$GATHER/$ONT" "${OBO[@]}")"
      ;;
    opengalen)
      URL="$OPENGALEN_OWL_URL"
      OWL="$GATHER/$ONT.owl"
      rm -f "$OFN"
      if [ ! -f "$OWL" ]; then
        log "downloading $ONT OWL (gather-only)"
        curl -sSL -o "$GATHER/$ONT.zip" "$URL"
        (cd "$GATHER" && unzip -oq "$ONT.zip" && \
          find . -maxdepth 2 -iname '*.owl' | sed -n '1p' | xargs -I{} cp {} "$OWL")
      fi
      if [ ! -f "$OWL" ]; then log "$ONT OWL unavailable — skipping"; continue; fi
      fetch_riot
      sb_cached_nt "$OWL" "$NT" "$GATHER/$ONT.riot.err" || {
        log "riot conversion failed (see $GATHER/$ONT.riot.err) — skipping $ONT"; continue; }
      ;;
    *) log "unknown ontology key '$ONT' — skipping"; continue ;;
  esac
  NT_SHA="$(sha256sum "$NT" | cut -d' ' -f1)"
  PAIRS="$GATHER/$ONT.pairs"
  rm -f "$PAIRS"

  # -- 2a. sparq: subsumption pairs, count and classify time (count printed FIRST) --
  SPARQ_ROW=""; SPARQ_COUNT=""; SPARQ_S=""
  if want sparq; then
    log "sparq: classify $ONT (cap ${TIMEOUT_S}s)"
    if sb_timed "$TIMEOUT_S" "$SPARQ_BIN" "$NT" ntriples "$PAIRS" > "$GATHER/$ONT.sparq.out" 2>&1; then
      SPARQ_ROW="$(cat "$GATHER/$ONT.sparq.out")"
      SPARQ_COUNT="$(sed -n 's/.*subsumptions=\([0-9]*\).*/\1/p' "$GATHER/$ONT.sparq.out")"
      SPARQ_S="$(sed -n 's/.*classify_s=\([0-9.]*\).*/\1/p' "$GATHER/$ONT.sparq.out")"
    else
      log "sparq FAILED/timeout on $ONT"; SPARQ_ROW="ERROR: timeout/failure"
    fi
  fi

  # -- 2b. ELK: classify → inferred direct taxonomy ---------------------------
  ELK_ROW=""; ELK_COUNT=""; ELK_S=""
  ELK_OUT="$GATHER/$ONT.elk-taxonomy.ofn"
  rm -f "$ELK_OUT"
  if want elk && [ ! -f "${ELK_JAR:-/nonexistent}" ]; then
    ELK_ROW="ERROR: elk jar unavailable"
  elif want elk && [ ! -f "$OFN" ]; then
    ELK_ROW="ERROR: the ELK command line can't read this ontology's format"
  elif want elk; then
    log "elk: classify $ONT (cap ${TIMEOUT_S}s)"
    START="$(python3 -c 'import time;print(f"{time.time():.6f}")')"
    if sb_timed "$TIMEOUT_S" java -Xmx5g -jar "$ELK_JAR" \
        --input "$OFN" --classify --output "$ELK_OUT" > "$GATHER/$ONT.elk.log" 2>&1; then
      END="$(python3 -c 'import time;print(f"{time.time():.6f}")')"
      ELK_S="$(python3 -c "print(f'{$END-$START:.6f}')")"
    else
      log "elk FAILED/timeout on $ONT"; ELK_ROW="ERROR: timeout/failure"
    fi
  fi

  # -- 3. ORACLE-BEFORE-TIMING: compare pair by pair, THEN timing --------------
  PAIRS_AGREE="n/a"
  if [ -n "$SPARQ_COUNT" ] && [ -f "$ELK_OUT" ]; then
    PAIRS_AGREE="true"
    COMPARED="$(python3 "$HERE/el_ontology.py" compare "$ELK_OUT" "$PAIRS")" || PAIRS_AGREE="false"
    log "$ONT subsumptions: $COMPARED"
    ELK_COUNT="$(python3 -c 'import json,sys;print(json.loads(sys.argv[1])["pairs"]["elk"])' "$COMPARED")"
    [ "$PAIRS_AGREE" = "false" ] && \
      log "DISAGREEMENT recorded (neither engine is ground truth; INVESTIGATE — not adjusted)"
  else
    log "$ONT: one or both results missing — timing recorded WITHOUT an agreement flag"
  fi

  TS="$(python3 -c 'import time;print(time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))')"
  OUT="$OUT_DIR/reason-el-${ONT}-${TS}.json"
  CANONICAL="$CANONICAL" ONT="$ONT" URL="$URL" NT_SHA="$NT_SHA" GIT_COMMIT="$GIT_COMMIT" \
  ONLY="$ONLY" TIMEOUT_S="$TIMEOUT_S" OUT="$OUT" \
  SPARQ_ROW="$SPARQ_ROW" SPARQ_COUNT="$SPARQ_COUNT" SPARQ_S="$SPARQ_S" \
  ELK_ROW="$ELK_ROW" ELK_COUNT="$ELK_COUNT" ELK_S="$ELK_S" ELK_VER="${ELK_VER:-}" \
  PAIRS_AGREE="$PAIRS_AGREE" \
  python3 - <<'PYEOF'
import json, os, platform

canonical = os.environ["CANONICAL"] == "1"
only = os.environ["ONLY"].split()
sparq_count = os.environ["SPARQ_COUNT"] or None
elk_count = os.environ["ELK_COUNT"] or None
agree = os.environ["PAIRS_AGREE"]

engines = {}
if "sparq" in only:
    engines["sparq"] = {
        "version": os.environ["GIT_COMMIT"],
        "mode": "in-process (examples/reason_el_real_bench GATHER: parse once, classify_graph); --features rbox",
        "subsumptions": sparq_count,
        "classify_s": os.environ["SPARQ_S"] or None,
        "raw": os.environ["SPARQ_ROW"],
    }
if "elk" in only:
    engines["elk"] = {
        "version": os.environ.get("ELK_VER", ""),
        "mode": "ELK CLI --classify → inferred direct taxonomy, transitively closed by el_ontology.py; JVM start and parse included",
        "subsumptions": elk_count,
        "classify_s": os.environ["ELK_S"] or None,
        "raw": os.environ["ELK_ROW"],
    }

note = (
    "CANONICAL: dedicated quiet box, one engine active at a time, SAME axioms."
    if canonical else
    "NON-canonical FIRST READ: shared work box (not a dedicated quiet instance). Timings are "
    "directional only — do NOT bake into docs/dashboards. The harness "
    "(scripts/bench/reason-el-same-box.sh) is the durable deliverable; rerun CANONICAL=1 on a "
    "dedicated EC2 box for citable numbers."
)

envelope = {
    "gather": "reason-el-same-box-comparison",
    "wave": "reason-el competitor baseline (sq-hmd7l.8)",
    "canonical": canonical,
    "canonical_note": note,
    "git_commit": os.environ["GIT_COMMIT"],
    "suite": "reason-el-real",
    "ontology": os.environ["ONT"],
    "ontology_url": os.environ["URL"],
    "ontology_nt_sha256": os.environ["NT_SHA"],
    "metric": ("proper named subsumption pairs = complete transitive closure of C ⊑ D over named "
               "classes (C≠D, D≠owl:Thing, both named IRIs); ELK's direct taxonomy is transitively "
               "closed to match sparq's closure count"),
    "oracle_before_timing": {
        "sparq_subsumptions": sparq_count,
        "elk_subsumptions": elk_count,
        "pairs_agree": agree,
        "policy": ("NEITHER engine is ground truth. The pairs of both are compared one by one before "
                   "any timing is trusted; a disagreement (pairs_agree=false) is INVESTIGATED, never "
                   "adjusted. pairs_agree=n/a means a result was missing (engine error/absent)."),
    },
    "engines": engines,
    "env": {
        "host": platform.node(),
        "machine": platform.machine(),
        "os": platform.platform(),
        "timeout_s": int(os.environ["TIMEOUT_S"]),
    },
}
with open(os.environ["OUT"], "w") as fh:
    json.dump(envelope, fh, indent=2)
    fh.write("\n")
print(os.environ["OUT"])
PYEOF
  log "envelope: $OUT"
done

log "done. Gather deps live under /tmp/reason-el-gather + /tmp/elk-cli + /tmp/jena-riot (delete when finished)."
