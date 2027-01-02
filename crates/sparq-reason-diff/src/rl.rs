//! sq-xg6uu — the OWL 2 RL differential harness proper: canonicalizer,
//! documented normalization, golden-vector loader, multiset differ, and the
//! per-case disposition ledger.
//!
//! # Contract
//!
//! Both sides — sparq-reason's closure and the pinned `owlrl` golden vector — are
//! rendered to a **sorted canonical N-Triples multiset** (one triple per line, oxrdf
//! canonical term rendering) and then passed through the SAME [`normalize`] step.
//! The comparison is the multiset symmetric difference. An exact match passes only
//! without a disposition. Otherwise a `PERMANENT` disposition must pin the
//! `oracle-only:` and `sparq-only:` lines with multiplicity to match the observed
//! difference EXACTLY (so a dispositioned case still fails loud the moment the
//! divergence drifts — grows, shrinks, or vanishes).
//!
//! # Normalization (documented, applied to BOTH sides)
//!
//! Normalization filters two kinds of output from both closures, including any
//! matching triples that sparq materializes.
//!
//! 1. **eq-ref reflexivity** — `x owl:sameAs x` for every node in the graph.
//!    Information-free; dropped from both sides.
//! 2. **W3C vocabulary self-description** — triples whose SUBJECT is in the
//!    `rdf:` / `rdfs:` / `xsd:` / `owl:` namespaces (owlrl's built-in datatype and
//!    annotation-property typings plus the `owl:Thing`/`owl:Nothing` scaffolding,
//!    ~100 triples emitted even for an empty input under
//!    `axiomatic_triples=False`). Dropped from both sides, so a divergence there
//!    is invisible; hence the corpus constraint below.
//!
//! Everything else — including entailments ABOUT user terms via W3C-vocabulary
//! predicates/objects (e.g. `ex:C rdfs:subClassOf ex:D`) — is compared verbatim.
//!
//! # Corpus constraints
//!
//! * **No blank nodes.** Canonical multiset comparison across two tool stacks has
//!   no stable bnode labels; [`canonical_lines`] errors on any bnode rather than
//!   guessing an alignment. RDF lists / restrictions in the corpus use NAMED nodes.
//! * **No W3C-vocabulary subjects.** Rule 2 above would mask any divergence about
//!   them, so [`sparq_rl_closure_lines`] errors on a corpus triple whose subject is
//!   in one of [`W3C_VOCAB_PREFIXES`].
//! * Use canonical literal spellings for comparison across implementations.
//!   The harness does not check this. Only canonical nonnegative integers in range
//!   are inlined by the dictionary.

use sparq_core::dict::{is_inline, Dict, Id, TermParts};
use sparq_core::Graph;
use std::path::Path;

/// The four W3C vocabulary namespaces whose SUBJECT-position triples are dropped by
/// [`normalize`] (owlrl's vocabulary self-description block; see the module docs).
pub const W3C_VOCAB_PREFIXES: [&str; 4] = [
    "<http://www.w3.org/1999/02/22-rdf-syntax-ns#",
    "<http://www.w3.org/2000/01/rdf-schema#",
    "<http://www.w3.org/2001/XMLSchema#",
    "<http://www.w3.org/2002/07/owl#",
];

const SAME_AS: &str = "<http://www.w3.org/2002/07/owl#sameAs>";

fn has_blank_node(dict: &Dict, triple: [Id; 3]) -> bool {
    triple.into_iter().any(|id| {
        if is_inline(id) {
            return false;
        }
        match dict.term_parts(id) {
            TermParts::Blank(_) => true,
            TermParts::Triple(inner) => has_blank_node(dict, inner),
            _ => false,
        }
    })
}

/// Renders interned triples as canonical N-Triples lines (oxrdf term rendering,
/// `<s> <p> <o> .`), sorted bytewise, duplicates RETAINED (multiset semantics).
///
/// # Errors
///
/// Rejects any rendered line containing `_:`. This catches blank nodes and also
/// rejects that sequence inside IRIs and literals.
pub fn canonical_lines(dict: &Dict, triples: &[[Id; 3]]) -> Result<Vec<String>, String> {
    let mut lines = Vec::with_capacity(triples.len());
    for &[s, p, o] in triples {
        let line = format!("{} {} {} .", dict.term(s), dict.term(p), dict.term(o));
        if has_blank_node(dict, [s, p, o]) {
            return Err(format!(
                "blank node in triple `{line}` — the reason-diff corpus is bnode-free \
                 by contract (no stable cross-tool bnode alignment); use named nodes"
            ));
        }
        lines.push(line);
    }
    lines.sort_unstable();
    Ok(lines)
}

