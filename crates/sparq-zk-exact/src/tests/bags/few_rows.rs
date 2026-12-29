//! The condition that a credential has at most eight statements with a
//! predicate, over rows that are moved out of the whole page.
use super::{
    conditions::{admitted, admitted_rows, check, issue, outside},
    *,
};
use columns::{INDEXED_SCHEMA, NUMERIC_SCHEMA, REFERENCE_SCHEMA, SCHEMA, TEXT_SCHEMA, WIDE_SCHEMA};
use Condition::{FewRows, NoBlankKey, ShortIri, ShortText, TotalRange};

const DATE: &str = "\"2009-05-23\"^^<http://www.w3.org/2001/XMLSchema#date>";
const BORN: &str = "?s <https://schema.org/birthDate> ?d";
// The query returns every date with its multiplicity, so give it room.
const ROWS: u32 = 24;

fn dates() -> [String; 4] {
    [
        format!("SELECT ?d {{ {BORN} }}"),
        format!("SELECT ?s ?d {{ {BORN} }}"),
        format!("SELECT ?d {{ {BORN} FILTER(?d < {DATE}) }}"),
        format!("SELECT ?d {{ {BORN} FILTER(?d = {DATE}) }}"),
    ]
}
fn distinct() -> String {
    format!("ASK {{ {{ SELECT DISTINCT ?d {{ {BORN} }} }} FILTER(BOUND(?d)) }}")
}
fn born(subject: &str, date: &str) -> String {
    let date = DATE.replace("2009-05-23", date);
    format!("{subject} <https://schema.org/birthDate> {date} .\n")
}
// So many statements of its own.
fn births(schema: u64, salt: u8, count: usize, more: &str) -> Credential {
    let day = |i: usize| ["2009-05-23", "2009-05-22", "2010-01-01"][i % 3];
    let own = |i| born(&format!("<urn:c{salt}:{i}>"), day(i));
    let facts = (0..count).map(own).collect::<String>() + more;
    issue(schema, salt, &format!("Alex {salt}"), &facts)
}
fn compactions(query: &str, slots: u8, schema: u64) -> Vec<(usize, usize)> {
    let report = Plan::explain(&format!("{PREFIX}{query}"), slots, 16, schema);
    let steps = report.steps.iter().filter(|s| s.operator == "compaction");
    steps.map(|s| (s.physical_rows, s.live_rows)).collect()
}

#[test]
fn dates_of_several_credentials_need_few_rows() {
    let queries = dates();
    for (schema, all) in [
        (NUMERIC_SCHEMA, true),
        (TEXT_SCHEMA, true),
        (WIDE_SCHEMA, false),
        (REFERENCE_SCHEMA, false),
    ] {
        for q in &queries[..if all { 4 } else { 1 }] {
            admitted_rows(q, 1, schema, &[], ROWS);
            for slots in [2, 3] {
                admitted_rows(q, slots, schema, &[FewRows], ROWS);
            }
            // The hashes of four whole pages alone exceed the setup limit.
            let q = format!("{PREFIX}{q}");
            assert_eq!(
                Plan::with_schema(&q, 4, ROWS, schema).err(),
                Some(Error::Capacity)
            );
        }
    }
}

#[test]
fn small_pages_and_directories_need_it_last() {
    for (i, q) in dates().iter().enumerate() {
        for slots in 1..=4 {
            admitted_rows(q, slots, INDEXED_SCHEMA, &[], ROWS);
        }
        admitted_rows(q, 3, SCHEMA, &[], 256);
        let needed: &[_] = if matches!(i, 1 | 2) { &[FewRows] } else { &[] };
        admitted_rows(q, 4, SCHEMA, needed, 256);
    }
}

// Each blank node here is in one row, so its label says nothing.
fn unlabelled(rows: &[Vec<Option<Term>>]) -> Vec<Vec<String>> {
    let cell = |c: &Option<Term>| match c {
        Some(Term::BlankNode(_)) => "_:".into(),
        Some(term) => term.to_string(),
        None => panic!("unbound"),
    };
    let row = |row: &Vec<_>| row.iter().map(cell).collect();
    let mut rows: Vec<Vec<_>> = rows.iter().map(row).collect();
    rows.sort();
    rows
}

