#[allow(dead_code)]
#[path = "support/authenticated.rs"]
mod authenticated;
#[path = "support/fixture.rs"]
mod fixture;
#[path = "../../sparq-zk-compose/tests/support/mod.rs"]
mod support;

use fixture::{assert_execution_refused, assert_result_refused, Workspace};
use sparq_merkle_suite::{indexed, poseidon, Fr};
use sparq_zk::{
    field::{field_from_hex_str_strict, field_to_hex},
    poseidon2, sig,
};
use sparq_zk_compose::driver::ProgramProver;
use sparq_zk_query::{
    capacity::{Bounds, OpeningProfile},
    codegen,
    credential::{Credential, SuiteEncoder},
    interp::{evaluate, ResultValue, Trace},
    lower::lower,
    witness::{prover_toml_enveloped, EnvelopeInput, EnvelopeWitness},
    Error,
};

const B: Bounds = Bounds {
    credentials: 1,
    quads_per_credential: 8,
    rows_per_table: 4,
};
const RANGE: &str = "SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v >= 2 && ?v < 4) }";
const WIDE: &str = "SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v >= 2 && ?v <= 4) }";
const EXACT: &str =
    "SELECT ?s WHERE { ?s <urn:p> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> }";
const ASK: &str = "ASK { ?s <urn:p> ?v FILTER(?v > 1) }";
fn profile(run: u32, presence: bool) -> OpeningProfile {
    OpeningProfile::Indexed { run, presence }
}

fn credential() -> Credential {
    let source = (1..=4)
        .map(|x| {
            format!("<urn:s{x}> <urn:p> \"{x}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
        })
        .collect::<String>();
    indexed_credential(&source)
}

fn indexed_credential(source: &str) -> Credential {
    issued(
        source,
        0,
        "urn:issuer",
        "urn:method",
        &sig::SecretKey::from_seed(19),
        7,
    )
}

fn quads(document: &str) -> Vec<oxrdf::Quad> {
    oxttl::NQuadsParser::new()
        .for_slice(document.as_bytes())
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn exact_runs_and_positive_only_admission() {
    let credential = credential();
    let data = [credential.cells(0).unwrap()];
    let eval = |query, run, presence| {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(run, presence));
        evaluate(&plan, &data, &SuiteEncoder)
    };
    assert_eq!(
        eval(RANGE, 1, false),
        Err(Error::Capacity("opened run".into()))
    );
    let exact = eval(RANGE, 2, false).unwrap();
    assert_eq!(exact.tables[0].rows.len(), 2);
    assert_eq!(
        exact.result,
        evaluate(&lower(RANGE, B).unwrap(), &data, &SuiteEncoder)
            .unwrap()
            .result
    );
    assert!(matches!(eval(RANGE, 2, true), Err(Error::Unsupported(_))));
    for q in [
        "ASK { ?s <urn:missing> ?o }",
        "ASK { ?s <urn:p> ?v FILTER(?v > 9) }",
    ] {
        assert_eq!(eval(q, 1, false).unwrap().result, ResultValue::Ask(false));
        assert!(eval(q, 1, true).is_err());
    }
    assert_eq!(eval(ASK, 1, true).unwrap().tables[0].rows.len(), 1);
    let plan = lower(ASK, B).unwrap();
    let profiles = [
        OpeningProfile::Solid,
        profile(1, true),
        profile(1, false),
        profile(2, false),
    ];
    let hashes = profiles.map(|p| plan.clone().with_opening_profile(p).hash());
    assert_eq!(
        hashes
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        4
    );
    assert!(codegen::generate(&plan.with_opening_profile(profile(0, false))).is_err());
    assert!(credential
        .cells_with_profile(0, OpeningProfile::Solid)
        .is_err());
}

/// One TOML assignment, as the witness renderer emits it.
fn assignment<'a>(toml: &'a str, name: &str) -> &'a str {
    let prefix = format!("{name} = ");
    toml.lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing {name}"))
}
fn value<'a>(toml: &'a str, name: &str) -> &'a str {
    assignment(toml, name).split_once(" = ").unwrap().1
}
/// Split one rendered array or inline table into its top-level elements.
fn elements(rendered: &str) -> Vec<String> {
    let inner = &rendered[1..rendered.len() - 1];
    let mut depth = 0i32;
    let mut parts = vec![String::new()];
    for ch in inner.chars() {
        match ch {
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        parts.last_mut().unwrap().push(ch);
    }
    parts
        .into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}
fn member(record: &str, name: &str) -> String {
    let prefix = format!("{name} = ");
    elements(record)
        .into_iter()
        .find_map(|v| v.strip_prefix(&prefix).map(str::to_owned))
        .unwrap()
}

fn leaf_witness(rendered: &str) -> (usize, Vec<Fr>) {
    let position = member(rendered, "position").parse().unwrap();
    let siblings = elements(&member(rendered, "siblings"))
        .iter()
        .map(|hex| field_from_hex_str_strict(hex.trim_matches('"')).unwrap())
        .collect();
    (position, siblings)
}

// Fold the rendered term digests into the authenticated leaf, independently of
// the document.
fn rendered_quad_hash(rendered: &str) -> Fr {
    let raw = member(rendered, "raw");
    let cell = |name| {
        let record = member(&raw, name);
        let field = |part: &str| {
            field_from_hex_str_strict(member(&record, part).trim_matches('"')).unwrap()
        };
        let kind: u8 = member(&record, "kind").parse().unwrap();
        let key = if name == "object" {
            field("key")
        } else {
            0u64.into()
        };
        poseidon2::hash(&[kind.into(), field("framed"), key])
    };
    poseidon::hash_quad([
        cell("subject"),
        cell("predicate"),
        cell("object"),
        poseidon::default_graph().enc,
    ])
}

/// The Merkle fold the indexed gadget performs, over the signed quad count.
fn path_root(leaf: Fr, mut position: usize, siblings: &[Fr], count: usize) -> Fr {
    let mut hash = leaf;
    for (i, sibling) in siblings.iter().enumerate() {
        if count > (1usize << i) {
            let (a, b) = if position & 1 == 1 {
                (*sibling, hash)
            } else {
                (hash, *sibling)
            };
            hash = poseidon2::hash(&[Fr::from(poseidon::NODE_DOMAIN), a, b]);
        } else {
            assert_eq!(*sibling, Fr::from(0u64), "unused sibling must be zero");
        }
        position >>= 1;
    }
    hash
}

/// The witness the circuit consumes must be a contiguous run of real leaves of
/// the signed index tree, bracketed by its real neighbours or by the signed end.
#[test]
fn rendered_runs_are_contiguous_bracketed_paths_of_the_signed_index_tree() {
    let credentials = [credential()];
    let cells = [credentials[0].cells(0).unwrap()];
    let signed = &credentials[0].credential;
    let tree = indexed::Index::build(&signed.document, signed.salt).unwrap();
    let document = quads(&signed.document);
    let count = signed.count as usize;
    let policy = authenticated::canonical_policy();
    // Hand-computed answers: the index orders equal predicates by object value.
    for (query, run, expected) in [
        (RANGE, 2, vec!["urn:s2", "urn:s3"]),
        (WIDE, 3, vec!["urn:s2", "urn:s3", "urn:s4"]),
        (EXACT, 1, vec!["urn:s3"]),
        (
            "SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v > 9) }",
            1,
            vec![],
        ),
    ] {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(run, false));
        let trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let toml = prover_toml_enveloped(
            &plan,
            &credentials,
            &trace,
            [7; 32],
            [4; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &EnvelopeWitness::default(),
                revealed: None,
            },
        )
        .unwrap();
        let start: usize = value(&toml, "start_0_0").trim().parse().unwrap();
        let length: usize = value(&toml, "length_0_0").trim().parse().unwrap();
        assert_eq!(length, expected.len(), "{query}");
        let entries = elements(value(&toml, "entries_0_0"));
        let checked = |rendered: &str, expected_position: usize| {
            let (position, siblings) = leaf_witness(rendered);
            assert_eq!(position, expected_position, "{query}: claimed position");
            let hash = rendered_quad_hash(rendered);
            let leaf = poseidon::leaf(hash, signed.salt, position as u32);
            assert_eq!(
                path_root(leaf, position, &siblings, count),
                tree.root(),
                "{query}: path at {position} must reach the signed index root"
            );
            &document[tree.offsets()[position]]
        };
        let mut subjects = vec![];
        for (i, rendered) in entries.iter().take(length).enumerate() {
            subjects.push(checked(rendered, start + i).subject.to_string());
        }
        assert_eq!(
            subjects,
            expected
                .iter()
                .map(|s| format!("<{s}>"))
                .collect::<Vec<_>>(),
            "{query}"
        );
        // `start` itself must be right, not merely consistent with the leaves
        // rendered beside it: every index position of a matching quad is inside
        // the claimed run, and every other position is outside it. Computed from
        // the document and the index order alone, never from the witness.
        for position in 0..count {
            let quad = &document[tree.offsets()[position]];
            let subject = quad.subject.to_string();
            let matching = quad.predicate.as_str() == "urn:p"
                && expected.contains(&subject.trim_matches(['<', '>']));
            assert_eq!(
                matching,
                (start..start + length).contains(&position),
                "{query}: position {position} is on the wrong side of the claimed run"
            );
        }
        // Both brackets are real neighbours, or the run touches the signed end.
        if start > 0 {
            checked(value(&toml, "before_0_0"), start - 1);
        }
        if start + length < count {
            checked(value(&toml, "after_0_0"), start + length);
        } else {
            assert_eq!(start + length, count, "{query}: run past the signed end");
        }
    }
}

