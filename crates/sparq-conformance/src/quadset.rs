//! (sq-tonhr.2) QUAD-SET plumbing shared by the W3C line-syntax suites
//! (`line_syntax`) and the parser differential harness (`differential`): render parsed
//! quads to a comparable string form, extract the quad set of a loaded
//! [`sparq_core::Graph`] dataset, and compare two quad sets for identity under a
//! blank-node bijection (the outcome-SET identity the epic's zero-regression guarantee
//! is stated in — never line-by-line, since blank-node labels differ across parsers and
//! across chunked/serial runs of the SAME parser).

use oxrdf::{GraphName, NamedOrBlankNode, Quad, Term};
use rustc_hash::FxHashMap;

/// Render an oxrdf term in its N-Triples `Display` form — the SAME shape
/// `sparq_core::Dict::term(id).to_string()` produces, so the two sides of a
/// differential compare directly (mirrors `turtle_suite::term_to_string`).
pub fn term_str(t: &Term) -> String {
    match t {
        Term::NamedNode(n) => format!("<{}>", n.as_str()),
        Term::BlankNode(b) => format!("_:{}", b.as_str()),
        other => other.to_string(),
    }
}

fn nob_str(n: &NamedOrBlankNode) -> String {
    match n {
        NamedOrBlankNode::NamedNode(n) => format!("<{}>", n.as_str()),
        NamedOrBlankNode::BlankNode(b) => format!("_:{}", b.as_str()),
    }
}

/// Render an oxrdf quad as `[s, p, o, g]` strings; the default graph is the empty
/// string (a graph name is otherwise `<iri>` or `_:label`).
pub fn quad_strings(q: &Quad) -> [String; 4] {
    let g = match &q.graph_name {
        GraphName::DefaultGraph => String::new(),
        GraphName::NamedNode(n) => format!("<{}>", n.as_str()),
        GraphName::BlankNode(b) => format!("_:{}", b.as_str()),
    };
    [
        nob_str(&q.subject),
        format!("<{}>", q.predicate.as_str()),
        term_str(&q.object),
        g,
    ]
}

/// Extract the full quad set of a loaded dataset [`sparq_core::Graph`]: the default
/// graph's triples with graph name `""` plus every named graph's triples under its
/// rendered name — the sparq side of a candidate-vs-incumbent quad-set differential.
pub fn dataset_quads(g: &sparq_core::Graph) -> Vec<[String; 4]> {
    let mut out = Vec::new();
    let mut push_graph = |sub: &sparq_core::Graph, gname: &str| {
        for [s, p, o] in sub.iter_ids() {
            out.push([
                sub.dict().term(s).to_string(),
                sub.dict().term(p).to_string(),
                sub.dict().term(o).to_string(),
                gname.to_string(),
            ]);
        }
    };
    push_graph(g, "");
    g.for_named_graphs_with_prefix("", |name, sub| {
        push_graph(sub, &term_str(name));
    });
    out
}

/// Result of a quad-set comparison.
#[derive(Debug, PartialEq, Eq)]
pub enum SetCompare {
    /// Identical as sets under one blank-node bijection.
    Equal,
    /// Provably different. Carries a bounded sample of each side's unmatched quads
    /// (after the exact-string set diff — the human-readable divergence witness).
    Different {
        /// Quads (rendered) present on side A but not matched on side B.
        only_a: Vec<[String; 4]>,
        /// Quads (rendered) present on side B but not matched on side A.
        only_b: Vec<[String; 4]>,
    },
    /// The blank-node isomorphism search exhausted its step budget — neither equality
    /// nor difference is PROVEN. Reported separately, never counted as agreement or
    /// divergence (honesty over convenience).
    Unverified,
}

/// Compare two quad SETS for identity under a blank-node bijection.
///
/// SET semantics, not multiset: an RDF graph/dataset is a SET of triples/quads
/// (duplicate statements in a document denote the same quad), and sparq's `Graph`
/// stores a set while a raw streaming parser emits one quad per statement — so each
/// side is deduplicated (post-render, exact-string) before comparison. A parser that
/// merely emits duplicate copies of a quad is therefore NOT a divergence.
///
/// Fast path: exact-string set equality (labelled blank nodes usually carry the
/// SAME label through both parsers, so most agreeing inputs never reach the search).
/// Only ground quads can be cancelled before matching. A shared label
/// may constrain the bijection even when the entire quad looks identical.
pub fn compare_quad_sets(a: &[[String; 4]], b: &[[String; 4]]) -> SetCompare {
    use std::collections::BTreeSet;
    let sa: BTreeSet<_> = a.iter().collect();
    let sb: BTreeSet<_> = b.iter().collect();
    if sa == sb {
        return SetCompare::Equal;
    }
    let different = || SetCompare::Different {
        only_a: sa.difference(&sb).take(8).copied().cloned().collect(),
        only_b: sb.difference(&sa).take(8).copied().cloned().collect(),
    };
    let has_blank = |q: &&[String; 4]| q.iter().any(|s| is_bnode(s) || s.starts_with("<<("));
    if sa.len() != sb.len() || sa.symmetric_difference(&sb).any(|q| !has_blank(q)) {
        return different();
    }
    let ra: Vec<_> = sa.iter().copied().filter(has_blank).cloned().collect();
    let rb: Vec<_> = sb.iter().copied().filter(has_blank).cloned().collect();
    match iso4(&ra, &rb) {
        Some(true) => SetCompare::Equal,
        Some(false) => different(),
        None => SetCompare::Unverified,
    }
}

