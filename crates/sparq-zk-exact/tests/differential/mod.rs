//! Common generator and oracle for the private assignment check and the
//! public presentation test. Neither oracle reads a signed projection.
mod generate;

use crate::{Checks, Error, Imported, Issuer, Plan, Request, Select};
use generate::{generate, FAMILIES};
use oxrdf::Term;
use sparq_core::Graph;
use sparq_merkle_suite::{columns, poseidon::keypair_from_seed};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Case {
    seed: u64,
    family: &'static str,
    schema: u64,
    query: String,
    facts: Vec<Vec<String>>,
}

impl Case {
    fn request(&self) -> Request {
        Request {
            digest: [8; 32],
            domain: "https://shop.example".into(),
            challenge: [4; 32],
            from: 1,
            until: 90,
            max_bytes: 1 << 20,
            max_results: 256,
            min_credentials: 1,
            max_credentials: self.facts.len() as u8,
            verification_key: [1; 32],
            allowed_types: vec![columns::LICENCE.into()],
            issuers: vec![Issuer {
                schema: self.schema,
                iri: "urn:issuer".into(),
                method: "urn:key".into(),
                key: keypair_from_seed(&[1; 32]).public_key().into(),
            }],
            checks: Checks::default(),
            trust_list: None,
            input_commitment: None,
            query: self.query.clone(),
        }
    }

    fn inputs(&self) -> (Vec<Imported>, String) {
        let mut plain = String::new();
        let mut wallet = Vec::new();
        for (i, rows) in self.facts.iter().enumerate() {
            let input = format!("{}{}\n", generate::header(i), rows.join("\n"));
            // Only this generated label occurs, and only as a subject.
            plain += &input.replace("_:local ", &format!("_:local{i} "));
            let credential = columns::issue_for(
                self.schema,
                &input,
                "urn:key",
                &keypair_from_seed(&[1; 32]),
                rand::random(),
                Default::default(),
            )
            .unwrap();
            wallet.push(Imported::import(&credential).unwrap());
        }
        (wallet, plain)
    }
}

type Row = Vec<Option<String>>;

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Ask(bool),
    Select(Vec<String>, Vec<Row>),
}

fn strings(rows: Vec<Vec<Option<Term>>>) -> Vec<Row> {
    rows.into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.map(|t| t.to_string()))
                .collect()
        })
        .collect()
}

impl Answer {
    fn native(graph: &Graph, query: &str, ask: bool, ordered: bool) -> Self {
        let q = format!("VERSION '1.2' {query}");
        // The generated order and slice cases exercise encounter order.
        // The remaining families have no ORDER BY, MIN or MAX.
        let budget = sparq_engine::QueryBudget {
            canonical_answers: !ordered,
            ..Default::default()
        };
        if ask {
            return Self::Ask(sparq_engine::ask_with_budget(graph, &q, &budget).unwrap());
        }
        let result = sparq_engine::query_with_budget(graph, &q, &budget).unwrap();
        Self::Select(
            result.vars.iter().map(|v| v.as_str().to_owned()).collect(),
            strings(result.rows),
        )
    }

    fn released(bit: bool, select: Option<Select>) -> Self {
        match select {
            None => Self::Ask(bit),
            Some(s) => {
                assert_eq!(bit, !s.rows.is_empty());
                Self::Select(s.variables, strings(s.rows))
            }
        }
    }

    fn normalize(&mut self, ordered: bool) {
        let Self::Select(_, rows) = self else { return };
        if ordered {
            return;
        }
        // Name every blank node by the rows it occurs in.
        let mut names = BTreeMap::<String, String>::new();
        for _ in 0..3 {
            let blank = |c: &Option<String>| c.clone().filter(|t| t.starts_with("_:"));
            let labels: BTreeSet<_> = rows.iter().flatten().filter_map(blank).collect();
            names = labels
                .into_iter()
                .map(|label| {
                    let mut seen: Vec<Row> = rows
                        .iter()
                        .filter(|row| row.contains(&Some(label.clone())))
                        .map(|row| {
                            let name = |t: &String| match names.get(t) {
                                _ if *t == label => "_:self".into(),
                                Some(name) => name.clone(),
                                None => t.replace(|_: char| t.starts_with("_:"), "_"),
                            };
                            row.iter().map(|c| c.as_ref().map(name)).collect()
                        })
                        .collect();
                    seen.sort();
                    (label, format!("_:{seen:?}"))
                })
                .collect();
        }
        for cell in rows.iter_mut().flatten().flatten() {
            if let Some(name) = names.get(cell) {
                *cell = name.clone();
            }
        }
        rows.sort();
    }
}

