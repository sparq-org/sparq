# Storage service catalog

`describe::{ServiceCatalog, ServiceEntry, Capability}` is the shared boot-time
registration API. `service` and `capability` append entries, `extend` combines
catalogs, and `services()` / `capabilities()` inspect them. A service carries a
stable `fragment` (ignored for `ssd:SolidNotificationService`, whose node is its
endpoint), a `type_term`, an absolute `endpoint`, and a JSON object of `extras`. A capability carries `type_term` and `extras`. Use absolute IRIs for
extension types and properties; the built-in LWS context terms are also accepted.
The builder is deployment metadata: register an entry when mounting its handler.

`app::build_router_with_catalog(state, catalog)` and
`lws::router_with_catalog(store, config, catalog)` accept additional registrations
and retain the built-in entries. Mount each additional endpoint on the returned
router. Existing `build_router` and `lws::router` use an empty additional catalog.
`LwsState::catalog` and `NotifyState::catalog` retain the assembled catalog.

```rust,ignore
use serde_json::Map;
use sparq_lws_core::describe::{ServiceCatalog, ServiceEntry};

let mut catalog = ServiceCatalog::default();
catalog.service(ServiceEntry {
    fragment: "custom".into(),
    type_term: "https://example.org/vocab#CustomService".into(),
    endpoint: "https://pod.example/custom".into(),
    extras: Map::new(),
});
// Pass this catalog to the selected router constructor, then mount /custom.
```

Solid's two representations are one RDF graph, serialized by the RDF writers.
The storage root is both `pim:Storage` and `lws:Storage`; `did:service` links
service nodes with `rdf:type` and `did:serviceEndpoint`. `lws:capability` links
capability nodes. The extension namespace is `https://jeswr.org/ns/solid-sd#`.
`describe::extension_context()` returns its inline mappings, and
`describe::EXTENSION_CONTEXT` names the draft's context IRI. Both modes conform to the
Solid Storage Service Description draft's SHACL shapes.

The deployed Solid entries are `lws:StorageRoot`, `ssd:SolidNotificationService`,
and (when mounted) `ssd:SparqlQueryService`. Neither mode lists a
`StorageDescription` service. An `ssd:SolidNotificationService` entry is identified by
its endpoint rather than a fragment, so one node is both the `notify:subscription`
object of the storage root and the `did:service` entry. That node names its channel
type with `notify:channelType` (`notify:WebSocketChannel2023`) and keeps
`notify:subscriptionService`. The original `notificationChannel` array, `channelType`,
and `subscriptionService` keys remain in compact JSON-LD, whose first context is the
standard notifications context followed by inline discovery mappings.
The query entry carries the ACQ profile (`conformsTo`) in both modes and is also linked directly with
`http://www.w3.org/ns/solid/sparql#endpoint`. Root GET/HEAD responses carry that
same link on allowed and denied reads. Discovery does not inspect resource ACLs.
Each `ssd:PatchSupport` capability covers one source media type: one `ssd:source`
and one `ssd:patchType` per accepted patch media type, without parameters, all within
what `Accept-Patch` announces for that type. Solid advertises `ssd:AccessControl` with
`ssd:WAC`, and one `ssd:PatchSupport` with `ssd:source "text/turtle"` and
`ssd:patchType "text/n3"`, `"application/sparql-update"`, derived from the handler's
accepted patch formats.
The graph is available as `text/turtle` and `application/ld+json`; Solid mode does
not serve `application/lws+cid`.

LWS lists its root, authorization server, grants, requests, notifications, type
index and type search entries; the storage itself is typed `lws:Storage`. With
`sparql-endpoint`, `ssd:SparqlQueryService` points to `/.lws/sparql`; the endpoint
and its entry are absent when the feature is off.
`conformsTo` names `https://www.w3.org/TR/lws10-core/`. Its contexts are CID v1,
LWS v1, then `https://jeswr.org/ns/solid-sd/context/v1`; every extension key it uses
is defined there or written as an absolute IRI. Three `ssd:PatchSupport` capabilities
list `application/json`, `application/ld+json`, and `application/linkset+json` as
`source`, each with `patchType` `["application/json-patch+json"]`. This applies to
data documents and linksets; containers remain server-managed. The data-document PATCH handler also
accepts other media types with a `+json` structured syntax suffix, without listing
media-type patterns in the catalog.
`ssd:RecursiveDelete` reflects `DELETE` with `Depth: infinity`.
NotificationService's `subscriptionType` lists `WebhookSubscription`,
`SseSubscription` and `WebSocketSubscription`.
When enabled, versions and trash add `ssd:VersioningService` / `ssd:TrashService`
and their `ssd:Versioning` / `ssd:Trash` capabilities in either mode. Versioning's
`serviceEndpoint` is an IRI; its separate literal `ssd:listingTemplate` appends
`?resource={resource}` to that endpoint. Trash covers data resources and recursive LWS
container deletes. Each subtree is restored or purged as one member. See [history services](history.md)
for settings, requests and the draft additions used in their listings.
Neither mode advertises move or unmounted channels. With `crdt-sync`, both modes add
`ssd:CrdtSyncService` (see [collaboration](collaboration.md)).
