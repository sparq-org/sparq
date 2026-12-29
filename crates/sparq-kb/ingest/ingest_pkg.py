#!/usr/bin/env python3
# ingest_pkg.py — the Phase-1 PKG ingestion pipeline (structured-parse).
#
# [OPUS-4.8] sq-2m6zm.2 (epic sq-2m6zm); design record
# research/dogfooding-sparq-knowledge-graph.md §6 Phase 1 (PR #1063). 🤖 SPARQ agent.
# Written while Fable unavailable; flag for re-review when Fable returns.
#
# EXTRACTION METHOD = STRUCTURED-PARSE (deterministic, not LLM):
#   - .beads/issues.jsonl -> pkg:Task triples. A MECHANICAL projection of the bd
#     model (status / issue_type / priority / labels / typed dependency edges /
#     parent-child / discovered-from / related), reusing bd's audit trail unchanged.
#     bd remains the source-of-record; the PKG MIRRORS it as a read-model (design §4).
#   - skills/*/SKILL.md YAML front-matter -> pkg:Source + pkg:Technique triples. A
#     deterministic parse of the `name:` + `description:` front-matter fields of the
#     heaviest skill surfaces (the highest read-frequency surface docs).
#   - `--tree`: every skill, research record, crate and conformance floor of the current
#     tree, by the readers in tree_readers.py. That part is not committed.
#
# The hand-authored AGENTS.md Findings live in agents-findings.ttl (the high-accuracy
# tier); this script concatenates that file into the ingested graph verbatim.
#
# BOTH DIRECTIONS: for each dependency the script writes `a pkg:dependsOn b` and its OWL
# inverse `b pkg:blockedBy a`. The validator does no inference, so it only sees what is
# written.
#
# GUARDRAIL HONESTY: the bd backlog contains stale dependency edges (a CLOSED task
# that still blocks an OPEN one) — exactly the bug the design cites. The SHACL TaskShape
# stale-edge constraint fires on them. So the conforming ingest EXCLUDES them and the
# script REPORTS their count to stderr (and writes them to a sidecar) — that is the
# guardrail working, and it keeps the ingest at 0 SHACL violations. The excluded
# edges are real cleanup work (beaded), not silently dropped.
#
# Usage:
#   python3 crates/sparq-kb/ingest/ingest_pkg.py \
#       --beads .beads/issues.jsonl --skills-dir skills \
#       --out crates/sparq-kb/ingest/pkg-instances.ttl
#   python3 crates/sparq-kb/ingest/ingest_pkg.py --tree      # needs Python 3.11 or later
# Run from the repo root.

import argparse
import json
import os
import re
import sys

# The deterministic YAML-LD authoring compiler (FO-bridge Phase 4, sq-mztg8.2). The
# write-path Findings tier is now AUTHORED in agents-findings.yaml.ld and compiled here
# (replacing the raw-Turtle agents-findings.ttl tier) — see yamlld_compile.py.
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import tree_readers  # noqa: E402
from tree_readers import parse_frontmatter  # noqa: E402
from yamlld_compile import _esc as esc, compile_yaml_ld, measurement  # noqa: E402

PKG = "https://sparq.dev/ns/pkg#"
KB = "https://sparq.dev/ns/pkg/kb#"
# [SONNET-4.6] sq-tzars.7: the HAND-AUTHORED tier named-graph IRI (byte-pinned in Rust as
# crates/sparq-kb/src/vocab.rs::TIER_HAND_AUTHORED_GRAPH). This script's output IS the
# hand-authored tier, so it stamps that graph IRI so a tier-aware loader/exporter
# (sq-tzars.8) can keep the hand-authored tier queryable-apart from the machine tier.
TIER_HAND_AUTHORED_GRAPH = "https://sparq.dev/ns/pkg/graph#hand-authored"

