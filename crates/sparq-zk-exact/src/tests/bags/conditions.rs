use super::*;
use crate::statement::Statement;
use columns::{NUMERIC_SCHEMA, SCHEMA, WIDE_SCHEMA};
use Condition::{NoBlankKey, ShortIri, ShortText, TotalRange};

const NAME: &str = "ASK { ?s <https://schema.org/name> ?v FILTER(?v < 'm') }";
const MIN_IRI: &str = "SELECT (MIN(?a) AS ?m) (MAX(?a) AS ?n) { ?s :account ?a }";
const ORDER: &str = "SELECT ?s { ?s :account ?v } ORDER BY ?s";
const TOTAL: &str = "SELECT (SUM(?x) AS ?t) (AVG(?x) AS ?a) { ?s :p ?x }";

fn request_for(query: &str, slots: u8, schema: u64, max_results: u32) -> Request {
    let mut r = req(query, slots);
    r.max_results = max_results;
    for k in &mut r.issuers {
        k.schema = schema;
    }
    r
}

pub(super) fn admitted(q: &str, slots: u8, schema: u64, conditions: &[Condition]) -> Request {
    admitted_rows(q, slots, schema, conditions, 16)
}

pub(super) fn admitted_rows(
    query: &str,
    slots: u8,
    schema: u64,
    conditions: &[Condition],
    max_results: u32,
) -> Request {
    let mut r = request_for(query, slots, schema, max_results);
    let plan = Plan::with_schema(&r.query, slots, r.max_results, schema)
        .unwrap_or_else(|e| panic!("{query} {schema} {slots} {e:?} {:?}", r.explain()));
    assert_eq!(plan.conditions(), conditions, "{query} {schema} {slots}");
    let report = Plan::explain(&r.query, slots, r.max_results, schema);
    assert_eq!(report.conditions, conditions, "{query}");
    assert_eq!(report.first_failure, None, "{query}");
    let needed = Error::NeededConditions(ConditionSet::new(conditions));
    if !conditions.is_empty() {
        assert_eq!(r.admit(r.verification_key).err(), Some(needed), "{query}");
        assert_eq!(r.explain().conditions, conditions);
        assert_eq!(r.explain().first_failure, Some(format!("{needed:?}")));
    }
    r.checks.conditions = conditions.to_vec();
    r.admit(r.verification_key)
        .unwrap_or_else(|e| panic!("{query} {schema} {slots} {e:?} {:?}", r.explain()));
    r
}

pub(super) fn issue(schema: u64, salt: u8, name: &str, facts: &str) -> Credential {
    let doc = licence(1, &[], false)
        .document
        .replace("Alex Example", name)
        + facts;
    columns::issue_for(
        schema,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [salt; 32],
        Default::default(),
    )
    .unwrap()
}

pub(super) fn check(r: &Request, docs: &[&Credential]) -> Relation {
    check_with(r, docs, compare)
}

fn check_with(
    r: &Request,
    docs: &[&Credential],
    compare: fn(&Request, &sparq_core::Graph, &Relation),
) -> Relation {
    let graph = windows::reference(docs);
    let wallet = docs
        .iter()
        .map(|c| Imported::import(c).unwrap())
        .collect::<Vec<_>>();
    let p = evaluate(r, &wallet.iter().collect::<Vec<_>>());
    compare(r, &graph, &p);
    assert!(valid(&local(r.shape().unwrap()), p.clone()), "{}", r.query);
    p
}

#[test]
fn conditions_at_each_wallet_size() {
    for (q, schema, condition) in [
        (NAME, WIDE_SCHEMA, ShortText),
        (MIN_IRI, NUMERIC_SCHEMA, ShortIri),
        (ORDER, SCHEMA, NoBlankKey),
        (TOTAL, NUMERIC_SCHEMA, TotalRange),
    ] {
        let docs = (1..=4).map(|i| {
            let facts = format!(
                "<urn:s{i}> <urn:payments:account> <urn:a{}> .\n<urn:s{i}> <urn:payments:p> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n", 5-i
            );
            issue(schema, i, &format!("Alex {i}"), &facts)
        }).collect::<Vec<_>>();
        let all = docs.iter().collect::<Vec<_>>();
        for slots in 1..=4 {
            let r = admitted(q, slots, schema, &[condition]);
            check(&r, &all[..slots as usize]);
        }
    }
}