fn answers(schema: u64, slots: u8) {
    let of = |salt, count, more: &str| births(schema, salt, count, more);
    // A statement in two credentials is one statement of their graph, but
    // each credential has a blank node of its own.
    let shared = born("<urn:shared>", "2009-05-22");
    let blank = born("_:b", "2009-05-23");
    let both = format!("{shared}{blank}");
    let wallets = [
        vec![of(1, 0, ""), of(2, 0, "")],
        vec![of(1, 7, &shared), of(2, 0, ""), of(3, 0, &both)],
        vec![of(1, 0, &blank), of(2, 6, &both), of(3, 6, &both)],
        vec![of(1, 8, "")],
    ];
    for q in dates() {
        let r = admitted_rows(&q, slots, schema, &[FewRows], ROWS);
        let template = local(r.shape().unwrap());
        for docs in &wallets {
            let docs: Vec<_> = docs.iter().take(slots.into()).collect();
            let wallet: Vec<_> = docs.iter().map(|c| Imported::import(c).unwrap()).collect();
            let p = evaluate(&r, &wallet.iter().collect::<Vec<_>>());
            let query = sparq_engine::query(&windows::reference(&docs), &r.query).unwrap();
            let select = p.statement.release.select.as_ref().unwrap();
            assert_eq!(unlabelled(&select.rows), unlabelled(&query.rows), "{q}");
            assert!(valid(&template, p), "{q}");
        }
    }
}
#[test]
fn two_numeric_credentials_answer_like_the_engine() {
    answers(NUMERIC_SCHEMA, 2);
}
#[test]
fn three_numeric_credentials_answer_like_the_engine() {
    answers(NUMERIC_SCHEMA, 3);
}
#[test]
fn two_text_credentials_answer_like_the_engine() {
    answers(TEXT_SCHEMA, 2);
}
#[test]
fn three_text_credentials_answer_like_the_engine() {
    answers(TEXT_SCHEMA, 3);
}

#[test]
fn nine_statements_are_outside() {
    let r = admitted(&distinct(), 2, NUMERIC_SCHEMA, &[FewRows]);
    let [eight, nine] = [8, 9].map(|n| births(NUMERIC_SCHEMA, n, n.into(), ""));
    let other = births(NUMERIC_SCHEMA, 1, 1, "");
    check(&r, &[&eight, &other]);
    outside(&r, &[&nine], FewRows);
    outside(&r, &[&nine, &other], FewRows);
    outside(&r, &[&other, &nine], FewRows);
}

// The condition is about every credential of the proof. It doesn't depend on
// what the query makes of the statements.
#[test]
fn unread_statements_count() {
    let account = "?s <urn:payments:account> ?a";
    let fact = "<urn:s> <urn:payments:account> <urn:a> .\n";
    let [eight, nine] = [8, 9].map(|n| births(NUMERIC_SCHEMA, n, n.into(), fact));
    for q in [
        format!("ASK {{ {account} OPTIONAL {{ {BORN} }} }}"),
        format!("ASK {{ {account} FILTER NOT EXISTS {{ {BORN} }} }}"),
        format!("ASK {{ {account} FILTER(IF(isIRI(?a), true, EXISTS {{ {BORN} }})) }}"),
        format!("ASK {{ {{ {account} }} UNION {{ {BORN} FILTER(false) }} }}"),
    ] {
        let r = admitted(&q, 2, NUMERIC_SCHEMA, &[FewRows]);
        check(&r, &[&eight]);
        outside(&r, &[&nine], FewRows);
    }
}

#[test]
fn patterns_with_the_same_predicate_share_one_compaction() {
    let number = "?s <https://licensing.example/vocab#licenceNumber> ?n";
    for (q, compactions_wanted) in [
        ("ASK { ?a <https://schema.org/birthDate> ?d . ?b <https://schema.org/birthDate> ?d FILTER(?a != ?b) }".into(), 1),
        (format!("SELECT ?d ?n {{ {BORN} . {number} }}"), 2),
        (format!("SELECT ?d {{ {{ {BORN} }} UNION {{ {number} BIND(?n AS ?d) }} }}"), 2),
        (format!("SELECT ?a ?d {{ ?s <urn:payments:account> ?a . {BORN} }}"), 1),
        (format!("SELECT ?n ?d {{ ?s <https://schema.org/name> ?n . {BORN} }}"), 1),
    ] {
        let r = admitted(&q, 2, NUMERIC_SCHEMA, &[FewRows]);
        assert_eq!(compactions(&q, 2, NUMERIC_SCHEMA), vec![(512, 16); compactions_wanted]);
        let facts = |s: &str| {
            born(s, "2009-05-23") + &format!("{s} <urn:payments:account> <urn:a> .\n")
        };
        let a = births(NUMERIC_SCHEMA, 1, 1, &facts("<urn:driver>"));
        let b = births(NUMERIC_SCHEMA, 2, 2, &facts("<urn:s>"));
        check(&r, &[&a, &b]);
    }
}

#[test]
fn one_credential_can_need_few_rows_too() {
    let q = "SELECT DISTINCT ?d { ?a <https://schema.org/birthDate> ?d . \
             ?b <https://schema.org/birthDate> ?d FILTER(?a != ?b) }";
    let r = admitted(q, 1, NUMERIC_SCHEMA, &[FewRows]);
    assert_eq!(compactions(q, 1, NUMERIC_SCHEMA), [(256, 8)]);
    let p = check(&r, &[&births(NUMERIC_SCHEMA, 1, 5, "")]);
    // Two of the three dates occur twice.
    assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 2);
}

