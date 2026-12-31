//! Admission, exchanges and a random comparison with the plain engine.
use super::*;
use crate::bbs::SecretKey;
use crate::masks::tests::Random;
use crate::tests::{cover_document_for, cover_request};
use crate::{
    prove, prove_available_matches, prove_with_separate_masks, verify, Answer, Credential, Error,
    Presentation, QueryRequest, Result, ResultKind,
};
use oxrdf::{BlankNode, NamedNode};

const PREFIX: &str = "PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const OLDER: [Profile; 4] = [
    Profile::Ask,
    Profile::AskV3,
    Profile::Matches,
    Profile::TypedMatches,
];

fn admit(profile: Profile, query: &str) -> Result<()> {
    let query = format!("{PREFIX}{query}");
    // A typing error must not pass for a refusal.
    spargebra::SparqlParser::new()
        .parse_query(&query)
        .expect(&query);
    profile.declaration().admit(&query)
}

// Expressions that raise no error for `?x` and `?y`, with the terms used here.
const CONDITIONS: &[&str] = &[
    "?x = ?y",
    "?x != ?y",
    "?x < ?y",
    "?y >= ?x",
    "?x != 3",
    "?x > 2.5",
    "?x = 'text'",
    "?x != '2024-01-01T00:00:00Z'^^xsd:dateTimeStamp",
    "?x IN (1, 2, ?y)",
    "?x NOT IN (1, 'a', :iri)",
    "!(?x = 1)",
    "!?x",
    "?x",
    "?x = 1 || ?y = 2",
    "!(?x = 1 && ?y = 2)",
    "sameTerm(?x, ?y)",
    "?x + ?y * 2 - 1 > -?x",
    "+?x < ABS(?y) + CEIL(?x) + FLOOR(?x) + ROUND(?x)",
    "IF(?x > 1, ?x, ?y) = 2",
    "STR(?x) = 'a'",
    "STRLEN(STR(?x)) > 3",
    "CONTAINS(STR(?x), 'a') || STRSTARTS(STR(?x), 'b') || STRENDS(STR(?x), 'c')",
    "SUBSTR(STR(?x), 2) = SUBSTR(STR(?y), 1, ?x)",
    "CONCAT(STR(?x), '-', STR(?y)) = 'a-b'",
    "STRBEFORE(STR(?x), '-') = STRAFTER(STR(?y), '-')",
    "UCASE(STR(?x)) = LCASE(STR(?y))",
    "ENCODE_FOR_URI(STR(?x)) = 'a%20b'",
    "REPLACE(STR(?x), ' ', '') = 'ab'",
    "REGEX(STR(?x), '^(a|b+)[^c-e0]*\\\\.org?$')",
    "REGEX(STR(?x), '.')",
    "LANG(?x) = 'en'",
    "LANGMATCHES(LANG(?x), 'en')",
    "LANGMATCHES(LANG(?x), '*')",
    "DATATYPE(?x) = xsd:decimal",
    "isIRI(?x) || isURI(?x) || isLiteral(?x) || isNumeric(?x)",
    "MD5(STR(?x)) = SHA1(STR(?y))",
    "SHA256(STR(?x)) IN (SHA384(STR(?x)), SHA512(STR(?x)))",
    "YEAR(?x) + MONTH(?x) + DAY(?x) = HOURS(?y) + MINUTES(?y) + SECONDS(?y)",
    "xsd:integer(STR(?x)) = 1",
    "xsd:boolean(?x)",
    "xsd:decimal(STR(?x)) < 2 && xsd:double(?x) < 2 && xsd:float(?x) < 2",
    "xsd:date(?x) <= xsd:date('2024-01-01Z')",
    "xsd:dateTime(?x) <= xsd:dateTime('2024-01-01T00:00:00Z')",
    "true",
];

#[test]
fn only_the_compact_profile_accepts_expressions_over_visible_terms() {
    let body = "?s :p ?x ; :q ?y";
    for condition in CONDITIONS {
        for query in [
            format!("SELECT ?x ?y {{ {body} FILTER({condition}) }}"),
            format!("SELECT DISTINCT * {{ {body} FILTER({condition}) }} LIMIT 2"),
            format!("SELECT ?x ?y {{ {body} FILTER({condition}) }} GROUP BY ?s ?x ?y"),
            format!("CONSTRUCT {{ ?s :r ?x , ?y }} {{ {body} FILTER({condition}) }}"),
            format!("SELECT * {{ {body} BIND({condition} AS ?z) }}"),
            format!("SELECT ?x ?y ({condition} AS ?z) {{ {body} }}"),
            format!("SELECT * {{ {body} OPTIONAL {{ ?s :r ?z FILTER({condition}) }} }}"),
            format!("SELECT ?x ?y {{ {body} . ?t :n ?h FILTER(?h >= 1 && ({condition})) }}"),
        ] {
            assert_eq!(admit(Profile::CompactMatches, &query), Ok(()), "{query}");
            // A bare literal BIND and simple comparisons are not new.
            if !["true", "?x = ?y"].contains(condition) || query.contains("FILTER") {
                for profile in OLDER {
                    assert!(admit(profile, &query).is_err(), "{query}");
                }
            }
        }
        let ask = format!("ASK {{ {body} FILTER({condition}) }}");
        for profile in OLDER.into_iter().chain([Profile::CompactMatches]) {
            assert!(admit(profile, &ask).is_err(), "{ask}");
        }
    }
}

