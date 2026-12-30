//! Quantity windows use a public dictionary order within each rank.
mod aggregates;
mod canonical;
mod consumers;
mod extrema;
mod products;
mod promotion;
use super::*;

pub(super) fn issue(salt: u8, facts: &[(&str, &str, &str)]) -> Credential {
    issue_page("p", salt, facts)
}

pub(super) fn issue_page(page: &str, salt: u8, facts: &[(&str, &str, &str)]) -> Credential {
    let mut doc = licence(1, &[], false).document;
    for (subject, value, ty) in facts {
        doc += &format!(
            "<urn:{subject}> <urn:payments:{page}> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#{ty}> .\n"
        );
    }
    columns::issue_for(
        columns::NUMERIC_SCHEMA,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [salt; 32],
        Default::default(),
    )
    .unwrap()
}

#[test]
fn numeric_ranks_precede_dictionary_ties_at_every_cut() {
    // The lexical, inline and value orders all differ. A single subject
    // allows both index sets to visit the same object sequence.
    for page in ["p", "q", "amount"] {
        let a = issue_page(page, 1, &[("s", "1", "integer"), ("s", "01", "integer")]);
        let b = issue_page(page, 2, &[("s", "1.0", "decimal"), ("s", "1", "decimal")]);
        let c = issue_page(page, 3, &[("s", "2", "integer"), ("s", "02", "integer")]);
        let d = issue_page(page, 4, &[("s", "-0", "integer"), ("s", "0", "integer")]);
        let docs = [&a, &b, &c, &d];
        let graph = reference(&docs);
        let wallet = docs.map(|c| Imported::import(c).unwrap());
        let mut entries = wallet.iter().collect::<Vec<_>>();
        for dir in ["ASC", "DESC"] {
            let mut full = window(&format!("ORDER BY {dir}(?x)"), 4);
            full.query = full.query.replace(" :p ", &format!(" :{page} "));
            let all = evaluate(&full, &entries);
            compare(&full, &graph, &all);
            let sequence = &all.statement.release.select.as_ref().unwrap().rows;
            assert_eq!(sequence.len(), 8);
            for start in 0..8 {
                let mut r = window(&format!("ORDER BY {dir}(?x) OFFSET {start} LIMIT 1"), 4);
                r.query = r.query.replace(" :p ", &format!(" :{page} "));
                assert_eq!(r.explain().steps.last().unwrap().operator, "quantity slice");
                let p = evaluate(&r, &entries);
                compare(&r, &graph, &p);
                assert_eq!(
                    p.statement.release.select.as_ref().unwrap().rows,
                    sequence[start..=start]
                );
                assert!(p.statement.answer);
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                let index = columns::table::PAGES
                    .iter()
                    .position(|(name, _)| *name == format!("urn:payments:{page}"))
                    .unwrap();
                let mut changed = p.clone();
                changed.slots[0].table.quantity_keys[index].swap(0, 1);
                assert!(!valid(&t, changed));
                let mut select = p.statement.release.select.clone().unwrap();
                assert!(valid(&t, repack(&p, select.clone())));
                let alternate = match &select.rows[0][0] {
                    Some(Term::Literal(l)) if l.value() == "2" => "02",
                    Some(Term::Literal(l)) if l.value() == "02" => "2",
                    Some(Term::Literal(l)) if matches!(l.value(), "0" | "-0") => {
                        if l.value() == "0" {
                            "-0"
                        } else {
                            "0"
                        }
                    }
                    Some(Term::Literal(l))
                        if l.value() == "1" && l.datatype() == oxrdf::vocab::xsd::INTEGER =>
                    {
                        "01"
                    }
                    _ => "1",
                };
                select.rows[0][0] = Some(
                    oxrdf::Literal::new_typed_literal(alternate, oxrdf::vocab::xsd::INTEGER).into(),
                );
                assert!(!valid(&t, repack(&p, select)));
                entries.rotate_left(1);
            }
        }
    }
}

