//! sq-6qw3: the opt-in `Reasoner::why(...)` derivation proof tree.
//!
//! Behind the non-default `explain` feature (which turns on `sparq-reason`'s `explain`
//! feature), so the standard reason bundle carries zero proof-tree code. Exposes
//! `sparq-reason`'s existing `MaterializedGraph::why` / `MaterializedOwlGraph::why` to JS as
//! `Reasoner.why(data, format, profile, s, p, o)`, returning the proof tree as JSON
//! (`ProofTree::to_json` — the same flat, premises-before-conclusion DAG the native API and
//! the ZK derivation circuit consume).
//!
//! The queried triple is supplied as three N-Triples term strings (`s`, `p`, `o`), exactly
//! the form the materialize/entailed N-Triples output uses, so the inference page can let the
//! user click an entailed triple and ask "why?".

use sparq_core::dict::{Dict, Id, NO_ID};
use sparq_reason::n3::parser as n3_parser;
use sparq_reason::{
    why_n3_document, ExplainOpts, MaterializedGraph, MaterializedOwlGraph, ProofTree,
};
use wasm_bindgen::prelude::*;

use crate::Reasoner;

/// Parse one N-Triples target and look up its terms in the closure.
fn resolve_triple(dict: &Dict, s: &str, p: &str, o: &str) -> Result<Option<[Id; 3]>, String> {
    use oxrdf::{NamedNode, Term};

    let parse = |text: &str| text.parse::<Term>().map_err(|e| e.to_string());
    let subject = parse(s)?;
    if !matches!(subject, Term::NamedNode(_) | Term::BlankNode(_)) {
        return Err("expected an IRI or blank node subject".into());
    }
    let predicate = p.parse::<NamedNode>().map_err(|e| e.to_string())?;
    // Term also accepts Turtle shorthand for numbers and booleans.
    if !o.trim_start().starts_with(['<', '_', '"']) || o.contains(['\r', '\n']) {
        return Err("expected an N-Triples object".into());
    }
    let ids = [subject, predicate.into(), parse(o)?].map(|term| dict.lookup(&term));
    Ok((!ids.contains(&NO_ID)).then_some(ids))
}

/// Serialises a `why()` result to JSON: the proof tree's house-style JSON, or the JSON literal
/// `null` when the triple is not in the closure (no derivation).
fn proof_to_json(proof: Option<ProofTree>) -> String {
    match proof {
        Some(tree) => tree.to_json(),
        None => "null".to_string(),
    }
}

/// sq-ixc3.20 — the native body of [`Reasoner::why_n3`]. Native (`String` error) so
/// the crate's unit tests drive it end to end; the `#[wasm_bindgen]` wrapper below is a trivial
/// error-mapping shim (the same split `n3_new_ntriples` / `n3_query_ntriples` use).
///
/// `n3` is the COMBINED rules + facts document (exactly what `reasonN3` consumes); `s`/`p`/`o`
/// are N-Triples term strings for the queried triple (N-Triples terms are valid N3, so they are
/// parsed by the N3 parser as one document — no hand-rolled term lexer). A queried term
/// that fails to parse is an error; a triple not in the closure answers the JSON literal `null`.
fn why_n3_impl(n3: &str, s: &str, p: &str, o: &str) -> Result<String, String> {
    for term in [s, p, o] {
        if term.lines().all(|line| {
            let line = line.trim();
            line.is_empty() || line.starts_with('#')
        }) {
            return Err("missing term in the queried triple".into());
        }
    }
    let line = format!("{s}\n{p}\n{o}\n.");
    let parsed = n3_parser::parse(&line)
        .map_err(|e| format!("could not parse the queried triple {line:?}: {e}"))?;
    let Some(fact) = parsed.facts.first() else {
        // A rule alone supplies no fact to explain.
        return Ok("null".to_string());
    };
    if parsed.facts.len() > 1 || !parsed.rules.is_empty() || !parsed.backward_rules.is_empty() {
        return Err("expected one fact to explain".into());
    }
    // A standalone document is evaluated exactly as `reasonN3` evaluates it: a batch run with
    // proof recording (cost paid only when asked), no `MaterializedN3Graph` and no caller
    // namespace. Every blank here is the document's, named as `reasonN3` prints it.
    Ok(proof_to_json(why_n3_document(n3, fact, ExplainOpts::default())?))
}