fn corpus() -> serde_json::Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut corpus: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            root.join("../../zk/sparql-evaluator/fixtures/conformance/cases.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let local: Vec<serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(root.join("../../zk/noir-query/fixtures/conformance.json"))
            .unwrap(),
    )
    .unwrap();
    corpus["cases"].as_array_mut().unwrap().extend(local);
    corpus
}

/// Differential: wherever a plan admits a path or sorted-range opening, the
/// restricted scan input must answer exactly as full recomputation does.
#[test]
fn admitted_corpus_plans_answer_as_full_recomputation() {
    let core = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../zk/sparql-evaluator/fixtures/conformance/core.nt"),
    )
    .unwrap();
    let mut compared = 0;
    let mut admitted = 0;
    for case in corpus()["cases"].as_array().unwrap() {
        let Some(query) = case["query"].as_str() else {
            continue;
        };
        let rdf = case
            .get("dataset")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&core);
        if rdf.is_empty() {
            continue;
        }
        let mut signed = authenticated::canonical_sign(rdf, 0);
        let config = signed
            .credential
            .proof_config
            .replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026, indexed::NAME);
        // The indexed member refuses named graphs, and object literals of the
        // unrepresentable or floating-point comparison class.
        let Ok(reissued) = indexed::issue(
            &signed.credential.document,
            &config,
            &sig::SecretKey::from_seed(19),
            11u64.into(),
        ) else {
            continue;
        };
        signed.credential = reissued;
        let bounds = Bounds {
            credentials: 1,
            quads_per_credential: signed.credential.count.next_power_of_two().max(2),
            rows_per_table: 8,
        };
        let Ok(plan) = lower(query, bounds) else {
            continue;
        };
        let Ok(cells) = signed.cells(0) else { continue };
        let data = [cells];
        let Ok(full) = evaluate(&plan, &data, &SuiteEncoder) else {
            continue;
        };
        for (run, presence) in [(1, false), (4, false), (16, false), (1, true), (4, true)] {
            let opened = plan.clone().with_opening_profile(profile(run, presence));
            // Only plans the verifier would actually compile this way are compared.
            if !opened.opens_scans_by_index() {
                continue;
            }
            admitted += 1;
            match evaluate(&opened, &data, &SuiteEncoder) {
                Ok(restricted) => {
                    assert_eq!(restricted.result, full.result, "{}: {query}", case["id"]);
                    compared += 1;
                }
                // Over capacity and a non-positive ASK are named refusals, never answers.
                Err(Error::Capacity(_)) => {}
                Err(Error::Invalid(name)) => assert_eq!(name, "presence requires true ASK"),
                Err(e) => panic!("{}: {query}: {e}", case["id"]),
            }
        }
    }
    assert!(
        compared > 0 && compared * 4 > admitted,
        "the corpus admitted too few indexed openings"
    );
}