#[test]
fn ordered_quantity_cut_binds_the_winning_spelling() {
    let r = window("ORDER BY ?x OFFSET 1 LIMIT 1", 1);
    let t = local(r.shape().unwrap());
    let a = issue(1, &[("a", "1", "integer"), ("z", "01", "integer")]);
    let b = issue(2, &[("z", "1", "integer"), ("a", "01", "integer")]);
    let first = evaluate(&r, &[&Imported::import(&a).unwrap()]);
    let swapped = evaluate(&r, &[&Imported::import(&b).unwrap()]);
    assert_eq!(
        first.statement.release.words,
        swapped.statement.release.words
    );
    assert_eq!(
        first.statement.release.select.as_ref().unwrap().rows,
        [vec![Some(oxrdf::Literal::from(1).into())]]
    );
    assert!(valid(&t, first.clone()));
    assert!(valid(&t, swapped));
    let mut changed = first.clone();
    changed.slots[0].table.quantity_keys[6].swap(0, 1);
    assert!(!valid(&t, changed));
    let mut select = first.statement.release.select.clone().unwrap();
    assert!(valid(&t, repack(&first, select.clone())));
    select.rows[0][0] =
        Some(oxrdf::Literal::new_typed_literal("01", oxrdf::vocab::xsd::INTEGER).into());
    assert!(!valid(&t, repack(&first, select)));
}

pub(super) fn window(suffix: &str, slots: u8) -> Request {
    let mut r = req(&format!("SELECT ?x {{ ?s :p ?x }} {suffix}"), slots);
    for k in &mut r.issuers {
        k.schema = columns::NUMERIC_SCHEMA;
    }
    r.max_results = 64;
    r
}

// Build the reference from plain RDF alone. Intern all default-graph
// IRIs first so an earlier object cannot decide a later subject tie.
// The engine itself assigns inline IDs and chooses the index to scan.
pub(super) fn reference(docs: &[&Credential]) -> sparq_core::Graph {
    use sparq_core::{dict::Dict, Graph};
    use std::collections::BTreeSet;

    let data = columns::dataset(docs, &[3; 32], METHOD).unwrap();
    let mut triples: Vec<[Term; 3]> = data
        .iter()
        .filter(|q| q.graph_name == oxrdf::GraphNameRef::DefaultGraph)
        .map(|q| {
            [
                q.subject.into_owned().into(),
                q.predicate.into_owned().into(),
                q.object.into_owned(),
            ]
        })
        .collect();
    let iris: BTreeSet<_> = triples
        .iter()
        .flatten()
        .filter_map(|term| match term {
            Term::NamedNode(iri) => Some(iri.as_str()),
            _ => None,
        })
        .collect();
    let mut dict = Dict::new();
    for iri in iris {
        dict.intern_iri(iri);
    }
    triples.sort_by_cached_key(|triple| triple[2].to_string());
    let ids = triples
        .into_iter()
        .map(|triple| triple.map(|t| dict.intern(&t)))
        .collect();
    let mut graph = Graph::from_parts(dict, ids);
    let input = data
        .iter()
        .filter(|q| q.graph_name != oxrdf::GraphNameRef::DefaultGraph)
        .map(|q| format!("{q} .\n"))
        .collect::<String>();
    let mut named = Graph::load_dataset_with_base(&input, "nquads", "urn:dataset").unwrap();
    graph.extend_named(named.take_named().unwrap()).unwrap();
    graph
}

#[test]
fn every_quantity_boundary_matches_the_dictionary() {
    // A single subject exercises the same object order under both the
    // full PSO and compact POS index sets. Include a last-byte difference,
    // equal lexical forms with different types and both inline endpoints.
    let stem = "0".repeat(127);
    let a = issue(
        1,
        &[
            ("s", "1073741823", "integer"),
            ("s", "1073741824", "integer"),
        ],
    );
    let b = issue(2, &[("s", "01", "integer"), ("s", "01", "decimal")]);
    let c = issue(3, &[("s", "0", "integer"), ("s", "-3", "integer")]);
    let d = issue(
        4,
        &[
            ("s", &format!("{stem}9"), "integer"),
            ("s", &format!("{stem}8"), "integer"),
        ],
    );
    let docs = [&a, &b, &c, &d];
    let graph = reference(&docs);
    let wallet = docs.map(|c| Imported::import(c).unwrap());
    let mut entries = wallet.iter().collect::<Vec<_>>();
    for index in 0..=8 {
        let constant = window(&format!("ORDER BY (1) OFFSET {index} LIMIT 1"), 4);
        if index < 8 {
            consumers::refuse(
                &constant,
                "private slice ORDER BY key variation not established",
            );
        }
        // One subject makes each object a tie on a real row key.
        let r = short_iris(window(&format!("ORDER BY ?s OFFSET {index} LIMIT 1"), 4));
        let p = evaluate(&r, &entries);
        compare(&r, &graph, &p);
        assert_eq!(p.statement.answer, index != 8);
        entries.rotate_left(1);
    }
    for suffix in [
        "LIMIT 0",
        "LIMIT 8",
        "ORDER BY ?s OFFSET 1",
        "ORDER BY ?s OFFSET 4 LIMIT 3",
        "ORDER BY DESC(?x) LIMIT 1",
    ] {
        let mut r = window(suffix, 4);
        if suffix.starts_with("ORDER BY ?s") {
            r = short_iris(r);
        }
        let plan = r.explain();
        assert!(plan.first_failure.is_none());
        assert_eq!(
            plan.steps.last().unwrap().operator == "quantity slice",
            suffix.starts_with("ORDER BY")
        );
        let p = evaluate(&r, &entries);
        compare(&r, &graph, &p);
    }
}