#[test]
fn expressions_that_no_view_can_justify_are_refused() {
    for condition in [
        // These read missing data as a value.
        "BOUND(?x)",
        "!BOUND(?x)",
        "COALESCE(?x, 1) = 1",
        "EXISTS { ?s :q ?x }",
        "NOT EXISTS { ?s :q ?x }",
        "IF(BOUND(?x), true, false)",
        "?x = 1 || BOUND(?x)",
        // These depend on more than the terms, or name a fresh or hidden node.
        "NOW() > ?x",
        "RAND() < 1",
        "isIRI(UUID())",
        "STRUUID() = ?x",
        "isBlank(?x)",
        "isLiteral(BNODE())",
        "isLiteral(BNODE('a'))",
        "<urn:f>(?x)",
        "<http://www.opengis.net/def/function/geosparql/distance>(?x, ?x)",
        // Correct engines can differ on these.
        "?x / 2 > 1",
        "TZ(?x) = 'Z'",
        "TIMEZONE(?x) = ?x",
        "IRI(?x) = :a",
        "STRDT(STR(?x), xsd:integer) = 1",
        "STRLANG(STR(?x), 'en') = ?x",
        "xsd:string(?x) = 'a'",
        "STR(?x + 1) = '2'",
        "STR(xsd:dateTime(?x)) = '2'",
        "sameTerm(?x + 1, 2)",
        "DATATYPE(ABS(?x)) = xsd:integer",
        "xsd:double(1e0) = ?x",
        "xsd:double(xsd:double(STR(?x))) = 1",
        "xsd:float(IF(?x = 1, 1, 1e0 * ?x)) = 1",
        "xsd:decimal(xsd:double(?x)) = 1",
        "LANGMATCHES(?x, 'en')",
        "LANGMATCHES(LANG(?x), '')",
        "LANGMATCHES(LANG(?x), STR(?x))",
        "REGEX(?x, 'a', 'i')",
        "REGEX(?x, STR(?x))",
        "REGEX(?x, '\\\\d')",
        "REGEX(?x, 'a{2}')",
        "REGEX(?x, 'a+?')",
        "REGEX(?x, '[a-b&&c]')",
        "REGEX(?x, '[]a]')",
        "REGEX(?x, '(?i)a')",
        "REGEX(?x, '(a')",
        "REGEX(?x, 'a)')",
        "REPLACE(?x, 'a.', 'b') = ?x",
        "REPLACE(?x, 'a', '$0') = ?x",
        "REPLACE(?x, '', 'b') = ?x",
        "REPLACE(?x, 'a', 'b', 'i') = ?x",
        // Only the comparison operators read a dateTimeStamp.
        "YEAR('2024-01-01T00:00:00Z'^^xsd:dateTimeStamp) = 2024",
        "?x IN ('2024-01-01T00:00:00Z'^^xsd:dateTimeStamp)",
        "xsd:date('2024-01-01T00:00:00Z'^^xsd:dateTimeStamp) = ?x",
        // The constant has no value in the specification.
        "?x = '1.5'^^xsd:integer",
        "?x != 'P1D'^^xsd:duration",
        "?x != '2024-01-01T00:00:00'^^xsd:dateTimeStamp",
        "?x < 'a'@en",
        "UCASE('é') = ?x",
        // One operand stays hidden or has no value here.
        "?h != 1",
        "?h = 1 || ?x = 1",
        "?x > ?h",
        "?x = ?nowhere",
        "?x NOT IN ()",
    ] {
        for query in [
            format!("SELECT ?x {{ ?s :p ?x ; :n ?h FILTER({condition}) }}"),
            format!("SELECT ?x ({condition} AS ?z) {{ ?s :p ?x ; :n ?h }}"),
        ] {
            for profile in OLDER.into_iter().chain([Profile::CompactMatches]) {
                assert!(admit(profile, &query).is_err(), "{query}");
            }
        }
    }
    for query in [
        // It has no value yet in the scope of the expression.
        "SELECT ?x { { FILTER(?x != 1) } ?s :p ?x }",
        "SELECT ?x { ?s :p ?x OPTIONAL { { ?s :q ?y FILTER(?x != 1) } } }",
        "SELECT ?x { { { ?s :p ?x } UNION { ?s :p ?o } FILTER(?x != 1) } ?t :p ?x }",
        "SELECT ?x { { VALUES ?x { 1 UNDEF } FILTER(?x != 1) } ?s :p ?x }",
        "SELECT ?x { BIND(?x + 1 AS ?y) ?s :p ?x }",
        // Modifiers and aggregates.
        "SELECT ?x { ?s :p ?x FILTER(?x != 1) } ORDER BY ?x",
        "SELECT (COUNT(?x) AS ?n) { ?s :p ?x FILTER(?x != 1) }",
        "SELECT ?x { ?s :p ?x } GROUP BY ?x HAVING(?x != 1)",
        "SELECT ?x (STR(?x) AS ?y) { ?s :p ?x } GROUP BY ?x",
        "SELECT ?x { ?s :p ?x MINUS { ?s :q ?x } FILTER(?x != 1) }",
        "SELECT ?x { BIND(1 + 1 AS ?x) }",
    ] {
        assert!(admit(Profile::CompactMatches, query).is_err(), "{query}");
    }
    // An expression reads a term that is absent from the answer.
    for query in [
        "SELECT ?s { ?s :p ?x FILTER(?x != 1) }",
        "SELECT ?s { ?s :p ?x FILTER(?x != 1) } GROUP BY ?s ?x",
        "SELECT ?s { ?s :p ?x FILTER(?x > 1.5) } GROUP BY ?s ?x",
        "SELECT ?s { ?s :p ?x ; :n ?h FILTER(?h > 1 && isIRI(?x)) } GROUP BY ?s ?x",
        "SELECT ?s { ?s :p ?x OPTIONAL { ?s :q ?y FILTER(?x != ?y) } }",
        "SELECT ?s ?z { ?s :p ?x BIND(STR(?x) AS ?z) }",
        "SELECT ?s ?z { ?s :p ?x BIND(STR(?x) AS ?z) } GROUP BY ?s ?x ?z",
        "SELECT ?s { ?s :p ?x BIND(STR(?x) AS ?z) FILTER(STRLEN(?z) > 1) }",
        "SELECT ?s { ?s :p ?x BIND(STR(?x) AS ?z) ?t :q ?z }",
        "SELECT ?s { { BIND(1 AS ?m) } UNION { ?s :p ?m } ?s :q ?o FILTER(?m != 2) }",
        "CONSTRUCT { ?s :r 1 } { ?s :p ?x FILTER(?x != 1) }",
        "CONSTRUCT { ?s :r ?z } { ?s :p ?x BIND(STR(?x) AS ?z) }",
    ] {
        let refusal = Err(Error::UnsupportedQuery);
        assert_eq!(admit(Profile::CompactMatches, query), refusal, "{query}");
    }
    // HAVING without a group is a filter in the algebra. It keeps the range
    // proofs of the older profiles, but has no visible expressions.
    let having = "SELECT ?x { ?s :p ?x ; :n ?h } HAVING";
    for (query, accepted) in [
        (format!("{having} (?h > 1)"), true),
        (format!("{having} (?x > 1)"), false),
        (format!("{having} (?x != 1) LIMIT 1"), false),
        (
            format!("{having} (?x != 1)").replace("HAVING", "having"),
            false,
        ),
        (format!("{having} (?h > 1) (STRLEN(?x) = 1)"), false),
        (
            "SELECT ?having ?havinx { ?s :p ?having ; :q ?havinx FILTER(?having != ?havinx) }"
                .into(),
            true,
        ),
        (
            "SELECT ?Having { ?s :having ?Having FILTER(?Having != 'having') } # HAVING (true)"
                .into(),
            true,
        ),
    ] {
        let expected = accepted.then_some(()).ok_or(Error::UnsupportedQuery);
        assert_eq!(admit(Profile::CompactMatches, &query), expected, "{query}");
    }
    // Only a range proof needs an interval, so only a hidden variable is
    // refused if none is left.
    for (projection, accepted) in [("?x", true), ("?s", false)] {
        for condition in ["?x > 5 && ?x < 3", "?x > 5 && ?x < 'a'"] {
            let query = format!("SELECT {projection} {{ ?s :p ?x FILTER({condition}) }}");
            let found = admit(Profile::CompactMatches, &query);
            assert_eq!(found.is_ok(), accepted, "{query} {found:?}");
        }
    }
    // The answers specification admits one version only.
    for query in [
        "SELECT ?x { ?s :p ?x FILTER(!?x) }",
        "SELECT ?x { ?s :p ?x }",
    ] {
        for (version, accepted) in [
            ("1.1", false),
            ("1.2", true),
            ("1.2-basic", false),
            ("other", false),
        ] {
            let query = format!("VERSION '{version}' {PREFIX}{query}");
            let declaration = Profile::CompactMatches.declaration();
            assert_eq!(declaration.admit(&query).is_ok(), accepted, "{query}");
        }
    }
}

#[test]
fn work_on_one_row_is_bounded() {
    let chain = |n: usize| {
        let double: String = (1..n)
            .map(|i| format!("BIND(CONCAT(?v{}, ?v{}) AS ?v{i}) ", i - 1, i - 1))
            .collect();
        format!("SELECT * {{ ?s :p ?v0 {double} }}")
    };
    assert_eq!(admit(Profile::CompactMatches, &chain(6)), Ok(()));
    assert_eq!(
        admit(Profile::CompactMatches, &chain(24)),
        Err(Error::Capacity)
    );
    let matches =
        |pattern| format!("SELECT ?x {{ ?s :p ?x FILTER(REGEX(?x, '^({pattern})*.$')) }}");
    let long = "a".repeat(30_000);
    let grow = format!("REPLACE(REPLACE(?x, 'a', '{0}'), 'a', '{0}')", &long[..64]);
    for (query, expected) in [
        // Independent texts add up.
        (
            "SELECT * { ?s :p ?a ; :q ?b #BIND(CONCAT(?a, ' ', ?b) AS ?l) }".into(),
            Ok(()),
        ),
        (
            format!("SELECT ?x {{ ?s :p ?x FILTER(REGEX(CONCAT(?x, ?x, ?x), '{long}')) }}"),
            Err(Error::Capacity),
        ),
        // The memory for a pattern can grow with the square of its length.
        (matches("(.*)*".repeat(200)), Ok(())),
        (matches("(.*)*".repeat(205)), Err(Error::Capacity)),
        // A long text of the query counts by its length.
        (
            format!("SELECT ?x {{ ?s :p ?y VALUES ?x {{ 'a' }} FILTER({grow} != '') }}"),
            Ok(()),
        ),
        (
            format!("SELECT ?x {{ ?s :p ?y VALUES ?x {{ '{long}' }} FILTER({grow} != '') }}"),
            Err(Error::Capacity),
        ),
        (
            format!("SELECT ?x {{ ?s :p ?y BIND('{long}' AS ?x) FILTER({grow} != '') }}"),
            Err(Error::Capacity),
        ),
    ] {
        let binds = |i| format!("BIND(CONCAT(?a, ' ', ?b) AS ?l{i}) ");
        let query = query.replace(
            "#BIND(CONCAT(?a, ' ', ?b) AS ?l)",
            &(0..100).map(binds).collect::<String>(),
        );
        let context = &query[..query.len().min(100)];
        assert_eq!(
            admit(Profile::CompactMatches, &query),
            expected,
            "{context}"
        );
    }
}