fn why_impl(
    data: &str,
    format: &str,
    profile: sparq_reason::Profile,
    s: &str,
    p: &str,
    o: &str,
) -> Result<String, String> {
    let (mut dict, base) = crate::document::parse(data, format)?;
    // Materialization can add vocabulary such as rdf:type to the dictionary.
    let opts = ExplainOpts::default();
    let proof = match profile {
        sparq_reason::Profile::Rdfs => {
            let g = MaterializedGraph::new(&mut dict, &base);
            resolve_triple(&dict, s, p, o)?.and_then(|triple| g.why_with(&dict, triple, opts))
        }
        sparq_reason::Profile::OwlRl => {
            let g = MaterializedOwlGraph::new(&mut dict, &base);
            resolve_triple(&dict, s, p, o)?.and_then(|triple| g.why_with(&dict, triple, opts))
        }
        // D-entailment does not record derivations.
        #[cfg(feature = "d-entail")]
        sparq_reason::Profile::D => {
            return Err(String::from(
                "why() is not available for the \"d\" (D-entailment) profile: D-entailment \
                 is a value-space datatype materialiser, not a rule-based derivation, so it \
                 has no proof tree. Use materialize/entailed for the D closure, or why() \
                 with the \"rdfs\"/\"owl-rl\" profile.",
            ));
        }
    };
    Ok(proof_to_json(proof))
}

#[wasm_bindgen]
impl Reasoner {
    /// sq-6qw3: returns ONE derivation of the triple `(s, p, o)` from the asserted
    /// base of `data` under `profile`, as a proof-tree JSON document — or the JSON literal
    /// `null` if the triple is not entailed (not in the closure). It is also `null` for an
    /// entailed triple under `"owl-rl"` when `sparq-reason` records no derivations for the
    /// ontology (`OwlMode::Fallback`: lists, restrictions, keys, property chains, equality).
    /// `s`/`p`/`o` are N-Triples
    /// term strings (e.g. `"<http://ex/Socrates>"`, `"<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"`,
    /// `"<http://ex/Mortal>"`), matching the form [`Reasoner::materialize`](crate::Reasoner::materialize)
    /// emits, so a UI can let the user click an entailed triple and ask "why?".
    ///
    /// The JSON is `sparq-reason`'s [`ProofTree::to_json`] shape:
    /// `{"root":R,"nodes":[{"id":i,"conclusion":[s,p,o],"key":[ks,kp,ko],"rule":"…","premises":[…]},…]}`
    /// — a flat, premises-before-conclusion DAG (leaves are `"asserted"` base facts; internal
    /// nodes name the rule that fired). `conclusion` is for display; `key` is the node's
    /// lossless identity (two different N3 facts can display alike) — dedupe or address
    /// facts by `key`. `JSON.parse` it on the JS side and render the tree.
    /// Only available when this bundle is built with the `explain` feature.
    ///
    /// Errors on invalid data, an invalid target triple or an unsupported profile.
    pub fn why(
        data: &str,
        format: &str,
        profile: &str,
        s: &str,
        p: &str,
        o: &str,
    ) -> Result<String, JsError> {
        let profile = crate::parse_profile(profile)?;
        why_impl(data, format, profile, s, p, o).map_err(|e| JsError::new(&e))
    }