// Keep the signed slots, blinder and commitment from a harmless ASK. Rebuild
// the target statement directly, bypassing local evaluation of its guards.
// Neither possible ASK answer may satisfy the target matrices.
pub(super) fn outside(r: &Request, docs: &[&Credential], condition: Condition) {
    let wallet = docs
        .iter()
        .map(|c| Imported::import(c).unwrap())
        .collect::<Vec<_>>();
    let entries = wallet.iter().collect::<Vec<_>>();
    let plan = r.admit(r.verification_key).unwrap();
    let mut control = r.clone();
    control.query = "ASK { ?s <https://schema.org/name> ?v }".into();
    control.checks.conditions.clear();
    let mut p = evaluate(&control, &entries);
    let t = local(r.shape().unwrap());
    for answer in [true, false] {
        let release = plan.program.as_ref().unwrap().blank();
        p.statement = Statement::new(r, &plan, answer, p.statement.commitment, release);
        assert!(
            !valid(&t, p.clone()),
            "satisfied with {answer} for {}",
            r.query
        );
    }
    assert_eq!(
        Relation::select(r, &plan, &entries, &Inputs::default()).err(),
        Some(Error::OutsideConditions(condition)),
        "{}",
        r.query
    );
}

#[test]
fn short_text_is_constrained() {
    let r = admitted(NAME, 1, WIDE_SCHEMA, &[ShortText]);
    check(&r, &[&issue(WIDE_SCHEMA, 1, "éééééé", "")]);
    outside(&r, &[&issue(WIDE_SCHEMA, 1, "ééééééz", "")], ShortText);
}

#[test]
fn short_iri_is_constrained() {
    let q = "ASK { { SELECT (MIN(?a) AS ?m) { ?s :account ?a } } FILTER(BOUND(?m)) }";
    let r = admitted(q, 1, NUMERIC_SCHEMA, &[ShortIri]);
    let account = |n| {
        issue(
            NUMERIC_SCHEMA,
            1,
            "Alex",
            &format!("<urn:s> <urn:payments:account> <urn:{}> .\n", "i".repeat(n)),
        )
    };
    check(&r, &[&account(26)]);
    outside(&r, &[&account(27)], ShortIri);
}

// One credential sorts by the subject words that the issuer signed. Several
// credentials share only the short key of the term.
#[test]
fn subjects_of_several_credentials_need_short_iris() {
    let q = "ASK { { SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1 } FILTER(BOUND(?s)) }";
    let doc = |i: u8, subject: &str| {
        issue(NUMERIC_SCHEMA, i, "Alex Example", &format!("<{subject}> <urn:payments:amount> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"))
    };
    let long = doc(1, &format!("urn:{}", "s".repeat(36)));
    check(&admitted(q, 1, NUMERIC_SCHEMA, &[]), &[&long]);
    let r = admitted(q, 2, NUMERIC_SCHEMA, &[ShortIri]);
    let (a, b) = (doc(1, "urn:s2"), doc(2, "urn:s1"));
    check(&r, &[&a, &b]);
    outside(&r, &[&long, &b], ShortIri);
}

#[test]
fn blank_choice_is_constrained() {
    let q = "ASK { { SELECT (MAX(?s) AS ?m) { ?s :account ?a } } FILTER(BOUND(?m)) }";
    let r = admitted(q, 1, SCHEMA, &[NoBlankKey]);
    let account = |s| {
        issue(
            SCHEMA,
            1,
            "Alex",
            &format!("{s} <urn:payments:account> <urn:a> .\n"),
        )
    };
    check(&r, &[&account("<urn:s>")]);
    outside(&r, &[&account("_:b")], NoBlankKey);
}