fn is_bnode(s: &str) -> bool {
    s.starts_with("_:")
}

/// Budgeted blank-node bijection search over 4-position rows. `Some(true)` =
/// isomorphic, `Some(false)` = proven not isomorphic, `None` = budget exhausted.
fn iso4(a: &[[String; 4]], b: &[[String; 4]]) -> Option<bool> {
    if a.len() != b.len() {
        return Some(false);
    }
    let mut fwd: FxHashMap<String, String> = FxHashMap::default();
    let mut rev: FxHashMap<String, String> = FxHashMap::default();
    let mut trail: Vec<String> = Vec::new();
    let mut used = vec![false; b.len()];
    let mut steps = 0usize;
    let mut exhausted = false;
    let found = iso_search(
        0,
        a,
        b,
        &mut used,
        &mut fwd,
        &mut rev,
        &mut trail,
        &mut steps,
        &mut exhausted,
    );
    if exhausted && !found {
        return None;
    }
    Some(found)
}

#[allow(clippy::too_many_arguments)]
fn iso_search(
    i: usize,
    a: &[[String; 4]],
    b: &[[String; 4]],
    used: &mut [bool],
    fwd: &mut FxHashMap<String, String>,
    rev: &mut FxHashMap<String, String>,
    trail: &mut Vec<String>,
    steps: &mut usize,
    exhausted: &mut bool,
) -> bool {
    const BUDGET: usize = 2_000_000;
    if i == a.len() {
        return true;
    }
    for j in 0..b.len() {
        if used[j] {
            continue;
        }
        *steps += 1;
        if *steps > BUDGET {
            *exhausted = true;
            return false;
        }
        let mark = trail.len();
        if (0..4).all(|k| pos_match(&a[i][k], &b[j][k], fwd, rev, trail)) {
            used[j] = true;
            if iso_search(i + 1, a, b, used, fwd, rev, trail, steps, exhausted) {
                return true;
            }
            used[j] = false;
        }
        while trail.len() > mark {
            let x = trail.pop().unwrap();
            if let Some(y) = fwd.remove(&x) {
                rev.remove(&y);
            }
        }
        if *exhausted {
            return false;
        }
    }
    false
}