#[test]
fn signed_quantity_order_survives_reissue_and_hidden_subject_changes() {
    let a = issue(1, &[("a", "0", "integer"), ("z", "01", "integer")]);
    let b = issue(2, &[("z", "0", "integer"), ("a", "01", "integer")]);
    let c = issue(3, &[("y", "01", "integer")]);
    let d = issue(4, &[("a", "0", "integer"), ("z", "01", "integer")]);
    let mut previous = a.clone();
    previous.schema = u64::from_be_bytes(*b"NUMERIC3");
    assert!(Imported::import(&previous).is_err());
    let inputs = [&a, &b, &c, &d].map(|c| Imported::import(c).unwrap());
    let r = window("ORDER BY DESC(?x) LIMIT 1", 1);
    let t = local(r.shape().unwrap());
    let original = evaluate(&r, &[&inputs[0]]);
    let expected: Term = oxrdf::Literal::new_typed_literal("01", oxrdf::vocab::xsd::INTEGER).into();
    assert_eq!(
        original.statement.release.select.as_ref().unwrap().rows,
        [vec![Some(expected)]]
    );
    for entry in &inputs {
        let p = evaluate(&r, &[entry]);
        assert_eq!(p.statement.release.words, original.statement.release.words);
        assert_eq!(p.clone().assign(t.variables).unwrap().len(), t.variables);
        assert!(valid(&t, p));
    }
    for i in 0..columns::table::QUANTITY_WORDS {
        let mut changed = original.clone();
        changed.slots[0].table.quantity_keys[6][0][i] += Fr::from(1);
        assert!(!valid(&t, changed));
    }
    let mut swapped = original.clone();
    swapped.slots[0].table.quantity_keys[6].swap(0, 1);
    assert!(!valid(&t, swapped));
    let mut padded = evaluate(&r, &[&inputs[2]]);
    padded.slots[0].table.quantity_keys[6][1][0] = Fr::from(1);
    assert!(!valid(&t, padded));
    // Even a well-formed release of another live object must fail.
    let mut wrong = original;
    let mut select = wrong.statement.release.select.clone().unwrap();
    select.rows[0][0] = Some(oxrdf::Literal::from(0).into());
    wrong.statement.release = wrong
        .statement
        .shape
        .program
        .as_ref()
        .unwrap()
        .release(Some(select))
        .unwrap();
    assert!(!valid(&t, wrong));

    let r = window("ORDER BY DESC(?x) OFFSET 1", 2);
    let both = evaluate(&r, &[&inputs[0], &inputs[1]]);
    let reversed = evaluate(&r, &[&inputs[1], &inputs[0]]);
    assert_eq!(
        both.statement.release.words,
        reversed.statement.release.words
    );
    let released = both.statement.release.select.as_ref().unwrap();
    assert_eq!(released.rows.len(), 3);
    assert_eq!(
        released
            .rows
            .iter()
            .filter(|x| x[0] == Some(oxrdf::Literal::from(0).into()))
            .count(),
        2
    );
    let t = local(r.shape().unwrap());
    assert!(valid(&t, both.clone()));
    assert!(valid(&t, reversed));
    let mut wrong = both;
    wrong.statement.release.words[0] += Fr::from(1);
    assert!(!valid(&t, wrong));
    if !sparq_core::store::BUILT.contains(&sparq_core::store::Perm::Pso) {
        compare(
            &r,
            &reference(&[&a, &b]),
            &evaluate(&r, &[&inputs[0], &inputs[1]]),
        );
    }
}