fn fixture_triple(path: &Path, line: &str) -> Result<String, String> {
    if line.is_empty() {
        return Err(format!("{}: empty triple", path.display()));
    }
    // A blank node label can also occur inside a literal or IRI.
    if line.contains("_:") {
        let (dict, triples) = Graph::parse_to_triples(line, "ntriples")
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if triples.into_iter().any(|t| has_blank_node(&dict, t)) {
            return Err(format!("{}: blank node in triple `{line}`", path.display()));
        }
    }
    Ok(line.to_string())
}

/// The documented two-rule normalization (module docs), applied identically to the
/// golden vector and to sparq's closure. Input need not be sorted; output preserves
/// order (callers pass sorted input).
pub fn normalize(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|l| !is_w3c_vocab_subject(l) && !is_reflexive_same_as(l))
        .cloned()
        .collect()
}

fn is_w3c_vocab_subject(line: &str) -> bool {
    W3C_VOCAB_PREFIXES.iter().any(|p| line.starts_with(p))
}

fn is_reflexive_same_as(line: &str) -> bool {
    // Canonical line shape: `<s> <p> <o> .` — split on the single spaces the
    // renderer emits. IRIs cannot contain unescaped spaces in N-Triples.
    let mut parts = line.splitn(3, ' ');
    let (Some(s), Some(p), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    p == SAME_AS && rest.strip_suffix(" .") == Some(s)
}

/// A loaded golden vector: the pinned capture-tool header plus the RAW (pre-
/// normalization) canonical closure lines.
#[derive(Debug)]
pub struct Golden {
    /// The trimmed text after the required `# tool:` prefix.
    pub tool: String,
    /// Raw closure lines, sorted.
    pub lines: Vec<String>,
}

/// Loads a `bench/reason-diff/rl/<case>.expected` golden vector. `#`-prefixed lines
/// are header/comment; exactly one must be a `# tool:` pin. Triple lines are
/// re-sorted defensively (the differ needs sorted input regardless of how the file
/// was edited).
pub fn load_golden(path: &Path) -> Result<Golden, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut tool = None;
    let mut lines = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# tool:") {
            if tool.is_some() || rest.trim().is_empty() {
                return Err(format!(
                    "{}: expected one nonempty `# tool:` header",
                    path.display()
                ));
            }
            tool = Some(rest.trim().to_string());
        }
        if line.starts_with('#') {
            continue;
        }
        lines.push(fixture_triple(path, line)?);
    }
    let tool = tool.ok_or_else(|| {
        format!(
            "{}: missing `# tool:` header — every golden vector must pin the \
             external-oracle version it was captured with",
            path.display()
        )
    })?;
    lines.sort_unstable();
    Ok(Golden { tool, lines })
}

/// An explicit PERMANENT divergence disposition for one case (the sq-pbz04.1 ledger
/// precedent): a written reason plus the EXACT pinned symmetric difference.
#[derive(Debug, PartialEq, Eq)]
pub struct Disposition {
    /// The written reason (required, non-empty).
    pub reason: String,
    /// Triples entailed by the oracle but not by sparq (sorted).
    pub oracle_only: Vec<String>,
    /// Triples entailed by sparq but not by the oracle (sorted).
    pub sparq_only: Vec<String>,
}

/// Loads a `bench/reason-diff/rl/<case>.disposition` ledger entry. Format (line
/// oriented, `#` comments allowed):
///
/// ```text
/// disposition: PERMANENT
/// reason: <one line, required>
/// oracle-only: <canonical N-Triples line>
/// sparq-only: <canonical N-Triples line>
/// ```
///
/// # Errors
///
/// Returns an error for unreadable input, unknown lines, a final disposition other than
/// `PERMANENT`, a missing or empty final reason, or no difference entries.
pub fn load_disposition(path: &Path) -> Result<Disposition, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (mut kind, mut reason) = (None, None);
    let (mut oracle_only, mut sparq_only) = (Vec::new(), Vec::new());
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(v) = line.strip_prefix("disposition:") {
            if kind.is_some() {
                return Err(format!("{}: duplicate `disposition:`", path.display()));
            }
            kind = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("reason:") {
            if reason.is_some() {
                return Err(format!("{}: duplicate `reason:`", path.display()));
            }
            reason = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("oracle-only:") {
            oracle_only.push(fixture_triple(path, v.trim())?);
        } else if let Some(v) = line.strip_prefix("sparq-only:") {
            sparq_only.push(fixture_triple(path, v.trim())?);
        } else {
            return Err(format!("{}: unrecognized line `{line}`", path.display()));
        }
    }
    match kind.as_deref() {
        Some("PERMANENT") => {}
        other => {
            return Err(format!(
                "{}: `disposition:` must be exactly `PERMANENT` (got {other:?}) — \
                 anything fixable belongs in a bead, not the ledger",
                path.display()
            ));
        }
    }
    let reason = reason.filter(|r| !r.is_empty()).ok_or_else(|| {
        format!(
            "{}: a PERMANENT disposition requires a non-empty `reason:`",
            path.display()
        )
    })?;
    if oracle_only.is_empty() && sparq_only.is_empty() {
        return Err(format!(
            "{}: a disposition must pin at least one divergent triple",
            path.display()
        ));
    }
    oracle_only.sort_unstable();
    sparq_only.sort_unstable();
    Ok(Disposition {
        reason,
        oracle_only,
        sparq_only,
    })
}