#[test]
fn a_whole_page_beside_a_compaction() {
    let q = format!("SELECT ?p {{ ?s ?p ?o FILTER EXISTS {{ {BORN} }} }}");
    let r = admitted(&q, 4, SCHEMA, &[FewRows]);
    assert_eq!(compactions(&q, 4, SCHEMA), [(256, 32)]);
    let a = births(SCHEMA, 1, 0, &born("<urn:driver>", "2009-05-23"));
    let b = births(SCHEMA, 2, 1, "");
    check(&r, &[&a, &b]);
    let r = admitted(&q.replace("SELECT ?p", "ASK"), 4, SCHEMA, &[FewRows]);
    outside(&r, &[&a, &births(SCHEMA, 3, 9, "")], FewRows);
}

#[test]
fn credential_graphs_are_compacted_and_issuer_graphs_are_not() {
    let q = format!("SELECT ?g ?d {{ GRAPH ?g {{ {BORN} }} }}");
    let r = admitted(&q, 2, NUMERIC_SCHEMA, &[FewRows]);
    let a = births(NUMERIC_SCHEMA, 1, 2, "");
    let b = births(NUMERIC_SCHEMA, 2, 1, "");
    let wallet = [&a, &b].map(|c| Imported::import(c).unwrap());
    let p = evaluate(&r, &wallet.each_ref());
    assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 3);
    assert!(valid(&local(r.shape().unwrap()), p));

    let q = format!("SELECT ?d {{ GRAPH <urn:g> {{ {BORN} }} }}");
    assert_eq!(compactions(&q, 2, NUMERIC_SCHEMA), []);
    admitted(&q, 2, NUMERIC_SCHEMA, &[]);
}

#[test]
fn it_comes_first_in_the_list_of_five() {
    let q = format!(
        "ASK {{
        {{ SELECT (SUM(?x) AS ?total) {{ ?a :p ?x }} }}
        {{ SELECT (MIN(?s) AS ?first) {{ ?s <https://schema.org/name> ?name FILTER(?name < 'm') }} }}
        {{ SELECT DISTINCT ?d {{ {BORN} }} }}
        FILTER(BOUND(?total) && BOUND(?first) && BOUND(?d))
    }}"
    );
    let all = [FewRows, NoBlankKey, ShortIri, ShortText, TotalRange];
    let r = admitted(&q, 2, WIDE_SCHEMA, &all);
    for i in 0..all.len() {
        let mut missing = r.clone();
        missing.checks.conditions.remove(i);
        assert_eq!(
            missing.admit(r.verification_key).err(),
            Some(Error::NeededConditions(ConditionSet::new(&all)))
        );
    }
    let sum = "<urn:s> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
    check(&r, &[&births(WIDE_SCHEMA, 1, 1, sum)]);
}

#[test]
fn the_setup_names_the_lowering_and_proves_the_answer() {
    use service::StoredRequest;
    // The ordinary circuit passes the analysis, but its setup is too large.
    let r = admitted_rows(&dates()[1], 4, SCHEMA, &[FewRows], 256);
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    assert_eq!(owner.conditions(), [FewRows]);
    let mut artifact = setup.encode();
    let mut cache = HolderCache::default();
    let key = cache.prefetch(owner.digest(), &artifact).unwrap();
    assert_eq!(artifact[1] >> 2, 1 << 4);
    artifact[1] &= 3;
    assert!(cache.prefetch(owner.digest(), &artifact).is_err());

    let stored = StoredRequest::create(r, &owner, [9; 32]).unwrap();
    let r = stored.request();
    let docs = [8, 2].map(|n| births(SCHEMA, n, n.into(), ""));
    let wallet = docs.each_ref().map(|c| Imported::import(c).unwrap());
    let inputs = Inputs {
        allow_conditions: true,
        ..Default::default()
    };
    let all = |_: &Request| Some(vec![0, 1]);
    let never = |_: &Request, _: &Evidence| panic!("consent after a refusal");
    assert_eq!(
        key.prove_many(r, &r.domain, &wallet, &Inputs::default(), all, never)
            .err(),
        Some(Error::Refused)
    );
    let nine = Imported::import(&births(SCHEMA, 9, 9, "")).unwrap();
    assert_eq!(
        key.prove_many(r, &r.domain, &[nine], &inputs, |_| Some(vec![0]), never)
            .err(),
        Some(Error::OutsideConditions(FewRows))
    );
    let evidence = key
        .prove_many(r, &r.domain, &wallet, &inputs, all, |_, e| {
            e.conditions == [FewRows]
        })
        .unwrap();
    assert_eq!(evidence.select.as_ref().unwrap().rows.len(), 10);
    owner.verify(r, &evidence).unwrap();
}
