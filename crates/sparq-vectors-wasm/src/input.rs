use std::{collections::HashSet, fmt};

use oxrdf::NamedNode;
use serde::de::{Deserializer, Error, MapAccess, Visitor};
use serde_json::value::RawValue;
use sparq_core::Graph;
use sparq_vectors::VectorStore;

use super::{Stats, MAX_VECTOR_COMPONENTS};

/// Borrow the arrays until we know the whole input fits. A JSON object decoded
/// straight to a map would silently discard an earlier vector for the same IRI.
struct Entries;

impl<'de> Visitor<'de> for Entries {
    type Value = Vec<(String, &'de RawValue)>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object mapping IRIs to arrays of numbers")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
        let mut entries = Vec::new();
        let mut remaining = MAX_VECTOR_COMPONENTS;
        while let Some(iri) = map.next_key::<String>()? {
            let raw: &RawValue = map
                .next_value()
                .map_err(|e| M::Error::custom(format!("{iri}: {e}")))?;
            // Each valid, nonempty numeric array has one more number than commas.
            let count = raw.get().bytes().filter(|&c| c == b',').count() + 1;
            remaining = remaining.checked_sub(count).ok_or_else(|| {
                M::Error::custom(format!(
                    "{iri}: maximum of {MAX_VECTOR_COMPONENTS} vector components exceeded"
                ))
            })?;
            entries.push((iri, raw));
        }
        // Keep input order so a length mismatch names the entry that changed it.
        let mut seen = HashSet::new();
        for (iri, _) in &entries {
            if !seen.insert(iri) {
                return Err(M::Error::custom(format!("Duplicate IRI {iri}")));
            }
        }
        Ok(entries)
    }
}

fn components(raw: &RawValue) -> Result<Vec<f32>, String> {
    let mut vector: Vec<f64> = serde_json::from_str(raw.get())
        .map_err(|e| format!("expected an array of finite numbers ({e})"))?;
    if !vector.iter().all(|&x| (x as f32).is_finite()) {
        return Err("non-finite component".into());
    }
    let scale = vector.iter().fold(0.0_f64, |m, x| m.max(x.abs()));
    if scale == 0.0 {
        return Err("empty or all-zero vector".into());
    }
    // Scale before narrowing so tiny components keep their relative sizes.
    if !(1e-18..=1e15).contains(&scale) {
        for x in &mut vector {
            *x /= scale;
        }
    }
    Ok(vector.into_iter().map(|x| x as f32).collect())
}

pub(super) fn load(graph: &Graph, json: &str) -> Result<(VectorStore, Stats), String> {
    let mut de = serde_json::Deserializer::from_str(json);
    let entries = de.deserialize_map(Entries).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    let mut store: Option<VectorStore> = None;
    let mut not_in_data = 0;
    for (iri, raw) in entries {
        let node = NamedNode::new(&iri).map_err(|e| format!("Invalid IRI {iri}: {e}"))?;
        let vector = components(raw).map_err(|e| format!("{iri}: {e}"))?;
        let active = match &mut store {
            None => store.insert(VectorStore::create("", vector.len())?),
            Some(s) => s,
        };
        if active.dim() != vector.len() {
            return Err(format!(
                "{iri}: expected {} components, got {}",
                active.dim(),
                vector.len()
            ));
        }
        if let Some(id) = graph.id_of(&node.into()) {
            active.put(id, &vector).map_err(|e| format!("{iri}: {e}"))?;
        } else {
            not_in_data += 1;
        }
    }
    let store = store.ok_or("Supply at least one IRI and vector")?;
    let stats = Stats {
        dimension: store.dim(),
        loaded: store.len(),
        not_in_data,
    };
    Ok((store, stats))
}
