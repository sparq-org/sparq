//! Random queries of every kind: what the method proves is what the engine
//! answers, and no other answer has a proof. `RANDOM_QUERIES=1000..5000` or
//! `WRONG_ANSWERS=1000..5000` in the environment tries those seeds.
use super::*;
use crate::{artifacts::Template, tests::registry};
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use std::{collections::BTreeSet, ops::Range};

type Rows = Vec<Vec<Option<Term>>>;

/// One of the alternatives between the bars.
fn pick(r: &mut StdRng, from: &'static str) -> &'static str {
    from.split('|').collect::<Vec<_>>().choose(r).unwrap()
}
const VARS: &str = "?s|?x|?v|?w|?v";
const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";
const NAMES: [&str; 4] = ["?s", "?x", "?v", "?w"];
fn constant(r: &mut StdRng) -> &'static str {
    pick(
        r,
        concat!(
            "1|2|0|-1|1.5|2.0|1250|1310.50|-0.5|3|10|true|false|\"1\"^^xsd:decimal|",
            "\"01\"^^xsd:integer|\"1.0\"^^xsd:decimal|\"x\"^^xsd:integer|",
            "\"1\"^^xsd:boolean|\"5\"^^xsd:int|\"\"|\"a\"|\"b\"|\"abc\"|\"ab c\"|\"1\"|",
            "\"é\"|\"a\"@en|\"b\"@en|\"a\"@fr|\"\"@en|<urn:s0>|<urn:s1>|<urn:a0>|",
            "<urn:x>|\"2000-02-29\"^^xsd:date|\"2001-01-01\"^^xsd:date|",
            "\"2000-01-01T00:00:00Z\"^^xsd:dateTime|",
            "\"2000-01-01T01:00:00+01:00\"^^xsd:dateTime|",
            "\"2000-01-01T00:00:00\"^^xsd:dateTime"
        ),
    )
}
fn values(r: &mut StdRng) -> String {
    let n = r.gen_range(1..=4);
    let cell = |r: &mut StdRng| {
        if r.gen_bool(0.12) {
            "UNDEF"
        } else {
            constant(r)
        }
    };
    if r.gen() {
        let v = pick(r, VARS);
        let rows: Vec<_> = (0..n).map(|_| cell(r)).collect();
        format!("VALUES {v} {{ {} }} ", rows.join(" "))
    } else {
        let vs: Vec<_> = NAMES.choose_multiple(r, 2).copied().collect();
        let rows: Vec<_> = (0..n)
            .map(|_| format!("({} {})", cell(r), cell(r)))
            .collect();
        format!("VALUES ({}) {{ {} }} ", vs.join(" "), rows.join(" "))
    }
}
fn scan(r: &mut StdRng) -> String {
    let p = pick(r, ":amount|:amount|:account|:category|:returned|:category");
    let s = pick(r, "?s|?s|?s|?s|?x|<urn:s0>|<urn:s3>");
    let o = pick(r, "?v|?v|?v|?w|?x|?x|true|<urn:g0>|1250.00");
    format!("{s} {p} {o} . ")
}
fn expr(r: &mut StdRng, d: usize) -> String {
    match r.gen_range(0..10) {
        0..=3 => truth(r, d),
        4..=6 => number(r, d),
        7 | 8 => text(r, d),
        _ => term(r, d),
    }
}
fn term(r: &mut StdRng, d: usize) -> String {
    match r.gen_range(0..if d == 0 { 3 } else { 6 }) {
        0 | 1 => pick(r, VARS).into(),
        2 => constant(r).into(),
        3 => format!(
            "IF({}, {}, {})",
            truth(r, d - 1),
            term(r, d - 1),
            term(r, d - 1)
        ),
        4 => format!("COALESCE({}, {})", expr(r, d - 1), term(r, d - 1)),
        _ => format!("DATATYPE({})", expr(r, d - 1)),
    }
}
fn number(r: &mut StdRng, d: usize) -> String {
    if r.gen_bool(0.06) {
        return term(r, d);
    }
    if d == 0 {
        return pick(
            r,
            "?v|?v|?w|?x|1|2|0|-1|1.5|2.0|1250|1310.50|-0.5|3|10|0.1|-2.5",
        )
        .into();
    }
    let n = |r: &mut StdRng| number(r, d - 1);
    match r.gen_range(0..9) {
        0..=3 => format!("({} {} {})", n(r), pick(r, "+|-|*|/"), n(r)),
        4 => format!("{}({})", pick(r, "ABS|CEIL|FLOOR|ROUND|-|+"), n(r)),
        5 => format!("STRLEN({})", text(r, d - 1)),
        6 => format!(
            "{}({})",
            pick(r, "YEAR|MONTH|DAY|HOURS|MINUTES|SECONDS"),
            pick(
                r,
                "?v|?w|?x|\"2000-02-29\"^^xsd:date|\"2000-01-01T01:02:03+01:00\"^^xsd:dateTime"
            )
        ),
        7 => format!("xsd:integer({})", expr(r, d - 1)),
        _ => format!("IF({}, {}, {})", truth(r, d - 1), n(r), n(r)),
    }
}
fn text(r: &mut StdRng, d: usize) -> String {
    if r.gen_bool(0.06) {
        return term(r, d);
    }
    if d == 0 {
        return pick(
            r,
            "?v|?w|?x|\"a\"|\"ab c\"|\"\"|\"bab\"|\"a\"@en|\"ab\"@en|\"b\"@fr|\"1\"",
        )
        .into();
    }
    let t = |r: &mut StdRng| text(r, d - 1);
    match r.gen_range(0..11) {
        0 => format!("STR({})", t(r)),
        1 => format!("LANG({})", t(r)),
        2 => format!("{}({})", pick(r, "UCASE|LCASE|ENCODE_FOR_URI"), t(r)),
        3 => format!("{}({}, {})", pick(r, "STRBEFORE|STRAFTER"), t(r), t(r)),
        4 => format!("SUBSTR({}, {})", t(r), pick(r, "1|2|0|3|-1|1.5|2.5|?x")),
        5 => format!(
            "SUBSTR({}, {}, {})",
            t(r),
            pick(r, "1|2|0|3|-1|0.5|1.5"),
            pick(r, "1|2|0|3|-1|1.5|2.5")
        ),
        6 | 7 => format!("CONCAT({}, {})", t(r), t(r)),
        8 => format!("REPLACE({}, \"a\", \"x\")", t(r)),
        9 => format!("STRLANG({}, \"en\")", t(r)),
        _ => format!("IF({}, {}, {})", truth(r, d - 1), t(r), t(r)),
    }
}
fn truth(r: &mut StdRng, d: usize) -> String {
    if r.gen_bool(0.06) {
        return term(r, d);
    }
    if d == 0 {
        return match r.gen_range(0..4) {
            0 => pick(r, "true|false|?w|?v").into(),
            1 => format!("BOUND({})", pick(r, VARS)),
            2 => format!("(?v {} {})", pick(r, "<|>|=|!=|<=|>="), number(r, 0)),
            _ => format!("(?v {} {})", pick(r, "=|!="), pick(r, VARS)),
        };
    }
    let e = |r: &mut StdRng| truth(r, d - 1);
    match r.gen_range(0..12) {
        0 => format!(
            "({} {} {})",
            term(r, d - 1),
            pick(r, "=|!="),
            term(r, d - 1)
        ),
        1 | 2 => format!(
            "({} {} {})",
            number(r, d - 1),
            pick(r, "=|!=|<|<=|>|>="),
            number(r, d - 1)
        ),
        3 => format!(
            "({} {} {})",
            text(r, d - 1),
            pick(r, "=|!=|<|<=|>|>="),
            text(r, d - 1)
        ),
        4 => format!("({} && {})", e(r), e(r)),
        5 => format!("({} || {})", e(r), e(r)),
        6 => format!("(!{})", e(r)),
        7 => format!("sameTerm({}, {})", term(r, d - 1), term(r, d - 1)),
        8 => format!(
            "({} {} ({}, {}))",
            term(r, d - 1),
            pick(r, "IN|NOT IN"),
            term(r, d - 1),
            term(r, d - 1)
        ),
        9 => format!(
            "{}({})",
            pick(r, "isIRI|isBlank|isLiteral|isNumeric|xsd:boolean"),
            term(r, d - 1)
        ),
        10 => format!(
            "{}({}, {})",
            pick(r, "CONTAINS|STRSTARTS|STRENDS"),
            text(r, d - 1),
            text(r, d - 1)
        ),
        _ => match r.gen_range(0..2) {
            0 => format!(
                "REGEX({}, {})",
                text(r, d - 1),
                pick(r, "\"a\"|\"^a\"|\"b$\"|\"ab\"")
            ),
            _ => format!(
                "LANGMATCHES(LANG({}), {})",
                text(r, d - 1),
                pick(r, "\"*\"|\"en\"|\"\"|\"EN\"")
            ),
        },
    }
}
fn group(r: &mut StdRng, d: usize) -> String {
    let mut out = if r.gen_bool(0.7) { scan(r) } else { values(r) };
    if r.gen_bool(0.1) {
        out = format!("GRAPH ?g {{ {}}} ", scan(r));
    }
    for _ in 0..r.gen_range(0..=2) {
        out += &match r.gen_range(0..if d == 0 { 6 } else { 14 }) {
            0 => scan(r),
            1 => values(r),
            2 | 3 => {
                let n = r.gen_range(1..=3);
                format!("FILTER({}) ", truth(r, n))
            }
            4 | 5 => {
                let n = r.gen_range(1..=3);
                format!("BIND({} AS {}) ", expr(r, n), pick(r, "?b0|?w|?x|?w"))
            }
            6 | 7 => format!("OPTIONAL {{ {}}} ", group(r, d - 1)),
            8 => format!("MINUS {{ {}}} ", group(r, d - 1)),
            9 => format!("{{ {}}} UNION {{ {}}} ", group(r, d - 1), group(r, d - 1)),
            10 => format!(
                "FILTER {}EXISTS {{ {}}} ",
                pick(r, "|NOT "),
                group(r, d - 1)
            ),
            11 | 12 => format!("{{ {}}} ", select(r, d - 1)),
            _ => format!("FILTER({} && EXISTS {{ {}}}) ", expr(r, 1), group(r, d - 1)),
        };
    }
    out
}
fn aggregate(r: &mut StdRng) -> String {
    let d = pick(r, "||DISTINCT ");
    match r.gen_range(0..4) {
        0 => format!("COUNT({d}*)"),
        1 => format!("COUNT({d}{})", expr(r, 1)),
        _ => {
            let n = usize::from(r.gen_bool(0.3));
            format!(
                "{}({d}{})",
                pick(r, "SUM|AVG|MIN|MAX|SUM|GROUP_CONCAT"),
                expr(r, n)
            )
        }
    }
}
/// A query, and for ORDER BY another one that gives the keys of each solution.
fn query(r: &mut StdRng) -> (String, Option<String>) {
    let d = r.gen_range(0..=1);
    let query = match r.gen_range(0..10) {
        0 => format!("ASK {{ {}}}", group(r, d)),
        1 => {
            let template = format!("{}{}", scan(r), scan(r));
            format!("CONSTRUCT {{ {template}}} WHERE {{ {}}}", group(r, d))
        }
        2 | 3 => {
            let body = group(r, d);
            let n = r.gen_range(1..=3);
            let vars: Vec<_> = NAMES.choose_multiple(r, n).copied().collect();
            let vars = vars.join(" ");
            let (distinct, key) = match r.gen_range(0..3) {
                0 => ("", expr(r, 1)),
                1 => ("", vars[..2].into()),
                _ => ("DISTINCT ", vars[..2].into()),
            };
            let slice = match r.gen_range(0..4) {
                0 => format!(" LIMIT {}", r.gen_range(1..4)),
                1 => format!(" OFFSET {} LIMIT 2", r.gen_range(0..3)),
                _ => String::new(),
            };
            let by = pick(r, "ASC|DESC");
            let query =
                format!("SELECT {distinct}{vars} {{ {body}}} ORDER BY {by}({key}) {vars}{slice}");
            return (
                query,
                Some(format!("SELECT ({key} AS ?key) {vars} {{ {body}}}")),
            );
        }
        _ => select(r, d),
    };
    (query, None)
}
fn select(r: &mut StdRng, d: usize) -> String {
    let body = group(r, d);
    let distinct = pick(r, "||DISTINCT ");
    if r.gen_bool(0.3) {
        let keys: Vec<_> = NAMES.choose_multiple(r, 1).copied().collect();
        let keyed = r.gen_bool(0.7);
        let having = if r.gen_bool(0.2) {
            format!(" HAVING({} > 1)", aggregate(r))
        } else {
            String::new()
        };
        if keyed {
            let k = if r.gen_bool(0.2) {
                format!("({} AS ?k)", expr(r, 1))
            } else {
                keys[0].to_string()
            };
            let shown = if k.starts_with('(') { "?k" } else { keys[0] };
            return format!(
                "SELECT {shown} ({} AS ?z0) ({} AS ?z1) {{ {body}}} GROUP BY {k}{having}",
                aggregate(r),
                aggregate(r)
            );
        }
        return format!(
            "SELECT ({} AS ?z0) ({} AS ?z1) {{ {body}}}{having}",
            aggregate(r),
            aggregate(r)
        );
    }
    let n = r.gen_range(1..=3);
    let vars: Vec<_> = NAMES.choose_multiple(r, n).copied().collect();
    let shown = if r.gen_bool(0.25) {
        format!("{} ({} AS ?z0)", vars.join(" "), expr(r, 2))
    } else {
        vars.join(" ")
    };
    format!("SELECT {distinct}{shown} {{ {body}}}")
}