# [OPUS-4.8] sq-2m6zm.5 (bd-bridge eval). A `research/<doc>.md` reference inside a
# bead's `design` / `description` is the bd `--spec-id` style knowledge link. Project
# it as `pkg:Task dcterms:relation kb:doc-<doc>` + mint the research doc as a
# pkg:Source. This materialises the design's KILLER cross-link — the knowledge<->task
# JOIN that bd CANNOT express (bd has no model of the research corpus). The match is
# deterministic (a regex over the structured fields), not LLM-extracted.
RESEARCH_DOC_RE = re.compile(r"research/([a-z0-9][a-z0-9-]*\.md)")


def research_doc_iri(doc: str) -> str:
    # doc is e.g. "structure-aware-vectorisation.md"; strip the .md for the local part.
    stem = doc[:-3] if doc.endswith(".md") else doc
    return "kb:doc-research-" + stem.replace(".", "_")

# bd status -> pkg status individual (the SHACL TaskShape enum).
STATUS = {
    "open": "pkg:Open",
    "in_progress": "pkg:InProgress",
    "blocked": "pkg:Blocked",
    "deferred": "pkg:Deferred",
    "closed": "pkg:Closed",
}
# bd issue_type -> pkg issue-type individual. "task" is the DEFAULT (no pkg:issueType
# triple) because pkg:Task names the CLASS (ontology note in pkg.ttl).
ISSUE_TYPE = {
    "bug": "pkg:Bug",
    "feature": "pkg:Feature",
    "chore": "pkg:Chore",
    "decision": "pkg:Decision",
    "milestone": "pkg:Milestone",
    "spike": "pkg:Spike",
    "epic": "pkg:Epic",
    "task": None,
}

# The heaviest / highest-read-frequency skill surfaces to ingest the front-matter of.
# These five stay committed because the tasks of bench/fo-km name them. `--tree` describes
# every skill, and its text wins over theirs when the query tool loads both.
HEAD_SKILLS = [
    "http-server",
    "vector-search",
    "sparql-query",
    "shacl-validation",
    "genai-retrieval",
]

PREFIXES = """\
@prefix pkg:     <https://sparq.dev/ns/pkg#> .
@prefix prov:    <http://www.w3.org/ns/prov#> .
@prefix skos:    <http://www.w3.org/2004/02/skos/core#> .
@prefix dcterms: <http://purl.org/dc/terms/> .
@prefix dqv:     <http://www.w3.org/ns/dqv#> .
@prefix fabio:   <http://purl.org/spar/fabio/> .
@prefix schema:  <http://schema.org/> .
@prefix rdfs:    <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd:     <http://www.w3.org/2001/XMLSchema#> .
@prefix kb:      <https://sparq.dev/ns/pkg/kb#> .
"""


def task_iri(bead_id: str) -> str:
    # bd ids contain '.' (e.g. sq-2m6zm.2); a '.' is legal in a Turtle PNAME local
    # part only mid-token, so encode it to keep IRIs robust across parsers.
    return "kb:task-" + bead_id.replace(".", "_")


