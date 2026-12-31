//! Grow the existing seeded predicate generator into nested SELECTs. No query
//! is executed, even when a generated pattern contains SERVICE.
use sparq_engine::{parse_versioned_query, parse_versioned_update};
use sparq_metamorph::generate::{generate_case, SplitMix64};

fn expression(rng: &mut SplitMix64, depth: u8) -> String {
    if depth == 0 {
        return match rng.below(6) {
            0 => "?v".into(),
            1 => "42".into(),
            2 => "<urn:value>".into(),
            3 => "BOUND(?w)".into(),
            4 => "EXISTS { SELECT ?s { ?s ?p ?o } LIMIT 3 }".into(),
            _ => "NOT EXISTS { ?s <urn:p> ?v }".into(),
        };
    }
    let a = expression(rng, depth - 1);
    let b = expression(rng, depth - 1);
    const OPS: &[&str] = &[
        "+", "-", "*", "/", "=", "!=", "<", "<=", ">", ">=", "&&", "||",
    ];
    match rng.below(21) {
        0 => format!("!({a})"),
        1 => format!("+({a})"),
        2 => format!("-({a})"),
        3 => format!("sameTerm({a}, {b})"),
        4 => format!("({a}) IN ({b}, ?s)"),
        5 => format!("IF({a}, {b}, ?w)"),
        6 => format!("COALESCE({a}, {b})"),
        7 => format!("<urn:f>({a}, {b})"),
        8 => format!("STR({a})"),
        n => format!("({a}) {} ({b})", OPS[(n - 9) as usize]),
    }
}

fn pattern(rng: &mut SplitMix64, depth: u8) -> String {
    if depth == 0 {
        return match rng.below(6) {
            0 => "?s ?p ?v . ?s <urn:q>* ?w".to_owned(),
            1 => "VALUES (?s ?v) { (<urn:c> UNDEF) (<urn:d> 3) }".to_owned(),
            2 => "?s ?p ?v BIND(1 AS ?w) ?s <urn:p>+ ?x . ?s ?p ?x".to_owned(),
            _ => {
                let case = generate_case(rng.next_u64());
                format!("{} FILTER({})", case.pattern, case.predicate)
            }
        };
    }
    let a = pattern(rng, depth - 1);
    let operation = rng.below(12);
    let mut b = || pattern(rng, depth - 1);
    match operation {
        0 => format!("{{ {a} }} {{ {} }}", b()),
        1 => format!("{{ {a} }} OPTIONAL {{ {} }}", b()),
        2 => format!("{{ {a} }} MINUS {{ {} }}", b()),
        3 => format!("{{ {a} }} UNION {{ {} }}", b()),
        4 => format!("{{ {a} }} LATERAL {{ ?s ?lp ?lo }}"),
        5 => format!("{{ {a} }} VALUES (?v ?w) {{ (1 UNDEF) (2 3) }}"),
        6 => format!("GRAPH ?g {{ {a} }}"),
        7 => format!("SERVICE SILENT <urn:service> {{ {a} }}"),
        8 => format!("{{ {a} }} BIND({} AS ?b{depth})", expression(rng, 2)),
        9 => format!("{{ {a} }} FILTER({})", expression(rng, 2)),
        10 => format!("{{ {a} }} ?s ((^<urn:p>|!<urn:q>)+/<urn:r>?)* ?v ."),
        _ => format!("{{ SELECT ?s WHERE {{ {a} }} ORDER BY ?v OFFSET 1 }}"),
    }
}

fn select(rng: &mut SplitMix64, body: &str, index: u8) -> String {
    let mode = ["", "DISTINCT", "REDUCED"][rng.below(3) as usize];
    let suffix = match rng.below(5) {
        0 => String::new(),
        1 => "GROUP BY ?s".to_owned(),
        2 => "GROUP BY ?s HAVING (BOUND(?s))".to_owned(),
        3 => format!("GROUP BY (STR(?v) AS ?g{index}) ?s ?g{index}"),
        _ => format!("GROUP BY ?s (?v AS ?g{index}) (STR(?g{index}) AS ?h{index}) ?h{index} ?g{index}"),
    };
    let projection = if rng.below(2) == 0 {
        String::new()
    } else {
        format!("(STR(?s) AS ?key{index})")
    };
    let order = if rng.below(3) == 0 {
        String::new()
    } else {
        format!("ORDER BY DESC({})", expression(rng, 2))
    };
    let offset = rng.below(5);
    let limit = rng.below(9);
    let slice = match rng.below(4) {
        0 => String::new(),
        1 => format!("OFFSET {offset}"),
        2 => format!("LIMIT {limit}"),
        _ => format!("OFFSET {offset} LIMIT {limit}"),
    };
    let values = if rng.below(3) == 0 {
        "VALUES ?extra { 0 1 }"
    } else {
        ""
    };
    format!("SELECT {mode} ?s {projection} WHERE {{ {body} }} {suffix} {order} {slice} {values}")
}

#[test]
fn seeded_query_and_update_roundtrips() {
    for seed in 0..512 {
        let mut rng = SplitMix64::new(seed);
        let body = pattern(&mut rng, 3);
        let inner = select(&mut rng, &body, 1);
        let outer = select(&mut rng, &format!("{{ {inner} }}"), 2);
        let query = match seed % 4 {
            0 => outer.clone(),
            1 => format!("ASK {{ {outer} }} LIMIT 1"),
            2 => format!("CONSTRUCT {{ ?s <urn:key> ?key2 }} {{ {outer} }} ORDER BY ?s"),
            _ => format!("DESCRIBE ?s {{ {outer} }} OFFSET 1"),
        };
        let update = format!(
            "DELETE {{ ?s <urn:p> ?key2 }} INSERT {{ ?s <urn:q> ?key2 }}
            WHERE {{ {{ {outer} }} FILTER(BOUND(?s)) }}"
        );
        // Both engine entry points delegate to the workspace parser. These
        // cases use explicit variable names, so no alpha-renaming is needed.
        let parse = |text: &str| {
            parse_versioned_query(Default::default(), text)
                .unwrap_or_else(|err| panic!("seed {seed}: {text}\n{err}"))
                .0
        };
        let original = parse(&query);
        let printed = original.to_string();
        assert_eq!(parse(&printed), original, "seed {seed}: {query}\n{printed}");

        let parse = |text: &str| {
            parse_versioned_update(Default::default(), text)
                .unwrap_or_else(|err| panic!("seed {seed}: {text}\n{err}"))
                .0
        };
        let original = parse(&update);
        let printed = original.to_string();
        assert_eq!(
            parse(&printed),
            original,
            "seed {seed}: {update}\n{printed}"
        );
    }
}