#[test]
fn integer_total_is_constrained_before_division() {
    for name in ["SUM", "AVG"] {
        let q =
            format!("ASK {{ {{ SELECT ({name}(?x) AS ?t) {{ ?s :p ?x }} }} FILTER(BOUND(?t)) }}");
        let r = admitted(&q, 1, NUMERIC_SCHEMA, &[TotalRange]);
        for (a, b, c) in [
            ("9223372036854775807", "1", "-1"),
            ("-9223372036854775808", "-1", "1"),
        ] {
            let pair = |x| windows::issue(1, &[("a", a, "integer"), ("b", x, "integer")]);
            check(&r, &[&pair("0")]);
            check(&r, &[&pair(c)]);
            outside(&r, &[&pair(b)], TotalRange);
        }
    }
}

#[test]
fn conditions_are_exact_canonical_and_bound_even_for_a_fixed_digest() {
    let q = "SELECT (MIN(?s) AS ?m) { ?s :p ?v }";
    let r = admitted(q, 1, SCHEMA, &[NoBlankKey, ShortIri]);
    let plan = r.admit(r.verification_key).unwrap();
    let context = |request: &Request| {
        Statement::new(
            request,
            &plan,
            false,
            Default::default(),
            plan.program.as_ref().unwrap().blank(),
        )
        .context
    };
    let needed = Error::NeededConditions(ConditionSet::new(plan.conditions()));
    assert_eq!(
        format!("{needed:?}"),
        r#"NeededConditions(["no-blank-key", "short-iri"])"#
    );
    for list in [
        vec![],
        vec![ShortIri],
        vec![NoBlankKey, ShortIri, ShortText],
        vec![ShortIri, NoBlankKey],
        vec![NoBlankKey, NoBlankKey, ShortIri],
        vec![NoBlankKey, ShortIri, ShortText, TotalRange, TotalRange],
    ] {
        let mut bad = r.clone();
        bad.checks.conditions = list;
        assert_ne!(context(&bad), context(&r));
        assert_eq!(bad.admit(bad.verification_key).err(), Some(needed));
        assert_eq!(Setup::generate_for(&bad).err(), Some(needed));
    }
    let mut ordinary = request([1; 32]);
    ordinary.checks.conditions.push(NoBlankKey);
    assert_eq!(
        ordinary.admit(ordinary.verification_key).err(),
        Some(Error::NeededConditions(ConditionSet::default()))
    );
}

