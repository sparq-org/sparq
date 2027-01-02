//! Command line, native cross-checks and the deterministic seed loop.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use sparq_core::Graph;
use sparq_difftest::answer::{Answer, Table};
use sparq_difftest::multiset::rdf_multiset_equal;
use sparq_difftest::{parse_results_json, QueryResults};

use super::jena::{fold, Jena};
use super::oracle::{Oracle, OracleError, Oxigraph};
use super::review::DivergenceAllowlist;
use super::summary::Summary;
use super::triage::{assess, compare, Verdict};
use super::{case, graphs, neutral_triple, query_form, sparq_answer, Form, CATEGORIES};

pub(crate) fn run(args: &[String]) -> Result<bool, String> {
    let mut jena = false;
    let mut positional = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--jena" if !jena => jena = true,
            flag if flag.starts_with('-') => {
                return Err(format!("unknown or repeated fuzz option {flag:?}"))
            }
            value => positional.push(value),
        }
    }
    if positional.len() > 3 {
        return Err("usage: sparq-bench fuzz [seed_start] [count] [category] [--jena]".into());
    }
    let number = |i, default| -> Result<u64, String> {
        positional.get(i).map_or(Ok(default), |arg: &&str| {
            arg.parse()
                .map_err(|_| format!("invalid seed or count {arg:?}"))
        })
    };
    let start = number(0, 0)?;
    let count = number(1, 1000)?;
    let end = start
        .checked_add(count)
        .ok_or("seed window overflows u64")?;
    let category = positional.get(2).copied().unwrap_or("all");
    if category != "all" && !CATEGORIES.contains(&category) {
        return Err(format!(
            "unknown fuzz category {category:?} — known: all, {}",
            CATEGORIES.join(", ")
        ));
    }
    let allow = DivergenceAllowlist::load()?;
    let mut oracles: Vec<Box<dyn Oracle>> = vec![Box::new(Oxigraph)];
    if jena {
        oracles.push(Box::new(Jena::new()?));
    }
    println!(
        "divergence allowlist ({}): {}",
        allow.source,
        allow.ids().join(", ")
    );
    let mut summary = Summary::default();
    let mut first = None;
    let mut completed = start;
    for seed in start..end {
        let (data, query) = case(seed, category);
        if let Some(detail) = evaluate(seed, &data, &query, &allow, &mut oracles, &mut summary) {
            let repro = format!(
                "seed={seed} category={category}\n--- query ---\n{query}\n--- graph ---\n{data}\n--- comparison ---\n{detail}"
            );
            if first.is_none() {
                first = Some(repro);
            } else {
                eprintln!("FAILING CASE:\n{repro}");
            }
        }
        completed = seed + 1;
        if oracles.iter().any(|o| o.exhausted()) {
            eprintln!("ERROR: oracle restart limit reached after seed {seed}");
            break;
        }
    }
    println!("{}", summary.line(category, start, completed));
    if let Some(repro) = first {
        println!("\nFIRST FAILING CASE:\n{repro}");
    }
    if summary.failed() || completed != end {
        return Ok(false);
    }
    // A one-seed replay can legitimately test only an arbitrary window.
    if count > 0 && summary.checked == 0 {
        println!(
            "ERROR: fuzz[{category}] checked 0 of {count} seeds — the differential was VACUOUS"
        );
        return Ok(false);
    }
    if summary.checked >= 20 && summary.value_compared() == 0 {
        println!(
            "ERROR: fuzz[{category}] compared {} CARDINALITIES and zero VALUES — \
             the value-level differential was VACUOUS",
            summary.checked
        );
        return Ok(false);
    }
    Ok(true)
}