#[test]
#[ignore = "live indexed credentials with the pinned nargo"]
fn indexed_execution_and_controls() {
    let Some(gate) = support::gate("indexed_execution_and_controls", &["nargo", "bb"]) else {
        return;
    };
    let credentials = [credential()];
    let cells = [credentials[0].cells(0).unwrap()];
    let count = credentials[0].credential.count as usize;
    let policy = authenticated::canonical_policy();
    // RANGE is opened with one spare slot so an added leaf is not merely a
    // capacity refusal.
    for (query, run, presence) in [
        (ASK, 1, true),
        (RANGE, 3, false),
        (WIDE, 3, false),
        ("ASK { <urn:s2> ?p ?v }", 1, false),
    ] {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(run, presence));
        let opened = plan.opens_scans_by_index();
        let mut trace = evaluate(&plan, &cells, &SuiteEncoder).unwrap();
        let vocabulary = sparq_zk_query::driver::release_vocabulary(&credentials, &[]).unwrap();
        trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
        let render = |t: &Trace, d| {
            prover_toml_enveloped(
                &plan,
                &credentials,
                t,
                [d; 32],
                [4; 32],
                EnvelopeInput {
                    policy: &policy,
                    evidence: &EnvelopeWitness::default(),
                    revealed: None,
                },
            )
            .unwrap()
        };
        let honest = render(&trace, 7);
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        eprintln!("executing {query}");
        prover.execute(&honest, "honest").unwrap();

        // Check each revealed block on the path, range and full-opening programs.
        let public = sparq_zk_query::envelope_policy::derive_for(&policy, profile(run, presence))
            .unwrap()
            .into();
        let revealed = sparq_zk_query::witness::prover_toml_revealed(
            &plan,
            &credentials,
            &trace,
            [7; 32],
            [4; 32],
            &public,
        )
        .unwrap();
        prover.execute(&revealed, "revealed").unwrap();
        for (name, reason) in [
            ("revealed_messages", "revealed credential message"),
            ("revealed_keys", "revealed credential key"),
            ("revealed_methods", "revealed credential method"),
            ("revealed_issuers", "revealed credential issuer"),
        ] {
            let changed =
                revealed.replacen(assignment(&revealed, name), &format!("{name} = [\"0\"]"), 1);
            assert_ne!(changed, revealed);
            assert_execution_refused(&prover, &changed, name, reason);
        }
        let mut changed = trace.clone();
        changed.tables[0].rows.pop().unwrap();
        assert_execution_refused(&prover, &render(&changed, 7), "table", "scan completeness");
        if presence {
            let mut changed = trace.clone();
            changed.result = ResultValue::Ask(false);
            assert_execution_refused(
                &prover,
                &render(&changed, 7),
                "result",
                "presence requires true ASK",
            );
        } else {
            assert_result_refused(&prover, &trace, |t| render(t, 7));
        }
        // The index root and the signed count are both inside the signed message,
        // so changing either leaves no proof. The refusal names the first
        // assertion a tampered witness reaches. For an index-opened program that
        // is the Schnorr challenge hint the renderer derived, no longer bound to
        // the changed message's preimage; for the full fallback, which decodes
        // every signed quad, a raised count first offers the quad decoder a
        // padding slot as though the issuer had signed it.
        let header = value(&honest, "header_0");
        let header_field = |name: &str| {
            header
                .split_once(&format!("{name} = \""))
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap()
                .to_owned()
        };
        let other_root = format!(
            "header_0 = {}",
            header.replacen(
                &format!("pos = \"{}\"", header_field("pos")),
                &format!("pos = \"{}\"", header_field("root")),
                1
            )
        );
        for (label, to) in [("root", other_root), ("count", "counts = [8]".to_owned())] {
            let from = assignment(
                &honest,
                if label == "root" {
                    "header_0"
                } else {
                    "counts"
                },
            );
            let changed = honest.replacen(from, &to, 1);
            assert_ne!(changed, honest, "{label}");
            assert_execution_refused(
                &prover,
                &changed,
                label,
                if label == "count" && !opened {
                    "subject kind"
                } else {
                    "challenge reduction not bound to its preimage"
                },
            );
        }
        // One listed key gives a one-leaf set, so the root is the leaf itself. The
        // same key authorized for the ordinary member is refused.
        let indexed_root =
            sparq_zk_query::envelope_policy::derive_for(&policy, plan.opening_profile())
                .unwrap()
                .issuer_root;
        let ordinary_root = sparq_zk_query::envelope_policy::derive(&policy)
            .unwrap()
            .issuer_root;
        let changed = {
            use sparq_zk_query::statement::hex;
            honest.replacen(&hex(indexed_root), &hex(ordinary_root), 1)
        };
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "trust", "issuer authorization set");
        if !opened {
            continue;
        }
        let entries = elements(value(&honest, "entries_0_0"));
        let length: usize = value(&honest, "length_0_0").trim().parse().unwrap();
        // A path that does not reach the signed index root has no proof. Without
        // adjacency this is also how a presented position is pinned to its leaf.
        let broken = value(&honest, "entries_0_0").replacen(
            &field_to_hex(&leaf_witness(&entries[0]).1[0]),
            "0x2",
            1,
        );
        let changed = honest.replacen(
            assignment(&honest, "entries_0_0"),
            &format!("entries_0_0 = {broken}"),
            1,
        );
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "path", "indexed path root");
        // A run one leaf longer than the compiled capacity is a named refusal.
        let changed = honest.replacen(
            assignment(&honest, "length_0_0"),
            &format!("length_0_0 = {}", run as usize + 1),
            1,
        );
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "added", "opened run capacity");
        if presence {
            // Presence has no run, so a moved leaf is caught by its path alone.
            let (first, _) = leaf_witness(&entries[0]);
            assert!(first + 1 < count);
            let moved = value(&honest, "entries_0_0").replacen(
                &format!("position = {first}"),
                &format!("position = {}", first + 1),
                1,
            );
            let changed = honest.replacen(
                assignment(&honest, "entries_0_0"),
                &format!("entries_0_0 = {moved}"),
                1,
            );
            assert_ne!(changed, honest);
            assert_execution_refused(&prover, &changed, "position", "indexed path root");
            continue;
        }
        let start: usize = value(&honest, "start_0_0").trim().parse().unwrap();
        assert!(
            length > 1 && start + length <= count,
            "{query}: expected a bracketed run"
        );
        // A run one leaf short no longer reaches its bracketing neighbour.
        let changed = honest.replacen(
            assignment(&honest, "length_0_0"),
            &format!("length_0_0 = {}", length - 1),
            1,
        );
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "dropped", "indexed adjacency");
        // A leaf of the run offered as its own bracketing neighbour: the quad is
        // dropped from the answer while its real path still verifies.
        let changed = honest
            .replacen(
                assignment(&honest, "length_0_0"),
                &format!("length_0_0 = {}", length - 1),
                1,
            )
            .replacen(
                assignment(&honest, "after_0_0"),
                &format!("after_0_0 = {}", entries[length - 1]),
                1,
            );
        let mut objects = elements(value(&honest, "objects_0_0"));
        assert_eq!(objects.len(), run as usize + 2);
        *objects.last_mut().unwrap() = objects[length - 1].clone();
        let changed = changed.replacen(
            assignment(&honest, "objects_0_0"),
            &format!("objects_0_0 = [{}]", objects.join(",")),
            1,
        );
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "inside", "indexed range side");
        // A leaf added to the run must itself be a real leaf of the signed index
        // tree at the position it claims. The run's last leaf presented a second
        // time one position further on decodes, brackets and matches, and is
        // still refused: its path reconstructs the signed root only at the
        // position it was opened at.
        if (length as u32) < run {
            let mut parts = entries.clone();
            parts[length] = entries[length - 1].replacen(
                &format!("position = {}", start + length - 1),
                &format!("position = {}", start + length),
                1,
            );
            assert_ne!(parts[length], entries[length - 1]);
            let changed = honest
                .replacen(
                    assignment(&honest, "entries_0_0"),
                    &format!("entries_0_0 = [{}]", parts.join(",")),
                    1,
                )
                .replacen(
                    assignment(&honest, "length_0_0"),
                    &format!("length_0_0 = {}", length + 1),
                    1,
                );
            assert_ne!(changed, honest);
            assert_execution_refused(&prover, &changed, "added_leaf", "indexed path root");
        }
        // A bracketing neighbour must stand next to the run, not away from it.
        if start > 0 {
            let changed = honest.replacen(
                assignment(&honest, "before_0_0"),
                &format!(
                    "before_0_0 = {}",
                    value(&honest, "before_0_0").replacen(
                        &format!("position = {}", start - 1),
                        &format!("position = {start}"),
                        1
                    )
                ),
                1,
            );
            assert_ne!(changed, honest);
            assert_execution_refused(&prover, &changed, "non_adjacent", "indexed adjacency");
        }
        // A run that claims to pass the signed end has no proof.
        let changed = honest.replacen(
            assignment(&honest, "start_0_0"),
            &format!("start_0_0 = {count}"),
            1,
        );
        assert_ne!(changed, honest);
        assert_execution_refused(&prover, &changed, "boundary", "indexed boundary");
    }
    support::complete(gate);
}

