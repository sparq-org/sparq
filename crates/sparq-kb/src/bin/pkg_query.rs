//! `pkg-query` — one command to **introspect → ground → ask** over the ingested PKG.
//!
//! sq-2m6zm.3 (epic sq-2m6zm); design record
//! `research/dogfooding-sparq-knowledge-graph.md` §6 (PR #1063). 🤖 SPARQ agent —
//! dogfooding sparq as a project knowledge graph. Written while Fable unavailable; flag
//! for re-review when Fable returns.
//!
//! Loads the PKG ontology (`pkg.ttl`) + the ingested instances (`pkg-instances.ttl`)
//! into a sparq store and runs either a **named canned query** (`--query <name>`) or a
//! **raw SPARQL string** (`--sparql '<select …>'`), printing the engine's exact result
//! rows. The point of the tool is to let an agent pay tokens proportional to the
//! *answer*, not to the source document. Whether that actually saves tokens is
//! **measured by sq-2m6zm.4**, not claimed here.
//!
//! ## Usage
//!
//! ```text
//! # list the canned introspect/ground queries:
//! cargo run -p sparq-kb --features query --bin pkg-query -- --list
//!
//! # INTROSPECT — what classes/properties can I ask about?
//! cargo run -p sparq-kb --features query --bin pkg-query -- --query schema-classes
//!
//! # GROUND+ASK — a canned query (some take an argument):
//! cargo run -p sparq-kb --features query --bin pkg-query -- \
//!     --query findings-about --arg https://sparq.dev/ns/pkg/kb#topic-merge-discipline
//!
//! # ASK — a raw SPARQL SELECT:
//! cargo run -p sparq-kb --features query --bin pkg-query -- \
//!     --sparql 'PREFIX pkg: <https://sparq.dev/ns/pkg#> SELECT (COUNT(*) AS ?n) WHERE { ?s a pkg:Task }'
//!
//! # CITE — every Finding with its source as a rendered `[source: …]` citation:
//! cargo run -p sparq-kb --features query --bin pkg-query -- --citations
//!
//! # questions about the current tree need its graph, which takes seconds to make:
//! python3 crates/sparq-kb/ingest/ingest_pkg.py --tree
//! cargo run -p sparq-kb --features query --bin pkg-query -- \
//!     --query crate-dependents --arg sparq-shacl
//!
//! # optionally materialise the RDFS/OWL-RL closure first (needs --features close):
//! cargo run -p sparq-kb --features close --bin pkg-query -- --close owl-rl --query task-blocks --arg sq-8thu
//!
//! # load extra graph(s) — e.g. a foundational-ontology overlay — alongside the PKG
//! # before (optionally) closing + querying (repeatable; the FO-KM benchmark seam,
//! # epic sq-mztg8 Metric 1):
//! cargo run -p sparq-kb --features close --bin pkg-query -- \
//!     --extra-graph bench/fo-km/overlays/gufo.ttl --close owl-rl \
//!     --sparql 'PREFIX gufo: <http://purl.org/nemo/gufo#> SELECT (COUNT(*) AS ?n) WHERE { ?x a gufo:Event }'
//! ```

use oxrdf::Term;
use sparq_core::Graph;
use sparq_engine::QueryResult;
use sparq_kb::query::citations::render_citations;
use sparq_kb::query::{ask_pkg, canned, load_pkg_with_tree, nl_tool, tree};
use std::path::PathBuf;

fn usage() -> &'static str {
    "\
pkg-query — introspect → ground → ask over the ingested PKG (sq-2m6zm.3, sq-ve5dy)

USAGE:
  pkg-query --list
  pkg-query --query <name> [--arg <value>] [--tree <path> | --no-tree] [--extra-graph <path>]… [--close rdfs|owl-rl] [--sparql-only] [--json]
  pkg-query --sparql '<SPARQL SELECT/ASK>' [--tree <path> | --no-tree] [--extra-graph <path>]… [--close rdfs|owl-rl] [--json]
  pkg-query --citations [--tree <path> | --no-tree] [--extra-graph <path>]… [--close rdfs|owl-rl] [--sparql-only]

OPTIONS:
  --list             list the canned introspect/ground queries and exit
  --query <name>     run a canned query by name (see --list)
  --arg <value>      argument for a parameterised canned query ({ARG} substitution)
  --sparql <query>   run a raw SPARQL SELECT/ASK string
  --citations        run finding-provenance and print each Finding with its source as a
                     [source: …] citation; the citation metrics go to stderr. Takes no
                     --query, --sparql, --arg or --json
  --tree <path>      the graph of the current tree: skills, research records, crates and
                     conformance floors (default: target/sparq-kb/tree.ttl). Make it with
                     python3 crates/sparq-kb/ingest/ingest_pkg.py --tree
  --no-tree          leave that graph out: only the committed part of the PKG
  --extra-graph <p>  load an extra Turtle file alongside the PKG before querying
                     (repeatable; e.g. an FO overlay — epic sq-mztg8 Metric 1).
                     Its triples participate in --close.
  --close <profile>  materialise RDFS or OWL-RL closure first (needs --features close)
  --sparql-only      print the executed SPARQL but do not run it (for verification)
  --json             emit the NL-tool envelope as JSON (answer + executed SPARQL +
                     resolved IRIs + grounding confidence) — the agent-flavor tool
                     output (sq-ve5dy)
  -h, --help         show this help
