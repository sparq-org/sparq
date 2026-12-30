//! Walk the entire fetched W3C SPARQL corpus, including files outside the
//! evaluation manifests. Negative syntax cases have no algebra to print.
use spargebra::algebra::{
    AggregateExpression, Expression as E, GraphPattern as G, OrderExpression,
};
use spargebra::term::Variable;
use spargebra::{GraphUpdateOperation, Query, SparqlParser, Update};
use sparq_conformance::rdf::file_iri;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// The one difference allowed here is alpha-renaming the parser's fresh
// aggregate variables. Identify them by their binding sites, never by a
// name pattern. Give each distinct binding a distinct, unspellable name,
// and rename references consistently. All other fields participate in Eq,
// including user variables, blank node labels, datasets and column order.
#[derive(Default)]
struct AggregateNames(BTreeMap<Variable, Variable>);

impl AggregateNames {
    fn reference(&self, v: &mut Variable) {
        if let Some(name) = self.0.get(v) {
            *v = name.clone();
        }
    }

    fn expr(&mut self, e: &mut E) {
        match e {
            E::Variable(v) | E::Bound(v) => self.reference(v),
            E::NamedNode(_) | E::Literal(_) => (),
            E::Exists(p) => self.pattern(p),
            E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => self.expr(a),
            E::Or(a, b)
            | E::And(a, b)
            | E::Equal(a, b)
            | E::SameTerm(a, b)
            | E::Greater(a, b)
            | E::GreaterOrEqual(a, b)
            | E::Less(a, b)
            | E::LessOrEqual(a, b)
            | E::Add(a, b)
            | E::Subtract(a, b)
            | E::Multiply(a, b)
            | E::Divide(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            E::If(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            E::In(a, args) => {
                self.expr(a);
                for arg in args {
                    self.expr(arg);
                }
            }
            E::Coalesce(args) | E::FunctionCall(_, args) => {
                for arg in args {
                    self.expr(arg);
                }
            }
        }
    }

    fn pattern(&mut self, p: &mut G) {
        match p {
            G::Group {
                inner,
                variables,
                aggregates,
            } => {
                for (v, agg) in aggregates {
                    let name = Variable::new_unchecked(format!("#agg{}", self.0.len()));
                    assert!(self.0.insert(v.clone(), name.clone()).is_none());
                    *v = name;
                    if let AggregateExpression::FunctionCall { expr, .. } = agg {
                        self.expr(expr);
                    }
                }
                for key in variables {
                    self.reference(key);
                }
                self.pattern(inner);
            }
            G::OrderBy { inner, expression } => {
                self.pattern(inner);
                for OrderExpression::Asc(e) | OrderExpression::Desc(e) in expression {
                    self.expr(e);
                }
            }
            G::Filter { inner, expr }
            | G::Extend {
                inner,
                expression: expr,
                ..
            } => {
                self.pattern(inner);
                self.expr(expr);
            }
            G::Graph { inner, .. }
            | G::Service { inner, .. }
            | G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. } => self.pattern(inner),
            G::Join { left, right }
            | G::Union { left, right }
            | G::Minus { left, right }
            | G::Lateral { left, right }
            | G::LeftJoin { left, right, .. } => {
                self.pattern(left);
                self.pattern(right);
                if let G::LeftJoin {
                    expression: Some(expr),
                    ..
                } = p
                {
                    self.expr(expr);
                }
            }
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => (),
        }
    }
}

fn check_query(mut query: Query, source: &str) {
    let printed = query.to_string();
    let mut result = printed
        .parse::<Query>()
        .unwrap_or_else(|e| panic!("{source}\n{printed}\n{e}"));
    for q in [&mut query, &mut result] {
        let (Query::Select { pattern, .. }
        | Query::Ask { pattern, .. }
        | Query::Describe { pattern, .. }
        | Query::Construct { pattern, .. }) = q;
        AggregateNames::default().pattern(pattern);
    }
    assert_eq!(result, query, "{source}\n{printed}");
}

fn check_update(mut update: Update, source: &str) {
    let printed = update.to_string();
    let mut result = printed
        .parse::<Update>()
        .unwrap_or_else(|e| panic!("{source}\n{printed}\n{e}"));
    for u in [&mut update, &mut result] {
        for op in &mut u.operations {
            if let GraphUpdateOperation::DeleteInsert { pattern, .. } = op {
                AggregateNames::default().pattern(pattern);
            }
        }
    }
    assert_eq!(result, update, "{source}\n{printed}");
}

#[test]
fn aggregate_references_are_local_to_one_select() {
    let inner = "SELECT DISTINCT ?x (COUNT(*) AS ?n) (?n + 1 AS ?next)
        WHERE { ?x ?p ?y } GROUP BY ?x HAVING (COUNT(*) > 1)
        ORDER BY DESC(SUM(?y)) LIMIT 5 OFFSET 2 VALUES ?x { 1 2 }";
    let outer = format!(
        "SELECT REDUCED ?x (SUM(?n) / (COUNT(*) + 1) AS ?avg)
        (IF(COUNT(*) > 1, SUM(?n), MIN(?n)) AS ?choice) WHERE {{ {{ {inner} }} }}
        GROUP BY ?x HAVING (SUM(?n) > 0) (MAX(?next) < 10)
        ORDER BY DESC(COUNT(*)) ?avg LIMIT 1 OFFSET 3 VALUES ?x {{ 2 }}"
    );
    for text in [
        outer.clone(),
        "SELECT ?x { ?x ?p ?y } GROUP BY COUNT(*) ?x".to_owned(),
        "SELECT (COUNT(EXISTS { FILTER(SUM(?x) > 0) }) AS ?v) WHERE {}".to_owned(),
        "SELECT (1 AS ?v) WHERE { ?s ?p ?o FILTER(COUNT(*) > 0) }".to_owned(),
        "SELECT (1 AS ?v) WHERE { ?s ?p ?o } GROUP BY (COUNT(*) + 1 AS ?k)".to_owned(),
        format!("ASK {{ {outer} }} LIMIT 3"),
        format!("CONSTRUCT {{ ?x <urn:p> ?avg }} {{ {outer} }} ORDER BY ?avg"),
        format!("DESCRIBE ?x {{ {outer} }} OFFSET 3"),
        format!("SELECT (EXISTS {{ {outer} }} AS ?exists) WHERE {{}}"),
        "SELECT (GROUP_CONCAT(DISTINCT STR(?s); SEPARATOR='|') AS ?slist)
         WHERE { ?s ?p ?o } HAVING (COUNT(*) > 0) ORDER BY MAX(?o)"
            .to_owned(),
    ] {
        check_query(text.parse().unwrap(), &text);
    }
    let text = format!(
        "DELETE {{ ?x <urn:avg> ?a }} INSERT {{ ?x <urn:avg> ?avg }}
        WHERE {{ {{ {outer} }} OPTIONAL {{ ?x <urn:avg> ?a }} }}"
    );
    check_update(text.parse().unwrap(), &text);
}

#[test]
fn calls_in_where_keep_their_first_use_order() {
    // This parser accepts aggregates in graph patterns at SELECT level.
    // Hoisting FILTER to the end can reverse the Group's binding list.
    let run = ["?s"; 62].join(" && ");
    let text = format!("SELECT (COUNT(*) AS ?n) {{ FILTER(({run}) && {run}) }}");
    check_query(text.parse().unwrap(), &text);
    for body in [
        "FILTER(COUNT(*)>2) BIND(SUM(?o) AS ?k)",
        "BIND(SUM(?o) AS ?k) FILTER(COUNT(*)>2)",
        "BIND(MIN(?o) AS ?a) FILTER(COUNT(*)>2) BIND(SUM(?o) AS ?k)",
        "FILTER(MIN(?o)>2) BIND(COUNT(*) AS ?k) FILTER(SUM(?o)>1)",
        "FILTER(MIN(?o)>2) OPTIONAL { ?s ?t ?v FILTER(COUNT(*)>1) }",
        "FILTER(AVG(?o)+MIN(?o)>0) BIND(MIN(?o) AS ?a)",
        "BIND(AVG(?o)+MIN(?o) AS ?a) FILTER(MIN(?o)>0)",
        "FILTER(AVG(?o)+MIN(?o)>0) BIND(MIN(?o)+AVG(?o) AS ?a)",
        "FILTER(AVG(?o)+MIN(?o)>0) GRAPH ?g { BIND(MIN(?o) AS ?a) }",
        "GRAPH ?g { BIND(AVG(?o) AS ?a) BIND(SUM(?o) AS ?b) BIND(MAX(?o) AS ?c) } FILTER(SUM(?o) > 1)",
        "GRAPH ?g { BIND(AVG(?o) AS ?a) BIND(SUM(?o) AS ?b) FILTER(MAX(?o) > 3) } FILTER(SUM(?o) > 1)",
        "GRAPH ?g { FILTER(AVG(?o)>1) BIND(SUM(?o) AS ?b) BIND(MAX(?o) AS ?c) } FILTER(SUM(?o) > 1)",
        "FILTER(MIN(?o)>2) GRAPH ?g { BIND(SUM(?o) AS ?k) }",
        "FILTER(MIN(?o)>2) { BIND(SUM(?o) AS ?k) } UNION { BIND(AVG(?o) AS ?b) }",
        "FILTER(MIN(?o)>2) GRAPH ?g { VALUES ?w { 2 } LATERAL { BIND(SUM(?o) AS ?k) } }",
        "FILTER(EXISTS { FILTER(MIN(?o)>2) }) BIND(SUM(?o) AS ?k)",
        "FILTER(COUNT(DISTINCT *)>1) BIND(SUM(?o) AS ?k)",
    ] {
        let text = format!("SELECT ?s {{ ?s ?p ?o {body} }} GROUP BY ?s");
        check_query(text.parse().unwrap(), &text);
    }
}

#[test]
fn grouped_describe_iri_gets_a_fresh_binding() {
    // A grouped DESCRIBE can spell constant targets only as IRIs. Match
    // just the fresh Extend target and its projected column by position.
    let text = "DESCRIBE <urn:target> ?s WHERE { ?s ?p ?o } GROUP BY ?s";
    let mut original = text.parse::<Query>().unwrap();
    let mut reparsed = original.to_string().parse::<Query>().unwrap();
    for q in [&mut original, &mut reparsed] {
        let Query::Describe {
            pattern: G::Project { inner, variables },
            ..
        } = q
        else {
            panic!()
        };
        let G::Extend {
            variable,
            expression: E::NamedNode(iri),
            ..
        } = inner.as_mut()
        else {
            panic!()
        };
        assert_eq!(iri.as_str(), "urn:target");
        assert_eq!(variables[0], *variable);
        assert_ne!(variables[1], *variable);
        *variable = Variable::new_unchecked("#target");
        variables[0] = variable.clone();
    }
    assert_eq!(reparsed, original);
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("rq" | "ru")) {
            files.push(path);
        }
    }
}

#[test]
fn w3c_sparql_roundtrip() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/w3c/rdf-tests/sparql");
    if !root.is_dir() {
        eprintln!("W3C test data absent (run scripts/fetch-conformance.sh)");
        return;
    }
    let mut files = Vec::new();
    collect(&root.canonicalize().unwrap(), &mut files);
    files.sort();
    let (mut queries, mut updates) = (0, 0);
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap();
        let source = file_iri(path);
        let parser = SparqlParser::new().with_base_iri(&source).unwrap();
        if let Ok(query) = parser.clone().parse_query(&text) {
            queries += 1;
            check_query(query, &source);
        } else if let Ok(update) = parser.parse_update(&text) {
            updates += 1;
            check_update(update, &source);
        }
    }
    eprintln!(
        "{} files, {queries} accepted queries, {updates} accepted updates",
        files.len()
    );
    assert!(
        queries > 0 && updates > 0,
        "empty W3C query or update corpus"
    );
}