#[test]
#[ignore = "live integer subtype openings with the pinned nargo"]
fn indexed_integer_boundaries_and_interval() {
    let Some(gate) = support::gate("indexed_integer_boundaries_and_interval", &["nargo", "bb"])
    else {
        return;
    };
    let credentials = [indexed_credential(
        r#"<urn:s> <urn:p> "1"^^<http://www.w3.org/2001/XMLSchema#int> .
<urn:t> <urn:p> "2"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:u> <urn:p> "3"^^<http://www.w3.org/2001/XMLSchema#int> .
"#,
    )];
    let data = [credentials[0].cells(0).unwrap()];
    let policy = authenticated::canonical_policy();
    for query in [
        "ASK { ?s <urn:p> 2 }",
        "ASK { ?s <urn:p> ?o FILTER(?o >= 3 && ?o < 4) }",
    ] {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(1, false));
        assert!(plan.opens_scans_by_index());
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        assert_eq!(trace.result, ResultValue::Ask(true));
        let witness = prover_toml_enveloped(
            &plan,
            &credentials,
            &trace,
            [7; 32],
            [4; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &EnvelopeWitness::default(),
                revealed: None,
            },
        )
        .unwrap();
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        prover.execute(&witness, "integer_subtypes").unwrap();
    }
    support::complete(gate);
}

/// `Plan::validated_access` is the one funnel request creation, code generation
/// and trace evaluation take an indexed access plan from, and it refuses a
/// holder-binding policy there. Deleting that refusal makes the assertions
/// below fail.
#[test]
fn indexed_holder_binding_is_refused_at_preparation() {
    use sparq_zk_query::{envelope_policy, plan::EnvelopeFeatures, statement::EnvelopeInputs};

    let key = sig::SecretKey::from_seed(27).public_key();
    let multikey = sparq_merkle_suite::metadata::multikey(&key).unwrap();
    let credential = indexed_credential(&format!(
        r#"
<urn:subject> <https://www.w3.org/2018/credentials#confidenceMethod> <urn:key> .
<urn:key> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
<urn:key> <https://w3id.org/security#publicKeyMultibase> "{multikey}" .
"#
    ));
    let mut policy = authenticated::canonical_policy();
    assert_eq!(credential.issuer, policy.trust_members[0].key);
    policy.holder_binding = Some(envelope_policy::HolderBinding {
        issuers: Some(vec![policy.trust_members[0].issuer.clone()]),
    });
    let inputs = EnvelopeInputs::from(envelope_policy::derive(&policy).unwrap());
    let features = EnvelopeFeatures::from_policy(&inputs);
    credential.cells(0).unwrap();
    assert!(multikey.len() > profile(1, false).limits().object as usize);

    let temp = tempfile::tempdir().unwrap();
    let compiler = sparq_zk_query::method::Compiler::native(temp.path(), Absent).unwrap();
    for presence in [false, true] {
        let result =
            compiler.prepare_with_envelope_features(ASK, B, None, profile(1, presence), features);
        assert_eq!(
            result.err(),
            Some(Error::Unsupported("indexed holder binding".into()))
        );
    }
}

const TWO: Bounds = Bounds {
    credentials: 2,
    quads_per_credential: 8,
    rows_per_table: 4,
};

fn integer_quad(s: &str, v: u32) -> String {
    format!("<{s}> <urn:p> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n")
}

/// An indexed issuance of `source` by `issuer` under `key`, with the tree salt
/// `salt`.
fn issued(
    source: &str,
    index: u64,
    issuer: &str,
    method: &str,
    key: &sig::SecretKey,
    salt: u64,
) -> Credential {
    let mut c = authenticated::canonical_sign_with_key(source, index, issuer, method, key);
    let config = c
        .credential
        .proof_config
        .replace(poseidon::SCHNORR_POSEIDON2_MERKLE_2026, indexed::NAME);
    c.credential = indexed::issue(&c.credential.document, &config, key, Fr::from(salt)).unwrap();
    c
}

/// The canonical policy with a second trust member, `urn:issuer:2`.
fn two_issuer_policy(second: &sig::SecretKey) -> sparq_zk_query::envelope_policy::PolicyInput {
    let mut policy = authenticated::canonical_policy();
    policy
        .trust_members
        .push(sparq_zk_query::envelope_policy::TrustMember {
            issuer: oxrdf::NamedNode::new("urn:issuer:2").unwrap(),
            verification_method: oxrdf::NamedNode::new("urn:method:2").unwrap(),
            key: second.public_key(),
        });
    policy
}

fn render_pair(
    plan: &sparq_zk_query::plan::Plan,
    policy: &sparq_zk_query::envelope_policy::PolicyInput,
    pair: [&Credential; 2],
) -> Result<String, Error> {
    let data = [pair[0].cells(0).unwrap(), pair[1].cells(1).unwrap()];
    let credentials = [pair[0].clone(), pair[1].clone()];
    let mut trace = evaluate(plan, &data, &SuiteEncoder)?;
    let vocabulary = sparq_zk_query::driver::release_vocabulary(&credentials, &[])?;
    trace.release(plan, &vocabulary, &SuiteEncoder)?;
    prover_toml_enveloped(
        plan,
        &credentials,
        &trace,
        [7; 32],
        [4; 32],
        EnvelopeInput {
            policy,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        },
    )
}

