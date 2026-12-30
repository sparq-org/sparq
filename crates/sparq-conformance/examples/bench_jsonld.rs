//! sq-hmd7l.15 — the sparq-side runner for the `bench/jsonld`
//! comparative harness (see `bench/jsonld/README.md`). Drives the REAL shipped
//! JSON-LD paths:
//!
//! * `expand` / `flatten` — the native document-level algorithms
//!   (`sparq_jsonld::expand` / `sparq_jsonld::flatten`).
//! * `tordf` — the native conversion that `Graph` loads through, written as N-Quads.
//! * `compact` — sparq's shipped document→compacted-document pipeline:
//!   `Graph` ingest → `graph_to_jsonld_compact` (the engine's
//!   hand-rolled Compaction Algorithm over RDF). NOTE: this is a DIFFERENT
//!   algorithm from the W3C document-level Compaction peers run — the harness
//!   compares the two at the TASK level (same input + context → a compacted
//!   document that must round-trip to the same RDF dataset) and says so on
//!   every emitted row.
//!
//! The `equal` / `dataset-equal` / `roundtrip-compact` subcommands are the
//! harness's OUTPUT-EQUALITY GATE (exit 0/1): no throughput row is emitted for
//! any engine pair until the corresponding gate has passed on the same inputs.
//! `time` prints one advisory TSV row (wall-clock; NEVER canonical numbers).
//!
//! Build: `cargo build --release -p sparq-conformance --features jsonld-suite
//! --example bench_jsonld` (the example is `required-features`-gated; the
//! default build compiles none of this).

use oxrdf::dataset::CanonicalizationAlgorithm;
use oxrdf::vocab::xsd;
use oxrdf::{Dataset, Literal, Term};
use sparq_conformance::jsonld_bench::{
    as_ox_quad, json_ld_equal, jsonld_to_canonical_dataset, nquads_to_canonical_dataset,
    read_context_member, sparq_json_to_serde,
};
use sparq_core::Graph;
use sparq_engine::serialize::graph_to_jsonld_compact;
use sparq_jsonld::to_rdf::to_rdf;
use sparq_jsonld::{
    expand, flatten, DocumentLoader, Json, JsonLdError, JsonLdErrorCode, JsonLdOptions,
    RemoteDocument,
};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

// The allocator that sparq-cli and sparq-server use.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Fixture documents carry only absolute IRIs, so the base never shapes the
/// output, but the peer adapters pin the SAME
/// constant so the comparison stays base-faithful by construction.
const DEFAULT_BASE: &str = "https://w3id.org/sparq/bench/jsonld/";

fn usage() -> String {
    [
        "bench_jsonld — sparq runner for bench/jsonld (requires --features jsonld-suite)",
        "",
        "USAGE:",
        "  bench_jsonld equal <a.json> <b.json>",
        "      JSON-LD data-model deep-equality (the conformance comparator:",
        "      object key order insignificant, array order significant only",
        "      inside @list, numeric-guarded). Exit 0 equal / 1 not equal.",
        "  bench_jsonld dataset-equal <a> <b> [--base IRI]",
        "      Canonical-RDF-dataset equality, blank-node-blind (.nq/.nquads",
        "      parsed as N-Quads, anything else as JSON-LD). Exit 0/1.",
        "  bench_jsonld roundtrip-compact <in.jsonld> <ctx.jsonld> [--base IRI]",
        "      The compact losslessness gate: reparse(compact(D, ctx)) must",
        "      equal D (the input's RDF dataset). Exit 0/1.",
        "  bench_jsonld agree documents|datasets <a.ndjson> <b.ndjson>",
        "      The same gate for each line of two output files (see below). Prints",
        "      the number of every line that differs or has no output. Exit 0/1.",
        "  bench_jsonld expand|flatten <in.jsonld> [--base IRI] [--out F]",
        "  bench_jsonld compact <in.jsonld> <ctx.jsonld> [--base IRI] [--out F]",
        "  bench_jsonld tordf <in.jsonld> [--base IRI] [--out F]",
        "  bench_jsonld counts <in.jsonld> [--base IRI]",
        "      Deterministic anchors: `expand_nodes<TAB>k` + `tordf_quads<TAB>n`.",
        "  bench_jsonld time <op> <in.jsonld> [<ctx.jsonld>] [--base IRI]",
        "                    [--iters N] [--warmup W]",
        "      One advisory TSV row: op file bytes iters us_per_op docs_per_s mb_per_s.",
        "",
        "An .ndjson input is a corpus with one document on each line. The operations then",
        "write one line for each document: the output document, N-Quads as a JSON string, or",
        "null if the document is refused. `time` runs over the whole corpus in each iteration.",
        "",
        "--contexts <map.json> names the remote contexts that the documents may use:",
        "{\"<url>\": \"<file next to the map>\"}. All others are refused.",
    ]
    .join("\n")
}

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("read {}: {}", path, e))
}

