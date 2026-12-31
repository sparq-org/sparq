//! Command line, native cross-checks and the deterministic seed loop.

use sparq_core::Graph;
use sparq_difftest::answer::Answer;
use sparq_difftest::multiset::rdf_multiset_equal;
use sparq_difftest::{parse_results_json, QueryResults};

use super::jena::Jena;
use super::oracle::{Oracle, OracleError, Oxigraph};
use super::review::DivergenceAllowlist;
use super::summary::Summary;
use super::triage::{assess, Verdict};
use super::{generate, sparq_answer, Case, CATEGORIES};

impl Case {
    /// Wrap the selected storage after conversion, so even the triple-only
    /// spill path supplies the same single graph to the named dataset.
    pub(super) fn dataset(&self, graph: Graph) -> Result<Graph, String> {
        let Some(iri) = self.named else {
            return Ok(graph);
        };
        let name = oxrdf::NamedNode::new(iri).map_err(|e| e.to_string())?;
        // Directory-backed graphs can be attached through their in-memory views.
        let contents = if graph.is_directory_backed() {
            graph.fork()
        } else {
            graph
        };
        let mut dataset = Graph::new();
        dataset.add_named(name.into(), contents)?;
        Ok(dataset)
    }
}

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
        let case = generate(seed, category);
        if let Some(detail) = evaluate(seed, &case, &allow, &mut oracles, &mut summary) {
            let scope = case.named.unwrap_or("default");
            let mut reference = case
                .oxigraph
                .as_ref()
                .map(|q| format!("--- Oxigraph query ---\n{q}\n"))
                .unwrap_or_default();
            if oracles.len() > 1 {
                if let Some(q) = &case.jena {
                    reference.push_str(&format!("--- Jena query ---\n{q}\n"));
                }
            }
            let repro = format!(
                "seed={seed} category={category} graph={scope}\n--- query ---\n{}\n{reference}--- graph ---\n{}\n--- comparison ---\n{detail}",
                case.query, case.data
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
    case: &Case,
    allow: &DivergenceAllowlist,
    oracles: &mut [Box<dyn Oracle>],
    summary: &mut Summary,
) -> Option<String> {
    let data = case.data.as_str();
    let query = case.query.as_str();
    let mut errors = Vec::new();
    let mut answers = Vec::new();
    for oracle in oracles {
        let name = oracle.name();
        let answer = oracle.eval_case(case);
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
    let g = match Graph::load_str(data, "turtle").and_then(|g| case.dataset(storage(g))) {
        Ok(g) => g,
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
    // triple-term-free, so terms round-trip exactly).
    let g = if std::env::var("SPARQ_FUZZ_DICTSPILL").is_ok() {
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