#[test]
fn graph_assembly_requires_one_merkle_member_in_either_order() {
    use sparq_zk_query::{
        credential::{assemble_dataset, assemble_issuer_dataset},
        credential_graphs,
        interp::EncodeTerm,
    };
    let source = integer_quad("urn:s1", 1);
    let base = authenticated::canonical_sign(&source, 0);
    let indexed = indexed_credential(&source);
    let other = indexed_credential(&integer_quad("urn:s1", 2));
    let policy = authenticated::canonical_policy();
    let issuer = SuiteEncoder
        .encode(&policy.trust_members[0].issuer.clone().into())
        .unwrap();
    let plan = lower("ASK { <urn:s1> ?p ?v }", TWO).unwrap();
    let error = Error::Invalid("credential opening suite".into());
    for pair in [
        [base.clone(), indexed.clone()],
        [indexed.clone(), base.clone()],
        [base.clone(), other.clone()],
    ] {
        assert_eq!(
            assemble_issuer_dataset(&pair, &policy.trust_members, [7; 32]).unwrap_err(),
            error
        );
        assert_eq!(
            credential_graphs::canonical_credentials(pair.to_vec()).unwrap_err(),
            error
        );
        assert_eq!(credential_graphs::cells(&pair).unwrap_err(), error);
        assert_eq!(
            credential_graphs::evaluate(&plan, &pair).unwrap_err(),
            error
        );
        let cells = [pair[0].cells(0).unwrap(), pair[1].cells(1).unwrap()];
        assert_eq!(
            assemble_dataset(&cells, &[issuer; 2], [7; 32]).unwrap_err(),
            error
        );
        assert_eq!(
            credential_graphs::evaluate_cells(&plan, &cells, &SuiteEncoder).unwrap_err(),
            error
        );
    }
    let reissue = issued(
        &source,
        0,
        "urn:issuer",
        "urn:method",
        &sig::SecretKey::from_seed(19),
        9,
    );
    for (second, repeated) in [(reissue, true), (other, false)] {
        let cells = [indexed.cells(0).unwrap(), second.cells(1).unwrap()];
        let ordered = credential_graphs::canonical_credentials(vec![indexed.clone(), second]);
        let dataset = assemble_dataset(&cells, &[issuer; 2], [7; 32]);
        let trace = credential_graphs::evaluate_cells(&plan, &cells, &SuiteEncoder);
        if repeated {
            assert_eq!(ordered.unwrap_err(), Error::DuplicateCredential);
            assert_eq!(dataset.unwrap_err(), Error::DuplicateCredential);
            assert_eq!(trace.unwrap_err(), Error::DuplicateCredential);
        } else {
            assert_eq!(ordered.unwrap().len(), 2);
            assert_eq!(dataset.unwrap().credential_counts(), &[4, 4]);
            assert_eq!(trace.unwrap().result, ResultValue::Ask(true));
        }
    }
    let original = [
        base,
        authenticated::canonical_sign(&integer_quad("urn:s1", 2), 1),
    ];
    assert!(assemble_issuer_dataset(&original, &policy.trust_members, [7; 32]).is_ok());
}

#[test]
fn indexed_fixtures_require_the_canonical_envelope_in_both_signature_modes() {
    use sparq_zk_query::{statement::EnvelopeInputs, witness};
    let mut cred = credential();
    cred.issuer_siblings = authenticated::sign("<urn:s> <urn:p> <urn:o> .", 0).issuer_siblings;
    let root = cred.issuer_root().unwrap();
    let envelope = EnvelopeInputs::issuer_only(root);
    let data = [cred.cells(0).unwrap()];
    let credentials = [cred];
    for (query, presence) in [(ASK, false), (ASK, true), ("ASK { <urn:s1> ?p ?v }", false)] {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(4, presence));
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let error = Error::Unsupported("indexed opening requires canonical envelope".into());
        assert_eq!(codegen::generate_suite_fixture(&plan).unwrap_err(), error);
        assert_eq!(
            codegen::generate_operator_fixture(&plan).unwrap_err(),
            error
        );
        assert_eq!(
            witness::prover_toml_suite_fixture(&plan, &credentials, &trace, [7; 32], [4; 32], root)
                .unwrap_err(),
            error
        );
        assert_eq!(
            witness::prover_toml_suite_fixture_revealed(
                &plan,
                &credentials,
                &trace,
                [7; 32],
                [4; 32],
                &envelope,
            )
            .unwrap_err(),
            error
        );
        assert_eq!(
            sparq_zk_query::witness_closed::prover_toml(
                &plan,
                &credentials,
                &trace,
                [7; 32],
                [4; 32],
                root,
            )
            .unwrap_err(),
            error
        );
        assert_eq!(
            witness::prover_toml(&plan, &data, &SuiteEncoder, &trace, [7; 32], [4; 32])
                .unwrap_err(),
            error
        );
    }
}

/// For path and range scans, `indexed::check_admission` checks the member
/// of every input before applying the one-credential-per-issuer rule.
#[test]
fn an_indexed_opening_admits_one_credential_per_issuer() {
    let first = sig::SecretKey::from_seed(19);
    let second = sig::SecretKey::from_seed(21);
    let one = issued(
        &integer_quad("urn:s1", 1),
        0,
        "urn:issuer",
        "urn:method",
        &first,
        7,
    );
    // The same issuer IRI and key in a second slot: one issuer, two credentials.
    let same = issued(
        &integer_quad("urn:s2", 2),
        1,
        "urn:issuer",
        "urn:method",
        &first,
        8,
    );
    let other = issued(
        &integer_quad("urn:s2", 2),
        1,
        "urn:issuer:2",
        "urn:method:2",
        &second,
        8,
    );
    assert_eq!(one.issuer, same.issuer);
    assert_ne!(one.issuer, other.issuer);
    // The same quads from the same issuer under a fresh tree salt.
    let reissued = issued(
        &integer_quad("urn:s1", 1),
        0,
        "urn:issuer",
        "urn:method",
        &first,
        9,
    );
    let policy = two_issuer_policy(&second);

    let original = authenticated::canonical_sign(&integer_quad("urn:s1", 1), 0);
    for presence in [false, true] {
        let opened = lower("ASK { ?s <urn:p> ?v }", TWO)
            .unwrap()
            .with_opening_profile(profile(1, presence));
        assert!(opened.opens_scans_by_index());
        for pair in [[&one, &original], [&original, &one]] {
            assert_eq!(
                render_pair(&opened, &policy, pair).unwrap_err(),
                Error::Invalid("credential opening suite".into())
            );
        }
        for pair in [[&one, &same], [&one, &reissued]] {
            let error = render_pair(&opened, &policy, pair).unwrap_err();
            assert_eq!(error, Error::Invalid("indexed issuer repeated".into()));
            assert_eq!(
                error.to_string(),
                "invalid query-method input: indexed issuer repeated"
            );
        }
        assert!(render_pair(&opened, &policy, [&one, &other]).is_ok());
    }
}