/// SPARQL leaves the order between these kinds of literal open.
fn family(term: &Term) -> Option<&str> {
    let Term::Literal(l) = term else { return None };
    let (_, name) = l.datatype().as_str().split_once('#')?;
    Some(match name {
        "integer" | "decimal" | "int" => "number",
        name => name,
    })
}

fn answer(graph: &sparq_core::Graph, query: &str) -> Rows {
    let budget = sparq_engine::QueryBudget {
        canonical_answers: true,
        ..Default::default()
    };
    let answer = sparq_engine::query_with_budget(graph, &labelled(query), &budget);
    one_label(&answer.unwrap_or_else(|e| panic!("{e}: {query}")).rows)
}

/// The labels of blank nodes are free. No row here has two of them.
fn one_label(rows: &Rows) -> Rows {
    let label = |t: &Option<Term>| match t {
        Some(Term::BlankNode(_)) => Some(oxrdf::BlankNode::new_unchecked("b").into()),
        other => other.clone(),
    };
    rows.iter()
        .map(|row| row.iter().map(label).collect())
        .collect()
}

/// The credentials of a holder and the issuers that the verifier lists.
struct Wallet {
    pq: bool,
    slots: u8,
    issuers: Vec<Issuer>,
    credentials: Vec<Imported>,
}