#[test]
fn work_on_the_signed_terms_is_bounded() {
    // Each step makes the text sixteen times as long.
    let grow = (0..3).fold("?x".into(), |text: String, _| {
        format!("REPLACE({text}, 'a', '{}')", "a".repeat(16))
    });
    let long = format!("SELECT ?x {{ ?s :p ?x FILTER(STRLEN({grow}) > 1) }}");
    let pairs = "SELECT ?x ?y { ?s :p ?x OPTIONAL { ?t :q ?y FILTER(?x != ?y) } }";
    // The engine must not evaluate a costly FILTER on more rows than allowed,
    // even if it removes all of them.
    let costly = format!("FILTER(STRLEN({grow}) < 1)");
    let scan = format!("SELECT ?x {{ ?s :p ?x {costly} }}");
    let star = format!("SELECT ?x {{ ?s :p ?x ; :q ?y {costly} }}");
    let path = format!("SELECT ?x {{ ?s :p ?x . ?t :q ?y ; :r ?s {costly} }}");
    let product = format!("SELECT ?x {{ ?s :p ?x . ?t :q ?y {costly} }}");
    let table = format!("SELECT ?x {{ VALUES ?x {{ 'a' }} ?s :p ?y {costly} }}");
    let bound = format!("SELECT ?x {{ VALUES ?x {{ 'a1' }} ?s :p ?x ; :q ?y {costly} }}");
    let many = |predicate: &str, count: usize| {
        let object = |i| format!(":s :{predicate} 'a{i}' . ");
        (0..count).map(object).collect::<String>()
    };
    let square = format!("{} {} :s :r :s .", many("p", 40), many("q", 40));
    let text = |length| format!(":s :p '{}' .", "a".repeat(length));
    let texts = |count: usize| {
        let row = |i| format!(":s{i} :p 'a{i}' ; :q 'b' . ");
        (0..count).map(row).collect::<String>()
    };
    for (query, body, expected) in [
        (&*long, text(2_000), None),
        (&*long, text(40_000), Some(Error::Capacity)),
        // A long text that no expression reads does not count.
        (
            &*long,
            format!("{} :s :q '{}' .", text(10), "a".repeat(40_000)),
            None,
        ),
        (&*scan, texts(20), None),
        (&*scan, texts(700), Some(Error::Capacity)),
        (
            &*scan.replace("(?x,", "('a',"),
            texts(700),
            Some(Error::Capacity),
        ),
        (&*star, square.clone(), Some(Error::Capacity)),
        (&*path, square.clone(), Some(Error::Capacity)),
        (&*product, square.clone(), Some(Error::Capacity)),
        (&*table, texts(700), Some(Error::Capacity)),
        (
            &*bound,
            many("p", 2) + &many("q", 900),
            Some(Error::Capacity),
        ),
        // A false condition of an OPTIONAL costs as much as a true one, but
        // leaves no row that the engine could count.
        (pairs, texts(20), None),
        (&pairs.replace("!=", "="), texts(700), Some(Error::Capacity)),
        (
            "SELECT ?x ?y { ?s :p ?x ; :q ?y FILTER(?x != ?y) }",
            texts(700),
            None,
        ),
    ] {
        let body = format!("{}{body}", PREFIX.replace("PREFIX", "\nPREFIX"));
        let facts: Vec<crate::Fact> = oxttl::TurtleParser::new()
            .for_slice(&body)
            .map(|t| t.map(|t| [t.subject.into(), t.predicate.into(), t.object]))
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        let query = format!("{PREFIX}{query}");
        let plan = crate::query::Plan::parse(&query, Profile::CompactMatches).unwrap();
        let view = [crate::View {
            issuer: 0,
            statements: facts.iter().cloned().map(Some).collect(),
        }];
        for found in [
            plan.wallet_rows(facts.clone(), crate::Selection::Strict),
            plan.wallet_rows(facts, crate::Selection::Available),
            plan.signed_rows(&view, &Default::default()),
        ] {
            assert_eq!(found.err(), expected, "{query}");
        }
    }
}

const KEYS: [u8; 2] = [1, 2];

fn setup(query: &str, bodies: &[&str]) -> (QueryRequest, Vec<Credential>) {
    let keys = KEYS.map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut request = cover_request(&format!("{PREFIX}{query}"), &keys);
    request.profile = Profile::CompactMatches;
    let sign = |(i, body): (usize, &&str)| {
        let body: String = oxttl::TurtleParser::new()
            .for_slice(&format!("{}{body}", PREFIX.replace("PREFIX", "\nPREFIX")))
            .map(|triple| format!("{} .\n", triple.unwrap()))
            .collect();
        cover_document_for(request.profile, &keys, i % KEYS.len(), &body)
    };
    let wallet = bodies.iter().enumerate().map(sign).collect();
    (request, wallet)
}

type Prove = fn(&QueryRequest, &[Credential]) -> Result<Presentation>;
const HOLDERS: [Prove; 3] = [prove, prove_available_matches, prove_with_separate_masks];

// Prove, send and verify.
fn send(holder: Prove, request: &QueryRequest, wallet: &[Credential]) -> Result<Presentation> {
    let bytes = holder(request, wallet)?.encode().unwrap();
    let p = Presentation::decode(request, &bytes).unwrap();
    assert_eq!(verify(request, &p), Ok(ResultKind::AuthenticatedMatches));
    Ok(p)
}

// Every row must also be a solution over the signed graphs.
fn exchange(holder: Prove, request: &QueryRequest, wallet: &[Credential]) -> Result<Presentation> {
    let p = send(holder, request, wallet)?;
    assert_solutions(request, wallet, &p.result);
    // Apart from the credential root, a SELECT shows no term that is absent
    // from its answer and from the query.
    if let Answer::Select { rows, .. } = &p.result {
        let facts = p.view.iter().flat_map(|v| v.statements.iter().flatten());
        for term in facts.filter(|f| !crate::rdf::required(f)).flatten() {
            let value = match term {
                Term::NamedNode(iri) => iri.as_str().trim_start_matches("urn:"),
                Term::Literal(literal) => literal.value(),
                _ => continue,
            };
            let known = rows.iter().flatten().any(|cell| cell == term);
            assert!(known || request.query.contains(value), "{term}");
        }
    }
    Ok(p)
}

// Compare with the plain engine, without LIMIT and this crate's row checks.
fn assert_solutions(request: &QueryRequest, wallet: &[Credential], answer: &Answer) {
    let mut graph = sparq_core::Graph::new();
    let facts: Vec<_> = wallet.iter().flat_map(|c| c.facts.clone()).collect();
    graph.apply_delta(&facts, &[]).unwrap();
    let query = request.query.split(" LIMIT ").next().unwrap();
    let budget = sparq_engine::QueryBudget {
        ebv_semantics: Some(sparq_engine::EbvSemantics::Draft20260912),
        ..Default::default()
    };
    match answer {
        Answer::Select { variables, rows } => {
            let mut all = sparq_engine::query_with_budget(&graph, query, &budget).unwrap();
            assert!(all.vars.iter().map(Variable::as_str).eq(variables));
            for row in rows {
                let row: Vec<_> = row.iter().cloned().map(Some).collect();
                let at = all.rows.iter().position(|other| *other == row);
                all.rows
                    .swap_remove(at.expect("a solution of the full graph"));
            }
        }
        Answer::Construct { nquads } => {
            let all = sparq_engine::construct_with_budget(&graph, query, &budget).unwrap();
            let all: Vec<_> = all.iter().map(|t| format!("{t} .")).collect();
            for line in nquads.lines() {
                assert!(all.iter().any(|t| t == line), "{line}");
            }
        }
        Answer::Ask(_) => unreachable!(),
    }
}

fn cells(p: &Presentation) -> Vec<Vec<String>> {
    let Answer::Select { rows, .. } = &p.result else {
        unreachable!()
    };
    rows.iter()
        .map(|row| row.iter().map(ToString::to_string).collect())
        .collect()
}

fn ranges(p: &Presentation) -> usize {
    p.range_proof.as_ref().map_or(0, |proof| proof.ranges.len())
}