/// Full indexed openings use the shared credential admission check for
/// distinct pairs of issuer and unsalted content across tree salts.
#[test]
fn indexed_fallback_admits_two_credentials_only_when_issuer_or_content_differs() {
    let first = sig::SecretKey::from_seed(19);
    let second = sig::SecretKey::from_seed(21);
    let one = issued(
        &integer_quad("urn:s1", 1),
        0,
        "urn:issuer",
        "urn:method",
        &first,
        7,
    );
    let reissued = issued(
        &integer_quad("urn:s1", 1),
        0,
        "urn:issuer",
        "urn:method",
        &first,
        9,
    );
    let different = issued(
        &integer_quad("urn:s2", 2),
        1,
        "urn:issuer",
        "urn:method",
        &first,
        8,
    );
    let other_issuer = issued(
        &integer_quad("urn:s1", 1),
        1,
        "urn:issuer:2",
        "urn:method:2",
        &second,
        9,
    );
    // Equal canonical quads, different salted messages.
    assert_eq!(one.credential.document, reissued.credential.document);
    assert_ne!(
        one.signed_message().unwrap(),
        reissued.signed_message().unwrap()
    );
    let policy = two_issuer_policy(&second);

    let whole = lower("ASK { <urn:s1> ?p ?v }", TWO)
        .unwrap()
        .with_opening_profile(profile(1, false));
    assert!(!whole.opens_scans_by_index());
    for pair in [[&one, &reissued], [&reissued, &one]] {
        let error = render_pair(&whole, &policy, pair).unwrap_err();
        assert_eq!(error, Error::DuplicateCredential);
        assert_eq!(
            error.to_string(),
            "CREDENTIAL_NOT_ADMITTED_ERROR: duplicate credential content"
        );
    }
    assert!(render_pair(&whole, &policy, [&one, &different]).is_ok());
    assert!(render_pair(&whole, &policy, [&one, &other_issuer]).is_ok());

    let assemble = |pair: [&Credential; 2]| {
        sparq_zk_query::credential::assemble_issuer_dataset(
            &[pair[0].clone(), pair[1].clone()],
            &policy.trust_members,
            [7; 32],
        )
        .map(|_| ())
    };
    assert_eq!(assemble([&one, &reissued]), Err(Error::DuplicateCredential));
    assert_eq!(assemble([&reissued, &one]), Err(Error::DuplicateCredential));
    assert_eq!(assemble([&one, &different]), Ok(()));
    assert_eq!(assemble([&one, &other_issuer]), Ok(()));
}

