//! Fixture URLs are resolved from checked-in texts only, on both legs.
use super::*;
use serde_json::{json, Value};
use sparq_jsonld::{JsonLdError, RemoteDocument};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

// Each repository input is spelled out in full so the CI input audit attributes it.
const STORAGE_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/sparq-lws-core/tests/fixtures/storage-description"
);
const VC_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/sparq-vc/tests/api-fixtures"
);
const REGISTRY_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/sparq-jsonld-registry/contexts"
);
const BENCH_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../bench/jsonld/fixtures");
const NS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../site/public/ns");
const SOLID_VECTORS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../crates/sparq-solid/tests/fixtures/odrl-bridge-main.json"
);
const FUZZ_PIPELINE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fuzz/seeds/jsonld_pipeline"
);
const FUZZ_TO_RDF: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fuzz/seeds/jsonld_to_rdf"
);
const STORAGE: &str = "crates/sparq-lws-core/tests/fixtures/storage-description";
const VC: &str = "crates/sparq-vc/tests/api-fixtures";
const BASE: &str = "https://pod.example/";

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for item in fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            paths.extend(files(&path));
        } else {
            paths.push(path);
        }
    }
    paths.sort();
    paths
}

struct Contexts(BTreeMap<String, String>);

impl Contexts {
    fn new() -> Arc<Self> {
        let mut docs = BTreeMap::new();
        for (url, file) in [
            ("https://www.w3.org/ns/cid/v1", "cid"),
            ("https://www.w3.org/ns/lws/v1", "lws"),
            ("https://jeswr.org/ns/solid-sd/context/v1", "solid-sd"),
        ] {
            let path = Path::new(STORAGE_DIR).join(format!("{file}-context.jsonld"));
            docs.insert(url.into(), fs::read_to_string(path).unwrap());
        }
        // The offline mapping used by storage_description.rs.
        docs.insert("https://www.w3.org/ns/solid/notifications-context/v1".into(), json!({
            "@context": {"id":"@id","type":"@type",
                "channelType":{"@id":"http://www.w3.org/ns/solid/notifications#channelType","@type":"@vocab"},
                "feature":{"@id":"http://www.w3.org/ns/solid/notifications#feature","@type":"@vocab"}}
        }).to_string());
        let dir = Path::new(VC_DIR).join("contexts");
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
        for (file, entry) in manifest.as_object().unwrap() {
            docs.insert(
                entry["url"].as_str().unwrap().into(),
                fs::read_to_string(dir.join(file)).unwrap(),
            );
        }
        Arc::new(Self(docs))
    }
}

impl DocumentLoader for Contexts {
    fn load_document(&self, url: &str) -> Result<RemoteDocument, JsonLdError> {
        self.0.get(url).map_or_else(
            || NoopLoader.load_document(url),
            |s| Ok(RemoteDocument::new(s, url)),
        )
    }
}

fn compare(rows: &mut Report, id: &str, text: &str, contexts: &Arc<Contexts>) {
    let mut opts = JsonLdOptions::default();
    opts.base = Some(BASE.into());
    let got = native(text, &opts, contexts.as_ref());
    let docs = Arc::clone(contexts);
    let parser = oxjsonld::JsonLdParser::new()
        .with_base_iri(BASE)
        .unwrap()
        .for_slice(text)
        .with_load_document_callback(move |url, _| {
            let doc = docs.load_document(url)?;
            Ok(oxjsonld::JsonLdRemoteDocument {
                document: doc.document.into_bytes(),
                document_url: doc.document_url,
            })
        });
    let ox = parser
        .collect::<Result<Vec<_>, _>>()
        .map(|quads| {
            let mut ds = Dataset::from_iter(quads);
            ds.canonicalize(Unstable);
            ds
        })
        .map_err(|e| e.to_string());
    if id.starts_with(STORAGE) && !id.ends_with("-context.jsonld") {
        assert!(
            got.as_ref().is_ok_and(|ds| !ds.is_empty()),
            "{id}: empty description"
        );
    }
    rows.record(id, got, ox, Oracle::None);
}

