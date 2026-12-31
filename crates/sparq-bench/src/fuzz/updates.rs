//! Updates with random patterns (#8376), for `update-fuzz`.
//!
//! A sequence starts with data in the default graph and three named graphs. Most of the updates
//! after it have the random patterns of `patterns.rs` in their `WHERE`, and templates that use
//! its variables. A template can also have a variable that a solution leaves unbound or that has a
//! literal where only a node may stand. Such a statement is left out.
//!
//! Oxigraph 0.5 applies one solution after the other, so a later solution can delete what an
//! earlier one inserted. SPARQL 1.1 Update deletes first (§3.1.3). An operation with both
//! templates therefore comes with its parts, and `update_fuzz.rs` applies them to the solutions
//! that Oxigraph finds.

use super::{graphs, patterns, Rng};

const PREFIX: &str = "PREFIX ex: <http://ex/>\n";

/// One request.
pub(crate) struct Update {
    pub(crate) text: String,
    /// The parts of a `DELETE`/`INSERT` with a `WHERE`.
    pub(crate) parts: Option<DeleteInsert>,
}

/// The parts of `WITH … DELETE … INSERT … USING … WHERE …`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeleteInsert {
    pub(crate) with: Option<String>,
    pub(crate) delete: Vec<Statement>,
    pub(crate) insert: Vec<Statement>,
    /// `FROM` and `FROM NAMED` clauses, or nothing.
    pub(crate) dataset: String,
    pub(crate) body: String,
}

impl DeleteInsert {
    pub(crate) fn has_both(&self) -> bool {
        !self.delete.is_empty() && !self.insert.is_empty()
    }
}

/// A statement of a template: subject, predicate, object, and the graph if it names one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Statement {
    pub(crate) triple: [String; 3],
    pub(crate) graph: Option<String>,
}

/// `None` when this seed keeps one of the older sequences.
pub(crate) fn sequence(seed: u64) -> Option<Vec<Update>> {
    let mut rng = Rng(Rng::new(seed).next() ^ 0x8376);
    if !rng.chance(1, 3) {
        return None;
    }
    let mut updates = vec![plain(format!("INSERT DATA {{\n{}}}", data(&mut rng)))];
    let more = 2 + rng.below(4);
    for i in 0..more {
        updates.push(match rng.below(12) {
            0 => plain(copy(&mut rng)),
            1 => plain(delete_where(&mut rng)),
            // Later patterns would read the blank nodes, and `STR` of one has no defined value.
            _ => modify(&mut rng, i + 1 == more),
        });
    }
    Some(updates)
}

fn plain(operation: String) -> Update {
    Update {
        text: format!("{PREFIX}{operation}"),
        parts: None,
    }
}

fn pick<'s>(rng: &mut Rng, from: &[&'s str]) -> &'s str {
    from[rng.below(from.len() as u64) as usize]
}

/// Oxigraph stores numbers by value, so every integer is written in its canonical form.
fn data(rng: &mut Rng) -> String {
    let mut out = String::new();
    let nodes = 4 + rng.below(5);
    for i in 0..nodes {
        for _ in 0..rng.below(4) {
            out.push_str(&format!("ex:n{i} ex:p ex:n{} .\n", rng.below(nodes)));
        }
        if rng.chance(3, 4) {
            out.push_str(&format!("ex:n{i} ex:age {} .\n", 10 * rng.below(12)));
        }
        if rng.chance(1, 2) {
            out.push_str(&format!("ex:n{i} ex:name \"name{}\" .\n", rng.below(3)));
        }
        if rng.chance(1, 3) {
            out.push_str(&format!("ex:n{i} a ex:T .\n"));
        }
    }
    graphs::divide(&out, rng)
}

/// One of the operations on whole graphs, so that later patterns also read their result.
fn copy(rng: &mut Rng) -> String {
    let operation = pick(rng, &["COPY", "MOVE", "ADD"]);
    let mut target = || match rng.below(4) {
        0 => "DEFAULT".to_string(),
        n => format!("ex:g{}", n - 1),
    };
    format!("{operation} SILENT {} TO {}", target(), target())
}

/// The short form, in which the pattern is the template as well.
fn delete_where(rng: &mut Rng) -> String {
    let nodes = ["?x", "?y", "?z"].map(str::to_string);
    let vars: Vec<_> = nodes
        .into_iter()
        .chain(["?a".into(), "?n".into()])
        .collect();
    let mut statements = template(rng, &vars, false);
    for statement in &mut statements {
        if statement.graph.is_none() && rng.chance(1, 3) {
            statement.graph = Some("?g".into());
        }
    }
    format!("DELETE WHERE {{ {} }}", show(&statements))
}