/// Keep the issuer scan and its first source row fixed while changing only the
/// claim object in the second slot. Both executions use the same full opening.
#[test]
#[ignore = "live two-slot indexed fallback with the pinned nargo"]
fn indexed_fallback_executes_content_comparison() {
    use sparq_zk_query::{credential::dataset_commitment, statement::Statement};
    let Some(gate) = support::gate(
        "indexed_fallback_executes_content_comparison",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let bounds = Bounds {
        credentials: 2,
        quads_per_credential: 4,
        rows_per_table: 2,
    };
    let plan = lower("ASK { <urn:credential> ?p <urn:issuer> }", bounds)
        .unwrap()
        .with_opening_profile(profile(1, false));
    assert!(!plan.opens_scans_by_index());
    let key = sig::SecretKey::from_seed(19);
    let issue = |object: &str, salt| {
        let claim = format!("<urn:s1> <urn:p> <{object}> .\n");
        issued(&claim, 0, "urn:issuer", "urn:method", &key, salt)
    };
    let first = issue("urn:o", 7);
    let changed = issue("urn:y", 9);
    let reissued = issue("urn:o", 9);
    let policy = authenticated::canonical_policy();
    let valid = render_pair(&plan, &policy, [&first, &changed]).unwrap();
    let donor = render_pair(&plan, &policy, [&changed, &reissued]).unwrap();

    // Assemble the repeated pair directly from two signed slots. Rebind the
    // ordered commitment and public statement to those exact credentials.
    let mut repeated = valid.clone();
    for name in [
        "credential_1",
        "credential_proof_1",
        "header_1",
        "envelope_1",
    ] {
        repeated = repeated.replacen(assignment(&valid, name), assignment(&donor, name), 1);
    }
    let statement = Statement::for_answer(
        &plan,
        [7; 32],
        dataset_commitment(&[first, reissued], [4; 32]).unwrap(),
        1,
        &sparq_zk_query::answer::Answer::Ask(true),
    )
    .unwrap();
    repeated = repeated.replacen(
        assignment(&valid, "input_commitment"),
        &format!("input_commitment = {:?}", statement.input_commitment),
        1,
    );

    let package = codegen::generate(&plan).unwrap();
    let workspace = Workspace::new(&package);
    let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
    prover.execute(&valid, "changed_claim").unwrap();
    assert_execution_refused(
        &prover,
        &repeated,
        "reissue",
        "duplicate credential content",
    );
    support::complete(gate);
}

/// The Poseidon2 commitment in the relation path, range and full opening programs.
#[test]
#[ignore = "live generated programs with the pinned nargo and bb"]
fn poseidon2_commitment_executes_in_every_opening() {
    use sparq_zk_query::{credential::dataset_commitment, plan::CommitmentHash};
    let Some(gate) = support::gate(
        "poseidon2_commitment_executes_in_every_opening",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let credentials = [credential()];
    let policy = authenticated::canonical_policy();
    for (query, opening) in [
        (ASK, profile(1, true)),
        (RANGE, profile(3, false)),
        ("ASK { <urn:s2> ?p ?v }", profile(1, false)),
    ] {
        let sha = lower(query, B).unwrap().with_opening_profile(opening);
        let plan = sha.clone().with_commitment_hash(CommitmentHash::Poseidon2);
        let mut trace =
            evaluate(&plan, &[credentials[0].cells(0).unwrap()], &SuiteEncoder).unwrap();
        let vocabulary = sparq_zk_query::driver::release_vocabulary(&credentials, &[]).unwrap();
        trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
        let input = EnvelopeInput {
            policy: &policy,
            evidence: &EnvelopeWitness::default(),
            revealed: None,
        };
        let honest =
            prover_toml_enveloped(&plan, &credentials, &trace, [7; 32], [4; 32], input).unwrap();
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let prover = ProgramProver::new(&workspace.0, &package.name).unwrap();
        prover.execute(&honest, "honest").unwrap();
        let other = dataset_commitment(&credentials, [4; 32]).unwrap();
        for (tag, name, value) in [
            ("sha256", "input_commitment", other),
            ("salt", "presentation_salt", [5; 32]),
        ] {
            let changed =
                honest.replacen(assignment(&honest, name), &format!("{name} = {value:?}"), 1);
            assert_ne!(changed, honest);
            assert_execution_refused(&prover, &changed, tag, "suite dataset commitment");
        }
    }
    support::complete(gate);
}

/// Generated indexed programs compile under the pinned compiler: a range scan
/// whose three positions are constants, whose free slots and missing bounds
/// name `unbound` through the shared wiring, and a two-credential full fallback,
/// which compares issuers and content values. Compiling, rather than reading
/// the source, is what checks that every helper the program names is imported.
#[test]
#[ignore = "live generated indexed programs with the pinned nargo"]
fn generated_indexed_programs_compile() {
    let Some(gate) = support::gate("generated_indexed_programs_compile", &["nargo"]) else {
        return;
    };
    const CATALOGUE: Bounds = Bounds {
        credentials: 1,
        quads_per_credential: 8,
        rows_per_table: 2,
    };
    let constants = lower("ASK { <urn:s> <urn:p> <urn:o> }", CATALOGUE)
        .unwrap()
        .with_opening_profile(profile(1, false));
    assert!(constants.opens_scans_by_index());
    let fallback = lower("ASK { <urn:s1> ?p ?v }", TWO)
        .unwrap()
        .with_opening_profile(profile(1, false));
    assert!(!fallback.opens_scans_by_index());
    for plan in [constants, fallback] {
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let out = support::live_tool(&gate, "nargo")
            .arg("check")
            .arg("--program-dir")
            .arg(&workspace.0)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    support::complete(gate);
}

/// A range that fixes or bounds an object checks the comparison key of every leaf
/// that it opens, whatever its datatype. A filter that no range covers does so for
/// each row of its input. Neither may make a program that is hard to prove.
#[test]
#[ignore = "live generated indexed programs with the pinned nargo and bb"]
fn programs_that_check_object_keys_stay_small() {
    let Some(gate) = support::gate(
        "programs_that_check_object_keys_stay_small",
        &["nargo", "bb"],
    ) else {
        return;
    };
    let joined = "ASK { ?s <urn:p> <urn:a> ; <urn:q> <urn:b> }";
    let outside = "ASK { ?s <urn:p> ?v ; <urn:q> ?w FILTER(?v < ?w) }";
    for query in [joined, RANGE, outside] {
        let bounds = Bounds {
            rows_per_table: 2,
            ..B
        };
        let plan = lower(query, bounds)
            .unwrap()
            .with_opening_profile(profile(1, false));
        assert_eq!(plan.opens_scans_by_index(), query != outside, "{query}");
        let package = codegen::generate(&plan).unwrap();
        let workspace = Workspace::new(&package);
        let driver = ProgramProver::new(&workspace.0, &package.name).unwrap();
        let out = support::live_tool(&gate, "bb")
            .args(["gates", "-s", "ultra_honk", "-t", "noir-recursive", "-b"])
            .arg(driver.compile().unwrap())
            .output()
            .unwrap();
        assert!(out.status.success(), "{query}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let gates = report["functions"][0]["circuit_size"].as_u64().unwrap();
        assert!(gates <= 1 << 17, "{gates} gates: {query}");
    }
    support::complete(gate);
}

/// Opened scans change the relation the method proves, so an indexed profile
/// declares its own provisional method identifier and every other profile keeps
/// the original one. The descriptor and `request::method` are two of the three
/// surfaces that carry it; the third, the request's canonical RDF, is asserted
/// in `sparq-zk-query-wasm`. Making `request::method` constant makes the
/// assertions below fail.
#[test]
fn the_declared_method_identifier_follows_the_opening_profile() {
    use sparq_zk_query::{
        capacity::EcdsaBounds,
        request::{descriptor, method, ECDSA_SUITE, INDEXED_METHOD, INDEXED_SUITE, METHOD, SUITE},
    };
    let key = vec![37; 8];
    let declared = |p: OpeningProfile| {
        let plan = lower(ASK, B).unwrap().with_opening_profile(p);
        let iri = descriptor(&plan, &key)
            .unwrap()
            .method()
            .as_str()
            .to_owned();
        assert_eq!(iri, method(p));
        iri
    };
    for p in [profile(1, false), profile(64, false), profile(1, true)] {
        assert_eq!(declared(p), INDEXED_METHOD);
        assert_eq!(p.suite(), INDEXED_SUITE);
    }
    for p in [
        OpeningProfile::Solid,
        OpeningProfile::Extended,
        OpeningProfile::LongObjects,
    ] {
        assert_eq!(declared(p), METHOD);
        assert_eq!(p.suite(), SUITE);
    }
    let ecdsa = OpeningProfile::EcdsaRdfc2019(EcdsaBounds {
        document_bytes: 1024,
        config_bytes: 512,
    });
    assert_eq!(declared(ecdsa), METHOD);
    assert_eq!(ecdsa.suite(), ECDSA_SUITE);
    assert_eq!(
        credential().cells_with_profile(0, ecdsa).unwrap_err(),
        Error::Invalid("credential suite mismatch".into())
    );
}

/// A filter read over an opened run is the ordinary value read, so it admits
/// every comparison class. A zoned value and an equal zone-free one have no order,
/// so that filter keeps no row.
#[test]
fn an_indexed_filter_read_admits_every_comparison_class() {
    let dt = |lexical: &str| format!("\"{lexical}\"^^<http://www.w3.org/2001/XMLSchema#dateTime>");
    let policy = authenticated::canonical_policy();
    let render = |object: &str, constant: &str| {
        let credential = indexed_credential(&format!("<urn:s1> <urn:p> {object} .\n"));
        let query = format!("ASK {{ ?s <urn:p> ?o FILTER(?o > {constant}) }}");
        let plan = lower(&query, B)
            .unwrap()
            .with_opening_profile(profile(1, false));
        let data = [credential
            .cells_with_profile(0, plan.opening_profile())
            .unwrap()];
        let trace = evaluate(&plan, &data, &SuiteEncoder)?;
        prover_toml_enveloped(
            &plan,
            &[credential],
            &trace,
            [7; 32],
            [4; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &EnvelopeWitness::default(),
                revealed: None,
            },
        )
        .map(|_| trace.result)
    };
    let zoned = dt("2026-01-01T00:00:00Z");
    let local = dt("2026-01-01T00:00:00");
    let answer = |holds| Ok(ResultValue::Ask(holds));
    assert_eq!(render(&zoned, &dt("2025-01-01T00:00:00Z")), answer(true));
    assert_eq!(render(&local, &dt("2025-01-01T00:00:00")), answer(true));
    for (object, constant) in [(&zoned, &local), (&local, &zoned)] {
        assert_eq!(render(object, constant), answer(false));
    }
}

/// Ordinary and closed value reads under the indexed profile use the read checker
/// and the rendered opening of every other profile, so a credential an ordinary
/// filter reads is one a closed read reads as well.
#[test]
fn ordinary_and_closed_value_reads_share_the_profile_s_selection() {
    let xsd = |t: &str| format!("http://www.w3.org/2001/XMLSchema#{t}");
    // A built-in integer subtype: the comparison key reads it as a decimal,
    // and the datatype IRI fits the datatype backing.
    let source = format!("<urn:s1> <urn:p> \"2\"^^<{}> .\n", xsd("int"));
    let credential = indexed_credential(&source);
    let policy = authenticated::canonical_policy();
    let render = |query: &str| {
        let plan = lower(query, B)
            .unwrap()
            .with_opening_profile(profile(1, false));
        let data = [credential
            .cells_with_profile(0, plan.opening_profile())
            .unwrap()];
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        let source = codegen::generate(&plan)
            .unwrap()
            .files
            .into_values()
            .collect::<String>();
        let witness = prover_toml_enveloped(
            &plan,
            std::slice::from_ref(&credential),
            &trace,
            [7; 32],
            [4; 32],
            EnvelopeInput {
                policy: &policy,
                evidence: &EnvelopeWitness::default(),
                revealed: None,
            },
        );
        (plan.opens_scans_by_index(), source, witness)
    };
    // An ordinary filter read over an opened run.
    let ordinary = render("ASK { ?s <urn:p> ?o FILTER(?o > 1) }");
    assert!(ordinary.0);
    assert!(ordinary.1.contains("ops_core_reads::check_profiled"));
    assert!(ordinary.2.is_ok(), "{:?}", ordinary.2.err());
    // A computed column is a closed node, so the same profile opens every
    // credential whole and reads the same literal through a closed read site.
    let closed = render("SELECT ?s (?o > 1 AS ?a) WHERE { ?s <urn:p> ?o }");
    assert!(!closed.0);
    assert!(closed.1.contains("ops_core_reads::check_profiled"));
    assert!(closed.2.is_ok(), "{:?}", closed.2.err());
}

/// A selector that fixes an object reads the comparison key of every leaf of
/// its run and of both bracketing neighbours, so each of those object literals
/// is opened over the opening profile's object capacity and the suite's
/// 41-byte datatype capacity. Each refusal names the capacity it is about.
/// Removing the datatype name from `witness::opening_fields` makes the last
/// refusal below fail.
#[test]
fn a_selector_run_and_its_neighbours_open_within_their_backings() {
    let xsd = |t: &str| format!("http://www.w3.org/2001/XMLSchema#{t}");
    let quad = |s: &str, value: &str, datatype: &str| {
        format!("<urn:{s}> <urn:p> \"{value}\"^^<{}> .\n", xsd(datatype))
    };
    let query = format!(
        "SELECT ?s WHERE {{ ?s <urn:p> \"2\"^^<{}> }}",
        xsd("integer")
    );
    // The run is the one match; `lo` brackets it below and `hi` above.
    let render = |lo: String, hi: String| {
        let credential = indexed_credential(&format!("{lo}{}{hi}", quad("mid", "2", "integer")));
        let data = [credential.cells(0).unwrap()];
        let plan = lower(&query, B)
            .unwrap()
            .with_opening_profile(profile(1, false));
        assert!(plan.opens_scans_by_index());
        let trace = evaluate(&plan, &data, &SuiteEncoder).unwrap();
        prover_toml_enveloped(
            &plan,
            &[credential],
            &trace,
            [7; 32],
            [4; 32],
            EnvelopeInput {
                policy: &authenticated::canonical_policy(),
                evidence: &EnvelopeWitness::default(),
                revealed: None,
            },
        )
    };
    let padded =
        |digits: usize, value: &str| format!("{}{value}", "0".repeat(digits - value.len()));
    let capacity = profile(1, false).limits().object as usize;
    // Both neighbours at exactly the object capacity, on both sides.
    assert!(render(
        quad("lo", &padded(capacity, "1"), "integer"),
        quad("hi", &padded(capacity, "30"), "integer")
    )
    .is_ok());
    // One byte over it, on either side. The profile's own quad check names it
    // ahead of the backing.
    let over = Some(Error::Capacity("opening profile lexical bytes".into()));
    assert_eq!(
        render(
            quad("lo", &padded(capacity + 1, "1"), "integer"),
            quad("hi", "3", "integer")
        )
        .err(),
        over
    );
    assert_eq!(
        render(
            quad("lo", "1", "integer"),
            quad("hi", &padded(capacity + 1, "30"), "integer")
        )
        .err(),
        over
    );
    // A neighbour of the same comparison class whose datatype IRI is longer
    // than the datatype backing.
    assert!(xsd("unsignedInt").len() > profile(1, false).limits().datatype as usize);
    assert_eq!(
        render(quad("lo", "1", "unsignedInt"), quad("hi", "3", "integer")).err(),
        Some(Error::Capacity("term opening datatype bytes".into()))
    );
}

/// A backend that compiles nothing. Only its presence matters here.
struct Absent;
impl sparq_zk_query::driver::NativeBackend for Absent {
    fn compile(
        &self,
        _: &sparq_zk_query::plan::Plan,
        _: &std::path::Path,
    ) -> Result<(serde_json::Value, Vec<u8>), Error> {
        Ok((serde_json::Value::Null, vec![]))
    }
    fn prove(
        &self,
        _: &sparq_zk_query::plan::Plan,
        _: sparq_zk_query::driver::BackendWitness<'_>,
        _: &std::path::Path,
    ) -> Result<sparq_zk_compose::driver::ProofArtifacts, Error> {
        Err(Error::Unsupported("stub".into()))
    }
    fn verify(&self, _: &[u8], _: &[u8], _: &[u8], _: &std::path::Path) -> Result<bool, Error> {
        Ok(false)
    }
}

/// The indexed openings are generated Noir programs, so a compiler configured
/// with a native backend must refuse them by name instead of compiling a program
/// that would silently drop the index checks.
#[test]
fn a_native_backend_refuses_an_indexed_opening() {
    let temp = tempfile::tempdir().unwrap();
    let compiler = sparq_zk_query::method::Compiler::native(temp.path(), Absent).unwrap();
    let indexed = compiler.prepare_with_opening_profile(ASK, B, None, profile(1, true));
    assert!(
        matches!(&indexed,Err(Error::Unsupported(name)) if name=="indexed opening requires Noir"),
        "{:?}",
        indexed.err()
    );
}
