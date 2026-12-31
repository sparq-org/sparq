//! Every join tree gives the solutions of the plain definition, whichever way its joins run.
use super::*;
use crate::dp::JoinTree::{self, Join, Leaf};
use crate::{QueryBudget, QueryFailure};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        (self.0 >> 33) as usize % n
    }
}

/// Predicates from one triple to a thousand, with some keys much more common than others.
fn random_graph(rng: &mut Rng) -> String {
    use std::fmt::Write;
    let mut nt = String::new();
    for (p, size) in [1, 6, 40, 150, 900].into_iter().enumerate() {
        for _ in 0..size {
            let node = |rng: &mut Rng| match rng.below(4) {
                0 => rng.below(4),
                _ => rng.below(300),
            };
            let (s, o) = (node(rng), node(rng));
            writeln!(nt, "<urn:n{s}> <urn:p{p}> <urn:n{o}> .").unwrap();
            if rng.below(3) == 0 {
                let value = rng.below(20);
                writeln!(nt, "<urn:n{s}> <urn:p{p}> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#integer> .").unwrap();
            }
        }
    }
    nt
}

/// A connected pattern list: each pattern takes a variable of an earlier one.
fn random_bgp(rng: &mut Rng) -> String {
    let mut vars = vec!["?v0".to_string()];
    let mut body = Vec::new();
    for i in 0..2 + rng.below(3) {
        let shared = vars[rng.below(vars.len())].clone();
        let other = match rng.below(8) {
            0 => format!("<urn:n{}>", rng.below(4)),
            1 => vars[rng.below(vars.len())].clone(),
            _ => format!("?v{}", i + 1),
        };
        let predicate = match rng.below(12) {
            0 => format!("?p{i}"),
            _ => format!("<urn:p{}>", rng.below(5)),
        };
        body.push(if rng.below(2) == 0 {
            format!("{shared} {predicate} {other}")
        } else {
            format!("{other} {predicate} {shared}")
        });
        vars.push(shared);
        vars.push(if other.starts_with('?') {
            other
        } else {
            "?v0".into()
        });
    }
    body.join(" . ")
}

/// Joins random neighbours until one tree is left.
fn random_tree(rng: &mut Rng, prepared: &[Prepared]) -> Option<JoinTree> {
    let mut parts: Vec<_> = (0..prepared.len()).map(Leaf).collect();
    while parts.len() > 1 {
        let left = parts.swap_remove(rng.below(parts.len()));
        let near = tree_vars(prepared, &left);
        let neighbours: Vec<_> = (0..parts.len())
            .filter(|&i| {
                tree_vars(prepared, &parts[i])
                    .iter()
                    .any(|v| near.contains(v))
            })
            .collect();
        if neighbours.is_empty() {
            return None;
        }
        let right = parts.swap_remove(neighbours[rng.below(neighbours.len())]);
        parts.push(Join(Box::new(left), Box::new(right)));
    }
    parts.pop()
}

/// Matches pattern after pattern against all triples. `None` above `cap` solutions.
fn solutions(
    g: &Graph,
    triples: &[[Id; 3]],
    prepared: &[Prepared],
    filters: &[Option<(usize, ScanCmp)>],
    vars: &[Variable],
    cap: usize,
) -> Option<Vec<Vec<Id>>> {
    let mut rows = vec![vec![NO_ID; vars.len()]];
    for (p, filter) in prepared.iter().zip(filters) {
        let slot = |v: &Variable| vars.iter().position(|w| w == v).unwrap();
        let slots = p.pos_vars.each_ref().map(|v| v.as_ref().map(slot));
        let agrees = |row: &[Id], t: &[Id; 3], open: bool| {
            let fits = |id, term| id == term || (open && id == NO_ID);
            (0..3).all(|i| slots[i].is_none_or(|k| fits(row[k], t[i])))
        };
        let matches: Vec<_> = triples
            .iter()
            .filter(|t| (0..3).all(|i| p.id_pat[i].is_none_or(|id| id == t[i])))
            .filter(|t| filter.is_none_or(|(i, cmp)| cmp.test_id(g, t[i])))
            .collect();
        let mut next = Vec::new();
        for row in &rows {
            for t in matches.iter().filter(|t| agrees(row, t, true)) {
                let mut row = row.clone();
                for i in 0..3 {
                    if let Some(k) = slots[i] {
                        row[k] = t[i];
                    }
                }
                if agrees(&row, t, false) {
                    next.push(row);
                }
            }
            if next.len() > cap {
                return None;
            }
        }
        rows = next;
    }
    Some(rows)
}

fn sorted(rows: impl Iterator<Item = Vec<Id>>) -> Vec<Vec<Id>> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_unstable();
    rows
}

