use super::*;

/// Two employers and a landlord. Kim works for both employers. Ada and Kim rent the flat.
const HOLDERS: [&str; 3] = [
    r#"<urn:ada> <urn:pays> "52000"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:acme> .
<urn:kim> <urn:pays> "31000"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:acme> .
<urn:max> <urn:pays> "90000"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:acme> .
<urn:employer> <urn:sector> "IT" <urn:acme> ."#,
    r#"<urn:kim> <urn:pays> "20500"^^<http://www.w3.org/2001/XMLSchema#integer> <urn:bistro> .
<urn:employer> <urn:sector> "Food" <urn:bistro> ."#,
    "<urn:ada> <urn:rents> <urn:flat> <urn:homes> .\n<urn:kim> <urn:rents> <urn:flat> <urn:homes> .",
];
const PATTERN: &str = "GRAPH ?a { ?p <urn:pays> ?pay . <urn:employer> <urn:sector> ?sector } \
                       GRAPH ?b { ?p <urn:rents> <urn:flat> }";

fn ask(query: &str, holders: &[&str]) -> Result<Value, String> {
    let request = json!({ "query": query, "holders": holders }).to_string();
    answer_in_turns(&request).map(|text| serde_json::from_str(&text).unwrap())
}

fn integer(n: &str) -> Value {
    json!({ "type": "literal", "value": n, "datatype": "http://www.w3.org/2001/XMLSchema#integer" })
}

#[test]
fn a_total_a_threshold_and_groups() {
    let total = ask(
        &format!("SELECT (SUM(?pay) AS ?total) WHERE {{ {PATTERN} }}"),
        &HOLDERS,
    )
    .unwrap();
    assert_eq!(total["answer"]["head"]["vars"], json!(["total"]));
    assert_eq!(
        total["answer"]["results"]["bindings"],
        json!([{ "total": integer("103500") }])
    );
    assert_eq!(
        total["limits"],
        json!({
            "factRows": [8, 8, 0], "registerRows": [[0, 0, 8]], "maxValue": 100000, "groups": []
        })
    );
    assert_eq!(
        total["holders"][0],
        json!({ "factRows": 3, "registerRows": [0] })
    );

    for (limit, holds) in [(100_000, "true"), (103_500, "false")] {
        let query = format!("SELECT (SUM(?pay) > {limit} AS ?enough) WHERE {{ {PATTERN} }}");
        let answer = ask(&query, &HOLDERS).unwrap();
        assert_eq!(
            answer["answer"]["results"]["bindings"][0]["enough"]["value"],
            holds
        );
        assert_eq!(answer["sameAsPlain"], true);
    }

    let groups = ask(
        &format!("SELECT ?sector (COUNT(*) AS ?jobs) WHERE {{ {PATTERN} }} GROUP BY ?sector"),
        &HOLDERS,
    )
    .unwrap();
    assert_eq!(groups["limits"]["maxValue"], Value::Null);
    assert_eq!(groups["limits"]["groups"], json!([r#""Food""#, r#""IT""#]));
    let bindings = groups["answer"]["results"]["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 2);
    assert_eq!(bindings[1]["jobs"], integer("2"));
    for answer in [&total, &groups] {
        assert_eq!(answer["sameAsPlain"], true);
    }
}

#[test]
fn what_a_party_receives_is_different_in_every_run() {
    let query = format!("SELECT (SUM(?pay) AS ?total) WHERE {{ {PATTERN} }}");
    let runs = [0; 2].map(|_| ask(&query, &HOLDERS).unwrap());
    let [first, second] = runs
        .each_ref()
        .map(|run| run["parties"].as_array().unwrap());
    assert_eq!(first.len(), 3);
    for (a, b) in first.iter().zip(second) {
        // Two parties hold the same part, so compare the holders and runs of one party.
        let mut seen = HashSet::new();
        for cost in [a, b] {
            let holders = cost["seen"].as_array().unwrap();
            assert_eq!(holders.len(), HOLDERS.len());
            for words in holders {
                assert_eq!(words.as_array().unwrap().len(), SHOWN_WORDS);
                assert!(seen.insert(words.to_string()));
            }
        }
        for cost in ["rounds", "sentBytes", "inputBytes"] {
            assert!(a[cost].as_u64().unwrap() > 0);
            assert_eq!(a[cost], b[cost]);
        }
    }
}

#[test]
fn blank_nodes_of_two_holders_are_different() {
    let count =
        "SELECT (COUNT(*) AS ?n) WHERE { GRAPH ?a { ?x <urn:p> ?k } GRAPH ?b { ?y <urn:q> ?k } }";
    let same = [
        "_:x <urn:p> <urn:k> <urn:a> .",
        "_:x <urn:q> <urn:k> <urn:b> .",
    ];
    let answer = ask(count, &same).unwrap();
    assert_eq!(
        answer["answer"]["results"]["bindings"][0]["n"],
        integer("1")
    );
    assert_eq!(answer["sameAsPlain"], true);
    let quads = read_holders(&same.map(String::from)).unwrap();
    assert_ne!(quads[0][0].subject, quads[1][0].subject);
}

#[test]
fn what_the_engine_cannot_do_is_an_error() {
    let total = format!("SELECT (SUM(?pay) AS ?total) WHERE {{ {PATTERN} }}");
    let error = |query: &str, holders: &[&str]| ask(query, holders).unwrap_err();
    assert!(error("SELECT ?p WHERE { ?p ?q ?r }", &HOLDERS).contains("not one sum or count"));
    assert!(error("SELECT", &HOLDERS).contains("the query is not valid"));
    assert!(error(&total, &[]).contains("1 to 16 holders"));
    assert!(error(&total, &["<urn:a"]).contains("holder 0 is not valid"));
    assert!(error(&total, &[HOLDERS[0], HOLDERS[0]]).contains("two holders have the graph"));
    let text = [r#"<urn:ada> <urn:pays> "much" <urn:acme> .
<urn:employer> <urn:sector> "IT" <urn:acme> ."#];
    assert!(error(&total, &text).contains("not an xsd:integer"));
    let many: String = (0..=MAX_ROWS)
        .map(|i| format!("<urn:{i}> <urn:rents> <urn:flat> <urn:homes> .\n"))
        .collect();
    assert!(error(&total, &[HOLDERS[0], &many]).contains("more than 4096 rows"));
    assert!(answer_in_turns("{}").unwrap_err().contains("not valid"));
}

#[test]
fn limits_are_round_numbers() {
    let rounded = [0, 1, 2, 10, 11, 99_999, u64::MAX].map(round_number);
    assert_eq!(rounded, [1, 1, 10, 10, 100, 100_000, u64::MAX]);
}
