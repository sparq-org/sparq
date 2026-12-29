# Storage description fixtures

Notification terms are resolved in the test with explicit local mappings. No CSS
context is vendored. Compatibility checks pin the compact JSON keys and the two
Solid Notifications discovery statements independently in both RDF renderings.

`cid-context.jsonld` and `lws-context.jsonld` are local discovery-term projections,
not complete normative context documents. The pinned LWS draft's context is unfinished;
the shared context registry does not carry CID or LWS. These mappings follow ADR-008
and the pinned LWS Discovery data model. Tests substitute these files explicitly and
use a parser with no remote loader. The test key is the public P-256 generator and
private scalar one, exclusively for deterministic fixtures.

The upstream JLWS shape uses its own namespace and strict ODRL profile. Tests run
its constraints after explicitly mapping those identifiers to the server's pinned
W3C LWS namespace and AccessProfile, and without its required `StorageDescription`
service entry, a JLWS term that W3C LWS does not define. Production context and
access-profile versions are unchanged. The source revision appears in the shape's header.

`solid-sd-context.jsonld` and `solid-sd-shapes.ttl` are copies of the Solid Storage
Service Description draft's context (`https://jeswr.org/ns/solid-sd/context/v1`) and
SHACL shapes from `jeswr/solid-specs` at revision
`9d2dd8de97bfe8dc66feb83db5845d083df90ddc` (`specs/service-description/`). The shapes
copy replaces the upstream authorship comment with its source line. Both modes'
descriptions are validated against these shapes.