#[test]
fn repository_documents() {
    let contexts = Contexts::new();
    for (dir, abs) in [
        (STORAGE, STORAGE_DIR),
        (VC, VC_DIR),
        ("crates/sparq-jsonld-registry/contexts", REGISTRY_DIR),
        ("bench/jsonld/fixtures", BENCH_DIR),
        ("site/public/ns", NS_DIR),
    ] {
        let mut rows = Report::default();
        for path in files(Path::new(abs)) {
            let rel = path.strip_prefix(abs).unwrap().to_str().unwrap();
            let id = &format!("{dir}/{rel}");
            let id = id.as_str();
            match path.extension().and_then(|s| s.to_str()) {
                Some("jsonld") => compare(
                    &mut rows,
                    id,
                    &fs::read_to_string(&path).unwrap(),
                    &contexts,
                ),
                Some("json") if dir == VC && !id.ends_with("/manifest.json") => {
                    let text = fs::read_to_string(&path).unwrap();
                    let value: Value = serde_json::from_str(&text).unwrap();
                    if let Some(cases) = value.as_array() {
                        for case in cases {
                            let doc = case
                                .get("credential")
                                .or_else(|| case.get("presentation"))
                                .unwrap();
                            compare(
                                &mut rows,
                                &format!("{id}/{}", case["name"]),
                                &doc.to_string(),
                                &contexts,
                            );
                        }
                    } else {
                        compare(&mut rows, id, &text, &contexts);
                    }
                }
                _ => {}
            }
        }
        rows.finish(dir);
        if dir == STORAGE {
            assert_eq!(rows.total, rows.same, "storage description parity");
            assert!(rows.same >= 6);
        }
    }
}

#[test]
fn solid_policy_graphs() {
    // These repository policies are stored as Turtle inside the Solid bridge
    // vectors. Use the LWS writer and retain the original graph as an oracle.
    let path = Path::new(SOLID_VECTORS);
    let vectors: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let mut rows = Report::default();
    let mut unsupported = 0;
    'vector: for (index, vector) in vectors.as_array().unwrap().iter().enumerate() {
        let policy = vector["input"]["policy"].as_str().unwrap();
        let mut wanted = Dataset::new();
        let mut writer = oxjsonld::JsonLdSerializer::new().for_writer(Vec::new());
        for triple in oxttl::TurtleParser::new().for_slice(policy.as_bytes()) {
            let triple = match triple {
                Ok(triple) => triple,
                Err(_) if policy.contains("} => {") => {
                    // The N3 implication vector is not an RDF graph.
                    unsupported += 1;
                    continue 'vector;
                }
                Err(e) => panic!("policy/{index}: {e}"),
            };
            let q = triple.in_graph(oxrdf::GraphName::DefaultGraph);
            if matches!(q.object, oxrdf::Term::Triple(_)) {
                // The JSON-LD writer has no representation for triple terms.
                assert!(writer.serialize_quad(&q).is_err());
                unsupported += 1;
                continue 'vector;
            }
            writer.serialize_quad(&q).unwrap();
            wanted.insert(&q);
        }
        wanted.canonicalize(Unstable);
        let doc = String::from_utf8(writer.finish().unwrap()).unwrap();
        let got = native(&doc, &JsonLdOptions::default(), &NoopLoader);
        let ox = jsonld_to_canonical_dataset(&doc, BASE);
        rows.record(
            &format!("policy/{index}"),
            got,
            ox,
            Oracle::Dataset(&wanted),
        );
    }
    rows.finish("policy");
    println!("policy without JSON-LD representation: {unsupported}");
    assert_eq!(unsupported, 2);
    assert_eq!(rows.total + unsupported, vectors.as_array().unwrap().len());
}

#[test]
fn fuzz_corpus() {
    for (target, dir) in [
        ("jsonld_pipeline", FUZZ_PIPELINE),
        ("jsonld_to_rdf", FUZZ_TO_RDF),
    ] {
        let mut rows = Report::default();
        for path in files(Path::new(dir)) {
            let bytes = fs::read(&path).unwrap();
            // The pipeline corpus reserves its first byte as a leg selector.
            let payload = if target == "jsonld_pipeline" {
                &bytes[1..]
            } else {
                &bytes
            };
            let text = String::from_utf8_lossy(payload);
            let mut options = JsonLdOptions::default();
            options.base = Some(BASE.into());
            rows.record(
                path.file_name().unwrap().to_str().unwrap(),
                native(&text, &options, &NoopLoader),
                jsonld_to_canonical_dataset(&text, BASE),
                Oracle::None,
            );
        }
        rows.finish(target);
        assert!(rows.same > 0);
        if target == "jsonld_to_rdf" {
            assert_eq!(
                rows.differences,
                [("conflict".into(), Verdict::LenientAcceptance)]
            );
        }
    }
}