#[test]
fn the_wallet_opts_in_before_selection_and_consent_sees_the_proved_list() {
    use serde_json::{json, Value};
    use service::{Incoming, IssuerSource, ReleaseSlot, StoredRequest};
    let q = "ASK { { SELECT (AVG(?x) AS ?t) { ?s :p ?x } } FILTER(BOUND(?t)) }";
    let r = admitted(q, 1, NUMERIC_SCHEMA, &[TotalRange]);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    assert_eq!(owner.conditions(), [TotalRange]);
    let pin = owner.digest();
    let stored = StoredRequest::create(r, &owner, [9; 32]).unwrap();
    let r = stored.request();
    let mut artifact = setup.encode();
    let mut cache = HolderCache::default();
    let key = cache.prefetch(pin, &artifact).unwrap();
    assert_ne!(artifact[1] >> 2, 0);
    artifact[1] &= 3;
    assert!(cache.prefetch(pin, &artifact).is_err());
    let req_json: Value = serde_json::from_slice(stored.bytes()).unwrap();
    assert_eq!(
        req_json["proofMethod"][0]["parameters"]["dataConditions"],
        json!(["total-range"])
    );
    let received = StoredRequest::read(stored.bytes(), r.issuers.clone(), &key).unwrap();
    assert_eq!(received.request(), r);
    let wallet = |v| {
        let doc = windows::issue(1, &[("a", v, "integer"), ("b", "1", "integer")]);
        [Imported::import(&doc).unwrap()]
    };
    let inputs = Inputs {
        allow_conditions: true,
        ..Default::default()
    };
    let consent = |_: &Request, _: &Evidence| panic!("consent after a refusal");
    let denied = |_: &Request| panic!("selection before opt-in and admission");
    let good = wallet("1");
    assert_eq!(
        key.prove(r, &r.domain, &good, denied, consent).err(),
        Some(Error::Refused)
    );
    let clock = Clock::new(4);
    let slot = || ReleaseSlot {
        consent: &consent,
        ..clock.slot()
    };
    let incoming = Incoming {
        request: stored.bytes(),
        origin: &r.domain,
        pin,
        issuers: IssuerSource::Resolved(r.issuers.clone()),
    };
    assert_eq!(
        slot().receive(
            incoming,
            || panic!("fetch before opt-in"),
            &good,
            &Inputs::default(),
            |_| panic!("selection before opt-in")
        ),
        Err(Error::Refused)
    );
    assert_eq!(clock.0.get(), 5);

    let invalid = wallet("9223372036854775807");
    let select = |_: &Request| Some(vec![0]);
    assert_eq!(
        key.prove_many(r, &r.domain, &invalid, &inputs, select, consent)
            .err(),
        Some(Error::OutsideConditions(TotalRange))
    );
    assert_eq!(
        received.present_many(&key, &r.domain, &invalid, &inputs, slot(), select),
        Err(Error::Refused)
    );
    assert_eq!(clock.0.get(), 6);
    let evidence = key
        .prove_many(r, &r.domain, &good, &inputs, select, |request, evidence| {
            assert_eq!(request.checks.conditions, [TotalRange]);
            assert_eq!(evidence.conditions, request.checks.conditions);
            true
        })
        .unwrap();
    let bytes = service::presentation(r, &evidence);
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(json.get("dataConditions").is_none());
    let once = Once(Default::default());
    let needed = Error::NeededConditions(ConditionSet::new(&[TotalRange]));
    for list in [
        vec![],
        vec![ShortText],
        vec![ShortText, TotalRange],
        vec![TotalRange, TotalRange],
    ] {
        let mut bad = r.clone();
        bad.checks.conditions.clone_from(&list);
        assert_eq!(owner.verify(&bad, &evidence), Err(needed));
        assert_eq!(
            key.prove(&bad, &r.domain, &good, denied, consent).err(),
            Some(needed)
        );
        assert_eq!(
            key.prove_many(
                &bad,
                &r.domain,
                &good,
                &inputs,
                |_| panic!("selected"),
                consent
            )
            .err(),
            Some(needed)
        );
        let mut doc = req_json.clone();
        let params = &mut doc["proofMethod"][0]["parameters"];
        if list.is_empty() {
            params.as_object_mut().unwrap().remove("dataConditions");
        } else {
            params["dataConditions"] = list.iter().map(|c| c.as_str()).collect();
        }
        assert_eq!(
            StoredRequest::read(compact_json(&doc).as_bytes(), r.issuers.clone(), &key).err(),
            Some(needed)
        );
        let mut edited = evidence.clone();
        edited.conditions = list;
        assert_eq!(owner.verify(r, &edited), Err(needed));
    }
    for value in [
        json!([]),
        json!(null),
        json!("total-range"),
        json!(["other"]),
        json!(["total-range"]),
    ] {
        // Even the right list is an extra member of a presentation.
        let mut changed = json.clone();
        changed["dataConditions"] = value.clone();
        assert_eq!(
            stored.verify(&owner, compact_json(&changed).as_bytes(), &r.domain, &once),
            Err(Error::Encoding)
        );
        if value == json!(["total-range"]) {
            continue;
        }
        let mut doc = req_json.clone();
        doc["proofMethod"][0]["parameters"]["dataConditions"] = value;
        assert!(
            StoredRequest::read(compact_json(&doc).as_bytes(), r.issuers.clone(), &key).is_err()
        );
    }
    let accepted = stored.verify(&owner, &bytes, &r.domain, &once).unwrap();
    assert!(accepted.answer);
    assert_eq!(accepted.conditions, [TotalRange]);
}