#[test]
fn quantity_proofs_bind_the_window_and_hide_discarded_values() {
    prove_window("ORDER BY ASC(?x) LIMIT 1", "1", 1);
    prove_window("ORDER BY DESC(?x) LIMIT 1", "0", 0);
}

fn prove_window(suffix: &str, other: &str, alternate: i64) {
    use crate::service::StoredRequest;
    let r = window(suffix, 1);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let original = StoredRequest::create(r.clone(), &owner, [3; 32]).unwrap();
    let local = StoredRequest::read(original.bytes(), r.issuers.clone(), &approved).unwrap();
    let current = std::str::from_utf8(original.bytes()).unwrap();
    for old in [
        "algebra-bn254-v6",
        "algebra-bn254-v7",
        "algebra-bn254-v13",
        "algebra-bn254-v14",
        "algebra-bn254-v15",
        "algebra-bn254-v16",
    ] {
        let legacy = current.replace(crate::PROFILE, old);
        assert_ne!(legacy, current);
        assert!(matches!(
            StoredRequest::read(legacy.as_bytes(), r.issuers.clone(), &approved),
            Err(Error::Refused)
        ));
    }
    let mut first = None;
    for document in [
        issue(1, &[("a", "01", "integer")]),
        issue(2, &[("b", other, "integer"), ("b", "01", "integer")]),
    ] {
        let graph = reference(&[&document]);
        let expected = sparq_engine::query(&graph, &r.query).unwrap();
        let clock = crate::tests::Clock::new(1);
        let slot = service::ReleaseSlot {
            at: 5,
            clock: &clock,
            consent: &|req, evidence| {
                assert_eq!(evidence.select.as_ref().unwrap().rows, expected.rows);
                owner.verify(req, evidence).unwrap();
                let mut altered = evidence.clone();
                altered.select.as_mut().unwrap().rows[0][0] =
                    Some(oxrdf::Literal::from(alternate).into());
                assert!(owner.verify(req, &altered).is_err());
                for i in [0, 32, 96] {
                    let mut altered = evidence.clone();
                    altered.proof[i] ^= 1;
                    assert!(owner.verify(req, &altered).is_err());
                }
                let mut changed = req.clone();
                changed.query = window("OFFSET 1", 1).query;
                assert!(owner.verify(&changed, evidence).is_err());
                true
            },
        };
        let bytes = local
            .present(
                &approved,
                &r.domain,
                &[Imported::import(&document).unwrap()],
                slot,
                |_| Some(0),
            )
            .unwrap();
        assert_eq!(clock.0.get(), 5);
        let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let commitment = wire["inputCommitment"].take();
        let proof = wire["proof"]["proofValue"].take();
        if let Some((len, ref layout, ref k, ref previous)) = first {
            assert_eq!(bytes.len(), len);
            assert_eq!(&wire, layout);
            assert_ne!(&commitment, k);
            assert_ne!(&proof, previous);
        } else {
            first = Some((bytes.len(), wire, commitment, proof));
        }
    }
}

#[test]
fn named_path_includes_the_issuer_scan() {
    let mut r = window("", 4);
    let query = format!("{PREFIX}SELECT ?v {{ GRAPH ?g {{ <urn:s> :p+ ?v }} }}");
    r.query = format!("{query} ORDER BY (1)");
    refuse_incomplete_order(&r);
    r.query = query;
    let report = r.explain();
    assert_eq!(report.first_failure, None);
    assert_eq!(
        report
            .steps
            .iter()
            .find(|s| s.operator == "scan")
            .unwrap()
            .physical_rows,
        4
    );
    let doc = issue(1, &[("s", "1", "integer")]);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(&r, &reference(&[&doc]), &p);
    assert!(valid(&local(r.shape().unwrap()), p));
}