// All generated :p values are small positive integers. Equal value does
// not imply equal RDF term. The compact POS order visits non-inline
// spellings before canonical integers, even in a descending rank.
fn slice(graph: &Graph, query: &str, native: &Answer) -> Answer {
    let (full, page) = query.split_once(" OFFSET ").unwrap();
    let (start, limit) = page.split_once(" LIMIT ").unwrap();
    let Answer::Select(vars, mut rows) = Answer::native(graph, full, false, true) else {
        unreachable!()
    };
    let key = |row: &Row| {
        let text = row[0].as_ref().unwrap().split('"').nth(1).unwrap();
        let n = text.parse::<i32>().unwrap();
        (
            if full.contains("DESC") { -n } else { n },
            !text.starts_with('0'),
        )
    };
    rows.sort_by_key(key);
    let expected: Vec<_> = rows
        .iter()
        .skip(start.parse().unwrap())
        .take(limit.parse().unwrap())
        .cloned()
        .collect();
    let Answer::Select(names, result) = native else {
        unreachable!()
    };
    assert_eq!(&vars, names);
    assert_eq!(expected.len(), result.len());
    for (actual, rank) in result.iter().zip(&expected) {
        assert_eq!(key(actual).0, key(rank).0);
        let pos = rows
            .iter()
            .position(|r| r == actual)
            .expect("slice occurrence");
        rows.swap_remove(pos);
    }
    Answer::Select(vars, expected)
}

// ORDER BY leaves rows with equal keys in any order, and "01" equals "1".
// Every generated order projects all its keys. So a legal answer has the
// native rows and, with integers written alike, the native sequence.
fn order(exact: &Answer, native: Answer) -> Answer {
    let (Answer::Select(names, rows), Answer::Select(vars, plain)) = (exact, &native) else {
        unreachable!()
    };
    let keys = |rows: &[Row]| {
        let key = |cell: &Option<String>| {
            let text = cell.as_ref().expect("bound key");
            match text.strip_prefix('"') {
                Some(n) if text.ends_with("#integer>") => n.trim_start_matches('0').to_owned(),
                _ => text.clone(),
            }
        };
        rows.iter()
            .map(|row| row.iter().map(key).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    };
    let bag = |rows: &[Row]| {
        let mut rows = rows.to_vec();
        rows.sort();
        rows
    };
    if names == vars && bag(rows) == bag(plain) && keys(rows) == keys(plain) {
        return Answer::Select(names.clone(), rows.clone());
    }
    native
}

/// `None` stands for a local capacity or data-condition refusal.
type Evaluate = fn(&Request, &Plan, &[Imported]) -> Option<(bool, Option<Select>)>;

pub(super) fn run(default_count: u64, evaluate: Evaluate) {
    let first = std::env::var("EXACT_FUZZ_SEED")
        .ok()
        .map(|s| s.parse::<u64>().unwrap());
    let budget = std::env::var("EXACT_FUZZ_SECONDS")
        .ok()
        .map(|s| Duration::from_secs(s.parse().unwrap()));
    let start = Instant::now();
    let count = if budget.is_some() {
        u64::MAX
    } else if first.is_some() {
        1
    } else {
        default_count
    };
    let mut mix = BTreeMap::new();
    for family in FAMILIES {
        mix.insert(*family, (0u64, 0u64, 0u64));
    }
    for i in 0..count {
        if budget.is_some_and(|d| start.elapsed() >= d) {
            break;
        }
        let case = generate(first.unwrap_or(0).wrapping_add(i));
        let mut req = case.request();
        let (admitted, before, after) = mix.get_mut(case.family).unwrap();
        eprintln!(
            "seed={} slots={} {}",
            case.seed,
            case.facts.len(),
            case.query
        );
        let parsed = spargebra::SparqlParser::new()
            .parse_query(&case.query)
            .unwrap();
        let ask = matches!(parsed, spargebra::Query::Ask { .. });
        let mut admission = req.admit(req.verification_key);
        if admission.is_err() {
            *before += 1;
        }
        if let Err(Error::NeededConditions(needed)) = &admission {
            let preview = Plan::with_schema(
                &req.query,
                req.max_credentials,
                req.max_results,
                case.schema,
            )
            .unwrap();
            assert_eq!(preview.conditions(), needed.to_vec());
            req.checks.conditions = preview.conditions().to_vec();
            eprintln!("retry {needed:?}");
            admission = req.admit(req.verification_key);
            assert!(!matches!(admission, Err(Error::NeededConditions(_))));
        }
        let plan = match admission {
            Ok(plan) => plan,
            Err(e) => {
                *after += 1;
                eprintln!("admission refused: {e:?}");
                continue;
            }
        };
        let (wallet, plain) = case.inputs();
        let graph = Graph::load_str(&plain, "ntriples").unwrap();
        let ordered = case.query.contains("ORDER BY");
        let mut native = Answer::native(&graph, &case.query, ask, ordered);
        let Some((bit, select)) = evaluate(&req, &plan, &wallet) else {
            if req.checks.conditions.is_empty() {
                *before += 1;
            }
            *after += 1;
            continue;
        };
        let mut exact = Answer::released(bit, select);
        if case.family == "slice" {
            native = slice(&graph, &case.query, &native);
        } else if case.family == "order" {
            native = order(&exact, native);
        }
        native.normalize(ordered);
        exact.normalize(ordered);
        assert_eq!(exact, native, "{case:?}");
        *admitted += 1;
    }
    let (mut checked, mut without, mut with) = (0, 0, 0);
    for (family, (admitted, before, after)) in mix {
        checked += admitted;
        without += before;
        with += after;
        eprintln!("{family} admitted={admitted} refused_without_retry={before} refused_with_retry={after}");
    }
    eprintln!("total seeds={} checked={checked} refused_without_retry={without} refused_with_retry={with}", checked + with);
    if first.is_none() && budget.is_none() {
        assert!(checked > 0);
    }
}