#[test]
fn every_group_of_functions_has_the_value_of_the_specification() {
    let en = "'Straße 1'@en";
    // The last column is the value, or the refusal of the strict holder.
    for (x, y, expression, value) in [
        // Values compare within one kind, and distinct kinds never add a row.
        ("1", "1.0", "?x = ?y", "true"),
        ("1", "'01'^^xsd:integer", "?x != ?y", "false"),
        ("2", "1.5e0", "?x > ?y", "true"),
        ("'b'", "'a'", "?x > ?y", "true"),
        ("true", "false", "?x > ?y", "true"),
        (":a", ":b", "?x != ?y", "true"),
        (":a", "'a'", "?x = ?y", "false"),
        (":a", ":b", "?x < ?y", "error"),
        ("1", "'a'", "?x = ?y", "error"),
        ("'NaN'^^xsd:double", "1", "?x = ?x", "false"),
        (en, "'a'", "?x = ?y", "false"),
        (en, "'a'@en", "?x < ?y", "domain"),
        (en, "'a'^^:t", "?x != ?y", "domain"),
        ("'a'^^:t", "'b'^^:t", "?x = ?y", "error"),
        ("'1.5'^^xsd:integer", en, "?x != ?y", "domain"),
        (
            "'10:00:00'^^xsd:time",
            "'11:00:00'^^xsd:time",
            "?x < ?y",
            "domain",
        ),
        // Times. A missing timezone means UTC in the specification.
        (
            "'2024-02-29T23:00:00-02:00'^^xsd:dateTime",
            "'2024-03-01T01:00:00Z'^^xsd:dateTime",
            "?x = ?y",
            "true",
        ),
        (
            "'2024-02-29T12:00:00'^^xsd:dateTime",
            "'2024-02-29T12:00:00Z'^^xsd:dateTime",
            "?x = ?y",
            "error",
        ),
        (
            "'2024-02-29T12:00:00Z'^^xsd:dateTimeStamp",
            "'2024-02-29T12:00:00Z'^^xsd:dateTime",
            "?x = ?y && ?x <= ?y && !(?x < ?y) && !(?x != ?y)",
            "true",
        ),
        (
            "'2024-02-29T12:00:00+01:00'^^xsd:dateTimeStamp",
            "'2024-02-29T11:30:00Z'^^xsd:dateTimeStamp",
            "?x < ?y && ?y > ?x && ?x != ?y",
            "true",
        ),
        (
            "'2024-02-29T12:00:00'^^xsd:dateTimeStamp",
            "'2024-02-29T12:00:00Z'^^xsd:dateTime",
            "?x != ?y",
            "error",
        ),
        (
            "'2024-02-29T12:00:00Z'^^xsd:dateTimeStamp",
            "'2024-02-29T12:00:00'^^xsd:dateTime",
            "?x = ?y",
            "error",
        ),
        (
            "'2024-02-29'^^xsd:date",
            "'2024-03-01'^^xsd:date",
            "?x < ?y",
            "true",
        ),
        (
            "'2024-02-29T24:00:00Z'^^xsd:dateTime",
            "1",
            "YEAR(?x) * 10000 + MONTH(?x) * 100 + DAY(?x)",
            "20240301",
        ),
        (
            "'2024-02-29T21:07:30.5+01:00'^^xsd:dateTime",
            "30.5",
            "HOURS(?x) = 21 && MINUTES(?x) = 7 && SECONDS(?x) = ?y",
            "true",
        ),
        (
            "'2024-02-29T21:07:30.5+01:00'^^xsd:dateTimeStamp",
            "30.5",
            "SECONDS(?x) = ?y",
            "domain",
        ),
        (
            "'2024-02-29T21:07:30+01:00'^^xsd:dateTimeStamp",
            "'2024-02-29+01:00'^^xsd:date",
            "xsd:date(?x) = ?y",
            "domain",
        ),
        (
            "'2024-02-29T21:07:30Z'^^xsd:dateTime",
            "'2024-02-29Z'^^xsd:date",
            "xsd:date(?x) = ?y",
            "true",
        ),
        // Numbers.
        ("2", "3", "?x + ?y * -?x", "-4"),
        ("0.1", "0.2", "?x + ?y = 0.3", "true"),
        (
            "-2.5",
            "-2",
            "ROUND(?x) = ?y && CEIL(?x) = ?y && FLOOR(?x) = -3",
            "true",
        ),
        ("'7'^^xsd:byte", "1", "ABS(-?x)", "7"),
        // The engine casts this to a literal that is not valid.
        (
            "'INF'^^xsd:double",
            "1",
            "isNumeric(xsd:double(?x))",
            "domain",
        ),
        (
            "'-1e999'^^xsd:double",
            "1",
            "!isNumeric(xsd:double(?x))",
            "domain",
        ),
        (
            "'INF'",
            "'-INF'^^xsd:double",
            "xsd:double(?x) = -?y && isNumeric(xsd:float(?x))",
            "true",
        ),
        ("1.5", "1", "?x + ?y", "domain"),
        ("1", "'a'", "?x + ?y", "error"),
        ("'12'", "12.5", "xsd:integer(?x) = xsd:integer(?y)", "true"),
        ("'12.50'", "12.5", "xsd:decimal(?x) = ?y", "true"),
        (
            "'1e1'",
            "10",
            "xsd:double(?x) = ?y && xsd:float(?x) = ?y",
            "true",
        ),
        ("1.5e0", "1", "xsd:decimal(?x) > ?y", "domain"),
        ("'0.1'^^xsd:float", "0.1", "?x != ?y", "false"),
        ("'0.1'^^xsd:float", "'0.1'^^xsd:double", "?x != ?y", "true"),
        // A cast to a float rounds to the nearest one, and a tie to even.
        (
            "16777217",
            "'16777216'^^xsd:float",
            "xsd:float(?x) = ?y",
            "true",
        ),
        (
            "16777219",
            "'16777220'^^xsd:float",
            "xsd:float(?x) = ?y",
            "true",
        ),
        (
            "'16777217.1'",
            "'16777218'^^xsd:float",
            "xsd:float(?x) = ?y",
            "true",
        ),
        (
            "-1.000000059604644775390625",
            "'-1'^^xsd:float",
            "xsd:float(?x) = ?y",
            "true",
        ),
        // The engine rounds this tie away from the even float.
        (
            "'-1.000000059604644775390625'^^xsd:double",
            "'-1'^^xsd:float",
            "xsd:float(?x) != ?y",
            "domain",
        ),
        // Boolean values.
        ("'a'", "0", "?x && !?y", "true"),
        (en, "1", "!?x", "error"),
        ("'x'^^xsd:boolean", "1", "!?x", "error"),
        ("'x'^^xsd:boolean", "1", "?x || ?y", "domain"),
        ("'a'", "1", "?x + 1 = 2 || ?y = 1", "true"),
        ("'a'", "1", "?x + 1 = 2 && ?y = 2", "false"),
        ("'a'", "1", "?y IN (?x, 1)", "true"),
        ("'a'", "1", "?y IN (?x, 2)", "error"),
        ("2", "1", "?y NOT IN (?x, 3)", "true"),
        ("2", "1", "IF(?x > ?y, 'more', 'less')", "\"more\""),
        (
            "'0'^^xsd:boolean",
            "'1'",
            "xsd:boolean(?y) && !xsd:boolean(?x)",
            "true",
        ),
        // Texts keep their language tag.
        (en, "1", "STRLEN(?x)", "8"),
        (en, "' '", "STRBEFORE(?x, ?y)", "\"Straße\"@en"),
        (en, "1", "SUBSTR(?x, 1, 3)", "\"Str\"@en"),
        (en, "1", "STRAFTER(?x, 'nowhere')", "\"\""),
        (en, "1", "ENCODE_FOR_URI(?x)", "\"Stra%C3%9Fe%201\""),
        (en, "1", "REPLACE(?x, 'ß', 'ss')", "\"Strasse 1\"@en"),
        (en, "1", "REGEX(?x, '^S[^a]*a.*1$')", "true"),
        (en, "1", "UCASE(?x)", "domain"),
        ("'a\\rb'", "1", "REGEX(?x, 'a.b')", "domain"),
        (
            "'aB'",
            ":C",
            "CONCAT(LCASE(?x), UCASE(STR(?y)))",
            "\"abURN:C\"",
        ),
        (
            en,
            "'a'",
            "CONTAINS(?x, ?y) && STRSTARTS(?x, 'S') && STRENDS(?x, '1')",
            "true",
        ),
        ("5", "'a'", "CONTAINS(?x, ?y)", "error"),
        ("'abc'", "'b'@en", "STRBEFORE(?x, ?y)", "error"),
        ("'abc'", "1.5", "SUBSTR(?x, ?y)", "error"),
        ("'abc'@en", "1", "MD5(?x)", "error"),
        // Terms.
        (
            en,
            "'01'^^xsd:integer",
            "CONCAT(LANG(?x), STR(?y))",
            "\"en01\"",
        ),
        (en, "1", "LANGMATCHES(LANG(?x), 'EN')", "true"),
        ("'a'^^:t", "1", "DATATYPE(?x)", "<urn:t>"),
        ("1", "1.0", "sameTerm(?x, ?y)", "false"),
        (
            "1",
            ":a",
            "isNumeric(?x) && isLiteral(?x) && isIRI(?y)",
            "true",
        ),
        (
            "'abc'",
            "1",
            "MD5(?x)",
            "\"900150983cd24fb0d6963f7d28e17f72\"",
        ),
        (
            "'abc'",
            "1",
            "SHA1(?x)",
            "\"a9993e364706816aba3e25717850c26c9cd0d89d\"",
        ),
        (
            "'abc'",
            "1",
            "SHA256(?x)",
            "\"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\"",
        ),
    ] {
        let body = format!(":s :p {x} ; :q {y} .");
        let context = format!("{expression} on {x} and {y}");
        let find = |query: &str| {
            let (request, wallet) = setup(query, &[&body]);
            HOLDERS.map(|holder| {
                exchange(holder, &request, &wallet).map(|p| {
                    assert_eq!(ranges(&p), 0, "{context}");
                    cells(&p)[0].last().unwrap().clone()
                })
            })
        };
        let refusal = match value {
            "error" => Error::ResultNotProvable,
            _ => Error::UnsupportedComparison,
        };
        let refused = ["error", "domain"].contains(&value);
        // An error in a BIND leaves no value, so the row is refused.
        let bound = find(&format!(
            "SELECT * {{ ?s :p ?x ; :q ?y BIND({expression} AS ?z) }}"
        ));
        for found in &bound {
            match found {
                Ok(z) => assert_eq!(
                    z.split("^^").next().unwrap().trim_matches('"'),
                    value.trim_matches('"'),
                    "{context}"
                ),
                Err(_) => assert!(refused, "{context}"),
            }
        }
        assert_eq!(
            bound[0].clone().err(),
            refused.then_some(refusal),
            "{context}"
        );
        // A FILTER keeps the row only if it is true.
        if ["true", "false", "error"].contains(&value) {
            for found in find(&format!(
                "SELECT ?x ?y {{ ?s :p ?x ; :q ?y FILTER({expression}) }}"
            )) {
                assert_eq!(found.is_ok(), value == "true", "{context}");
                assert!(matches!(found, Ok(_) | Err(Error::ResultNotProvable)));
            }
        }
    }
}