#[test]
fn text_checks_follow_the_operand_evaluation_mask() {
    let doc = issue(
        WIDE_SCHEMA,
        1,
        "much too long",
        "<urn:other> <https://schema.org/name> \"Amy\" .\n",
    );
    for q in [
        "ASK { { SELECT ?v { ?s <https://schema.org/name> ?v FILTER(?s != <urn:driver>) } } FILTER(STRLEN(?v) > 0) }",
        "ASK { ?s <https://schema.org/name> ?v FILTER(IF(sameTerm(?s,<urn:driver>), true, ?v < 'm')) }",
        "ASK { ?s <https://schema.org/name> ?v FILTER(COALESCE(sameTerm(?s,<urn:driver>), STRLEN(?v)>0)) }",
        "ASK { ?s <https://schema.org/name> ?v FILTER(sameTerm(?s,<urn:driver>) || STRLEN(?v)>0) }",
        "ASK { VALUES ?g { <urn:absent> } FILTER EXISTS { GRAPH ?g { ?s <https://schema.org/name> ?v FILTER(STRLEN(?v) > 0) } } }",
    ] {
        let r = admitted(q, 1, WIDE_SCHEMA, &[ShortText]);
        check(&r, &[&doc]);
    }
    for op in ["STRLEN(?v) > 0", "LANG(?v) = ''", "CONTAINS(?v,'A')"] {
        let q = format!("ASK {{ ?s <https://schema.org/name> ?v FILTER({op}) }}");
        let r = admitted(&q, 1, WIDE_SCHEMA, &[ShortText]);
        outside(&r, &[&doc], ShortText);
    }
    let r = admitted(
        "ASK { ?s <https://schema.org/name> ?v FILTER(CONCAT(?v,'x') = 'abc') }",
        1,
        SCHEMA,
        &[ShortText],
    );
    outside(&r, &[&licence(1, &[], false)], ShortText);
    check(&r, &[&issue(SCHEMA, 1, "ab", "")]);
}

#[test]
fn tagged_text_and_opaque_operands() {
    let q = "ASK { ?s :p ?x FILTER(?x > 'a'@en) }";
    let r = admitted(q, 1, WIDE_SCHEMA, &[ShortText]);
    let tagged = |s| {
        issue(
            WIDE_SCHEMA,
            1,
            "Alex",
            &format!("<urn:s> <urn:payments:p> \"{s}\"@en .\n"),
        )
    };
    let p = check_expressions(&r, &tagged("six bytes"));
    assert!(!p.statement.answer);
    assert!(valid(&local(r.shape().unwrap()), p));
    outside(&r, &[&tagged("thirteenbytes")], ShortText);
    let r = admitted(
        "ASK { ?s <https://w3id.org/security#publicKeyMultibase> ?k FILTER(?k < 'm') }",
        1,
        SCHEMA,
        &[ShortText],
    );
    let opaque = issue(SCHEMA, 1, "Alex", &checks::binding(1));
    outside(&r, &[&opaque], ShortText);
    let identity = admitted(
        "ASK { ?s <https://w3id.org/security#publicKeyMultibase> ?k FILTER(sameTerm(?k, ?k)) }",
        1,
        SCHEMA,
        &[],
    );
    check(&identity, &[&opaque]);
}