fn columns(out: &Bindings, vars: &[Variable]) -> Vec<Vec<Id>> {
    if out.rows.is_empty() {
        return Vec::new();
    }
    let cols: Vec<_> = vars
        .iter()
        .map(|v| out.col(v).expect("a needed column"))
        .collect();
    sorted(
        out.rows
            .iter()
            .map(|r| cols.iter().map(|&c| r[c]).collect()),
    )
}

#[test]
fn an_empty_side_skips_the_other() {
    let nt = "<urn:a> <urn:p> <urn:b> . <urn:c> <urn:q> <urn:d> . <urn:c> <urn:r> <urn:e> .";
    let g = Graph::load_str(nt, "turtle").unwrap();
    let patterns = wcoj_tests::bgp(
        "SELECT * { ?x <urn:p> ?y . ?y <urn:q> ?z . ?x <urn:r> ?v . ?v <urn:r> ?w }",
    );
    let prepared = prepare_bgp(&g, &patterns).unwrap();
    let pair = |a, b| Box::new(Join(Box::new(Leaf(a)), Box::new(Leaf(b))));
    wcoj_tests::BINDING_SCANS.take();
    let out = eval_join_tree(&g, &prepared, &Join(pair(0, 1), pair(2, 3)), &[], None);
    assert!(out.rows.is_empty());
    assert_eq!(out.vars.len(), 5);
    assert_eq!(wcoj_tests::BINDING_SCANS.take(), 2);
}

#[test]
fn every_tree_matches_the_definition() {
    let live = QueryBudget::cancelled_by(Default::default());
    let mut checked = [0; 3];
    for seed in 0..24 {
        let mut rng = Rng(seed * 7919 + 1);
        let base = Graph::load_str(&random_graph(&mut rng), "nt").unwrap();
        let mut pending = base.fork();
        let (added, removed) = (random_graph(&mut rng), random_graph(&mut rng));
        let part = |nt: &str| {
            nt.lines()
                .step_by(20)
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        };
        pending
            .apply_delta_nquads(&part(&added), &part(&removed))
            .unwrap();
        for g in [base.fork(), pending, base.into_compressed()] {
            let triples: Vec<_> = g.iter_ids().collect();
            for _ in 0..40 {
                let body = random_bgp(&mut rng);
                let patterns = wcoj_tests::bgp(&format!("SELECT * {{ {body} }}"));
                let prepared = prepare_bgp(&g, &patterns).unwrap();
                if prepared.iter().any(|p| p.unsatisfiable) {
                    continue;
                }
                let Some(tree) = random_tree(&mut rng, &prepared) else {
                    continue;
                };
                let filters: Vec<_> = prepared
                    .iter()
                    .map(|p| {
                        let numbers = p.pos_vars[2].is_some() && rng.below(6) == 0;
                        numbers.then(|| (2, ScanCmp::Num(NumCmp::Gt(rng.below(12) as f64))))
                    })
                    .collect();
                let all = collect_vars(&patterns);
                let Some(rows) = solutions(&g, &triples, &prepared, &filters, &all, 1000) else {
                    continue;
                };
                let mut vars = all.clone();
                let projected = rng.below(3) > 0;
                if projected {
                    while vars.len() > 1 && (vars.len() > 4 || rng.below(2) == 0) {
                        vars.swap_remove(rng.below(vars.len()));
                    }
                }
                let kept: Vec<_> = (0..all.len()).filter(|&i| vars.contains(&all[i])).collect();
                vars = kept.iter().map(|&i| all[i].clone()).collect();
                let expected = sorted(rows.iter().map(|r| kept.iter().map(|&i| r[i]).collect()));
                let projection = projected.then_some(vars.as_slice());
                let context = format!("seed {seed}: {body}, {tree:?}, {projection:?}");
                let run = || eval_join_tree(&g, &prepared, &tree, &filters, projection);
                let check = |out: Bindings| {
                    if let Some(col) = out.sorted_by.as_ref().map(|v| out.col(v).unwrap()) {
                        assert!(out.rows.is_sorted_by_key(|r| r[col]), "{context}");
                    }
                    assert!(columns(&out, &vars) == expected, "{context}");
                };
                check(run());
                check(budget::with_budget(&live, run));
                let roomy = QueryBudget {
                    max_rows: Some(1 << 24),
                    ..Default::default()
                };
                check(limits_tests::first_attempt(&roomy, run).0);
                checked[0] += usize::from(!expected.is_empty());
                // A limit fails, or it changes nothing.
                let tight = QueryBudget {
                    max_rows: Some(1 + rng.below(2000)),
                    ..Default::default()
                };
                match limits_tests::first_attempt(&tight, run) {
                    (out, None) => {
                        check(out);
                        checked[1] += 1;
                    }
                    (_, Some(QueryFailure::Budget(_))) => checked[2] += 1,
                    (_, error) => panic!("{error:?} {context}"),
                }
            }
        }
    }
    assert!(checked.iter().all(|&n| n > 100), "{checked:?}");
}