    /// sq-ixc3.20: returns ONE derivation of the triple `(s, p, o)` under the N3
    /// RULES + facts document `n3` (the same combined `rules + base facts` document
    /// [`Reasoner::reason_n3`](crate::Reasoner::reason_n3) consumes), as a proof-tree JSON
    /// document — or the JSON literal `null` if the triple is not in the N3 closure (or its
    /// proof has more than 65,536 nodes).
    /// `s`/`p`/`o` are N-Triples term strings, matching the derived-triple lines `reasonN3`
    /// emits, so a UI can let the user click a derived triple and ask "why?".
    ///
    /// The JSON is the same [`ProofTree::to_json`] shape as [`Reasoner::why`]: leaves are
    /// `"asserted"` base facts; internal nodes are `"n3-rule-<i>"`, `i` indexing the
    /// document's forward rules in order. One witness derivation, not all derivations —
    /// and derivations concluding freshly-minted existential blank nodes cannot be matched
    /// (their labels differ between runs; the documented `MaterializedN3Graph::why`
    /// limitation), so those answer `null`. Only available when this bundle is built with
    /// the `explain` feature.
    ///
    /// Errors if the rules document or the queried triple's terms fail to parse.
    #[wasm_bindgen(js_name = whyN3)]
    pub fn why_n3(n3: &str, s: &str, p: &str, o: &str) -> Result<String, JsError> {
        why_n3_impl(n3, s, p, o).map_err(|e| JsError::new(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_core::Graph;
    use sparq_reason::Profile;

    const SOCRATES_TTL: &str = r#"@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        @prefix ex: <http://ex/> .
        ex:Human rdfs:subClassOf ex:Mortal .
        ex:Socrates a ex:Human ."#;

    #[test]
    fn invalid_targets_are_errors() {
        let why = |o| {
            why_impl(
                "<urn:s> <urn:p> <urn:o> .",
                "ntriples",
                Profile::Rdfs,
                "<urn:s>",
                "<urn:p>",
                o,
            )
        };
        assert!(why("bad").is_err());
        assert!(why("42").is_err());
        assert!(why("<urn:o> .\n<urn:a> <urn:b> <urn:c>").is_err());
        assert_eq!(why("<urn:absent>").unwrap(), "null");
    }

    #[test]
    fn proof_target_cannot_discard_the_object() {
        let p = "<urn:p> <urn:o> . #";
        assert!(resolve_triple(&Dict::default(), "<urn:s>", p, "bad").is_err());
        assert!(why_n3_impl("", "<urn:s>", p, "bad").is_err());
    }

    #[test]
    fn why_n3_requires_each_argument() {
        for missing in ["", " "] {
            assert!(why_n3_impl("", "<urn:s>", missing, "<urn:p> <urn:o>").is_err());
        }
        assert!(why_n3_impl("", "<urn:s> <urn:p>", "# missing", "<urn:o>").is_err());
    }

    #[test]
    fn why_n3_requires_one_fact() {
        let two = "<http://ex/b> . <urn:x> <urn:p> <urn:o>";
        assert!(why_n3_impl(REACHES_N3, "<http://ex/a>", "<http://ex/knows>", two).is_err());
        let mixed = "<urn:o> . { ?s <urn:p> ?o } => { ?s <urn:q> ?o }";
        assert!(why_n3_impl("", "<urn:s>", "<urn:p>", mixed).is_err());
    }

    #[cfg(feature = "d-entail")]
    #[test]
    fn d_entailment_has_no_proofs_even_for_missing_terms() {
        let error =
            why_impl("", "turtle", Profile::D, "<urn:s>", "<urn:p>", "<urn:o>").unwrap_err();
        assert!(error.contains("D-entailment"), "{error}");
    }

    /// `why` produces a proof tree for an entailed triple, whose root conclusion IS the
    /// queried triple and whose leaves are asserted facts.
    #[test]
    fn why_explains_entailed_triple() {
        let (mut dict, base) = Graph::parse_to_triples(SOCRATES_TTL, "turtle").unwrap();
        let triple = resolve_triple(
            &dict,
            "<http://ex/Socrates>",
            "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>",
            "<http://ex/Mortal>",
        )
        .unwrap()
        .expect("entailed triple's terms must all be in the closure dict");
        let g = MaterializedGraph::new(&mut dict, &base);
        let proof = g
            .why_with(&dict, triple, ExplainOpts::default())
            .expect("the entailed Mortal typing must have a derivation");
        let json = proof.to_json();
        // The root conclusion is the queried triple.
        assert!(json.contains("\"root\":"), "{json}");
        assert!(
            json.contains("http://ex/Mortal"),
            "proof must conclude the Mortal typing: {json}"
        );
        // At least one leaf is an asserted fact.
        assert!(
            json.contains("\"asserted\""),
            "proof must bottom out in asserted facts: {json}"
        );
    }

    /// A triple that is NOT in the closure resolves to `null` (no derivation), and a triple
    /// whose terms are entirely absent from the data resolves to `None` before any prover runs.
    #[test]
    fn why_null_for_absent() {
        let (dict, _base) = Graph::parse_to_triples(SOCRATES_TTL, "turtle").unwrap();
        // A term not present anywhere in the data -> resolve_triple returns None.
        let absent = resolve_triple(
            &dict,
            "<http://ex/NotInData>",
            "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>",
            "<http://ex/Mortal>",
        )
        .unwrap();
        assert!(absent.is_none(), "an absent subject term cannot resolve");
        assert_eq!(proof_to_json(None), "null");
    }

    /// The OWL-RL prover path also answers `why` (it includes the RDFS rules), so the
    /// dispatch on `Profile::OwlRl` is exercised, not just the RDFS branch.
    #[test]
    fn why_owl_rl_path() {
        let (mut dict, base) = Graph::parse_to_triples(SOCRATES_TTL, "turtle").unwrap();
        let triple = resolve_triple(
            &dict,
            "<http://ex/Socrates>",
            "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>",
            "<http://ex/Mortal>",
        )
        .unwrap()
        .unwrap();
        let g = MaterializedOwlGraph::new(&mut dict, &base);
        let proof = g.why_with(&dict, triple, ExplainOpts::default());
        assert!(
            proof.is_some(),
            "OWL-RL (which includes RDFS) must also derive the Mortal typing"
        );
        // Sanity: the profile enum round-trips so the dispatch can't silently mis-route.
        assert_eq!(Profile::parse("owl-rl"), Some(Profile::OwlRl));
    }

    // sq-ixc3.20 — `whyN3` (the native `why_n3_impl` body the wasm shim wraps).

    /// A two-rule N3 document whose closure needs a MULTI-STEP derivation (the second rule is
    /// recursive: it consumes its own conclusions), mirroring the GUI's combined
    /// `rules + base N-Triples` input.
    const REACHES_N3: &str = r#"@prefix ex: <http://ex/> .
        ex:a ex:knows ex:b .
        ex:b ex:knows ex:c .
        { ?x ex:knows ?y . } => { ?x ex:reaches ?y . } .
        { ?x ex:reaches ?y . ?y ex:knows ?z . } => { ?x ex:reaches ?z . } ."#;

    /// A multi-step N3 derivation (via the recursive rule) yields a proof tree whose root
    /// concludes the queried triple, whose internal nodes name the fired `n3-rule-<i>` rules,
    /// and whose leaves bottom out in asserted base facts.
    #[test]
    fn why_n3_explains_recursive_derivation() {
        let json = why_n3_impl(
            REACHES_N3,
            "<http://ex/a>",
            "<http://ex/reaches>",
            "<http://ex/c>",
        )
        .expect("the queried triple and document must parse");
        assert_ne!(json, "null", "ex:a reaches ex:c is in the closure");
        assert!(json.contains("\"root\":"), "{json}");
        assert!(
            json.contains("n3-rule-"),
            "internal nodes must name the fired rules: {json}"
        );
        assert!(
            json.contains("\"asserted\""),
            "the proof must bottom out in asserted facts: {json}"
        );
        // The multi-step chain derives reaches(a,c) FROM reaches(a,b): both appear.
        assert!(json.contains("http://ex/reaches"), "{json}");
    }

    /// An ASSERTED fact answers a single-node `"asserted"` proof; a triple outside the closure
    /// answers the JSON literal `null` (nothing to explain, not an error).
    #[test]
    fn why_n3_asserted_and_absent() {
        let asserted = why_n3_impl(
            REACHES_N3,
            "<http://ex/a>",
            "<http://ex/knows>",
            "<http://ex/b>",
        )
        .unwrap();
        assert!(asserted.contains("\"asserted\""), "{asserted}");
        assert!(
            !asserted.contains("n3-rule-"),
            "an asserted fact needs no rule firing: {asserted}"
        );
        let absent = why_n3_impl(
            REACHES_N3,
            "<http://ex/c>",
            "<http://ex/reaches>",
            "<http://ex/a>",
        )
        .unwrap();
        assert_eq!(absent, "null", "reaches is not symmetric here");
    }

    /// An unparseable queried term is a real error (not silently `null`), so a UI bug that
    /// passes display strings instead of N-Triples terms is caught loudly.
    #[test]
    fn why_n3_bad_term_errors() {
        let err = why_n3_impl(REACHES_N3, "not a term", "<http://ex/p>", "<http://ex/o>");
        assert!(err.is_err(), "a junk subject term must be a parse error");
    }

    /// GH #6701 review round 8: two different facts that DISPLAY alike — an `@forAll`
    /// universal written out bare and a source `?x` — stay distinguishable in the `whyN3`
    /// JSON through each node's `key`. (The queried line is parsed as an N3 document, so a
    /// declaration can precede the term that names the universal.)
    #[test]
    fn why_n3_json_keeps_facts_that_display_alike_apart() {
        let doc = "@prefix : <http://ex/>.\n@forAll :x.\n:x :p :o.\n?x :p :o.\n";
        let source_var = why_n3_impl(doc, "?x", "<http://ex/p>", "<http://ex/o>").unwrap();
        let universal =
            why_n3_impl(doc, "@forAll <http://ex/x> . <http://ex/x>", "<http://ex/p>", "<http://ex/o>").unwrap();
        let field = |j: &str, from: &str, to: &str| j[j.find(from).unwrap()..j.find(to).unwrap()].to_string();
        assert_eq!(
            field(&source_var, "\"conclusion\"", "\"key\""),
            field(&universal, "\"conclusion\"", "\"key\""),
            "the two facts display alike"
        );
        let (k1, k2) = (field(&source_var, "\"key\"", "\"rule\""), field(&universal, "\"key\"", "\"rule\""));
        assert_ne!(k1, k2, "their keys must differ: {source_var} / {universal}");
        assert!(k1.contains("V\\\"x\\\"") && k2.contains("V\\\"__ua.http://ex/x\\\""), "{k1} / {k2}");
    }

    /// PR #6779 review round 2, finding 3: `whyN3` explains every triple `reasonN3New`
    /// derives, including one about a blank node of the document (a written `_:x` and a
    /// `[]`), and its proof shows the blank as the document and `reasonN3` label it.
    #[test]
    fn why_n3_explains_derived_document_blanks() {
        let doc = "_:x <http://ex/p> <http://ex/o> .\n\
                   [] <http://ex/p> <http://ex/o2> .\n\
                   { ?s <http://ex/p> ?o } => { ?s <http://ex/q> ?o } .";
        let derived = crate::n3_new_ntriples(doc).expect("reason");
        let lines: Vec<&str> = derived.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 2, "{derived}");
        for line in lines {
            let terms: Vec<&str> = line.trim_end_matches(" .").split(' ').collect();
            let [s, p, o] = terms[..] else {
                panic!("{line}")
            };
            assert!(s.starts_with("_:"), "{line}");
            let json = why_n3_impl(doc, s, p, o).expect("explain");
            assert_ne!(
                json, "null",
                "reasonN3 derived {line} but whyN3 cannot explain it"
            );
            assert!(
                json.contains("n3-rule-0") && json.contains("\"asserted\""),
                "{json}"
            );
            assert!(
                json.contains(&format!("\"{s}\"")),
                "the proof relabels {s}: {json}"
            );
            assert!(!json.contains("__d."), "{json}");
        }
        let asserted = why_n3_impl(doc, "_:x", "<http://ex/p>", "<http://ex/o>").unwrap();
        assert!(
            asserted.contains("\"asserted\"") && asserted.contains("\"_:x\""),
            "{asserted}"
        );
    }

    /// PR #6779 review rounds 5 and 6: `whyN3` evaluates a standalone document as
    /// `reasonN3New` does, with no graph and no caller namespace, so it refuses no runtime
    /// parse that `reasonN3New` accepts: a text spelling `_:__bs0_x` (the caller prefix an
    /// internal graph would pick), alone and followed by a store-scoped `log:notIncludes`
    /// rule. Both succeed, and every triple `reasonN3New` derives is explained.
    #[test]
    fn why_n3_explains_what_reason_n3_new_derives_from_a_bs_text() {
        let parse = "@prefix log: <http://www.w3.org/2000/10/swap/log#> .\n\
                     { \"_:__bs0_x <urn:p> <urn:o> .\" log:parsedAsN3 ?f } \
                     => { <urn:s> <urn:parsed> true } .\n";
        let negate = format!(
            "{parse}{{ <urn:s> <urn:parsed> true . \
             ?scope log:notIncludes {{ <urn:s> <urn:blocked> true }} }} \
             => {{ <urn:s> <urn:clear> true }} ."
        );
        for (doc, n) in [(parse.to_string(), 1), (negate, 2)] {
            let derived = crate::n3_new_ntriples(&doc).expect("reasonN3New succeeds");
            let lines: Vec<&str> = derived.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(lines.len(), n, "{derived}");
            for line in lines {
                let terms: Vec<&str> = line.trim_end_matches(" .").split(' ').collect();
                let [s, p, o] = terms[..] else {
                    panic!("{derived}")
                };
                let json = why_n3_impl(&doc, s, p, o).expect("whyN3 succeeds");
                assert_ne!(
                    json, "null",
                    "reasonN3New derived {line} but whyN3 cannot explain it"
                );
                assert!(json.contains("n3-rule-"), "{json}");
            }
        }
    }
}