#[test]
fn quantity_pages_are_intervals_across_masks() {
    use oxrdf::{vocab::xsd, Literal};
    let a = issue(1, &[("a", "1", "integer"), ("z", "1.0", "decimal")]);
    let b = issue(2, &[("b", "2", "integer"), ("y", "02", "integer")]);
    let c = issue(3, &[("c", "2", "integer")]);
    // Independent typed sequence. At each numeric rank, ordinary
    // literals precede the canonical unsigned integer, even on DESC.
    let row = |s, ty| vec![Some(Term::from(Literal::new_typed_literal(s, ty)))];
    let ones = [row("1.0", xsd::DECIMAL), row("1", xsd::INTEGER)];
    let twos = [row("02", xsd::INTEGER), row("2", xsd::INTEGER)];
    for (modifier, filter, docs) in [
        ("", "", vec![&a, &b]),
        ("", "FILTER(true)", vec![&b, &a]),
        ("DISTINCT", "", vec![&c, &b, &a]),
    ] {
        let graph = reference(&docs);
        let wallet = docs
            .iter()
            .map(|d| Imported::import(d).unwrap())
            .collect::<Vec<_>>();
        let entries = wallet.iter().collect::<Vec<_>>();
        for (dir, groups) in [("ASC", [&ones, &twos]), ("DESC", [&twos, &ones])] {
            let expected = groups.into_iter().flatten().cloned().collect::<Vec<_>>();
            let mut r = window("", docs.len() as u8);
            let full =
                format!("{PREFIX}SELECT {modifier} ?x {{ ?s :p ?x {filter} }} ORDER BY {dir}(?x)");
            // The raw index can permute ties. Check the primary rank at
            // each position and all typed occurrences independently.
            let plain = sparq_engine::query(&graph, &full).unwrap();
            assert_eq!(bag(&plain.rows), bag(&expected));
            for (i, actual) in plain.rows.iter().enumerate() {
                assert!(groups[i / 2].contains(actual));
            }
            for (start, len, suffix) in [
                (0, 4, ""),
                (0, 1, " LIMIT 1"),
                (0, 2, " LIMIT 2"),
                (1, 1, " OFFSET 1 LIMIT 1"),
                (1, 2, " OFFSET 1 LIMIT 2"),
                (2, 2, " OFFSET 2 LIMIT 2"),
            ] {
                r.query = format!("{full}{suffix}");
                let p = evaluate(&r, &entries);
                let answer = p.statement.release.select.as_ref().unwrap();
                assert_eq!(answer.variables, ["x"]);
                assert_eq!(answer.rows, expected[start..start + len], "{}", r.query);
                if len == 1 {
                    let t = local(r.shape().unwrap());
                    assert!(valid(&t, p.clone()));
                    let mut other = answer.clone();
                    other.rows[0] = expected[1 - start].clone();
                    assert!(!valid(&t, repack(&p, other)), "{}", r.query);
                }
                if len == 2 {
                    assert_eq!(r.explain().steps.last().unwrap().operator, "quantity slice");
                    reject_reversed_pair(&r, &p);
                }
            }
        }
    }
}

#[test]
fn owner_checks_unequal_ranks_and_the_tied_boundary() {
    let mut r = window("ORDER BY DESC(?x) LIMIT 2", 2);
    let a = issue(1, &[("s", "2", "integer"), ("s", "1", "integer")]);
    let b = issue(2, &[("s", "1.0", "decimal")]);
    let expected = sparq_engine::query(&reference(&[&a, &b]), &r.query).unwrap();
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let wallet = [&a, &b].map(|doc| Imported::import(doc).unwrap());
    let evidence = approved
        .prove_many(
            &r,
            &r.domain,
            &wallet,
            &Inputs::default(),
            |_| Some(vec![1, 0]),
            |_, _| true,
        )
        .unwrap();
    owner.verify(&r, &evidence).unwrap();
    let rows = &evidence.select.as_ref().unwrap().rows;
    assert_eq!(rows, &expected.rows);
    assert_eq!(
        rows,
        &[
            vec![Some(oxrdf::Literal::from(2).into())],
            vec![Some(
                oxrdf::Literal::new_typed_literal("1.0", oxrdf::vocab::xsd::DECIMAL).into()
            )],
        ]
    );
    let mut swapped = evidence.clone();
    swapped.select.as_mut().unwrap().rows.swap(0, 1);
    assert!(owner.verify(&r, &swapped).is_err());
    let mut alternate = evidence;
    alternate.select.as_mut().unwrap().rows[1][0] = Some(oxrdf::Literal::from(1).into());
    assert!(owner.verify(&r, &alternate).is_err());
}

