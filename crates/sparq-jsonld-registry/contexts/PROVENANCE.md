# Bundled context provenance

Each file is the complete context that its owner publishes for the registered IRI, copied
unchanged from the source below. A shortened context would lose data without any error:
JSON-LD drops the terms that a context doesn't define. `tests/published_contexts.rs` compares
each file with its SHA-256 below and expands a typical document with each context.

| Asset | Registered IRI | Source | License |
| --- | --- | --- | --- |
| `schema-org.jsonld` | <https://schema.org/docs/jsonldcontext.jsonld> | `schemaorg/schemaorg`, `data/releases/30.1/schemaorgcontext.jsonld` | Apache License 2.0 (repository), Schema.org terms under CC BY-SA 3.0 |
| `activitystreams.jsonld` | <https://www.w3.org/ns/activitystreams> | `w3c/activitystreams`, `ns/activitystreams.jsonld` | W3C Software and Document License |
| `credentials-v1.jsonld` | <https://www.w3.org/2018/credentials/v1> | `w3c/vc-data-model`, `contexts/credentials/v1` | W3C Software and Document License |
| `did-v1.jsonld` | <https://www.w3.org/ns/did/v1> | npm `did-context@3.1.1`, `contexts/did-v1.jsonld` | W3C Software and Document License |

Retrieved on 2026-12-31. Checksums, in the format of `sha256sum`:

```text
65d0c5d17def9b171b7697bb0929eed17aa32f19af539e15302b6c20479b8930  schema-org.jsonld
a27b78b82f4980963127140d0cb74f0e8f21c0e2b8efd0368232bf9823edff5a  activitystreams.jsonld
ab4ddd9a531758807a79a5b450510d61ae8d147eab966cc9a200c07095b0cdcc  credentials-v1.jsonld
62c1054bf404d6dd3a4b26b64f830fd72095f6a26edc4469908c94351352ce5f  did-v1.jsonld
```

Release 30.1 of the schema.org context no longer gives a type to any term. Up to release
30.0, `birthDate` and other dates became `schema:Date` values, and some links became IRIs.

To take a newer version, replace the file and its checksum, then look at what changes in
`tests/documents`. The expected results there come from another implementation, `jsonld.js`.