impl Wallet {
    fn new(docs: &[Credential], pq: bool) -> Self {
        let (issuers, credentials) = if pq {
            let texts = docs.iter().map(|d| d.document.clone());
            registry::wallet(columns::SCHEMA, &(1..).zip(texts).collect::<Vec<_>>())
        } else {
            let credentials = docs.iter().map(|d| Imported::import(d).unwrap()).collect();
            (req("", 1).issuers, credentials)
        };
        Self {
            pq,
            slots: docs.len() as u8,
            issuers,
            credentials,
        }
    }

    /// The query of a seed with the honest answer, if the method accepts it,
    /// and the query for its sort keys.
    fn exchange(&self, r: &mut StdRng) -> Option<(Request, Relation, Option<String>)> {
        let (text, keys) = query(r);
        let mut r = req(&format!("{XSD}{text}"), self.slots);
        r.issuers.clone_from(&self.issuers);
        // Post-quantum proofs are larger, and so are their requests.
        r.max_bytes = 1 << 21;
        r.max_results = 32;
        spargebra::SparqlParser::new().parse_query(&r.query).ok()?;
        let mut plan = r.admit(r.verification_key);
        if let Err(Error::NeededConditions(needed)) = &plan {
            r.checks.conditions = needed.to_vec();
            plan = r.admit(r.verification_key);
        }
        let inputs = Inputs {
            min_registry: 1,
            ..Default::default()
        };
        let credentials: Vec<_> = self.credentials.iter().collect();
        match Relation::select(&r, &plan.ok()?, &credentials, &inputs) {
            Ok(p) => Some((r, p, keys)),
            // A blank key, a text that is too long, or too many rows.
            Err(Error::OutsideConditions(_) | Error::TooManyRows) => None,
            Err(e) => panic!("{e:?} {text}"),
        }
    }

