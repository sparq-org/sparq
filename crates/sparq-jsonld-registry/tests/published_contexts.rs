//! The registry serves the contexts that their owners publish, not shortened ones.
use sha2::{Digest, Sha256};
use sparq_jsonld::{expand, Json, JsonLdOptions};
use sparq_jsonld_registry::RegistryLoader;

const PROVENANCE: &str = include_str!("../contexts/PROVENANCE.md");

/// The registered IRI, its file, a typical document, and what `jsonld.js` expands it to.
const CASES: &[(&str, &str, &str, &str)] = &[
    (
        "https://schema.org/docs/jsonldcontext.jsonld",
        "schema-org.jsonld",
        include_str!("documents/person.jsonld"),
        include_str!("documents/person.expanded.jsonld"),
    ),
    (
        "https://www.w3.org/ns/activitystreams",
        "activitystreams.jsonld",
        include_str!("documents/note.jsonld"),
        include_str!("documents/note.expanded.jsonld"),
    ),
    (
        "https://www.w3.org/2018/credentials/v1",
        "credentials-v1.jsonld",
        include_str!("documents/credential.jsonld"),
        include_str!("documents/credential.expanded.jsonld"),
    ),
    (
        "https://www.w3.org/ns/did/v1",
        "did-v1.jsonld",
        include_str!("documents/did.jsonld"),
        include_str!("documents/did.expanded.jsonld"),
    ),
];

#[test]
fn every_context_has_the_recorded_checksum() {
    for (iri, file, ..) in CASES {
        let context = RegistryLoader::get(iri).unwrap();
        let line = format!("{:x}  {file}", Sha256::digest(context));
        assert!(
            PROVENANCE.lines().any(|recorded| recorded == line),
            "PROVENANCE.md does not record `{line}`"
        );
        let row = PROVENANCE
            .lines()
            .find(|row| row.starts_with(&format!("| `{file}` |")))
            .unwrap();
        assert!(row.contains(&format!("<{iri}>")), "{row}");
    }
}

/// The members of an object have no order in JSON.
fn sorted(value: Json) -> Json {
    match value {
        Json::Arr(items) => Json::Arr(items.into_iter().map(sorted).collect()),
        Json::Obj(members) => {
            let mut members: Vec<_> = members.into_iter().map(|(k, v)| (k, sorted(v))).collect();
            members.sort_by(|a, b| a.0.cmp(&b.0));
            Json::Obj(members)
        }
        other => other,
    }
}

#[test]
fn typical_documents_keep_all_their_data() {
    for (iri, _, document, expanded) in CASES {
        let document = Json::parse(document).unwrap();
        let actual = expand(&document, &JsonLdOptions::default(), &RegistryLoader).unwrap();
        assert_eq!(
            sorted(actual),
            sorted(Json::parse(expanded).unwrap()),
            "{iri}"
        );
    }
}