fn write_out(out: Option<&str>, text: &str) -> Result<(), String> {
    match out {
        Some(f) => std::fs::write(f, text).map_err(|e| format!("write {}: {}", f, e)),
        None => {
            println!("{}", text);
            Ok(())
        }
    }
}

/// Parse a file into a canonicalized dataset — N-Quads by extension, else JSON-LD.
fn file_to_canonical_dataset(path: &str, base: &str) -> Result<Dataset, String> {
    let text = read(path)?;
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if ext.eq_ignore_ascii_case("nq") || ext.eq_ignore_ascii_case("nquads") {
        nquads_to_canonical_dataset(&text)
    } else {
        jsonld_to_canonical_dataset(&text, base)
    }
}

/// The remote contexts of a `--contexts` map, served from memory.
#[derive(Default)]
struct Contexts(HashMap<String, String>);

impl Contexts {
    fn read(map: &str) -> Result<Self, String> {
        let files: HashMap<String, String> =
            serde_json::from_str(&read(map)?).map_err(|e| format!("parse {}: {}", map, e))?;
        let dir = Path::new(map).parent().unwrap_or(Path::new("."));
        files
            .into_iter()
            .map(|(url, file)| Ok((url, read(&dir.join(file).to_string_lossy())?)))
            .collect::<Result<_, String>>()
            .map(Contexts)
    }
}

impl DocumentLoader for Contexts {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        self.0
            .get(url)
            .map(|text| RemoteDocument::new(text.clone(), url))
            .ok_or_else(|| JsonLdError::with_detail(JsonLdErrorCode::LoadingDocumentFailed, url))
    }
}

/// The documents in a file: one on each line of an `.ndjson` corpus, else the whole file.
struct Input {
    corpus: bool,
    docs: Vec<String>,
}

impl Input {
    fn read(path: &str) -> Result<Self, String> {
        let text = read(path)?;
        let corpus = path.ends_with(".ndjson");
        let docs = match corpus {
            true => text.lines().map(str::to_string).collect(),
            false => vec![text],
        };
        Ok(Input { corpus, docs })
    }

    /// Write the output of `op`: as it is for a single document, and for a corpus as one line
    /// for each document.
    fn write(
        &self,
        out: Option<&str>,
        op: impl Fn(&str) -> Result<String, String>,
    ) -> Result<(), String> {
        if !self.corpus {
            return write_out(out, &op(&self.docs[0])?);
        }
        let lines: Vec<String> = self
            .docs
            .iter()
            .map(|doc| match op(doc) {
                // An output document is one line already.
                Ok(json) if json.starts_with(['{', '[']) => json,
                Ok(nquads) => serde_json::Value::from(nquads).to_string(),
                Err(e) => {
                    eprintln!("refused: {}", e);
                    "null".to_string()
                }
            })
            .collect();
        write_out(out, &(lines.join("\n") + "\n"))
    }
}