#[test]
fn only_exact_group_totals_count() {
    let high = ("a", "9223372036854775807", "integer");
    let one = ("b", "1", "integer");
    let low = ("c", "-9223372036854775807", "integer");
    let a = windows::issue(1, &[high, one]);
    let b = windows::issue(2, &[low]);
    let r = admitted(TOTAL, 2, NUMERIC_SCHEMA, &[TotalRange]);
    let wallet = [&a, &b].map(|c| Imported::import(c).unwrap());
    let template = local(r.shape().unwrap());
    for entries in [[&wallet[0], &wallet[1]], [&wallet[1], &wallet[0]]] {
        // A native left fold may already have promoted a partial overflow
        // to binary64. The exact total is independent of that order.
        let p = evaluate(&r, &entries);
        let row = &p.statement.release.select.as_ref().unwrap().rows[0];
        assert_eq!(row[0], Some(oxrdf::Literal::from(1).into()));
        assert_eq!(
            row[1],
            Some(columns::table::number(
                333333333333333333,
                columns::table::DEC
            ))
        );
        assert!(valid(&template, p));
    }
    let mixed = windows::issue(3, &[high, ("b", "1.0", "decimal")]);
    let wide = windows::issue(4, &[("a", "9223372036854775808", "integer"), low]);
    for doc in [&mixed, &wide] {
        check_with(&r, &[doc], compare_expressions);
    }
    let repeated = windows::issue(5, &[high, ("b", high.1, high.2)]);
    for q in [
        "SELECT (SUM(DISTINCT ?x) AS ?t) (AVG(DISTINCT ?x) AS ?a) { ?s :p ?x }",
        "SELECT ?s (SUM(?x) AS ?t) (AVG(?x) AS ?a) { ?s :p ?x } GROUP BY ?s",
        "SELECT (SUM(?x) AS ?t) { ?s :p ?x FILTER(?s = <urn:a>) }",
    ] {
        let r = admitted(q, 1, NUMERIC_SCHEMA, &[TotalRange]);
        check_with(&r, &[&repeated], compare_expressions);
    }
}

#[test]
fn scaled_output_endpoints_are_exclusive_for_sum_and_avg() {
    use columns::table::{number, DEC};
    let lexical = |v| match number(v, DEC) {
        Term::Literal(l) => l.value().to_owned(),
        _ => unreachable!(),
    };
    for sign in [1i128, -1] {
        // Four maximum issued numbers plus four units at the last decimal
        // place reach the excluded magnitude. A fifth input of three fits.
        let x = lexical(sign * ((1 << 123) - 1));
        let a = windows::issue(1, &[("a", &x, "decimal"), ("b", &x, "decimal")]);
        let b = windows::issue(2, &[("c", &x, "decimal"), ("d", &x, "decimal")]);
        let last = |n| windows::issue(3, &[("e", &lexical(sign * n), "decimal")]);
        for agg in ["SUM", "AVG"] {
            let q = format!(
                "ASK {{ {{ SELECT ({agg}(?x) AS ?v) {{ ?s :p ?x }} }} FILTER(BOUND(?v)) }}"
            );
            let r = admitted(&q, 3, NUMERIC_SCHEMA, &[TotalRange]);
            check(&r, &[&a, &b, &last(3)]);
            outside(&r, &[&a, &b, &last(4)], TotalRange);
        }
    }
}

