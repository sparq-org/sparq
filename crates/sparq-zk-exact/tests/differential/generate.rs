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
    "random",
    "random",
    "random",
    "random",
    "random",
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
        "random" => random(&mut rng),
        "age" => format!(r#"ASK {{ ?driver schema:birthDate ?dob . FILTER(?dob <= "{date}"^^xsd:date) }}"#),
        "union" => format!("SELECT ?a {{ {{ ?s :account ?a }} UNION {{ ?s :account ?a FILTER(?s != <urn:s{n}>) }} }}"),
        "optional" => format!("SELECT ?s ?x ?y {{ ?s :p ?x OPTIONAL {{ ?s :q ?y FILTER(?y {cmp} {n} || {condition}) }} }}"),
        "minus" => format!("SELECT ?a ?s {{ ?t :account ?a VALUES ?s {{ UNDEF <urn:s{n}> }} MINUS {{ ?s :returned true }} }}"),
        "slice" => format!("SELECT ?x {{ ?s :p ?x }} ORDER BY {direction}(?x) OFFSET {offset} LIMIT {limit}"),
        "order" => [
            format!("SELECT ?s {{ ?s :account ?a }} ORDER BY {direction}(?s)"),
            format!("SELECT ?x {{ ?s :p ?x }} ORDER BY {direction}(?x)"),
            format!("SELECT ?s ?x {{ ?s :p ?x }} ORDER BY {direction}(?x) ?s"),
            format!("SELECT ?s ?x {{ ?s :p ?x }} ORDER BY {direction}(?s) ?x"),
            format!("SELECT ?a (COUNT(*) AS ?n) {{ ?s :account ?a }} GROUP BY ?a ORDER BY {direction}(?n) ?a"),
        ].choose(&mut rng).unwrap().clone(),
        "join" => format!("SELECT ?x ?y {{ ?s :p ?x . ?s :q ?y FILTER(?x {cmp} ?y) }}"),
        "distinct" => format!("SELECT DISTINCT ?x {{ ?s :p ?x FILTER(?x {cmp} {n}) }}"),
        "language" => format!(r#"SELECT ?v {{ ?s :category ?v FILTER(LANG(?v) = "{tag}") }}"#),
        "unicode" => {
            let f = ["UCASE", "LCASE", "STRLEN"].choose(&mut rng).unwrap();
            format!("SELECT ({f}(?v) AS ?out) {{ ?s schema:name ?v }}")
        }
        "timezone" => {
            let f = ["TZ", "TIMEZONE", "HOURS", "SECONDS"].choose(&mut rng).unwrap();
            format!("SELECT ({f}(?t) AS ?z) {{ ?b :next ?t }}")
        }
        "blank" => format!("SELECT ?b ?a {{ ?b :next ?t VALUES ?a {{ {n} {n} UNDEF }} }}"),
        "mixed" => format!(r#"SELECT ?v ?b {{ ?s :account ?a VALUES ?v {{ {n} "a"@en true UNDEF }} BIND((?v {cmp} {n}) AS ?b) }}"#),
        "group" => format!("SELECT ?a (COUNT(?s) AS ?n) {{ ?s :account ?a FILTER(?s != <urn:s{n}>) }} GROUP BY ?a"),
        "exists" => format!("ASK {{ ?s :p ?x FILTER EXISTS {{ ?s :q ?y FILTER(?x {cmp} ?y) }} }}"),
        "date" => [
            "SELECT ?d { ?s schema:birthDate ?d }".into(),
            "SELECT ?s ?d { ?s schema:birthDate ?d }".into(),
            "SELECT ?a ?d { ?s :account ?a . ?s schema:birthDate ?d }".into(),
            format!(r#"SELECT ?d {{ ?s schema:birthDate ?d FILTER(?d {cmp} "{date}{zone}"^^xsd:date) }}"#),
        ].choose(&mut rng).unwrap().clone(),
        "bind" => format!("SELECT ?x ?b {{ ?s :p ?x BIND(IF(?x {cmp} {n}, ?x + 1, ?missing) AS ?b) }}"),
        "having" => format!("SELECT ?a (COUNT(*) AS ?n) {{ ?s :account ?a }} GROUP BY ?a HAVING(COUNT(*) {cmp} {n})"),
        "coalesce" => format!("SELECT ?x ?b {{ ?s :p ?x BIND(COALESCE(IF({condition}, ?x, ?missing), {n}) AS ?b) }}"),
        "not-exists" => format!("SELECT ?a {{ ?s :account ?a FILTER NOT EXISTS {{ ?s :returned true FILTER(?s != <urn:s{n}>) }} }}"),
        _ => unreachable!(),
    };
    let schema = match family {
        "age" | "language" | "timezone" | "blank" => columns::SCHEMA,
        "date" => *[
            columns::SCHEMA,
            columns::NUMERIC_SCHEMA,
            columns::TEXT_SCHEMA,
            columns::INDEXED_SCHEMA,
        ]
        .choose(&mut rng)
        .unwrap(),
        "unicode" => columns::TEXT_SCHEMA,
        "random" => *[
            columns::SCHEMA,
            columns::NUMERIC_SCHEMA,
            columns::NUMERIC_SCHEMA,
        ]
        .choose(&mut rng)
        .unwrap(),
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
        if family == "date" {
            // Up to nine dates, one more than the condition on them allows.
            // Some are in several credentials or have a blank subject.
            rows.remove(0);
            // A directory can't hold nine at all.
            let mut dates = [0, 1, 3, 8, 9].choose(&mut rng).copied().unwrap();
            if schema == columns::INDEXED_SCHEMA {
                dates = dates.min(8);
            }
            for j in 0..dates {
                // A subject has few rows, for the directory of subjects.
                let subject = match rng.gen_range(0..4) {
                    0 if j == 0 => format!("<urn:s{i}>"),
                    1 if j < 4 => "_:local".into(),
                    2 | 3 if j < 6 => "<urn:common>".into(),
                    _ => format!("<urn:s{i}:{j}>"),
                };
                rows.push(format!(
                    r#"{subject} <https://schema.org/birthDate> "20{:02}-05-23"^^<{XSD}date> ."#,
                    j + rng.gen_range(0..2)
                ));
            }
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

/// Facts whose object the random queries read, with the variable they bind.
const FACTS: &[(&str, char)] = &[
    (":p", 'x'),
    (":q", 'y'),
    (":account", 'a'),
    (":category", 'c'),
    (":returned", 'r'),
];

fn fact(rng: &mut StdRng, vars: &mut Vec<char>) -> String {
    let (p, o) = *FACTS.choose(rng).unwrap();
    let s = if rng.gen_bool(0.9) { "?s" } else { "?t" };
    for v in [s.chars().nth(1).unwrap(), o] {
        if !vars.contains(&v) {
            vars.push(v);
        }
    }
    format!("{s} {p} ?{o}")
}

fn value(rng: &mut StdRng, vars: &[char], depth: u8) -> String {
    let v = if rng.gen_bool(0.05) {
        'z'
    } else {
        *vars.choose(rng).unwrap()
    };
    if depth == 0 {
        return match rng.gen_range(0..8) {
            0 => rng.gen_range(0..4).to_string(),
            1 => ["1.5", "\"a\"", "true", "<urn:a>"]
                .choose(rng)
                .unwrap()
                .to_string(),
            _ => format!("?{v}"),
        };
    }
    let sub = |rng: &mut StdRng| value(rng, vars, depth - 1);
    let a = sub(rng);
    match rng.gen_range(0..10) {
        0 => format!("({a} + {})", sub(rng)),
        1 => format!("({a} * {})", sub(rng)),
        2 => format!("({a} - {})", sub(rng)),
        3 => format!("COALESCE({a}, {})", sub(rng)),
        4 => format!("IF({}, {a}, {})", condition(rng, vars, 0), sub(rng)),
        5 => format!("STR(?{v})"),
        6 => format!("DATATYPE(?{v})"),
        7 => format!("LANG(?{v})"),
        8 => format!("ABS({a})"),
        _ => a,
    }
}

fn condition(rng: &mut StdRng, vars: &[char], depth: u8) -> String {
    let v = *vars.choose(rng).unwrap();
    if depth > 0 && rng.gen_bool(0.4) {
        let a = condition(rng, vars, depth - 1);
        let b = condition(rng, vars, depth - 1);
        return match rng.gen_range(0..3) {
            0 => format!("({a} && {b})"),
            1 => format!("({a} || {b})"),
            _ => format!("(!{a})"),
        };
    }
    let d = u8::from(rng.gen_bool(0.3));
    let a = value(rng, vars, d);
    let b = value(rng, vars, 0);
    match rng.gen_range(0..12) {
        0 => format!("BOUND(?{v})"),
        1 => format!("isIRI(?{v})"),
        2 => format!("isLiteral(?{v})"),
        3 => format!("SAMETERM({a}, {b})"),
        4 => format!("({a} IN ({b}, 1, <urn:b>))"),
        5 => format!("({a} NOT IN ({b}, 2))"),
        _ => format!(
            "({a} {} {b})",
            ["=", "!=", "<", ">", "<=", ">="].choose(rng).unwrap()
        ),
    }
}

/// Compose operators at random. Admission refuses many of these.
fn random(rng: &mut StdRng) -> String {
    let mut vars = Vec::new();
    let mut body = fact(rng, &mut vars);
    for _ in 0..rng.gen_range(0..3) {
        let mut inner = vars.clone();
        let f = fact(rng, &mut inner);
        let test = condition(rng, &inner, 0);
        let test = if rng.gen_bool(0.4) {
            format!(" FILTER({test})")
        } else {
            String::new()
        };
        let part = match rng.gen_range(0..8) {
            0 => {
                vars = inner;
                format!(" . {f}")
            }
            1 => {
                vars = inner;
                format!(" OPTIONAL {{ {f}{test} }}")
            }
            2 => format!(" MINUS {{ {f}{test} }}"),
            3 => format!(" FILTER NOT EXISTS {{ {f}{test} }}"),
            4 => format!(" FILTER EXISTS {{ {f}{test} }}"),
            5 => {
                body = format!("{{ {body} }}");
                vars = inner;
                format!(" UNION {{ {f}{test} }}")
            }
            6 => {
                let v = *vars.choose(rng).unwrap();
                format!(" VALUES ?{v} {{ 1 <urn:a> <urn:s1> UNDEF }}")
            }
            _ => format!(" FILTER({})", condition(rng, &vars, 1)),
        };
        body += &part;
    }
    let v = *vars.choose(rng).unwrap();
    let w = *vars.choose(rng).unwrap();
    let distinct = if rng.gen_bool(0.3) { "DISTINCT " } else { "" };
    match rng.gen_range(0..10) {
        0 => format!("ASK {{ {body} }}"),
        1 => format!(
            "SELECT ?{v} ({} AS ?out) {{ {body} }}",
            value(rng, &vars, 1)
        ),
        2 => format!("SELECT ({} AS ?out) {{ {body} }}", value(rng, &vars, 1)),
        3 => {
            let f = ["COUNT", "SUM", "AVG", "MIN", "MAX"].choose(rng).unwrap();
            format!("SELECT ?{w} ({f}({distinct}?{v}) AS ?out) {{ {body} }} GROUP BY ?{w}")
        }
        4 => {
            let f = ["COUNT", "SUM", "MIN", "MAX"].choose(rng).unwrap();
            format!("SELECT ({f}({distinct}?{v}) AS ?out) {{ {body} }}")
        }
        _ if v == w => format!("SELECT {distinct}?{v} {{ {body} }}"),
        _ => format!("SELECT {distinct}?{v} ?{w} {{ {body} }}"),
    }
}