/// Does one line of two corpus outputs agree? A refused document agrees with nothing.
fn line_agrees(documents: bool, a: &str, b: &str, base: &str) -> Result<bool, String> {
    let parse = |line: &str| {
        serde_json::from_str::<serde_json::Value>(line).map_err(|e| format!("output line: {}", e))
    };
    let (va, vb) = (parse(a)?, parse(b)?);
    if va.is_null() || vb.is_null() {
        return Ok(false);
    }
    if documents {
        return Ok(json_ld_equal(&va, &vb));
    }
    let dataset = |value: &serde_json::Value, line: &str| {
        let dataset = match value.as_str() {
            Some(nquads) => nquads_to_canonical_dataset(nquads),
            None => jsonld_to_canonical_dataset(line, base),
        };
        dataset.map(|dataset| doubles_by_value(&dataset))
    };
    Ok(dataset(&va, a)? == dataset(&vb, b)?)
}

/// JSON-LD writes the number 8.2 as `8.199999999999999E0`, with 16 digits. The parser that
/// reads a compacted document for the gate writes the shortest form, `8.2E0`. Give both the
/// form of the parsed number.
fn doubles_by_value(dataset: &Dataset) -> Dataset {
    let mut out = Dataset::new();
    for quad in dataset.iter() {
        let mut quad = quad.into_owned();
        if let Term::Literal(literal) = &quad.object {
            if let (xsd::DOUBLE, Ok(value)) = (literal.datatype(), literal.value().parse::<f64>()) {
                quad.object = Literal::from(value).into();
            }
        }
        out.insert(&quad);
    }
    out.canonicalize(CanonicalizationAlgorithm::Unstable);
    out
}

/// Native document-level expand → serialized expanded document.
fn run_expand(text: &str, base: &str, contexts: &Contexts) -> Result<Json, String> {
    let input = Json::parse(text).map_err(|e| format!("parse input JSON: {:?}", e))?;
    let mut opts = JsonLdOptions::default();
    opts.base = Some(base.to_string());
    expand(&input, &opts, contexts).map_err(|e| format!("expand: {}", e))
}

/// Native document-level flatten (returns the flattened EXPANDED form).
fn run_flatten(text: &str, base: &str, contexts: &Contexts) -> Result<Json, String> {
    let input = Json::parse(text).map_err(|e| format!("parse input JSON: {:?}", e))?;
    let mut opts = JsonLdOptions::default();
    opts.base = Some(base.to_string());
    flatten(&input, &opts, contexts).map_err(|e| format!("flatten: {}", e))
}

/// sparq's document→compacted-document pipeline: `Graph` ingest →
/// `graph_to_jsonld_compact`.
fn run_compact(
    text: &str,
    ctx: &sparq_engine::serialize::JsonLdValue,
    base: &str,
    contexts: &Contexts,
) -> Result<String, String> {
    let graph = Graph::load_jsonld_dataset_with_loader(text, Some(base), contexts)?;
    Ok(graph_to_jsonld_compact(&graph, ctx))
}

/// The document's dataset as N-Quads, as the conversion gives it. The gates canonicalize.
fn run_tordf(text: &str, base: &str, contexts: &Contexts) -> Result<String, String> {
    let input = Json::parse(text).map_err(|e| format!("parse input JSON: {:?}", e))?;
    let mut opts = JsonLdOptions::default();
    opts.base = Some(base.to_string());
    let fail = |e: JsonLdError| format!("toRdf: {}", e);
    let mut out = String::new();
    for quad in to_rdf(&input, &opts, contexts).map_err(fail)? {
        let quad = as_ox_quad(quad).map_err(fail)?;
        writeln!(out, "{} .", quad).expect("a String takes everything");
    }
    Ok(out)
}

fn json_to_string(j: &Json) -> String {
    let mut buf = String::new();
    j.write(&mut buf);
    buf
}

struct Args {
    positional: Vec<String>,
    base: String,
    out: Option<String>,
    iters: u32,
    warmup: u32,
    contexts: Contexts,
}