#[test]
fn all_four_conditions_have_one_canonical_list() {
    let q = "ASK {
        { SELECT (SUM(?x) AS ?total) { ?a :p ?x } }
        { SELECT (MIN(?s) AS ?first) { ?s <https://schema.org/name> ?name FILTER(?name < 'm') } }
        FILTER(BOUND(?total) && BOUND(?first))
    }";
    let all = [NoBlankKey, ShortIri, ShortText, TotalRange];
    let r = admitted(q, 1, WIDE_SCHEMA, &all);
    for i in 0..all.len() {
        let mut missing = r.clone();
        missing.checks.conditions.remove(i);
        assert_eq!(
            missing.admit(r.verification_key).err(),
            Some(Error::NeededConditions(ConditionSet::new(&all)))
        );
    }
    let doc = issue(
        WIDE_SCHEMA,
        1,
        "Alex",
        "<urn:s> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    );
    check(&r, &[&doc]);
}

#[test]
fn ordered_copies_prove_the_range_of_the_projected_term() {
    let q = "SELECT ?s { ?s :p ?v BIND(?s AS ?copy) } ORDER BY DESC(?copy) LIMIT 1";
    let conditions = [NoBlankKey, ShortIri];
    let r = admitted(q, 1, SCHEMA, &conditions);
    let docs = |s| {
        issue(
            SCHEMA,
            1,
            "Alex",
            &format!("<urn:z> <urn:payments:p> <urn:x> .\n{s} <urn:payments:p> <urn:y> .\n"),
        )
    };
    check(&r, &[&docs("<urn:a>")]);
    let ask = format!("ASK {{ {{ {q} }} FILTER(BOUND(?s)) }}");
    let r = admitted(&ask, 1, SCHEMA, &conditions);
    outside(&r, &[&docs("_:x")], NoBlankKey);
    outside(
        &r,
        &[&docs("<urn:a:longer-than-thirty-byte-subject>")],
        ShortIri,
    );
}

#[test]
fn blank_cut_is_constrained() {
    // OPTIONAL reserves a fallback per row. The eight-row limit covers
    // every live member, but the cut still reads candidate identities.
    let q = "ASK { { SELECT ?s { ?s :account ?a OPTIONAL { VALUES ?v { 1 } } } LIMIT 8 } FILTER(BOUND(?s)) }";
    let r = admitted(q, 1, SCHEMA, &[NoBlankKey]);
    let doc = issue(SCHEMA, 1, "Alex", "_:x <urn:payments:account> <urn:a> .\n");
    outside(&r, &[&doc], NoBlankKey);
}

#[test]
fn choices_check_candidates_before_selection_but_after_filters() {
    let doc = issue(
        SCHEMA,
        1,
        "Alex",
        "_:x <urn:payments:account> <urn:a> .\n<urn:s> <urn:payments:account> <urn:b> .\n",
    );
    let q = "ASK { { SELECT ?s { ?s :account ?a } ORDER BY DESC(?s) LIMIT 1 } FILTER(BOUND(?s)) }";
    let r = admitted(q, 1, SCHEMA, &[NoBlankKey]);
    outside(&r, &[&doc], NoBlankKey);
    let filtered = q.replace("?s :account ?a", "?s :account ?a FILTER(!isBlank(?s))");
    check(&admitted(&filtered, 1, SCHEMA, &[NoBlankKey]), &[&doc]);

    let q = "ASK { { SELECT ?s (SAMPLE(?s) AS ?chosen) { ?s :account ?a } GROUP BY ?s } FILTER(BOUND(?chosen)) }";
    let r = admitted(q, 1, SCHEMA, &[NoBlankKey]);
    outside(&r, &[&doc], NoBlankKey);

    let doc = issue(NUMERIC_SCHEMA, 1, "Alex",
        "<urn:s> <urn:payments:account> <urn:a> .\n<urn:t> <urn:payments:account> <urn:z:an-account-beyond-thirty-bytes> .\n");
    let q = "ASK { { SELECT ?a { ?s :account ?a } ORDER BY ?a LIMIT 1 } FILTER(BOUND(?a)) }";
    outside(
        &admitted(q, 1, NUMERIC_SCHEMA, &[ShortIri]),
        &[&doc],
        ShortIri,
    );
    let filtered = q.replace("?s :account ?a", "?s :account ?a FILTER(?s != <urn:t>)");
    check(
        &admitted(&filtered, 1, NUMERIC_SCHEMA, &[ShortIri]),
        &[&doc],
    );
}

#[test]
fn text_choice_and_compact_results() {
    let long = issue(WIDE_SCHEMA, 1, "much too long", "");
    let short = issue(WIDE_SCHEMA, 2, "Jules", "");
    for inner in [
        "SELECT (MIN(?v) AS ?out) { ?s <https://schema.org/name> ?v }",
        "SELECT (GROUP_CONCAT(DISTINCT ?v) AS ?out) { ?s <https://schema.org/name> ?v } GROUP BY ?v",
        "SELECT (?v AS ?out) { ?s <https://schema.org/name> ?v } ORDER BY ?v LIMIT 1",
    ] {
        let q = format!("ASK {{ {{ {inner} }} FILTER(BOUND(?out)) }}");
        let r = admitted(&q, 1, WIDE_SCHEMA, &[ShortText]);
        check(&r, &[&short]);
        outside(&r, &[&long], ShortText);
    }
}