#[test]
fn graph_fanout_distinguishes_issuer_padding() {
    let mut r = window("", 4);
    let mut docs = vec![];
    for slot in 0..4 {
        let mut data = licence(1, &[], false).document;
        for key in ["p", "q"] {
            for i in 0..2 {
                data+=&format!("<urn:s> <urn:payments:{key}> \"{}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",2*slot+i);
            }
        }
        for i in data.lines().count()..columns::WIDE_CAPACITY {
            data += &format!("<urn:extra{slot}-{i}> <urn:tag> <urn:item> .\n");
        }
        docs.push(
            columns::issue_for(
                columns::NUMERIC_SCHEMA,
                &data,
                &issuer(1).method,
                &keypair_from_seed(&[1; 32]),
                [slot + 1; 32],
                Default::default(),
            )
            .unwrap(),
        );
    }
    let graph = reference(&docs.iter().collect::<Vec<_>>());
    let wallet = docs
        .iter()
        .map(|d| Imported::import(d).unwrap())
        .collect::<Vec<_>>();
    for body in [
        "<urn:s> :p+ ?x . <urn:s> :q+ ?y",
        "SELECT ?x ?y WHERE { <urn:s> :p+ ?x . <urn:s> :q+ ?y } GROUP BY ?x ?y",
    ] {
        r.query = format!("{PREFIX}SELECT ?x ?y {{ GRAPH ?g {{ {body} }} }}");
        r.max_results = 15;
        let bounded = r.admit(r.verification_key).unwrap();
        assert_eq!(r.explain().result_rows, 15);
        assert!(matches!(
            Relation::select(
                &r,
                &bounded,
                &wallet.iter().collect::<Vec<_>>(),
                &Inputs::default()
            ),
            Err(Error::TooManyRows)
        ));
        for limit in [16, 64] {
            r.max_results = limit;
            let report = r.explain();
            assert_eq!(report.first_failure, None);
            assert_eq!(report.result_rows, 16);
            let p = evaluate(&r, &wallet.iter().collect::<Vec<_>>());
            compare(&r, &graph, &p);
            assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 16);
            assert!(valid(&local(r.shape().unwrap()), p));
        }
    }
    let every = Plan::explain(
        &format!(
            "{PREFIX}SELECT ?g ?n {{ GRAPH ?g {{ SELECT (COUNT(*) AS ?n) {{ ?s :p ?v }} }} }}"
        ),
        4,
        64,
        columns::NUMERIC_SCHEMA,
    );
    assert_eq!(every.first_failure, None);
    assert_eq!(every.result_rows, 5);
}

#[test]
fn private_sample_accepts_each_member_without_ranking_the_others() {
    // A private group can supply a sample when its key fixes the RDF
    // identity. Check all four members without giving the holder a choice
    // between different identities in the same group.
    let a = issue(
        1,
        &[
            ("s", "-9223372036854775808", "integer"),
            ("s", "1", "integer"),
        ],
    );
    let b = issue(2, &[("s", "-1", "integer"), ("s", "2", "integer")]);
    let graph = reference(&[&a, &b]);
    let docs = [&a, &b].map(|doc| Imported::import(doc).unwrap());
    for (suffix, count) in [("", 4), ("FILTER(?x > 0)", 2), ("FILTER(false)", 0)] {
        let mut r = window("", 2);
        r.query =
            format!("{PREFIX}SELECT (SAMPLE(?x) AS ?v) (COUNT(*) AS ?n) {{ ?s :p ?x {suffix} }}");
        assert_eq!(
            r.explain().first_failure.as_deref(),
            Some("SAMPLE may distinguish private members")
        );
        r.query.push_str(" GROUP BY ?x");
        let t = local(r.shape().unwrap());
        for selected in [[&docs[0], &docs[1]], [&docs[1], &docs[0]]] {
            let p = evaluate(&r, &selected);
            compare(&r, &graph, &p);
            let answer = p.statement.release.select.as_ref().unwrap();
            assert_eq!(answer.rows.len(), count);
            assert!(valid(&t, p.clone()));
            for (i, row) in answer.rows.iter().enumerate() {
                assert_eq!(row[1], Some(oxrdf::Literal::from(1).into()));
                let mut wrong = answer.clone();
                wrong.rows[i][0] = Some(oxrdf::Literal::from(7).into());
                // Keep the bag canonical so the circuit checks membership.
                wrong
                    .rows
                    .sort_by_cached_key(|r| r[0].as_ref().unwrap().to_string());
                assert!(!valid(&t, repack(&p, wrong)));
            }
            let mut altered = p;
            altered.slots[0].table.quantity_keys[6].swap(0, 1);
            assert!(!valid(&t, altered));
        }
    }
}