def project_beads(path):
    """Mechanical projection of .beads/issues.jsonl -> Task TTL lines.

    Returns (lines, stats). Stale closed->open dependency edges are EXCLUDED from the
    conforming ingest and counted; their detail is returned in stats["stale"].
    """
    issues = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            o = json.loads(line)
            if o.get("_type") == "issue":
                issues[o["id"]] = o

    # bd's 'blocks' and 'blocked-by' rows both say "issue_id waits on depends_on_id"
    # (design §2.2). An edge is stale when the blocker is closed and the waiting task is not.
    lines = []
    stale = []  # (a_dependsOn_b) edges that are stale: b closed, a not closed
    depends_on = {i: [] for i in issues}
    blocked_by = {i: [] for i in issues}  # the inverse: the tasks that wait on this one
    for _, o in sorted(issues.items()):
        for d in o.get("dependencies", []) or []:
            a, b = d.get("issue_id"), d.get("depends_on_id")
            if d.get("type") not in ("blocks", "blocked-by") or a not in issues or b not in issues:
                continue
            if b in depends_on[a] or (a, b) in stale:
                continue  # the same edge, recorded twice
            if issues[b].get("status") == "closed" and issues[a].get("status") != "closed":
                stale.append((a, b))
                continue
            depends_on[a].append(b)
            blocked_by[b].append(a)
    research_docs = {}  # doc -> count of beads linking it (drives the pkg:Source mint)
    spec_links = 0  # total pkg:Task -> research-doc edges emitted
    for bead_id, o in sorted(issues.items()):
        iri = task_iri(bead_id)
        lines.append(f"\n{iri} a pkg:Task ;")
        title = esc(o.get("title", bead_id))
        lines.append(f'  dcterms:title "{title}" ;')
        lines.append(f'  dcterms:identifier "{esc(bead_id)}" ;')
        st = STATUS.get(o.get("status"), "pkg:Open")
        lines.append(f"  pkg:status {st} ;")
        it = ISSUE_TYPE.get(o.get("issue_type"))
        if it:
            lines.append(f"  pkg:issueType {it} ;")
        prio = o.get("priority")
        if isinstance(prio, int) and 0 <= prio <= 4:
            lines.append(f"  pkg:priority {prio} ;")
        for lbl in o.get("labels", []) or []:
            lines.append(f'  pkg:label "{esc(lbl)}" ;')
        lines.extend(f"  pkg:dependsOn {task_iri(b)} ;" for b in depends_on[bead_id])
        lines.extend(f"  pkg:blockedBy {task_iri(a)} ;" for a in blocked_by[bead_id])
        # the other typed edges
        for d in o.get("dependencies", []) or []:
            dtype = d.get("type")
            a = d.get("issue_id")
            b = d.get("depends_on_id")
            if a not in issues or b not in issues:
                continue  # dangling endpoint — skip (would be a SHACL/closure miss)
            b_iri = task_iri(b)
            if dtype in ("parent-child", "parent"):
                # child (a) isPartOf parent (b); §4.1 umbrella detection uses this.
                lines.append(f"  dcterms:isPartOf {b_iri} ;")
            elif dtype == "discovered-from":
                lines.append(f"  pkg:discoveredFrom {b_iri} ;")
            elif dtype == "related":
                lines.append(f"  skos:related {b_iri} ;")
        # The research-doc spec link (the knowledge<->task JOIN). A research/<doc>.md
        # named in the bead's structured design/description fields becomes a
        # dcterms:relation edge to the minted research-doc Source. Deterministic regex,
        # NOT LLM extraction.
        blob = (o.get("design") or "") + " " + (o.get("description") or "")
        docs = sorted(set(RESEARCH_DOC_RE.findall(blob)))
        for doc in docs:
            lines.append(f"  dcterms:relation {research_doc_iri(doc)} ;")
            research_docs[doc] = research_docs.get(doc, 0) + 1
            spec_links += 1
        # close the statement: replace the trailing ' ;' of the last line with ' .'
        lines[-1] = lines[-1].rstrip()[:-1] + "."

    # Mint each referenced research doc as a pkg:Source (so the cross-link query joins
    # tasks <-> a typed source node, not a bare IRI). SourceShape requires a title +
    # an explored-status, so emit both. confidence reflects that these are the project's
    # OWN design records (high reliability); explored-status defaults to Explored.
    if research_docs:
        lines.append("\n\n# === Research-doc Sources (bd spec-link targets; sq-2m6zm.5) ===\n")
    for doc in sorted(research_docs):
        diri = research_doc_iri(doc)
        title = f"research/{doc} — sparq design record"
        lines.append(f"\n{diri} a pkg:Source , pkg:Document , fabio:Expression ;")
        lines.append(f'  dcterms:title "{esc(title)}" ;')
        lines.append(f'  dcterms:identifier "research/{doc}" ;')
        lines.append(f'  dcterms:format "text/markdown" ;')
        lines.append(f"  pkg:exploredStatus pkg:Explored ;")
        lines.append(f"  pkg:followUpPriority 2 ;")
        lines.append(f"  pkg:confidence 0.9 ;")
        lines.extend(measurement(diri, "pkg:SourceReliabilityMeasurement", "0.9"))

    stats = {
        "tasks": len(issues),
        "deps_emitted": sum(map(len, depends_on.values())),
        "stale_excluded": len(stale),
        "stale": stale,
        "research_docs": len(research_docs),
        "spec_links": spec_links,
    }
    return lines, stats