const PEOPLE: &str = "
    :ann :name 'Ann' ; :age 41 ; :pay 30.5 ; :works :acme .
    :bob :name 'Bob' ; :age 17 ; :pay 12.0 ; :works :acme .
    :cat :name 'Cat'@en ; :age 63 ; :pay 99.9 ; :works :blub .";
const FIRMS: &str = "
    :acme :label 'Acme Ltd' ; :size 20 .
    :blub :label 'Blub' ; :size 500 .";

#[test]
fn shown_and_hidden_operands_mix_in_every_scope() {
    // The answer, the range proofs of a strict holder and the values that the
    // view may not contain.
    for (query, rows, proofs, hidden) in [
        // A hidden comparison next to a visible expression, across issuers.
        (
            "SELECT ?n ?l { ?s :name ?n ; :age ?a ; :works ?f . ?f :label ?l
             FILTER(?a >= 18 && STRLEN(?n) + STRLEN(STR(?l)) > 7) }",
            "\"Ann\" \"Acme Ltd\"",
            1,
            &["\"41\"", "urn:ann", "urn:acme"][..],
        ),
        // The example of the skill.
        (
            "SELECT ?name ?label {
               ?s <urn:name> ?name ; <urn:age> ?age .
               FILTER(?age >= 18 && STRLEN(?name) > 2)
               BIND(CONCAT(LCASE(?name), \"@example.org\") AS ?label)
             } LIMIT 1",
            "\"Ann\" \"ann@example.org\"",
            1,
            &["\"41\"", "urn:ann"],
        ),
        // A visible operand needs no range proof, whatever its datatype.
        (
            "SELECT ?a ?p { ?s :age ?a ; :pay ?p FILTER(?a > 18.5 && ?p > 0) }",
            "\"41\" \"30.5\"\n\"63\" \"99.9\"",
            0,
            &["urn:ann", "Bob"],
        ),
        (
            "SELECT ?a { ?s :age ?a ; :works ?f . ?f :size ?z FILTER(?a > 18 && ?z < 100) }",
            "\"41\"",
            1,
            &["\"20\"", "urn:acme", "urn:ann"],
        ),
        // The result of a BIND joins with a signed position.
        (
            "SELECT ?n ?i { ?s :name ?n ; :age ?a BIND(?n AS ?i) ?t :name ?i FILTER(?a < 18) }",
            "\"Bob\" \"Bob\"",
            1,
            &["\"17\"", "urn:bob"],
        ),
        (
            "SELECT ?n ?z { ?s :name ?n BIND(LCASE(?n) AS ?l) BIND(SUBSTR(?l, 1, 1) AS ?z)
             FILTER(?z IN ('a', 'b') && ?l != 'bob') }",
            "\"Ann\" \"a\"",
            0,
            &["urn:ann"],
        ),
        // The values of inline data and constants are part of the query.
        (
            "SELECT ?n { VALUES ?m { 41 63 } BIND(1 AS ?k) ?s :name ?n ; :age ?m FILTER(?m + ?k < 50) }",
            "\"Ann\"",
            0,
            &["urn:ann"],
        ),
        // A variable that only one arm takes from the query stays hidden in
        // the other. The query value compares as a typed constant.
        (
            "SELECT ?n {
               { VALUES ?m { '070'^^xsd:unsignedByte } ?s :label ?n } UNION { ?s :name ?n ; :age ?m }
               FILTER(?m > 60) }",
            "\"Acme Ltd\"\n\"Blub\"\n\"Cat\"@en",
            1,
            &["\"63\"", "urn:cat"],
        ),
        // Conditions inside and outside an OPTIONAL.
        (
            "SELECT ?n ?f { ?s :name ?n FILTER(!isIRI(?n) && LANG(?n) = 'en')
             OPTIONAL { ?s :works ?f ; :age ?a FILTER(?a > 60 && STRLEN(?n) = 3) } }",
            "\"Cat\"@en <urn:blub>",
            1,
            &["\"63\"", "urn:cat"],
        ),
        (
            "SELECT ?n ?f { ?s :name ?n OPTIONAL { ?s :works ?f } FILTER(?f != :acme || ?n = 'Bob') }",
            "\"Bob\" <urn:acme>\n\"Cat\"@en <urn:blub>",
            0,
            &["urn:cat"],
        ),
        // Each arm has its own conditions.
        (
            "SELECT ?x { { ?s :name ?x ; :age ?a FILTER(REGEX(?x, '^B') && ?a >= 1) }
             UNION { ?s :label ?x FILTER(CONTAINS(?x, 'l')) } FILTER(?x != 'Bob') }",
            "\"Blub\"",
            0,
            &["urn:blub"],
        ),
        (
            "SELECT DISTINCT ?f { ?s :works ?f FILTER(STRENDS(STR(?f), 'e')) }",
            "<urn:acme>",
            0,
            &["urn:ann", "urn:bob"],
        ),
        (
            "SELECT ?n ?p { ?s :name ?n ; :pay ?p FILTER(?p * 2 > 20 || ?n = 'x') } LIMIT 2",
            "\"Ann\" \"30.5\"\n\"Bob\" \"12.0\"",
            0,
            &["99.9"],
        ),
        // A key outside the projection stays hidden.
        (
            "SELECT ?f { ?s :works ?f ; :age ?a FILTER(?a > 60) } GROUP BY ?f ?a",
            "<urn:blub>",
            1,
            &["\"63\"", "urn:cat"],
        ),
        (
            "SELECT ?f ?a { ?s :works ?f ; :age ?a FILTER(?a != 41 && ?a != 17) } GROUP BY ?f ?a",
            "<urn:blub> \"63\"",
            0,
            &["urn:cat"],
        ),
    ] {
        let (request, wallet) = setup(query, &[PEOPLE, FIRMS]);
        for holder in HOLDERS {
            let p = exchange(holder, &request, &wallet)
                .unwrap_or_else(|error| panic!("{error:?} {query}"));
            let found: Vec<_> = cells(&p)
                .iter()
                .map(|row| {
                    let short = |cell: &String| cell.split("^^").next().unwrap().to_owned();
                    row.iter().map(short).collect::<Vec<_>>().join(" ")
                })
                .collect();
            assert_eq!(found.join("\n"), rows, "{query}");
            assert_eq!(ranges(&p), proofs, "{query}");
            let view = serde_json::to_string(&p.view).unwrap().replace("\\\"", "\"");
            for term in hidden {
                assert!(!view.contains(term), "{term} {query}\n{view}");
            }
        }
    }
}