#[test]
fn sample_cannot_reveal_a_bound_on_other_private_members() {
    // Under the compact index the first object would be a dictionary
    // minimum. Even a hidden eligibility mask over known terms could
    // reveal which earlier terms were absent.
    for suffix in ["", "FILTER(?x > 0)", "FILTER(false)"] {
        for distinct in ["", "DISTINCT"] {
            let mut r = window("", 2);
            r.query =
                format!("{PREFIX}SELECT (SAMPLE({distinct} ?x) AS ?v) {{ ?s :p ?x {suffix} }}");
            let report = r.explain();
            assert_eq!(
                report.first_failure.as_deref(),
                Some("SAMPLE may distinguish private members")
            );
            assert_eq!(report.setup_bytes, 0);
            assert!(matches!(
                r.admit(r.verification_key),
                Err(Error::UnsupportedQuery)
            ));
        }
    }
    let mut r = window("", 1);
    r.query = format!(
        "{PREFIX}SELECT (SAMPLE(?x) AS ?v) {{ VALUES ?x {{1 2}} FILTER EXISTS {{?s :p ?x}} }}"
    );
    assert_eq!(
        r.explain().first_failure.as_deref(),
        Some("SAMPLE may distinguish private members")
    );

    // A grouping key already has a single RDF identity per group.
    r.query = format!("{PREFIX}SELECT (SAMPLE(?x) AS ?v) {{ ?s :p ?x }} GROUP BY ?x");
    let doc = issue(1, &[("a", "1", "integer"), ("z", "01", "integer")]);
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    compare(&r, &reference(&[&doc]), &p);
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut other = p.statement.release.select.clone().unwrap();
    assert_eq!(other.rows.len(), 2);
    assert_ne!(other.rows[0], other.rows[1]);
    other.rows[1] = other.rows[0].clone();
    assert!(!valid(&t, repack(&p, other)));
}

#[test]
fn wide_amount_pages_use_the_same_tie_after_filtering() {
    use oxrdf::{vocab::xsd, Literal};
    let mut data = licence(1, &[], false).document;
    for (subject, value) in [("a", "01"), ("b", "1"), ("c", "2")] {
        data+=&format!("<urn:{subject}> <urn:payments:amount> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
    }
    let doc = columns::issue_for(
        columns::WIDE_SCHEMA,
        &data,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [2; 32],
        Default::default(),
    )
    .unwrap();
    let plain = reference(&[&doc]);
    let entry = Imported::import(&doc).unwrap();
    let row = |v| {
        vec![Some(Term::from(Literal::new_typed_literal(
            v,
            xsd::INTEGER,
        )))]
    };
    // The compact index visits dictionary objects before inline integers.
    let expected = [row("01"), row("1")];
    for modifier in ["", "DISTINCT"] {
        let query = format!(
            "SELECT {modifier} ?v {{ ?s :amount ?v FILTER(?v < 2) }} ORDER BY DESC(ABS(?v))"
        );
        let full = sparq_engine::query(&plain, &format!("{PREFIX}{query}")).unwrap();
        assert_eq!(bag(&full.rows), bag(&expected));
        for suffix in ["", " LIMIT 2", " LIMIT 1", " OFFSET 1 LIMIT 1"] {
            let mut r = req(&format!("{query}{suffix}"), 1);
            for issuer in &mut r.issuers {
                issuer.schema = columns::WIDE_SCHEMA;
            }
            if !suffix.is_empty() {
                assert_eq!(
                    r.explain().first_failure.as_deref(),
                    Some("slice input order is not determined")
                );
                assert_eq!(r.explain().setup_bytes, 0);
                continue;
            }
            let p = evaluate(&r, &[&entry]);
            let answer = p.statement.release.select.as_ref().unwrap();
            assert_eq!(answer.rows, expected);
            let t = local(r.shape().unwrap());
            assert!(valid(&t, p.clone()));
            let mut other = answer.clone();
            other.rows.swap(0, 1);
            assert!(!valid(&t, repack(&p, other)));
        }
    }
}