/// Multiset symmetric difference of two SORTED line vectors: returns
/// `(golden_only, ours_only)`, each with multiplicity.
pub fn diff_multisets(golden: &[String], ours: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut g_only, mut o_only) = (Vec::new(), Vec::new());
    let (mut i, mut j) = (0, 0);
    while i < golden.len() && j < ours.len() {
        match golden[i].cmp(&ours[j]) {
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                g_only.push(golden[i].clone());
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                o_only.push(ours[j].clone());
                j += 1;
            }
        }
    }
    g_only.extend_from_slice(&golden[i..]);
    o_only.extend_from_slice(&ours[j..]);
    (g_only, o_only)
}

/// Parses one corpus `.nt` document, materializes sparq-reason's OWL 2 RL closure
/// via the PUBLIC `materialize` entry point, and returns the normalized canonical
/// line multiset. Returns an error for invalid input, a W3C vocabulary subject in the
/// input or a rendered line containing `_:`, as checked by [`canonical_lines`].
pub fn sparq_rl_closure_lines(nt_text: &str) -> Result<Vec<String>, String> {
    let (mut dict, mut triples) = Graph::parse_to_triples(nt_text, "ntriples")?;
    if let Some(line) = canonical_lines(&dict, &triples)?
        .iter()
        .find(|l| is_w3c_vocab_subject(l))
    {
        return Err(format!(
            "corpus triple `{line}` has a W3C-vocabulary subject — normalization drops \
             such triples from both sides, so a divergence there would be masked"
        ));
    }
    sparq_reason::materialize(sparq_reason::Profile::OwlRl, &mut dict, &mut triples);
    Ok(normalize(&canonical_lines(&dict, &triples)?))
}

/// One case's differential outcome (pre-judgment): the observed normalized
/// symmetric difference plus the ledger entry, if any.
pub struct CaseOutcome {
    pub name: String,
    pub tool: String,
    pub oracle_only: Vec<String>,
    pub sparq_only: Vec<String>,
    pub disposition: Option<Disposition>,
}

/// Runs one case using sorted `golden.lines`. Returns the normalized multiset
/// difference or a closure error. Call [`judge`] separately to check the disposition.
pub fn run_case(
    name: &str,
    nt_text: &str,
    golden: &Golden,
    disposition: Option<Disposition>,
) -> Result<CaseOutcome, String> {
    let ours = sparq_rl_closure_lines(nt_text).map_err(|e| format!("{name}: {e}"))?;
    let golden_norm = normalize(&golden.lines);
    let (oracle_only, sparq_only) = diff_multisets(&golden_norm, &ours);
    Ok(CaseOutcome {
        name: name.to_string(),
        tool: golden.tool.clone(),
        oracle_only,
        sparq_only,
        disposition,
    })
}