fn evaluate(
    seed: u64,
    data: &str,
    query: &str,
    allow: &DivergenceAllowlist,
    oracles: &mut [Box<dyn Oracle>],
    summary: &mut Summary,
) -> Option<String> {
    let mut errors = Vec::new();
    let mut answers = Vec::new();
    for oracle in oracles {
        let name = oracle.name();
        let answer = oracle.eval(data, query);
        summary.observe(name, &answer);
        if let Err(OracleError::Failed(reason)) = &answer {
            eprintln!("ENGINE-FAILURE seed={seed} oracle={name}");
            errors.push(format!("oracle failure ({name}): {reason}"));
        }
        answers.push((name, answer));
    }
    let failed = !errors.is_empty();
    if failed {
        summary.oracle_failure += 1;
    }
    let g = match graphs::load(data) {
        Ok(g) => storage(g),
        Err(e) => {
            summary.mismatch();
            eprintln!("MISMATCH seed={seed}");
            return Some(format!("sparq load error: {e}\n{answers:?}"));
        }
    };
    let sparq = match sparq_answer(&g, query) {
        Ok(a) => a,
        Err(e) => {
            if failed {
                return Some(format!("sparq declined: {e}\n{answers:?}"));
            }
            summary.unsupported += 1;
            return None;
        }
    };
    let references: Vec<_> = answers
        .iter()
        .filter_map(|(name, reply)| reply.as_ref().ok().map(|answer| (*name, answer)))
        .collect();
    let (pairs, verdict) = assess(allow, data, query, &sparq, &references);
    if pairs.split() {
        summary.oracle_split += 1;
    }
    summary.record(&verdict, references.len(), failed);
    match &verdict {
        Verdict::SparqMismatch => errors.push("sparq mismatch".into()),
        Verdict::Reviewed(r) if !r.correct => {
            errors.push(format!("sparq mismatch against reviewed {}", r.class.id()));
        }
        Verdict::UnreviewedSplit => {
            eprintln!("UNREVIEWED-SPLIT seed={seed}");
            errors.push("unreviewed oracle split".into());
        }
        Verdict::TriageIso(why) => eprintln!("TRIAGE-ISO seed={seed} {why}"),
        _ => {}
    }
    if let Answer::Solutions(t) = &sparq {
        if let Err(reason) = check_json(&g, query) {
            summary.full_mismatch += 1;
            errors.push(reason);
        }
        if let Err(reason) = check_window(&g, query, t) {
            summary.full_mismatch += 1;
            errors.push(reason);
        }
        if let Ok(c) = sparq_engine::count(&g, query) {
            if c != t.rows.len() {
                summary.count_mismatch += 1;
                errors.push(format!(
                    "sparq count()={c} != query().len()={}",
                    t.rows.len()
                ));
            }
        }
    }
    let served = served_answer(&g, query).and_then(|answer| {
        if let Answer::Solutions(t) = &answer {
            check_window(&g, query, t)?;
        }
        compare(&sparq, &answer, query)
    });
    if let Err(reason) = served {
        summary.full_mismatch += 1;
        errors.push(format!("sparq differs with a deadline: {reason}"));
    }
    if errors.is_empty() {
        return None;
    }
    if !failed && !matches!(verdict, Verdict::UnreviewedSplit) {
        eprintln!("MISMATCH seed={seed}");
    }
    let mut detail = format!(
        "{}\n{pairs:?}\n--- answers ---\nsparq: {sparq:?}",
        errors.join("\n")
    );
    for (name, result) in &answers {
        detail.push_str(&format!("\n{name}: {result:?}"));
    }
    Some(detail)
}

/// The answer in the way of `sparq-server`: with a deadline, for which the engine takes other
/// paths, and as a stream of JSON.
fn served_answer(g: &Graph, query: &str) -> Result<Answer, String> {
    let budget = sparq_engine::QueryBudget {
        deadline: Some(Instant::now() + Duration::from_secs(600)),
        ..Default::default()
    };
    if query_form(query) == Form::Graph {
        let triples = sparq_engine::construct_or_describe_with_budget(g, query, &budget)?;
        return Ok(Answer::Graph(triples.iter().map(neutral_triple).collect()));
    }
    let mut json = String::new();
    sparq_engine::query_json_stream_with_budget(g, query, &budget, |chunk| {
        json.push_str(&chunk);
        ControlFlow::Continue(())
    })?;
    match parse_results_json(&json).map_err(|e| e.to_string())? {
        QueryResults::Boolean(answer) => Ok(Answer::Boolean(answer)),
        QueryResults::Solutions {
            vars,
            mut solutions,
        } => {
            let terms = solutions.iter_mut().flat_map(|row| row.values_mut());
            terms.for_each(fold);
            Ok(Answer::Solutions(Table {
                vars,
                rows: solutions,
            }))
        }
    }
}

/// A window without an order may have any rows, so the references only confirm their number.
/// But each row has to be one of the whole answer.
fn check_window(g: &Graph, query: &str, window: &Table) -> Result<(), String> {
    let Some((whole, _)) = query.rsplit_once(" LIMIT ") else {
        return Ok(());
    };
    if query.contains("ORDER BY") {
        return Ok(());
    }
    let Answer::Solutions(whole) = sparq_answer(g, whole)? else {
        return Err("a window of an answer without rows".into());
    };
    let mut left: HashMap<_, usize> = HashMap::new();
    for row in &whole.rows {
        *left.entry(format!("{row:?}")).or_default() += 1;
    }
    for row in &window.rows {
        match left.get_mut(&format!("{row:?}")) {
            Some(n) if *n > 0 => *n -= 1,
            _ => return Err(format!("the whole answer has no such row: {row:?}")),
        }
    }
    Ok(())
}

