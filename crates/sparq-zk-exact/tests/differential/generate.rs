//! Each seed selects a query family, then varies the query and the signed facts.
//! Blank labels are deliberately reused across input documents.
use super::Case;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use sparq_merkle_suite::columns;

pub(super) const FAMILIES: &[&str] = &[
    "age",
    "union",
    "optional",
    "minus",
    "slice",
    "order",
    "join",
    "distinct",
    "language",
    "unicode",
    "timezone",
    "blank",
    "mixed",
    "group",
    "exists",
    "date",
    "bind",
    "having",
    "coalesce",
    "not-exists",
];

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const PREFIX: &str = "PREFIX : <urn:payments:> PREFIX schema: <https://schema.org/> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

pub(super) fn header(i: usize) -> String {
    format!(
        r#"<urn:vc{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
<urn:vc{i}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer> .
<urn:vc{i}> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s{i}> .
"#
    )
}

pub(super) fn generate(seed: u64) -> Case {
    let mut rng = StdRng::seed_from_u64(seed);
    let family = FAMILIES[(seed % FAMILIES.len() as u64) as usize];
    // Exercise every wallet size for every family over successive rounds.
    let round = seed / FAMILIES.len() as u64;
    let count = 1 + seed.wrapping_add(round) as usize % 4;
    let n = rng.gen_range(1..=3);
    let offset = rng.gen_range(0..=count);
    let limit = rng.gen_range(1..=3);
    let direction = if rng.gen() { "ASC" } else { "DESC" };
    let cmp = ["=", "!=", "<", ">="].choose(&mut rng).unwrap();
    let condition = ["?missing", "(1 / 0 > 0)", "(?x < 2)", "false", "true"]
        .choose(&mut rng)
        .unwrap();
    let tag = ["en", "de", "fr"].choose(&mut rng).unwrap();
    let date = ["2009-05-23", "2000-02-29", "2012-01-01"]
        .choose(&mut rng)
        .unwrap();
    let zone = ["", "Z", "+02:00", "-05:30"].choose(&mut rng).unwrap();
    let body = match family {
        "age" => format!(r#"ASK {{ ?driver schema:birthDate ?dob . FILTER(?dob <= "{date}"^^xsd:date) }}"#),
        "union" => format!("SELECT ?a {{ {{ ?s :account ?a }} UNION {{ ?s :account ?a FILTER(?s != <urn:s{n}>) }} }}"),
        "optional" => format!("SELECT ?s ?x ?y {{ ?s :p ?x OPTIONAL {{ ?s :q ?y FILTER(?y {cmp} {n} || {condition}) }} }}"),
        "minus" => format!("SELECT ?a ?s {{ ?t :account ?a VALUES ?s {{ UNDEF <urn:s{n}> }} MINUS {{ ?s :returned true }} }}"),
        "slice" => format!("SELECT ?x {{ ?s :p ?x }} ORDER BY {direction}(?x) OFFSET {offset} LIMIT {limit}"),
        "order" => format!("SELECT ?s ?a {{ ?s :account ?a }} ORDER BY {direction}(?s) ?a"),
        "join" => format!("SELECT ?x ?y {{ ?s :p ?x . ?s :q ?y FILTER(?x {cmp} ?y) }}"),
        "distinct" => format!("SELECT DISTINCT ?x {{ ?s :p ?x FILTER(?x {cmp} {n}) }}"),
        "language" => format!(r#"SELECT ?v {{ ?s :category ?v FILTER(LANG(?v) = "{tag}") }}"#),
        "unicode" => {
            let f = ["UCASE", "LCASE", "STRLEN"].choose(&mut rng).unwrap();
            format!("SELECT ?v ({f}(?v) AS ?out) {{ ?s schema:name ?v }}")
        }
        "timezone" => {
            let f = ["TZ", "TIMEZONE", "HOURS", "SECONDS"].choose(&mut rng).unwrap();
            format!("SELECT ({f}(?t) AS ?z) {{ ?b :next ?t }}")
        }
        "blank" => format!("SELECT ?b ?a {{ ?b :next ?t VALUES ?a {{ {n} {n} UNDEF }} }}"),
        "mixed" => format!(r#"SELECT ?v ?b {{ ?s :account ?a VALUES ?v {{ {n} "a"@en true UNDEF }} BIND((?v {cmp} {n}) AS ?b) }}"#),
        "group" => format!("SELECT ?a (COUNT(?s) AS ?n) {{ ?s :account ?a FILTER(?s != <urn:s{n}>) }} GROUP BY ?a"),
        "exists" => format!("ASK {{ ?s :p ?x FILTER EXISTS {{ ?s :q ?y FILTER(?x {cmp} ?y) }} }}"),
        "date" => format!(r#"SELECT ?d {{ ?s schema:birthDate ?d FILTER(?d {cmp} "{date}{zone}"^^xsd:date) }}"#),
        "bind" => format!("SELECT ?x ?b {{ ?s :p ?x BIND(IF(?x {cmp} {n}, ?x + 1, ?missing) AS ?b) }}"),
        "having" => format!("SELECT ?a (COUNT(*) AS ?n) {{ ?s :account ?a }} GROUP BY ?a HAVING(COUNT(*) {cmp} {n})"),
        "coalesce" => format!("SELECT ?x ?b {{ ?s :p ?x BIND(COALESCE(IF({condition}, ?x, ?missing), {n}) AS ?b) }}"),
        "not-exists" => format!("SELECT ?a {{ ?s :account ?a FILTER NOT EXISTS {{ ?s :returned true FILTER(?s != <urn:s{n}>) }} }}"),
        _ => unreachable!(),
    };
    let schema = match family {
        "age" | "language" | "timezone" | "blank" | "date" => columns::SCHEMA,
        "unicode" => columns::TEXT_SCHEMA,
        _ => columns::NUMERIC_SCHEMA,
    };
    let mut facts = Vec::new();
    for i in 0..count {
        let other = rng.gen_range(0..=count);
        let value = rng.gen_range(0..=3);
        let name = ["Straße", "İ", "Σς", "猫🐈", "é", "e\u{0301}"]
            .choose(&mut rng)
            .unwrap();
        let lang = ["en", "DE", "fr"].choose(&mut rng).unwrap();
        let birth = ["2009-05-23", "2000-02-29", "2012-01-01"]
            .choose(&mut rng)
            .unwrap();
        let tz = ["", "Z", "+14:00", "-05:30"][(i + (seed % 4) as usize) % 4];
        let mut rows = vec![
            format!(r#"<urn:s{i}> <https://schema.org/birthDate> "{birth}"^^<{XSD}date> ."#),
            format!(r#"<urn:s{i}> <https://schema.org/name> "{name}" ."#),
            format!(r#"<urn:s{i}> <urn:payments:category> "café"@{lang} ."#),
            format!(
                r#"_:local <urn:payments:next> "2000-02-29T10:00:00.120{tz}"^^<{XSD}dateTime> ."#
            ),
            // Shared facts collapse in the default graph, projected duplicates survive.
            "<urn:common> <urn:payments:account> <urn:a> .".into(),
            format!(
                "<urn:s{i}> <urn:payments:account> <urn:{}> .",
                if rng.gen() { "a" } else { "b" }
            ),
            format!(r#"<urn:s{i}> <urn:payments:p> "{n}"^^<{XSD}integer> ."#),
            format!(r#"<urn:s{other}> <urn:payments:p> "0{n}"^^<{XSD}integer> ."#),
            format!(r#"<urn:s{other}> <urn:payments:q> "{value}"^^<{XSD}integer> ."#),
        ];
        if rng.gen() {
            rows.push(format!(
                r#"<urn:s{i}> <urn:payments:returned> "true"^^<{XSD}boolean> ."#
            ));
        }
        rows.shuffle(&mut rng);
        facts.push(rows);
    }
    Case {
        seed,
        family,
        schema,
        query: format!("{PREFIX}{body}"),
        facts,
    }
}