def project_skills(skills_dir):
    """Structured-parse the head skills' front-matter -> Source + Technique TTL."""
    lines = []
    count = 0
    for name in HEAD_SKILLS:
        path = os.path.join(skills_dir, name, "SKILL.md")
        if not os.path.exists(path):
            print(f"  [skip] {path} (absent)", file=sys.stderr)
            continue
        with open(path, encoding="utf-8") as f:
            fm = parse_frontmatter(f.read())
        if not fm or "description" not in fm:
            print(f"  [skip] {path} (no front-matter)", file=sys.stderr)
            continue
        sname = fm.get("name", name)
        desc = fm["description"]
        # A short title (>=4 chars for SourceShape) + the full description as abstract.
        title = tree_readers.skill_title(sname)
        src = f"kb:skill-{sname}"
        tech = f"kb:surface-{sname}"
        lines.append(f"\n{src} a pkg:Source , pkg:Document , fabio:Expression ;")
        lines.append(f'  dcterms:title "{esc(title)}" ;')
        lines.append(f'  dcterms:identifier "skills/{sname}/SKILL.md" ;')
        lines.append(f'  dcterms:format "text/markdown" ;')
        lines.append(f'  dcterms:abstract "{esc(desc)[:900]}" ;')
        lines.append(f"  pkg:exploredStatus pkg:Explored ;")
        lines.append(f"  pkg:followUpPriority 1 ;")
        lines.append(f"  pkg:confidence 0.9 ;")
        lines.append(f"  dcterms:subject {tech} ;")
        lines.extend(measurement(src, "pkg:SourceReliabilityMeasurement", "0.9"))
        # The surface the skill documents, as a pkg:Technique (skos:Concept).
        lines.append(f"\n{tech} a pkg:Technique ;")
        lines.append(f'  skos:prefLabel "{esc(sname)} surface"@en-GB ;')
        lines.append(f'  rdfs:comment "{esc(desc)[:300]}" ;')
        lines.append(f"  dcterms:isReferencedBy {src} .")
        count += 1
    return lines, {"skills": count}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--tree", action="store_true",
                    help="describe the current tree instead: every skill, research record, "
                         f"crate and conformance floor, to {tree_readers.TREE_GRAPH}")
    ap.add_argument("--root", default=os.path.join(os.path.dirname(__file__), "..", "..", ".."),
                    help="with --tree: the repository to read (default: this one)")
    ap.add_argument("--beads")
    ap.add_argument("--skills-dir")
    ap.add_argument("--findings", default=None,
                    help="LEGACY: a pre-rendered findings .ttl to append verbatim "
                         "(the raw-Turtle tier; superseded by --findings-yamlld)")
    ap.add_argument("--findings-yamlld", default=None,
                    help="the WRITE-PATH authoring source (a *.yaml.ld Findings doc, "
                         "FO-bridge Phase 4 sq-mztg8.2): deterministically COMPILED to "
                         "the schema.org-typed PKG Turtle and appended. An ambiguous "
                         "concept token fails the compile (reds the ingest).")
    ap.add_argument("--out")
    args = ap.parse_args()
    if args.tree:
        return tree_readers.run(os.path.abspath(args.root), args.out)
    if not (args.beads and args.skills_dir and args.out):
        ap.error("--beads, --skills-dir and --out are required without --tree")

    header = (
        "# pkg-instances.ttl — the Phase-1 ingested PKG graph (GENERATED by\n"
        "# crates/sparq-kb/ingest/ingest_pkg.py; do not hand-edit).\n"
        "# [OPUS-4.8] sq-2m6zm.2 (epic sq-2m6zm). 🤖 SPARQ agent — PKG ingestion PoC.\n"
        "# Structured-parse of .beads/issues.jsonl (-> pkg:Task) + heaviest skills'\n"
        "# front-matter (-> pkg:Source/pkg:Technique). The AGENTS.md Findings tier is\n"
        "# AUTHORED in ingest/agents-findings.yaml.ld and deterministically COMPILED by\n"
        "# yamlld_compile.py (FO-bridge Phase 4, sq-mztg8.2). Conforms to pkg.shapes.ttl\n"
        "# (0 violations); the bd backlog's stale closed->open edges are EXCLUDED (see\n"
        "# the script header + the SHACL honesty report).\n\n"
    )

    # [SONNET-4.6] sq-tzars.7: stamp this output as the HAND-AUTHORED tier. The stamp is a
    # single untyped node (no rdf:type), so it is not targeted by any SHACL shape and does
    # not affect the 0-violation conformance; it names the tier so downstream tooling can
    # keep the tiers queryable-apart (per-tier ARTIFACTS, not in-store named graphs).
    tier_stamp = (
        "\n# === Tier stamp (sq-tzars.7): this graph IS the hand-authored tier ===\n"
        f"<{TIER_HAND_AUTHORED_GRAPH}> rdfs:label "
        '"hand-authored tier -- the human-curated PKG (ingest_pkg.py projector output)"@en .\n'
    )
    parts = [header, PREFIXES, tier_stamp, "\n# === Tasks (mechanical bd projection) ===\n"]
    bead_lines, bstats = project_beads(args.beads)
    parts.extend(bead_lines)
    parts.append("\n\n# === Sources + Techniques (skills front-matter parse) ===\n")
    skill_lines, sstats = project_skills(args.skills_dir)
    parts.extend(skill_lines)

    out_text = "\n".join(parts) + "\n"
    findings_n = 0
    # WRITE-PATH (preferred): compile the YAML-LD authoring source deterministically.
    # An ambiguous/unresolvable concept token raises CompileError -> the ingest reds,
    # which is the fail-closed contract (never a silent wrong IRI). The compiled tier
    # carries its OWN @prefix header (it is a standalone Turtle document), and the PKG
    # loader parses documents independently, so prefix scope does not leak.
    if args.findings_yamlld:
        with open(args.findings_yamlld, encoding="utf-8") as f:
            compiled = compile_yaml_ld(f.read())
        out_text += (
            "\n# === Findings (COMPILED from agents-findings.yaml.ld; "
            "FO-bridge Phase 4) ===\n" + compiled
        )
        findings_n = compiled.count("a pkg:Finding")
    # LEGACY: a pre-rendered findings .ttl appended verbatim (the old raw-Turtle tier).
    elif args.findings:
        with open(args.findings, encoding="utf-8") as f:
            blob = f.read()
            out_text += (
                "\n# === Findings (pre-rendered .ttl; appended verbatim) ===\n" + blob
            )
            findings_n = blob.count("a pkg:Finding")

    with open(args.out, "w", encoding="utf-8") as f:
        f.write(out_text)

    # Sidecar: the excluded stale edges (real cleanup work, not silently dropped).
    sidecar = args.out + ".stale-edges.tsv"
    with open(sidecar, "w", encoding="utf-8") as f:
        f.write("# stale dependency edges EXCLUDED from the conforming ingest\n")
        f.write("# (a depends_on b, but b is CLOSED while a is not) — guardrail-caught\n")
        f.write("dependent\tclosed_blocker\n")
        for a, b in bstats["stale"]:
            f.write(f"{a}\t{b}\n")

    print(
        f"[ingest] tasks={bstats['tasks']} deps_emitted={bstats['deps_emitted']} "
        f"stale_excluded={bstats['stale_excluded']} "
        f"research_docs={bstats['research_docs']} spec_links={bstats['spec_links']} "
        f"skills={sstats['skills']} findings={findings_n} -> {args.out}",
        file=sys.stderr,
    )
    print(f"[ingest] stale-edge sidecar -> {sidecar}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