/// Strips the `--flag value` pairs out of `args`.
fn split_args(args: &[String]) -> Result<Args, String> {
    let mut pos = Vec::new();
    let mut base = DEFAULT_BASE.to_string();
    let mut out = None;
    let mut iters: u32 = 20;
    let mut warmup: u32 = 3;
    let mut contexts = Contexts::default();
    let mut i = 0;
    while i < args.len() {
        let take = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[*i - 1]))
        };
        match args[i].as_str() {
            "--base" => base = take(&mut i)?,
            "--out" => out = Some(take(&mut i)?),
            "--contexts" => contexts = Contexts::read(&take(&mut i)?)?,
            "--iters" => {
                iters = take(&mut i)?
                    .parse()
                    .map_err(|e| format!("--iters: {}", e))?
            }
            "--warmup" => {
                warmup = take(&mut i)?
                    .parse()
                    .map_err(|e| format!("--warmup: {}", e))?
            }
            other => pos.push(other.to_string()),
        }
        i += 1;
    }
    Ok(Args {
        positional: pos,
        base,
        out,
        iters,
        warmup,
        contexts,
    })
}

fn run() -> Result<bool, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = argv.first().cloned() else {
        return Err(usage());
    };
    let Args {
        positional: pos,
        base,
        out,
        iters,
        warmup,
        contexts,
    } = split_args(&argv[1..])?;

    match cmd.as_str() {
        "equal" => {
            let [a, b] = &pos[..] else {
                return Err("equal <a.json> <b.json>".into());
            };
            let va: serde_json::Value =
                serde_json::from_str(&read(a)?).map_err(|e| format!("parse {}: {}", a, e))?;
            let vb: serde_json::Value =
                serde_json::from_str(&read(b)?).map_err(|e| format!("parse {}: {}", b, e))?;
            let eq = json_ld_equal(&va, &vb);
            println!(
                "json-ld-equal\t{}\t{}\t{}",
                a,
                b,
                if eq { "EQUAL" } else { "NOT-EQUAL" }
            );
            Ok(eq)
        }
        "dataset-equal" => {
            let [a, b] = &pos[..] else {
                return Err("dataset-equal <a> <b> [--base IRI]".into());
            };
            let da = file_to_canonical_dataset(a, &base)?;
            let db = file_to_canonical_dataset(b, &base)?;
            let eq = da == db;
            println!(
                "dataset-equal\t{}\t{}\t{}\t{}quads",
                a,
                b,
                if eq { "EQUAL" } else { "NOT-EQUAL" },
                da.len()
            );
            Ok(eq)
        }
        "roundtrip-compact" => {
            let [input, ctx_file] = &pos[..] else {
                return Err("roundtrip-compact <in.jsonld> <ctx.jsonld> [--base IRI]".into());
            };
            let text = read(input)?;
            let want = jsonld_to_canonical_dataset(&text, &base)?;
            let ctx = read_context_member(Path::new(ctx_file))?;
            let compacted = run_compact(&text, &ctx, &base, &contexts)?;
            let got = jsonld_to_canonical_dataset(&compacted, &base)?;
            let eq = got == want;
            println!(
                "roundtrip-compact\t{}\t{}\t{}quads",
                input,
                if eq { "LOSSLESS" } else { "NOT-LOSSLESS" },
                want.len()
            );
            Ok(eq)
        }
        "agree" => {
            let [kind, a, b] = &pos[..] else {
                return Err("agree documents|datasets <a.ndjson> <b.ndjson>".into());
            };
            let documents = match &kind[..] {
                "documents" => true,
                "datasets" => false,
                other => return Err(format!("agree documents|datasets, not {}", other)),
            };
            let (a, b) = (Input::read(a)?.docs, Input::read(b)?.docs);
            if a.len() != b.len() || a.is_empty() {
                return Err(format!("{} and {} output lines", a.len(), b.len()));
            }
            let mut all = true;
            for (i, (a, b)) in a.iter().zip(&b).enumerate() {
                let agrees = line_agrees(documents, a, b, &base).unwrap_or_else(|e| {
                    eprintln!("line {}: {}", i, e);
                    false
                });
                if !agrees {
                    println!("{}", i);
                    all = false;
                }
            }
            Ok(all)
        }
        "expand" | "flatten" => {
            let [input] = &pos[..] else {
                return Err(format!("{} <in.jsonld> [--out F]", cmd));
            };
            Input::read(input)?.write(out.as_deref(), |text| {
                let doc = if cmd == "expand" {
                    run_expand(text, &base, &contexts)?
                } else {
                    run_flatten(text, &base, &contexts)?
                };
                Ok(json_to_string(&doc))
            })?;
            Ok(true)
        }
        "compact" => {
            let [input, ctx_file] = &pos[..] else {
                return Err("compact <in.jsonld> <ctx.jsonld> [--out F]".into());
            };
            let ctx = read_context_member(Path::new(ctx_file))?;
            Input::read(input)?.write(out.as_deref(), |text| {
                run_compact(text, &ctx, &base, &contexts)
            })?;
            Ok(true)
        }
        "tordf" => {
            let [input] = &pos[..] else {
                return Err("tordf <in.jsonld> [--out F]".into());
            };
            Input::read(input)?.write(out.as_deref(), |text| run_tordf(text, &base, &contexts))?;
            Ok(true)
        }
        "counts" => {
            let [input] = &pos[..] else {
                return Err("counts <in.jsonld> [--base IRI]".into());
            };
            let text = read(input)?;
            let expanded = run_expand(&text, &base, &contexts)?;
            let v = sparq_json_to_serde(&expanded)?;
            let nodes = v
                .as_array()
                .map(Vec::len)
                .ok_or("expanded form is not an array")?;
            let quads = nquads_to_canonical_dataset(&run_tordf(&text, &base, &contexts)?)?.len();
            println!("expand_nodes\t{}", nodes);
            println!("tordf_quads\t{}", quads);
            Ok(true)
        }
        "time" => {
            let (op, input, ctx_file) = match &pos[..] {
                [op, input] => (op.clone(), input.clone(), None),
                [op, input, ctx] => (op.clone(), input.clone(), Some(ctx.clone())),
                _ => {
                    return Err(
                        "time <op> <in.jsonld> [<ctx.jsonld>] [--iters N] [--warmup W]".into(),
                    )
                }
            };
            let docs = Input::read(&input)?.docs;
            let bytes: usize = docs.iter().map(String::len).sum();
            let ctx = match (&op[..], &ctx_file) {
                ("compact", Some(f)) => Some(read_context_member(Path::new(f))?),
                ("compact", None) => return Err("time compact needs <ctx.jsonld>".into()),
                _ => None,
            };
            // The timed task: in-memory JSON text → operation result (JSON parse
            // included on every iteration — the peer adapters do the same).
            let run_once = || -> Result<(), String> {
                docs.iter().try_for_each(|text| match op.as_str() {
                    "expand" => run_expand(text, &base, &contexts).map(|_| ()),
                    "flatten" => run_flatten(text, &base, &contexts).map(|_| ()),
                    "compact" => {
                        run_compact(text, ctx.as_ref().unwrap(), &base, &contexts).map(|_| ())
                    }
                    "tordf" => run_tordf(text, &base, &contexts).map(|_| ()),
                    other => Err(format!("unknown op {}", other)),
                })
            };
            for _ in 0..warmup {
                run_once()?;
            }
            let start = Instant::now();
            for _ in 0..iters.max(1) {
                run_once()?;
            }
            let total = start.elapsed();
            // One operation is one pass over the input.
            let us_per_op = total.as_micros() as f64 / f64::from(iters.max(1));
            let docs_per_s = docs.len() as f64 * 1_000_000.0 / us_per_op;
            let mb_per_s = bytes as f64 / us_per_op;
            // Advisory TSV (work-box wall-clock — NEVER a canonical number).
            println!(
                "jsonld_{}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{:.2}",
                op, input, bytes, iters, us_per_op, docs_per_s, mb_per_s
            );
            Ok(true)
        }
        _ => Err(usage()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(msg) => {
            eprintln!("{}", msg);
            ExitCode::from(2)
        }
    }
}