fn pos_match(
    x: &str,
    y: &str,
    fwd: &mut FxHashMap<String, String>,
    rev: &mut FxHashMap<String, String>,
    trail: &mut Vec<String>,
) -> bool {
    if x.starts_with("<<(") && y.starts_with("<<(") {
        let (Ok(Term::Triple(a)), Ok(Term::Triple(b))) = (x.parse(), y.parse()) else {
            return false;
        };
        return a.predicate == b.predicate
            && pos_match(&nob_str(&a.subject), &nob_str(&b.subject), fwd, rev, trail)
            && pos_match(&term_str(&a.object), &term_str(&b.object), fwd, rev, trail);
    }
    match (is_bnode(x), is_bnode(y)) {
        (true, true) => match (fwd.get(x), rev.get(y)) {
            (Some(mx), Some(my)) => mx == y && my == x,
            (None, None) => {
                fwd.insert(x.to_string(), y.to_string());
                rev.insert(y.to_string(), x.to_string());
                trail.push(x.to_string());
                true
            }
            _ => false,
        },
        (false, false) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(s: &str, p: &str, o: &str, g: &str) -> [String; 4] {
        [s.to_string(), p.to_string(), o.to_string(), g.to_string()]
    }

    #[test]
    fn common_quad_constrains_the_entire_bijection() {
        let common = q("_:x", "<p>", "<o>", "");
        let a = [common.clone(), q("<s>", "<p>", "<o>", "_:x")];
        let b = [common, q("<s>", "<p>", "<o>", "_:y")];
        assert!(matches!(
            compare_quad_sets(&a, &b),
            SetCompare::Different { .. }
        ));
    }

    #[test]
    fn shared_subject_cannot_split_across_quads() {
        let a = [q("_:x", "<p>", "1", ""), q("_:x", "<q>", "2", "")];
        let b = [a[0].clone(), q("_:y", "<q>", "2", "")];
        assert!(matches!(
            compare_quad_sets(&a, &b),
            SetCompare::Different { .. }
        ));
    }

    #[test]
    fn triple_terms_share_blank_nodes_with_the_outer_quad() {
        let quad = |x: &str, y: &str| q(x, "<urn:p>", &format!("<<( {y} <urn:p> <urn:o> )>>"), "");
        let a = [quad("_:a", "_:a")];
        assert_eq!(
            compare_quad_sets(&a, &[quad("_:b", "_:b")]),
            SetCompare::Equal
        );
        assert!(matches!(
            compare_quad_sets(&a, &[quad("_:b", "_:a")]),
            SetCompare::Different { .. }
        ));
    }

    #[test]
    fn equal_under_bnode_renaming_including_graph_names() {
        let a = vec![q("_:x", "<p>", "\"1\"", "_:gx"), q("_:x", "<p>", "<o>", "")];
        let b = vec![q("_:y", "<p>", "<o>", ""), q("_:y", "<p>", "\"1\"", "_:gy")];
        assert_eq!(compare_quad_sets(&a, &b), SetCompare::Equal);
    }

    #[test]
    fn different_quad_detected_with_witness() {
        let a = vec![q("<s>", "<p>", "\"1\"", ""), q("<s>", "<p>", "\"2\"", "")];
        let b = vec![q("<s>", "<p>", "\"1\"", ""), q("<s>", "<p>", "\"3\"", "")];
        match compare_quad_sets(&a, &b) {
            SetCompare::Different { only_a, only_b } => {
                assert_eq!(only_a, vec![q("<s>", "<p>", "\"2\"", "")]);
                assert_eq!(only_b, vec![q("<s>", "<p>", "\"3\"", "")]);
            }
            other => panic!("expected Different, got {other:?}"),
        }
    }

    #[test]
    fn bnode_vs_iri_never_matches() {
        let a = vec![q("_:x", "<p>", "<o>", "")];
        let b = vec![q("<s>", "<p>", "<o>", "")];
        assert!(matches!(
            compare_quad_sets(&a, &b),
            SetCompare::Different { .. }
        ));
    }

    #[test]
    fn dataset_quads_covers_default_and_named_graphs() {
        let g = sparq_core::Graph::load_dataset(
            "<http://ex/s> <http://ex/p> <http://ex/o> .\n\
             <http://ex/s> <http://ex/p> \"v\" <http://ex/g> .\n",
            "nquads",
        )
        .unwrap();
        let mut quads = dataset_quads(&g);
        quads.sort();
        assert_eq!(
            quads,
            vec![
                q("<http://ex/s>", "<http://ex/p>", "\"v\"", "<http://ex/g>"),
                q("<http://ex/s>", "<http://ex/p>", "<http://ex/o>", ""),
            ]
        );
    }

    #[test]
    fn quad_matching_retries_a_locally_valid_pair() {
        let a = [
            q("_:a", "<p>", "<o>", ""),
            q("_:b", "<p>", "<o>", ""),
            q("_:b", "<q>", "<o>", ""),
        ];
        let b = [
            q("_:x", "<p>", "<o>", ""),
            q("_:x", "<q>", "<o>", ""),
            q("_:y", "<p>", "<o>", ""),
        ];
        assert_eq!(compare_quad_sets(&a, &b), SetCompare::Equal);
        assert!(matches!(
            compare_quad_sets(&a, &b[..2]),
            SetCompare::Different { .. }
        ));
    }

    #[test]
    fn embedded_predicates_and_objects_are_significant() {
        let triple = |p: &str, o: &str| {
            q(
                "_:a",
                "<urn:p>",
                &format!("<<( _:a <urn:{p}> <urn:{o}> )>>"),
                "",
            )
        };
        let a = [triple("p", "o")];
        for wrong in [triple("q", "o"), triple("p", "x")] {
            assert!(matches!(
                compare_quad_sets(&a, &[wrong]),
                SetCompare::Different { .. }
            ));
        }
    }

    #[test]
    fn search_budget_allows_one_last_candidate() {
        let a = [q("_:a", "<p>", "<o>", "")];
        let b = [q("_:b", "<p>", "<o>", "")];
        for (mut steps, allowed) in [(1_999_999, true), (2_000_000, false)] {
            let mut exhausted = false;
            let matched = iso_search(
                0,
                &a,
                &b,
                &mut [false],
                &mut FxHashMap::default(),
                &mut FxHashMap::default(),
                &mut Vec::new(),
                &mut steps,
                &mut exhausted,
            );
            assert_eq!(matched, allowed);
            assert_eq!(exhausted, !allowed);
        }
    }
}