#[test]
fn a_construct_uses_expressions_over_its_visible_variables() {
    let query = "CONSTRUCT { ?s :label ?l ; :name ?n . ?f :pays ?p } {
        ?s :name ?n ; :pay ?p ; :works ?f . FILTER(?p < 50.0)
        BIND(CONCAT(UCASE(?n), '@', STRAFTER(STR(?f), ':')) AS ?l) }";
    let (request, wallet) = setup(query, &[PEOPLE, FIRMS]);
    for holder in HOLDERS {
        let p = exchange(holder, &request, &wallet).unwrap();
        let Answer::Construct { nquads } = &p.result else {
            unreachable!()
        };
        assert_eq!(nquads.lines().count(), 6);
        assert!(nquads.contains("<urn:bob> <urn:label> \"BOB@acme\" ."));
        let mut other = p.clone();
        other.result = Answer::Construct {
            nquads: nquads.replace("BOB@", "BoB@"),
        };
        assert_eq!(verify(&request, &other), Err(Error::InvalidProof));
    }
}

#[test]
fn a_construct_expression_reads_only_terms_of_the_graph() {
    // The template cannot show a literal as a subject.
    let query = "CONSTRUCT { ?x :of ?s } { ?s :p ?x FILTER(?x != :c) }";
    let (request, wallet) = setup(query, &[":a :p 1 . :b :p :d ."]);
    assert_eq!(
        prove(&request, &wallet).unwrap_err(),
        Error::UnsupportedComparison
    );
    for holder in &HOLDERS[1..] {
        let p = exchange(*holder, &request, &wallet).unwrap();
        let nquads = "<urn:d> <urn:of> <urn:b> .\n".into();
        assert_eq!(p.result, Answer::Construct { nquads });
    }
}

#[test]
fn a_failed_bind_refuses_its_row_even_if_a_join_supplies_a_value() {
    // The names have no integer value. A later triple binds the variable.
    let query = "SELECT ?n ?i { ?s :name ?n BIND(xsd:integer(STR(?n)) AS ?i) ?t :age ?i }";
    let bodies = [PEOPLE, ":dan :name '17' ."];
    let (request, wallet) = setup(query, &bodies);
    let plain = sparq_engine::query(
        &sparq_core::Graph::load_str(
            "<urn:s> <urn:name> \"x\" .\n<urn:t> <urn:age> \"17\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            "nt",
        )
        .unwrap(),
        &request.query,
    );
    assert_eq!(plain.unwrap().rows.len(), 1);
    assert_eq!(
        prove(&request, &wallet).unwrap_err(),
        Error::ResultNotProvable
    );
    for holder in &HOLDERS[1..] {
        let p = exchange(*holder, &request, &wallet).unwrap();
        assert_eq!(cells(&p).len(), 1);
        assert_eq!(cells(&p)[0][0], "\"17\"");
    }
}

#[test]
fn only_literals_of_some_kinds_have_no_equality() {
    // The first four differ in kind, and the engine has no value for a pair of
    // them, unless the query asks for SPARQL 1.2. It has one for every other
    // pair of different kinds.
    let kinds = [
        "1",
        "'a'",
        "true",
        "'2024-02-29T12:00:00Z'^^xsd:dateTime",
        "'2024-02-29Z'^^xsd:date",
        "'a'@en",
        ":a",
    ];
    for (i, x) in kinds.iter().enumerate() {
        for (j, y) in kinds.iter().enumerate().filter(|(j, _)| i != *j) {
            let (low, high) = (i.min(j), i.max(j));
            let error = high < 4 || low < 3 && high == 4;
            let body = format!(":s :p {x} ; :q {y} .");
            for (version, error) in [("", error), ("VERSION '1.2' ", false)] {
                for (operator, holds) in [("=", false), ("!=", true)] {
                    let query = format!(
                        "{version}SELECT * {{ ?s :p ?x ; :q ?y FILTER(?x {operator} ?y) }}"
                    );
                    let (request, wallet) = setup(&query, &[&body]);
                    let found = exchange(prove, &request, &wallet).is_ok();
                    assert_eq!(found, holds && !error, "{version}{x} {operator} {y}");
                }
            }
        }
    }
}

#[test]
fn times_with_and_without_a_timezone_compare_beyond_fourteen_hours() {
    // The zoned time is noon. At exactly fourteen hours there is no value.
    for (other, less) in [
        ("'2024-03-01T01:59:59'^^xsd:dateTime", false),
        ("'2024-03-01T02:00:00'^^xsd:dateTime", false),
        ("'2024-03-01T02:00:01'^^xsd:dateTime", true),
        ("'2024-03-01T02:00:00.001'^^xsd:dateTime", true),
        ("'2024-03-01T02:00:01Z'^^xsd:dateTime", true),
        ("'2024-02-29T12:00:01Z'^^xsd:dateTime", true),
    ] {
        let zoned = "'2024-02-29T12:00:00Z'^^xsd:dateTime";
        for operator in ["<", "!="] {
            let query = format!("SELECT * {{ ?s :p ?x ; :q ?y FILTER(?x {operator} ?y) }}");
            let body = format!(":s :p {zoned} ; :q {other} .");
            let (request, wallet) = setup(&query, &[&body]);
            let found = exchange(prove, &request, &wallet).is_ok();
            assert_eq!(found, less, "{operator} {other}");
        }
    }
    // A date is the instant of its midnight.
    for (other, less) in [("2024-02-29", false), ("2024-03-01", true)] {
        let query = "SELECT * { ?s :p ?x ; :q ?y FILTER(?x < ?y) }";
        let body = format!(":s :p '2024-02-29Z'^^xsd:date ; :q '{other}'^^xsd:date .");
        let (request, wallet) = setup(query, &[&body]);
        assert_eq!(exchange(prove, &request, &wallet).is_ok(), less, "{other}");
    }
}

#[test]
fn a_term_condition_removes_a_solution_whatever_the_filter_says() {
    // The filter is true for each solution, and one has an ill-typed term.
    // Another solution has an ill-typed term and a false filter.
    let query = "SELECT ?x ?y { ?s :p ?x ; :q ?y FILTER(?x = 1 || ?y < 3) }";
    let ill = "'x'^^xsd:integer";
    for (body, refusal) in [
        (
            format!(":a :p 1 ; :q 1 . :b :p 1 ; :q {ill} ."),
            Some(Error::UnsupportedComparison),
        ),
        (format!(":a :p 1 ; :q 1 . :b :p 2 ; :q {ill} ."), None),
    ] {
        let (request, wallet) = setup(query, &[&body]);
        for (i, holder) in HOLDERS.into_iter().enumerate() {
            let found = exchange(holder, &request, &wallet);
            if let (0, Some(refusal)) = (i, refusal) {
                assert_eq!(found.unwrap_err(), refusal);
                continue;
            }
            assert_eq!(cells(&found.unwrap()).len(), 1, "{body}");
        }
    }
    // The verifier removes the solution as well.
    let row = [1, 1].map(|x| Literal::from(x).into()).to_vec();
    let (request, wallet) = setup(query, &[&format!(":a :p 1 ; :q {ill} .")]);
    for row in [
        row,
        vec![
            Literal::from(1).into(),
            Literal::new_typed_literal("x", xsd::INTEGER).into(),
        ],
    ] {
        let result = Answer::Select {
            variables: vec!["x".into(), "y".into()],
            rows: vec![row],
        };
        let verdict = claim(&request, &wallet[0], "", result);
        assert!(verdict.is_err_and(|error| error != Error::InvalidProof));
    }
}

#[test]
fn a_bind_without_a_value_in_the_engine_is_refused() {
    // The specification has a value for both, false and true. The engine has
    // none, so the row is refused and not shown with an unbound variable.
    let time = |zone| format!("'2024-02-29T12:00:00{zone}'^^xsd:dateTime");
    for (x, y) in [("1".into(), "'a'".into()), (time("Z"), time(""))] {
        let body = format!(":s :p {x} ; :q {y} . :t :p :a ; :q :a .");
        for expression in ["?x = ?y".into(), format!("{x} = {y}"), format!("?x = {y}")] {
            let query = format!("SELECT * {{ ?s :p ?x ; :q ?y BIND({expression} AS ?z) }}");
            let (request, wallet) = setup(&query, &[&body]);
            let refusal = Error::ResultNotProvable;
            assert_eq!(prove(&request, &wallet).unwrap_err(), refusal, "{query}");
            for holder in &HOLDERS[1..] {
                match exchange(*holder, &request, &wallet) {
                    // Only the row of `:t` can have a value.
                    Ok(p) => {
                        assert_eq!(cells(&p).len(), 1, "{query}");
                        assert!(cells(&p)[0].contains(&"<urn:a>".into()), "{query}");
                    }
                    Err(error) => assert_eq!(error, refusal, "{query}"),
                }
            }
        }
    }
}