"
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("pkg-query: {msg}\n\n{}", usage());
            std::process::ExitCode::FAILURE
        }
    }
}

/// Consume the value following a flag at `args[*i]`, advancing `i` past it.
fn next<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn run(args: &[String]) -> Result<(), String> {
    let mut query_name: Option<&str> = None;
    let mut raw_sparql: Option<&str> = None;
    let mut arg: Option<&str> = None;
    let mut close: Option<&str> = None;
    let mut sparql_only = false;
    let mut json = false;
    let mut citations = false;
    let mut extra_paths: Vec<&str> = Vec::new();
    let mut tree_path: Option<&str> = None;
    let mut no_tree = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(());
            }
            "--list" => {
                list_canned();
                return Ok(());
            }
            "--query" => {
                query_name = Some(next(args, &mut i, "--query")?);
            }
            "--sparql" => {
                raw_sparql = Some(next(args, &mut i, "--sparql")?);
            }
            "--arg" => {
                arg = Some(next(args, &mut i, "--arg")?);
            }
            "--extra-graph" => {
                extra_paths.push(next(args, &mut i, "--extra-graph")?);
            }
            "--tree" => {
                tree_path = Some(next(args, &mut i, "--tree")?);
            }
            "--no-tree" => no_tree = true,
            "--close" => {
                close = Some(next(args, &mut i, "--close")?);
            }
            "--sparql-only" => sparql_only = true,
            "--json" => json = true,
            "--citations" => citations = true,
            other => return Err(format!("unknown argument `{other}`")),
        }
        i += 1;
    }

    if no_tree && tree_path.is_some() {
        return Err("pass either --tree or --no-tree, not both".into());
    }

    // --citations is a canned query with its own output. The query takes no argument and the
    // JSON envelope has no field for a citation, so refuse what would be ignored.
    if citations {
        let ignored = [
            ("--query", query_name.is_some()),
            ("--sparql", raw_sparql.is_some()),
            ("--arg", arg.is_some()),
            ("--json", json),
        ];
        if let Some((flag, _)) = ignored.iter().find(|(_, given)| *given) {
            return Err(format!("--citations cannot be combined with {flag}"));
        }
        query_name = Some(canned::FINDING_PROVENANCE.name);
    }

    // Resolve the SPARQL to run.
    let sparql: String = match (query_name, raw_sparql) {
        (Some(_), Some(_)) => return Err("pass either --query or --sparql, not both".into()),
        (None, None) => {
            return Err(
                "nothing to run — pass --query <name>, --sparql '<…>', --citations or --list"
                    .into(),
            )
        }
        (Some(name), None) => {
            let q = canned::by_name(name)
                .ok_or_else(|| format!("no canned query named `{name}` (try --list)"))?;
            q.render(arg)
        }
        (None, Some(s)) => s.to_string(),
    };

    // Surface the executed SPARQL (the design's "surface the executed SPARQL" rule).
    eprintln!(
        "--- executed SPARQL ---\n{}\n-----------------------",
        sparql.trim()
    );
    if sparql_only {
        return Ok(());
    }

    // Read any --extra-graph files (e.g. an FO overlay) into owned Turtle docs to load
    // alongside the PKG. Read once here so both the table and --json paths see the same
    // data; a missing/unreadable file is a hard error, not a silent skip.
    let extra_docs: Vec<String> = extra_paths
        .iter()
        .map(|p| {
            std::fs::read_to_string(p)
                .map_err(|e| format!("cannot read --extra-graph `{}`: {}", p, e))
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !extra_docs.is_empty() {
        eprintln!(
            "--- {} extra graph(s) loaded: {} ---",
            extra_docs.len(),
            extra_paths.join(", ")
        );
    }

    // The graph of the current tree. When it is absent or out of date, say so. A canned
    // query about the tree stops then if there is no graph: it would answer "none".
    let needs_tree = query_name.and_then(canned::by_name).is_some_and(|q| q.needs_tree());
    let mut warnings = Vec::new();
    let tree_graph = if no_tree {
        tree::TreeGraph::Absent
    } else {
        let here = std::env::current_dir().map_err(|e| format!("no current directory: {e}"))?;
        let root = tree::repository_root(&here);
        let file = tree_path.map_or_else(|| root.join(tree::TREE_GRAPH), PathBuf::from);
        let found = tree::load(&root, &file)?;
        warnings.extend(found.message());
        found
    };
    if tree_graph.turtle().is_none() && (needs_tree || tree_path.is_some()) {
        return Err(tree::TreeGraph::Absent.message().unwrap_or_default());
    }
    for warning in &warnings {
        eprintln!("--- WARNING: {warning} ---");
    }

    // Load the store (optionally closed), with any extra graphs merged in first.
    let graph = load_graph(close, tree_graph.turtle(), &extra_docs)?;

    // --json: emit the NL-tool envelope (sq-ve5dy) — answer + executed SPARQL +
    // resolved IRIs + grounding confidence — the agent-flavor tool output. Canned
    // queries carry `Confidence::Canned`; a raw query's confidence is derived from its
    // dictionary grounding.
    if json {
        let mut envelope = match query_name {
            Some(name) => nl_tool::run_canned(&graph, name, arg)?,
            None => nl_tool::run_raw(&graph, &sparql)?,
        };
        envelope.warnings = warnings;
        println!("{}", envelope.to_json());
        return Ok(());
    }

    // Default human/table output.
    let result = ask_pkg(&graph, &sparql)?;
    if citations {
        let report = render_citations(&graph, &result);
        print!("{}", report.rendered_text);
        eprintln!(
            "\n{} finding(s), {} citation(s), {} fabricated, resolution rate {:.2}.",
            report.cited_answers.len(),
            report.metrics.total_citations,
            report.metrics.fabricated_count,
            report.metrics.citation_resolution_rate()
        );
        return Ok(());
    }
    print_table(&result);
    eprintln!("\n{} row(s).", result.rows.len());
    Ok(())
}

/// Load the PKG store (plus the tree graph and any `extra_docs`), optionally under an RDFS/OWL-RL closure.
/// The closure path is only available when the crate is built with `--features close`.
/// Shared by both the table output and the `--json` NL-tool envelope so the two cannot
/// diverge on what data they answer over.
fn load_graph(
    close: Option<&str>,
    tree: Option<&str>,
    extra_docs: &[String],
) -> Result<Graph, String> {
    let extra: Vec<&str> = extra_docs.iter().map(String::as_str).collect();
    match close {
        None => load_pkg_with_tree(tree, &extra),
        Some(profile) => load_closed(profile, tree, &extra),
    }
}

#[cfg(feature = "close")]
fn load_closed(profile: &str, tree: Option<&str>, extra: &[&str]) -> Result<Graph, String> {
    use sparq_kb::query::close::{load_pkg_closed_with_tree, Profile};
    let profile = Profile::parse(profile)
        .ok_or_else(|| format!("unknown closure profile `{profile}` (use rdfs|owl-rl)"))?;
    let (g, entailed) = load_pkg_closed_with_tree(profile, tree, extra)?;
    eprintln!("--- closure: {entailed} entailed triple(s) materialised ---");
    Ok(g)
}

#[cfg(not(feature = "close"))]
fn load_closed(_profile: &str, _tree: Option<&str>, _extra: &[&str]) -> Result<Graph, String> {
    Err("--close needs the `close` feature: rebuild with --features close".into())
}

/// List every canned query (name + description + whether it takes an argument).
fn list_canned() {
    println!("Canned PKG queries (introspect → ground → ask):\n");
    for q in canned::ALL {
        let param = match q.param {
            Some((label, default)) => format!("  [--arg <{label}>; default: {default}]"),
            None => String::new(),
        };
        println!("  {:<24}{}", q.name, q.about);
        if !param.is_empty() {
            println!("  {:<24}{param}", "");
        }
    }
    println!("\nRun one with:  pkg-query --query <name> [--arg <value>]");
}

/// Pretty-print a result set as a header + rows (short-IRI local names; truncated long
/// literals) so the answer is human- and agent-readable.
fn print_table(r: &QueryResult) {
    let header: Vec<String> = r.vars.iter().map(|v| v.as_str().to_string()).collect();
    println!("{}", header.join("  |  "));
    println!("{}", "-".repeat(header.join("  |  ").len().max(3)));
    for row in &r.rows {
        let cells: Vec<String> = row.iter().map(cell).collect();
        println!("{}", cells.join("  |  "));
    }
}

/// Render one result cell: short local name for an IRI, truncated value for a literal.
fn cell(c: &Option<Term>) -> String {
    match c {
        Some(Term::NamedNode(n)) => n
            .as_str()
            .rsplit(['#', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(n.as_str())
            .to_string(),
        Some(Term::Literal(l)) => {
            let s = l.value();
            if s.chars().count() > 110 {
                let cut: String = s.chars().take(110).collect();
                format!("{cut}…")
            } else {
                s.to_string()
            }
        }
        Some(t) => t.to_string(),
        None => "(unbound)".into(),
    }
}