/// The fail-loud judgment (the bead's INVARIANT): a case passes iff it MATCHES the
/// pinned oracle, or its divergence equals its PERMANENT disposition EXACTLY. A
/// stale disposition (case now matches, or the divergence drifted) also fails —
/// the ledger can never rot silently.
pub fn judge(outcome: &CaseOutcome) -> Result<String, String> {
    let diverged = !outcome.oracle_only.is_empty() || !outcome.sparq_only.is_empty();
    match (&outcome.disposition, diverged) {
        (None, false) => Ok(format!("MATCH ({})", outcome.tool)),
        (None, true) => Err(format!(
            "UNdispositioned divergence vs {}:\n{}",
            outcome.tool,
            render_diff(&outcome.oracle_only, &outcome.sparq_only),
        )),
        (Some(d), false) => Err(format!(
            "stale disposition (`{}`): the case now MATCHES the oracle — delete the \
             .disposition file",
            d.reason
        )),
        (Some(d), true) => {
            if d.oracle_only == outcome.oracle_only && d.sparq_only == outcome.sparq_only {
                Ok(format!("PERMANENT divergence, dispositioned: {}", d.reason))
            } else {
                Err(format!(
                    "divergence drifted from its disposition (`{}`).\nobserved:\n{}\npinned:\n{}",
                    d.reason,
                    render_diff(&outcome.oracle_only, &outcome.sparq_only),
                    render_diff(&d.oracle_only, &d.sparq_only),
                ))
            }
        }
    }
}