#[test]
fn the_verifier_evaluates_the_expression_again() {
    let query = "SELECT ?n ?p { ?s :name ?n ; :pay ?p ; :age ?a
        FILTER(?p > 20.0 && STRLEN(?n) = 3 && ?a > 18) }";
    let (request, wallet) = setup(query, &[PEOPLE]);
    let p = exchange(prove, &request, &wallet).unwrap();
    assert_eq!(cells(&p).len(), 2);
    let swap = |p: &mut Presentation, from: &str, to: &str, everywhere: bool| {
        let edit = |term: &mut Term| {
            if let Term::Literal(l) = term {
                if l.value() == from {
                    *l = Literal::new_typed_literal(to, l.datatype());
                }
            }
        };
        p.view
            .iter_mut()
            .flat_map(|v| v.statements.iter_mut().flatten().flatten())
            .for_each(edit);
        if let (Answer::Select { rows, .. }, true) = (&mut p.result, everywhere) {
            rows.iter_mut().flatten().for_each(edit);
        }
        p.input_commitment = crate::digest(&p.view).unwrap();
    };
    // Another shown term, with and without the matching answer.
    for everywhere in [false, true] {
        let mut other = p.clone();
        swap(&mut other, "30.5", "40.5", everywhere);
        assert_eq!(verify(&request, &other), Err(Error::InvalidProof));
    }
    // A statement behind the expression.
    for (i, entry) in p.view[0].statements.iter().enumerate() {
        if entry
            .as_ref()
            .is_some_and(|fact| !crate::rdf::required(fact))
        {
            let mut other = p.clone();
            other.view[0].statements[i] = None;
            other.input_commitment = crate::digest(&other.view).unwrap();
            assert!(verify(&request, &other).is_err());
        }
    }
    // A row that is in the signed graph but fails the condition.
    let mut other = p.clone();
    let Answer::Select { rows, .. } = &mut other.result else {
        unreachable!()
    };
    rows.push(vec![
        Literal::from("Bob").into(),
        Literal::new_typed_literal("12.0", xsd::DECIMAL).into(),
    ]);
    assert_eq!(verify(&request, &other), Err(Error::InvalidProof));
    // Another expression in the request.
    let mut changed = request.clone();
    changed.query = changed.query.replace("20.0", "10.0");
    assert_eq!(verify(&changed, &p), Err(Error::InvalidProof));
}

// Sign a view and an answer that the honest holder would not produce. The
// signatures are genuine, so only the evaluation can refuse it.
fn claim(
    request: &QueryRequest,
    credential: &Credential,
    hidden: &str,
    result: Answer,
) -> Result<ResultKind> {
    let mask = |fact: &crate::Fact| {
        let mut fact = fact.clone();
        if !crate::rdf::required(&fact) {
            fact[0] = BlankNode::new_unchecked("0".repeat(32)).into();
            if fact[1].to_string() == hidden {
                fact[2] = BlankNode::new_unchecked("1".repeat(32)).into();
            }
        }
        Some(fact)
    };
    let view = crate::View {
        issuer: 0,
        statements: credential.facts.iter().map(mask).collect(),
    };
    let (pending, input) = credential.init(&view, &mut Default::default()).unwrap();
    let mut commitments = vec![];
    crate::frame(&mut commitments, &input);
    let p = crate::assemble_compact(
        request,
        vec![view],
        result,
        vec![pending],
        vec![],
        commitments,
    );
    verify(request, &p.unwrap())
}

#[test]
fn a_false_condition_or_a_placeholder_cannot_be_claimed() {
    let ann = Term::from(Literal::from("Ann"));
    let pay = Term::from(Literal::new_typed_literal("30.5", xsd::DECIMAL));
    for (query, hidden, row, expected) in [
        (
            "?n ?p { ?s :name ?n ; :pay ?p FILTER(?p > 20.0) }",
            "",
            vec![&ann, &pay],
            true,
        ),
        (
            "?n ?p { ?s :name ?n ; :pay ?p FILTER(?p > 40.0) }",
            "",
            vec![&ann, &pay],
            false,
        ),
        (
            "?n ?p { ?s :name ?n ; :pay ?p FILTER(?n < 1) }",
            "",
            vec![&ann, &pay],
            false,
        ),
        (
            "?n ?p { ?s :name ?n ; :pay ?p BIND(LCASE(?n) AS ?l) FILTER(?l = 'Ann') }",
            "",
            vec![&ann, &pay],
            false,
        ),
        (
            "?n ?p { ?s :name ?n BIND(30.5 AS ?p) FILTER(?p != 30.5) }",
            "",
            vec![&ann, &pay],
            false,
        ),
        // The engine finds a placeholder unequal to every shown term.
        (
            "?n ?p { ?s :name ?n ; :pay ?p FILTER(!sameTerm(?p, ?n)) }",
            "",
            vec![&ann, &pay],
            true,
        ),
        (
            "?n ?p { ?s :name ?n ; :pay ?p FILTER(!sameTerm(?p, ?n)) }",
            "<urn:pay>",
            vec![&ann, &pay],
            false,
        ),
        (
            "?n ?p { ?s :name ?n ; :pay ?h FILTER(isLiteral(?n)) BIND(30.5 AS ?p) }",
            "<urn:pay>",
            vec![&ann, &pay],
            true,
        ),
    ] {
        let (request, wallet) = setup(
            &format!("SELECT {query}"),
            &[":ann :name 'Ann' ; :pay 30.5 ."],
        );
        let names = ["n", "p"];
        let result = Answer::Select {
            variables: names[..row.len()].iter().map(ToString::to_string).collect(),
            rows: vec![row.into_iter().cloned().collect()],
        };
        let verdict = claim(&request, &wallet[0], hidden, result);
        assert_eq!(verdict.is_ok(), expected, "{verdict:?} {query}");
        assert_ne!(verdict, Err(Error::InvalidProof), "{query}");
    }
}

#[test]
fn an_infinite_number_has_no_wrong_cast() {
    // Every other step is genuine, so only the row checks can refuse this.
    for (value, sign) in [("INF", ""), ("-INF", "-"), ("-1e999", "-"), ("1e400", "")] {
        for datatype in ["double", "float"] {
            let term = format!("'{value}'^^xsd:{datatype}");
            let body = format!(":a :p {term} .");
            for (cast, shown) in [
                ("!isNumeric(xsd:double(?x))", false),
                ("isNumeric(xsd:double(?x))", false),
                ("isNumeric(xsd:float(?x))", false),
                ("!(xsd:double(?x) = ?x)", false),
                ("isNumeric(?x * 1e0)", true),
                (&*format!("?x = xsd:double('{sign}INF')"), true),
            ] {
                let query = format!("SELECT ?x {{ ?s :p ?x FILTER({cast}) }}");
                let (request, wallet) = setup(&query, &[&body]);
                for holder in HOLDERS {
                    assert_eq!(
                        exchange(holder, &request, &wallet).is_ok(),
                        shown,
                        "{term} {cast}"
                    );
                }
                let datatype = NamedNode::new_unchecked(format!("{XSD}{datatype}"));
                let row = vec![Literal::new_typed_literal(value, datatype).into()];
                let result = Answer::Select {
                    variables: vec!["x".into()],
                    rows: vec![row],
                };
                let verdict = claim(&request, &wallet[0], "", result);
                assert_eq!(verdict.is_ok(), shown, "{term} {cast} {verdict:?}");
                assert_ne!(verdict, Err(Error::InvalidProof));
            }
        }
    }
}

#[test]
fn a_unary_plus_gives_an_integer() {
    for (x, expression, value) in [
        ("'7'^^xsd:byte", "+?x", Some("7")),
        ("'01'^^xsd:integer", "+?x", Some("1")),
        ("'+1'^^xsd:long", "IF(?x = 1, +(+?x), 0)", Some("1")),
        ("7.0", "+?x", None),
        ("'a'", "+?x", None),
    ] {
        let query = format!("SELECT ?x ?z {{ ?s :p ?x BIND({expression} AS ?z) }}");
        let (request, wallet) = setup(&query, &[&format!(":s :p {x} .")]);
        for holder in HOLDERS {
            let found = send(holder, &request, &wallet).ok();
            let found = found.map(|p| cells(&p)[0][1].clone());
            let expected = value.map(|n| format!("\"{n}\"^^<{XSD}integer>"));
            assert_eq!(found, expected, "{expression} on {x}");
        }
    }
}