    fn template(&self, r: &Request) -> std::sync::Arc<Template> {
        let shape = r.shape().unwrap();
        if self.pq {
            crate::artifacts::pq_template(&shape).unwrap().1.into()
        } else {
            local(shape)
        }
    }
}

/// Whether the circuit accepts the statement with its hints.
fn holds(t: &Template, p: Relation) -> bool {
    p.assign_with(t.variables, false)
        .is_ok_and(|z| t.check(&z).is_ok())
}

/// How many of the queries the method accepts. Each has the engine's answer,
/// and the circuit of every `every`-th one accepts the honest prover.
fn accepted(seeds: Range<u64>, docs: &[Credential], pq: bool, every: usize) -> usize {
    let refs: Vec<_> = docs.iter().collect();
    let nquads: String = columns::dataset(&refs, &[8; 32], METHOD)
        .unwrap()
        .iter()
        .map(|q| format!("{q} .\n"))
        .collect();
    let graph = sparq_core::Graph::load_dataset(&nquads, "nquads").unwrap();
    let wallet = Wallet::new(docs, pq);
    let mut accepted = 0;
    for seed in seeds {
        let Some((r, p, keys)) = wallet.exchange(&mut StdRng::seed_from_u64(seed)) else {
            continue;
        };
        let text = &r.query;
        if accepted % every == 0 {
            assert!(holds(&wallet.template(&r), p.clone()), "{seed}: {text}");
        }
        accepted += 1;
        let release = &p.statement.release;
        let Some(select) = &release.select else {
            compare_expressions(&r, &graph, &p);
            continue;
        };
        let plain = answer(&graph, text);
        let rows = one_label(&select.rows);
        let Some(keys) = keys else {
            assert_eq!(bag(&rows), bag(&plain), "{seed}: {text}");
            continue;
        };
        // The method and the engine order the kinds of literal differently.
        let keys = answer(&graph, &format!("{PREFIX}{XSD}{keys}"));
        let mixed = (0..keys.first().map_or(0, Vec::len)).any(|i| {
            let column = keys.iter().filter_map(|row| row[i].as_ref());
            column.filter_map(family).collect::<BTreeSet<_>>().len() > 1
        });
        if !mixed {
            assert_eq!(rows, plain, "{seed}: {text}");
        } else if !text.contains(" LIMIT ") {
            assert_eq!(bag(&rows), bag(&plain), "{seed}: {text}");
        }
    }
    accepted
}