fn render_diff(oracle_only: &[String], sparq_only: &[String]) -> String {
    let mut s = String::new();
    for l in oracle_only {
        s.push_str("  oracle-only: ");
        s.push_str(l);
        s.push('\n');
    }
    for l in sparq_only {
        s.push_str("  sparq-only: ");
        s.push_str(l);
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn canonical_lines_renders_sorted_and_rejects_bnodes() {
        let (mut dict, _) = Graph::parse_to_triples("", "ntriples").unwrap();
        let a = dict.intern_iri("http://ex.org/a");
        let b = dict.intern_iri("http://ex.org/b");
        let p = dict.intern_iri("http://ex.org/p");
        let lines = canonical_lines(&dict, &[[b, p, a], [a, p, b]]).unwrap();
        assert_eq!(
            lines,
            v(&[
                "<http://ex.org/a> <http://ex.org/p> <http://ex.org/b> .",
                "<http://ex.org/b> <http://ex.org/p> <http://ex.org/a> .",
            ])
        );
        let bn = dict.intern_blank("x1");
        let err = canonical_lines(&dict, &[[bn, p, a]]).unwrap_err();
        assert!(err.contains("blank node"), "got: {err}");
    }

    #[test]
    fn normalize_drops_exactly_the_two_documented_classes() {
        let input = v(&[
            // kept: user triple, W3C vocab in PREDICATE/OBJECT position only.
            "<http://ex.org/C> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://ex.org/D> .",
            // kept: non-reflexive sameAs.
            "<http://ex.org/a> <http://www.w3.org/2002/07/owl#sameAs> <http://ex.org/b> .",
            // dropped: eq-ref reflexivity.
            "<http://ex.org/a> <http://www.w3.org/2002/07/owl#sameAs> <http://ex.org/a> .",
            // dropped: W3C vocabulary subject (owlrl system block).
            "<http://www.w3.org/2001/XMLSchema#string> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2000/01/rdf-schema#Datatype> .",
            "<http://www.w3.org/2002/07/owl#Thing> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .",
        ]);
        assert_eq!(normalize(&input), v(&[&input[0], &input[1]]));
    }

    #[test]
    fn corpus_with_a_w3c_vocab_subject_is_rejected() {
        let ok = "<http://ex.org/C> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://www.w3.org/2002/07/owl#Thing> .\n";
        assert!(sparq_rl_closure_lines(ok).is_ok());
        for prefix in W3C_VOCAB_PREFIXES {
            let bad = format!("{ok}{prefix}x> <http://ex.org/p> <http://ex.org/o> .\n");
            let err = sparq_rl_closure_lines(&bad).unwrap_err();
            assert!(err.contains("W3C-vocabulary subject"), "got: {err}");
        }
    }

    #[test]
    fn reflexive_same_as_needs_exact_subject_object_equality() {
        // Prefix-shadowing subject/object must NOT be treated as reflexive.
        let l = "<http://ex.org/a> <http://www.w3.org/2002/07/owl#sameAs> <http://ex.org/aa> ."
            .to_string();
        assert_eq!(normalize(std::slice::from_ref(&l)), vec![l]);
    }

    #[test]
    fn diff_multisets_reports_both_sides_with_multiplicity() {
        let golden = v(&["a", "b", "b", "c"]);
        let ours = v(&["b", "c", "c", "d"]);
        let (g_only, o_only) = diff_multisets(&golden, &ours);
        assert_eq!(g_only, v(&["a", "b"]));
        assert_eq!(o_only, v(&["c", "d"]));
        let (e1, e2) = diff_multisets(&golden, &golden);
        assert!(e1.is_empty() && e2.is_empty());
    }

    // sq-kcld6 — swapping inputs swaps the multiset-diff halves.
    #[test]
    fn diff_multisets_is_antisymmetric_under_argument_swap() {
        let a = v(&[
            "<http://example.com/a> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/b> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/b> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/d> <http://example.com/p> <http://example.com/o> .",
        ]);
        let b = v(&[
            "<http://example.com/b> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/c> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/d> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/e> <http://example.com/p> <http://example.com/o> .",
            "<http://example.com/e> <http://example.com/p> <http://example.com/o> .",
        ]);

        let forward = diff_multisets(&a, &b);
        let reverse = diff_multisets(&b, &a);

        assert!(!forward.0.is_empty() && !forward.1.is_empty());
        assert_eq!(forward, (reverse.1, reverse.0));
    }

    #[test]
    fn judge_matrix_is_fail_loud() {
        let base = |oracle_only: &[&str], disposition: Option<Disposition>| CaseOutcome {
            name: "t".into(),
            tool: "owlrl==7.6.2".into(),
            oracle_only: v(oracle_only),
            sparq_only: vec![],
            disposition,
        };
        let disp = |oracle_only: &[&str]| Disposition {
            reason: "beyond sparq's RL subset".into(),
            oracle_only: v(oracle_only),
            sparq_only: vec![],
        };
        // clean match
        assert!(judge(&base(&[], None)).is_ok());
        // undispositioned divergence fails
        assert!(judge(&base(&["x"], None))
            .unwrap_err()
            .contains("UNdispositioned"));
        // exactly-pinned divergence passes, carrying the written reason
        assert!(judge(&base(&["x"], Some(disp(&["x"]))))
            .unwrap()
            .contains("beyond sparq's RL subset"));
        // drifted divergence fails
        assert!(judge(&base(&["x", "y"], Some(disp(&["x"]))))
            .unwrap_err()
            .contains("drifted"));
        // stale disposition (now matching) fails
        assert!(judge(&base(&[], Some(disp(&["x"]))))
            .unwrap_err()
            .contains("stale disposition"));
    }

    #[test]
    fn golden_loader_requires_tool_pin() {
        let dir = std::env::temp_dir().join("sparq-reason-diff-golden-test");
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.expected");
        std::fs::write(&good, "# tool: owlrl==7.6.2\n# case: x.nt\nb .\na .\n").unwrap();
        let g = load_golden(&good).unwrap();
        assert_eq!(g.tool, "owlrl==7.6.2");
        assert_eq!(g.lines, v(&["a .", "b ."])); // re-sorted
        let bad = dir.join("bad.expected");
        std::fs::write(&bad, "a .\n").unwrap();
        assert!(load_golden(&bad).unwrap_err().contains("# tool:"));
    }

    #[test]
    fn disposition_loader_rejects_non_permanent_empty_or_unreasoned() {
        let dir = std::env::temp_dir().join("sparq-reason-diff-disp-test");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let ok = load_disposition(&write(
            "ok.disposition",
            "# ledger entry\ndisposition: PERMANENT\nreason: r\noracle-only: t .\n",
        ))
        .unwrap();
        assert_eq!(ok.reason, "r");
        assert_eq!(ok.oracle_only, v(&["t ."]));
        assert!(load_disposition(&write(
            "k.disposition",
            "disposition: TEMP\nreason: r\noracle-only: t .\n"
        ))
        .unwrap_err()
        .contains("PERMANENT"));
        assert!(load_disposition(&write(
            "r.disposition",
            "disposition: PERMANENT\noracle-only: t .\n"
        ))
        .unwrap_err()
        .contains("reason"));
        assert!(load_disposition(&write(
            "e.disposition",
            "disposition: PERMANENT\nreason: r\n"
        ))
        .unwrap_err()
        .contains("at least one divergent triple"));
        assert!(load_disposition(&write(
            "u.disposition",
            "disposition: PERMANENT\nreason: r\nnonsense\n"
        ))
        .unwrap_err()
        .contains("unrecognized"));
    }

    #[test]
    fn sparq_rl_closure_smoke_symmetric_property() {
        // prp-symp end to end through the PUBLIC materialize entry point.
        let nt = "<http://ex.org/knows> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#SymmetricProperty> .\n\
                  <http://ex.org/a> <http://ex.org/knows> <http://ex.org/b> .\n";
        let lines = sparq_rl_closure_lines(nt).unwrap();
        assert!(lines
            .contains(&"<http://ex.org/b> <http://ex.org/knows> <http://ex.org/a> .".to_string()));
    }
}