#[test]
fn accepted_rows_are_solutions_for_an_independent_evaluator() {
    let short = |term: String| {
        let names = [(&*format!("<{XSD}"), "xsd:"), ("<urn:", ":")];
        names
            .into_iter()
            .fold(term, |term, (long, short)| match term.split_once(long) {
                Some((value, name)) => format!("{value}{short}{}", name.trim_end_matches('>')),
                None => term,
            })
    };
    let mut lines = include_str!("tests/solutions.txt").lines().peekable();
    let (mut data, mut wallet) = (vec![], vec![]);
    let (mut found, mut lost) = (0, 0);
    while let Some(line) = lines.next() {
        let query = match line.split_at(1) {
            ("D", statement) => {
                data.push(statement);
                continue;
            }
            ("Q", query) => query,
            _ => continue,
        };
        let mut solutions = vec![];
        while let Some(line) = lines.next_if(|line| line.starts_with(['R', 'I'])) {
            if let Some(numbers) = line.strip_prefix('I') {
                let object = |i: &str| data[i.parse::<usize>().unwrap()].split_once(":p ");
                let objects = numbers.split_whitespace().map(|i| object(i).unwrap().1);
                solutions.extend(objects.map(|object| object.trim_end_matches(" .")));
            } else {
                solutions.push(&line[2..]);
            }
        }
        if wallet.is_empty() {
            let mut bodies = [String::new(), String::new()];
            for (i, statement) in data.iter().enumerate() {
                bodies[i % 2] += &format!("{statement}\n");
            }
            wallet = setup(query, &bodies.each_ref().map(String::as_str)).1;
        }
        let mut request = setup(query, &[]).0;
        request.max_result_size = 100;
        request.max_presentation_bytes = 1_000_000;
        if let Ok(p) = send(prove_available_matches, &request, &wallet) {
            for row in cells(&p) {
                let row = row.into_iter().map(short).collect::<Vec<_>>().join("\t");
                let at = solutions.iter().position(|other| *other == row);
                solutions.swap_remove(at.unwrap_or_else(|| panic!("{row} {query}")));
                found += 1;
            }
        }
        lost += solutions.len();
        if lines.peek().is_some_and(|line| line.starts_with('D')) {
            data.clear();
            wallet.clear();
        }
    }
    // The rest needs a cast of a float, equality of two kinds or a term
    // condition, or it lies beyond a LIMIT.
    assert!(found > 4_500 && lost < 700, "{found} {lost}");
}

const VALUES: [&str; 16] = [
    "1",
    "2",
    "-3",
    "0",
    "2.5",
    "1e0",
    "'a'",
    "'Ab c'",
    "'2'",
    "''",
    "'a'@en",
    "true",
    ":n0",
    "'2024-02-29'^^xsd:date",
    "'2024-02-29T23:30:00Z'^^xsd:dateTime",
    "'2024-02-29T23:30:00.5'^^xsd:dateTime",
];

fn pick<'a>(random: &mut Random, items: &[&'a str]) -> &'a str {
    items[random.draw(items.len())]
}

fn random_operand(random: &mut Random, vars: &[&str], depth: usize) -> String {
    if depth == 0 {
        let from = if random.draw(3) == 0 { &VALUES } else { vars };
        return pick(random, from).to_owned();
    }
    let form = pick(
        random,
        &[
            "# + #",
            "# - #",
            "# * #",
            "-(#)",
            "ABS(#)",
            "IF(?, #, #)",
            "STR(#)",
            "STRLEN(#)",
            "UCASE(#)",
            "CONCAT(#, #)",
            "SUBSTR(#, #)",
            "STRAFTER(#, #)",
            "REPLACE(#, 'a', 'b')",
            "MD5(#)",
            "LANG(#)",
            "DATATYPE(#)",
            "YEAR(#)",
            "SECONDS(#)",
            "xsd:integer(#)",
            "xsd:dateTime(#)",
            "(?)",
        ],
    );
    fill(random, form, vars, depth)
}

fn random_condition(random: &mut Random, vars: &[&str], depth: usize) -> String {
    let forms = [
        "# = #",
        "# != #",
        "# < #",
        "# >= #",
        "# IN (#, #)",
        "# NOT IN (#, #)",
        "sameTerm(#, #)",
        "isIRI(#)",
        "CONTAINS(#, #)",
        "REGEX(#, '^[a-c]+$')",
        "#",
        "!(?)",
        "(? && ?)",
        "(? || ?)",
    ];
    // Leave out the forms that need another condition at the lowest level.
    let forms = &forms[..if depth == 0 { 11 } else { 14 }];
    let form = pick(random, forms);
    fill(random, form, vars, depth)
}

// Fill `#` with operands and `?` with conditions.
fn fill(random: &mut Random, form: &str, vars: &[&str], depth: usize) -> String {
    let depth = depth.saturating_sub(1);
    let part = |c| match c {
        '#' => random_operand(random, vars, depth),
        '?' => random_condition(random, vars, depth),
        c => String::from(c),
    };
    form.chars().map(part).collect()
}

#[test]
fn random_exchanges_return_only_solutions_of_the_full_graph() {
    let shapes = [
        "SELECT ?x ?y { ?s :p ?x ; :q ?y FILTER(#) }",
        "SELECT DISTINCT ?x ?y { ?s :p ?x ; :k ?t . ?t :q ?y FILTER(#) }",
        "SELECT ?x ?y { ?s :p ?x ; :h ?h . ?t :q ?y FILTER(?h > 1 && (#)) } LIMIT 3",
        "SELECT ?x ?y { ?s :p ?x OPTIONAL { ?s :q ?y FILTER(#) } }",
        "SELECT ?x ?y { ?s :p ?x OPTIONAL { ?s :h ?h ; :q ?y FILTER(?h < 3) } FILTER(#) }",
        "SELECT ?x ?y { { ?s :p ?x ; :q ?y FILTER(#) } UNION { ?s :q ?x ; :p ?y } FILTER(#) }",
        "SELECT ?x ?y { { ?s :p ?x FILTER(#) } { ?s :q ?y } }",
        "SELECT ?x ?y ?z { ?s :p ?x ; :q ?y BIND(@ AS ?z) FILTER(!(#) || ?z = ?x) }",
        "SELECT ?x ?y { ?s :p ?x BIND(@ AS ?y) ?t :q ?y }",
        "SELECT ?x ?y { VALUES ?y { 1 'a' 2.5 } ?s :p ?x FILTER(#) }",
        "SELECT ?x ?y { ?s :p ?x ; :q ?y FILTER(#) } GROUP BY ?s ?x ?y",
        "CONSTRUCT { ?s :r ?x . ?s :t ?y } { ?s :p ?x ; :q ?y FILTER(#) }",
        "CONSTRUCT { ?x0 :r ?z ; :u ?x } { ?x0 :p ?x ; :h ?h BIND(@ AS ?z) FILTER(?h >= 1) }",
    ];
    let (mut admitted, mut proved, mut refused) = (0, 0, 0);
    for case in 0..1000_u32 {
        let mut random = Random(0x9e37_79b9_u32.wrapping_mul(case + 1) | 1);
        let shape = shapes[random.draw(shapes.len())];
        let query: String = shape
            .chars()
            .map(|c| {
                let vars: &[&str] = match c {
                    // The second operand has no value where a BIND makes it.
                    '@' if shape.contains("AS ?y") => &["?x"],
                    _ if shape.contains("?x0") => &["?x", "?z"],
                    _ => &["?x", "?y"],
                };
                match c {
                    '#' => random_condition(&mut random, vars, 2),
                    '@' => random_operand(&mut random, &vars[..vars.len().min(2)], 2),
                    c => c.into(),
                }
            })
            .collect();
        if admit(Profile::CompactMatches, &query).is_err() {
            continue;
        }
        admitted += 1;
        let mut bodies = vec![String::new(); 1 + random.draw(4)];
        for subject in 0..3 {
            for predicate in [":p", ":q", ":p", ":h", ":k"] {
                let object = match predicate {
                    ":h" => random.draw(4).to_string(),
                    ":k" => format!(":n{}", random.draw(3)),
                    _ => pick(&mut random, &VALUES).to_owned(),
                };
                let i = random.draw(bodies.len());
                bodies[i] += &format!(":n{subject} {predicate} {object} .\n");
            }
        }
        let bodies: Vec<_> = bodies.iter().map(String::as_str).collect();
        let (mut request, wallet) = setup(&query, &bodies);
        request.max_result_size = 100;
        request.max_presentation_bytes = 1_000_000;
        for holder in HOLDERS {
            match exchange(holder, &request, &wallet) {
                Ok(_) => proved += 1,
                Err(
                    Error::ResultNotProvable | Error::NoSolutions | Error::UnsupportedComparison,
                ) => refused += 1,
                Err(error) => panic!("{error:?} {query}"),
            }
        }
    }
    // The comparison means little if few exchanges succeed.
    assert!(
        admitted > 600 && proved > 300,
        "{admitted} {proved} {refused}"
    );
}