fn check_json(g: &Graph, query: &str) -> Result<(), String> {
    let Ok(streamed) = sparq_engine::query_json(g, query) else {
        return Ok(());
    };
    let materialized = sparq_engine::json::to_sparql_json(&sparq_engine::query(g, query)?);
    let bindings = |s: &str| match parse_results_json(s).map_err(|e| e.to_string())? {
        QueryResults::Solutions { solutions, .. } => Ok(solutions),
        _ => Err("expected SELECT JSON".to_string()),
    };
    if !rdf_multiset_equal(&bindings(&streamed)?, &bindings(&materialized)?) {
        return Err("query_json bindings multiset != to_sparql_json(query())".into());
    }
    Ok(())
}

fn storage(g: Graph) -> Graph {
    // With SPARQ_FUZZ_COMPRESS=1, validate the BLOCK-COMPRESSED store end-to-end:
    // identical results to Oxigraph prove the compressed scan path is correct.
    let g = if std::env::var("SPARQ_FUZZ_COMPRESS").is_ok() {
        g.into_compressed()
    } else {
        g
    };
    // With SPARQ_FUZZ_MMAP=1, save the graph and reopen it MEMORY-MAPPED (perms +
    // numeric cache + the mmap dictionary) — validates the out-of-core read paths
    // (mmap'd term lookup + materialisation) against Oxigraph. One reused temp dir,
    // overwritten each seed (the prior `g2` has dropped, releasing its mmaps).
    let g = if std::env::var("SPARQ_FUZZ_MMAP").is_ok() {
        let dir = std::env::temp_dir().join(format!("sparq_fuzz_mmap_{}", std::process::id()));
        g.save(&dir).expect("save");
        sparq_core::Graph::open(&dir).expect("open")
    } else {
        g
    };
    // With SPARQ_FUZZ_DICTSPILL=1, REBUILD the store through the spilled-dictionary
    // external build (`dict-spill`) with a TINY budget — constant dedup-cache epoch
    // clears and many-run external sorts on every case — and reopen it memory-mapped.
    // Agreement with Oxigraph over thousands of cases validates the spilled id
    // assignment + streamed dictionary end-to-end. The parsed graph is re-serialized
    // to N-Triples (the only format the spill path accepts; the generated Turtle is
    // triple-term-free, so terms round-trip exactly). That format has no named graphs, so
    // a dataset with any stays as it is.
    let g = if std::env::var("SPARQ_FUZZ_DICTSPILL").is_ok() && g.named().is_empty() {
        let scan = g.store().scan(&[None, None, None]);
        let mut nt = String::new();
        for r in scan.rows.iter() {
            let spo = scan.to_spo(r);
            nt.push_str(&format!(
                "{} {} {} .\n",
                g.dict().term(spo[0]),
                g.dict().term(spo[1]),
                g.dict().term(spo[2])
            ));
        }
        let dir = std::env::temp_dir().join(format!("sparq_fuzz_dsp_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let cfg = sparq_core::dictspill::SpillConfig {
            mem_budget: 1,
            disk_floor: 0,
        };
        sparq_core::Graph::build_external_spill(nt.as_bytes(), "ntriples", &dir, 64, &cfg)
            .expect("dict-spill build");
        sparq_core::Graph::open(&dir).expect("open")
    } else {
        g
    };
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_the_server_is_read_in_every_form() {
        let g = graphs::load(
            "@prefix ex: <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
             ex:a ex:p ex:b , \"7\"^^xsd:int , \"x\"@en . ex:b ex:p ex:a .",
        )
        .unwrap();
        for query in [
            "SELECT * WHERE { ?s ?p ?o }",
            "SELECT ?o ?none WHERE { ?s ?p ?o } ORDER BY ?o LIMIT 2",
            "SELECT (STRLANGDIR(\"a\", \"en\", \"rtl\") AS ?x) WHERE { }",
            "ASK { ?s ?p ?o }",
            "ASK { ?s ?s ?o }",
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "DESCRIBE <http://ex/a>",
        ] {
            let plain = sparq_answer(&g, query).unwrap();
            let served = served_answer(&g, query).unwrap();
            compare(&plain, &served, query).unwrap();
        }
    }

    #[test]
    fn a_window_only_has_rows_of_the_whole_answer() {
        let g = graphs::load("<a:a> <a:p> 1 , 2 , 3 .").unwrap();
        let query = "SELECT ?o WHERE { ?s ?p ?o } LIMIT 2 OFFSET 1";
        let Answer::Solutions(mut window) = sparq_answer(&g, query).unwrap() else {
            panic!("no rows");
        };
        assert_eq!(window.rows.len(), 2);
        check_window(&g, query, &window).unwrap();
        window.rows[1] = window.rows[0].clone();
        check_window(&g, query, &window).unwrap_err();
        check_window(&g, &query.replace("LIMIT", "ORDER BY ?o LIMIT"), &window).unwrap();
    }
}