/// Another table than the honest one, with terms of its own and of `pool`.
fn change_rows(r: &mut StdRng, honest: &Rows, columns: usize, pool: &[Term]) -> Rows {
    let mut rows = honest.clone();
    let n = rows.len();
    let cell = |r: &mut StdRng| r.gen_bool(0.7).then(|| pool.choose(r).unwrap().clone());
    if n == 0 || r.gen_bool(0.1) {
        let row = (0..columns).map(|_| cell(r)).collect();
        rows.insert(r.gen_range(0..=n), row);
        return rows;
    }
    let (i, j) = (r.gen_range(0..n), r.gen_range(0..n));
    match r.gen_range(0..8) {
        0 => drop(rows.remove(i)),
        1 => rows.insert(i, honest[i].clone()),
        2 => rows[i].clone_from(&honest[j]),
        3 => rows.swap(i, j),
        k if columns > 0 => {
            let c = r.gen_range(0..columns);
            rows[i][c] = match k {
                4 => None,
                5 => honest[j][c].clone(),
                _ => cell(r),
            };
        }
        _ => (),
    }
    rows
}

/// The statement with another answer, if a verifier would read that answer.
/// The labels stay those of the honest one.
fn claim(r: &mut StdRng, honest: &Relation, pool: &[Term]) -> Option<Relation> {
    let program = honest.statement.shape.program.as_ref()?;
    let release = &honest.statement.release;
    let mut p = honest.clone();
    if let Some(select) = &release.select {
        let mut select = select.clone();
        select.rows = change_rows(r, &select.rows, select.variables.len(), pool);
        // Without ORDER BY the verifier wants its own order.
        let tries = if program.ordered_result() { 1 } else { 100 };
        p.statement.release = (0..tries).find_map(|_| {
            let release = program.release(Some(select.clone())).ok();
            select.rows.shuffle(r);
            release
        })?;
    } else if let Some(graph) = &release.graph {
        let mut lines: Vec<String> = graph.nquads().lines().map(Into::into).collect();
        let subject = ["_:c14n0", "<urn:s0>", "<urn:s1>"].choose(r).unwrap();
        let predicate = ["account", "amount", "category"].choose(r).unwrap();
        let line = match lines.choose(r) {
            Some(line) if r.gen_bool(0.7) => {
                let mut words = line.splitn(3, ' ').map(Into::into).collect::<Vec<String>>();
                if r.gen() {
                    words[0] = (*subject).into();
                } else {
                    words[2] = format!("{} .", pool.choose(r).unwrap());
                }
                words.join(" ")
            }
            _ => format!(
                "{subject} <urn:payments:{predicate}> {} .",
                pool.choose(r).unwrap()
            ),
        };
        if !lines.is_empty() && r.gen_bool(0.7) {
            lines.remove(r.gen_range(0..lines.len()));
        }
        if r.gen_bool(0.7) {
            lines.push(line);
        }
        lines.sort();
        lines.dedup();
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        let graph = crate::Construct::from_nquads(&text).ok()?;
        p.statement.release = program.checked(None, Some(graph)).ok()?;
    } else {
        p.statement.answer = !p.statement.answer;
        return Some(p);
    }
    let changed = &mut p.statement;
    changed.release.labels.clone_from(&release.labels);
    changed.answer = match (&changed.release.select, &changed.release.graph) {
        (Some(select), _) => !select.rows.is_empty(),
        (_, graph) => graph.as_ref().is_some_and(|g| !g.is_empty()),
    };
    let same = match (&release.select, &changed.release.select) {
        (Some(a), Some(b)) if program.ordered_result() => a.rows == b.rows,
        (Some(a), Some(b)) => bag(&a.rows) == bag(&b.rows),
        _ => release.graph == changed.release.graph,
    };
    (!same).then_some(p)
}

