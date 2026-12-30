//! `V("phrase")` in the `terse` subcommand: the entity with this label in the given data, or the
//! nearest one to the phrase's vector in a store of the same database.

use std::collections::HashMap;
use std::path::Path;

use sparq_terse::{terse_to_sparql, terse_to_sparql_with, Expansion, ResolveCtx};
use sparq_vectors::store::VectorStore;

pub(crate) const USAGE: &str = "\n  \
    For a V(\"phrase\"), add the data that has its label: `<data-file> <format>`, or an index\n  \
    directory. With `--vectors <store.spqv> <vectors.json>` a phrase without a matching label\n  \
    becomes the entity nearest to its vector. The JSON file maps each phrase to its vector, and\n  \
    the store must have been built from the same index directory.";

/// `data` is what follows the query on the command line.
pub(crate) fn expand(query: &str, data: &[String]) -> Result<Expansion, String> {
    let (graph, vectors) = match data {
        [] => return terse_to_sparql(query).map_err(|e| e.to_string()),
        [path, rest @ ..] if Path::new(path).is_dir() => {
            let graph = sparq_core::Graph::open_read_only(Path::new(path))
                .map_err(|e| format!("cannot open {path}: {e}"))?;
            (graph, rest)
        }
        [path, format] => (super::load(path, format), &[][..]),
        _ => return Err(format!("unexpected arguments{USAGE}")),
    };
    let mut ctx = ResolveCtx::lexical(&graph);
    let mut by_phrase: HashMap<String, Vec<f32>> = HashMap::new();
    let store;
    match vectors {
        [] => {}
        [flag, path, phrases] if flag == "--vectors" => {
            let text = std::fs::read(phrases).map_err(|e| format!("cannot read {phrases}: {e}"))?;
            by_phrase = serde_json::from_slice(&text).map_err(|e| format!("{phrases}: {e}"))?;
            store = VectorStore::open(path)?;
            ctx = ctx.with_vector_store(&store);
        }
        _ => return Err(format!("unexpected arguments{USAGE}")),
    }
    let vector = |phrase: &str| by_phrase.get(phrase).cloned();
    terse_to_sparql_with(query, &ctx, vector).map_err(|e| e.to_string())
}