fn modify(rng: &mut Rng, last: bool) -> Update {
    let blank = last && rng.chance(1, 2);
    // Every solution makes new blank nodes, and few triples have few solutions.
    let triples = if blank { 2 } else { 1 + rng.below(4) as u8 };
    let mut found = patterns::update_where(rng, triples);
    if blank && patterns::merges(&found.dataset) {
        found.dataset.clear();
    }
    let (deletes, inserts) = match rng.below(4) {
        _ if blank => (rng.chance(1, 3), true),
        0 => (true, false),
        1 => (false, true),
        _ => (true, true),
    };
    let mut some = |wanted, blank| match wanted {
        true => template(rng, &found.vars, blank),
        false => Vec::new(),
    };
    let (delete, insert) = (some(deletes, false), some(inserts, blank));
    let with = rng
        .chance(1, 4)
        .then(|| pick(rng, graphs::NAMES).to_string());
    let parts = DeleteInsert {
        with,
        delete,
        insert,
        dataset: found.dataset,
        body: found.body,
    };
    let mut text = PREFIX.to_string();
    if let Some(with) = &parts.with {
        text.push_str(&format!("WITH {with} "));
    }
    for (name, statements) in [("DELETE", &parts.delete), ("INSERT", &parts.insert)] {
        if !statements.is_empty() {
            text.push_str(&format!("{name} {{ {} }} ", show(statements)));
        }
    }
    text.push_str(&parts.dataset.replace("FROM", "USING"));
    text.push_str(&format!("WHERE {}", parts.body));
    Update {
        text,
        parts: Some(parts),
    }
}

/// One to three statements, mostly in the shape that the data has.
fn template(rng: &mut Rng, vars: &[String], blank: bool) -> Vec<Statement> {
    let mut statements = Vec::new();
    for _ in 0..1 + rng.below(3) {
        let subject = match rng.below(12) {
            0 if blank => "_:b0".to_string(),
            0 | 1 => format!("ex:n{}", rng.below(9)),
            2 => any(rng, vars),
            _ => like(rng, vars, &["?x", "?y", "?z"]),
        };
        let (predicate, object) = match rng.below(12) {
            0..=4 => ("ex:p".into(), like(rng, vars, &["?x", "?y", "?z"])),
            5 | 6 => ("ex:age".into(), like(rng, vars, &["?a", "?b"])),
            7 => ("ex:name".into(), like(rng, vars, &["?n"])),
            8 => ("a".into(), "ex:T".into()),
            9 => ("ex:q".into(), any(rng, vars)),
            10 => (any(rng, vars), any(rng, vars)),
            _ => {
                let number = 10 * rng.below(12);
                ("ex:age".into(), number.to_string())
            }
        };
        let object = match rng.below(3) {
            0 if blank => format!("_:b{}", rng.below(2)),
            _ => object,
        };
        let graph = match rng.below(12) {
            0..=2 => Some(pick(rng, graphs::NAMES).to_string()),
            3..=5 => Some("?g".to_string()),
            6 => Some(any(rng, vars)),
            _ => None,
        };
        statements.push(Statement {
            triple: [subject, predicate, object],
            graph,
        });
    }
    statements
}

/// One of the names, mostly one that a solution can bind.
fn like(rng: &mut Rng, vars: &[String], names: &[&str]) -> String {
    let known: Vec<_> = names
        .iter()
        .copied()
        .filter(|n| vars.iter().any(|v| v == n))
        .collect();
    if known.is_empty() || rng.chance(1, 8) {
        return pick(rng, names).to_string();
    }
    pick(rng, &known).to_string()
}

fn any(rng: &mut Rng, vars: &[String]) -> String {
    if vars.is_empty() {
        return "?x".into();
    }
    vars[rng.below(vars.len() as u64) as usize].clone()
}

fn show(statements: &[Statement]) -> String {
    let shown = statements.iter().map(|s| {
        let triple = s.triple.join(" ");
        match &s.graph {
            Some(graph) => format!("GRAPH {graph} {{ {triple} }}"),
            None => format!("{triple} ."),
        }
    });
    shown.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use oxigraph::sparql::SparqlEvaluator;

    use super::*;

    fn updates() -> impl Iterator<Item = Update> {
        (0..6_000).filter_map(sequence).flatten()
    }

    #[test]
    fn the_older_sequences_keep_two_thirds_of_the_seeds() {
        let new = (0..6_000).filter(|&seed| sequence(seed).is_some()).count();
        assert!((1_800..2_200).contains(&new), "{new}");
    }

    #[test]
    fn a_seed_always_gives_the_same_sequence() {
        let texts = |seed| -> Option<Vec<String>> {
            Some(sequence(seed)?.into_iter().map(|u| u.text).collect())
        };
        for seed in 0..200 {
            assert_eq!(texts(seed), texts(seed));
        }
    }

    #[test]
    fn every_update_is_valid() {
        for update in updates() {
            let parsed = SparqlEvaluator::new().parse_update(&update.text);
            assert!(parsed.is_ok(), "{}\n{:?}", update.text, parsed.err());
        }
    }

    #[test]
    fn the_sequences_have_every_shape() {
        let texts: Vec<_> = updates().map(|u| u.text).collect();
        for shape in [
            "WITH ex:g",
            "DELETE WHERE",
            "GRAPH ?g { ?",
            "_:b0 ex:",
            "USING ex:g",
            "USING NAMED ex:g",
            "COPY SILENT",
            "MOVE SILENT",
            "ADD SILENT",
            "OPTIONAL",
            "MINUS",
            "EXISTS",
            "UNION",
        ] {
            let found = texts.iter().filter(|text| text.contains(shape)).count();
            assert!(found >= 30, "{shape}: {found}");
        }
        let parts: Vec<_> = updates().filter_map(|u| u.parts).collect();
        let both = parts.iter().filter(|p| p.has_both()).count();
        assert!(both > 1_000 && parts.len() - both > 1_000, "{both}");
    }

    #[test]
    fn blank_nodes_only_come_with_the_last_update() {
        for updates in (0..6_000).filter_map(sequence) {
            for update in &updates[..updates.len() - 1] {
                assert!(!update.text.contains("_:b"), "{}", update.text);
            }
        }
    }
}