/// How many wrong answers the circuits of the queries refuse.
fn refused(seeds: Range<u64>, docs: &[Credential], pq: bool, each: usize) -> usize {
    let graph = sparq_core::Graph::load_str(&docs[0].document, "nt").unwrap();
    let mut pool: Vec<Term> = answer(&graph, "SELECT DISTINCT ?v { ?s ?p ?v }")
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    pool.extend((0..8).map(|n| Term::from(oxrdf::Literal::from(n))));
    let wallet = Wallet::new(docs, pq);
    let mut refused = 0;
    for seed in seeds {
        let random = &mut StdRng::seed_from_u64(seed);
        let Some((r, p, _)) = wallet.exchange(random) else {
            continue;
        };
        let t = wallet.template(&r);
        for _ in 0..each {
            let Some(changed) = claim(random, &p, &pool) else {
                continue;
            };
            let shown = format!("{:?}", changed.statement.release.select);
            assert!(!holds(&t, changed), "{seed}: {} {shown}", r.query);
            refused += 1;
        }
    }
    refused
}

/// Every datatype that the method reads, some of them in one column.
fn mixed() -> Credential {
    let mut text = payments(1, 7).document;
    for (s, p, o) in [
        (
            "s3",
            "amount",
            "\"5\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        ),
        ("s3", "category", "\"abc\"@en"),
        (
            "s3",
            "returned",
            "\"false\"^^<http://www.w3.org/2001/XMLSchema#boolean>",
        ),
        ("s4", "category", "\"ab c\""),
        ("s4", "account", "<urn:s0>"),
        (
            "s1",
            "category",
            "\"2000-02-29\"^^<http://www.w3.org/2001/XMLSchema#date>",
        ),
        (
            "s2",
            "category",
            "\"2000-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime>",
        ),
        (
            "s2",
            "category",
            "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        ),
        ("s2", "account", "_:q"),
    ] {
        text += &format!("<urn:{s}> <urn:payments:{p}> {o} .\n");
    }
    columns::issue(
        &text,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [3; 32],
    )
    .unwrap()
}

#[test]
fn random_queries_have_the_engines_answer() {
    let (one, two) = (vec![mixed()], vec![mixed(), payments(2, 3)]);
    if let Ok(range) = std::env::var("RANDOM_QUERIES") {
        let (from, to) = range.split_once("..").unwrap();
        let seeds = from.parse().unwrap()..to.parse().unwrap();
        for (docs, pq) in [(&one, false), (&two, false), (&one, true), (&two, true)] {
            let n = accepted(seeds.clone(), docs, pq, 5);
            println!("{} credentials, post-quantum {pq}: {n}", docs.len());
        }
        return;
    }
    assert!(accepted(0..150, &one, false, 10) > 50);
    assert!(accepted(150..250, &two, false, 10) > 30);
    assert!(accepted(250..400, &one, true, 10) > 50);
    assert!(accepted(400..500, &two, true, 10) > 30);
}

#[test]
fn a_wrong_answer_is_refused() {
    let (one, two) = (vec![mixed()], vec![mixed(), payments(2, 3)]);
    if let Ok(range) = std::env::var("WRONG_ANSWERS") {
        let (from, to) = range.split_once("..").unwrap();
        let seeds = from.parse().unwrap()..to.parse().unwrap();
        for (docs, pq) in [(&one, false), (&two, false), (&one, true), (&two, true)] {
            let n = refused(seeds.clone(), docs, pq, 8);
            println!("{} credentials, post-quantum {pq}: {n}", docs.len());
        }
        return;
    }
    assert!(refused(0..40, &one, false, 2) > 20);
    assert!(refused(40..60, &two, false, 2) > 5);
    assert!(refused(60..100, &one, true, 2) > 20);
}
