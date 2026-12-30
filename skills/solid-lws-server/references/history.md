# Version history and trash

The native server can retain data resource states and move deleted data resources or entire LWS subtrees to a trash container. Both services are off by default. They require the memory or embedded index backend; an HTTP index with either service enabled is refused at startup.

| Environment variable | Default | Effect |
|---|---|---|
| `SOLID_SERVER_VERSIONS` | unset | `1` retains superseded data resource states and mounts version routes. |
| `SOLID_SERVER_TRASH` | unset | `1` moves deleted data resources and recursive LWS deletes to trash. |
| `SOLID_SERVER_VERSIONS_MAX` | `20` | Positive maximum retained states per resource, excluding its live state. |
| `SOLID_SERVER_VERSIONS_RETENTION` | `P30D` | Positive day/time XSD duration for retained versions. |
| `SOLID_SERVER_TRASH_RETENTION` | `P30D` | Positive day/time XSD duration for trash entries. |

Retention accepts day, hour, minute and second components, for example `P30D` or `P1DT12H`. Calendar year/month components are not accepted. Each background pass selects and removes a bounded set of expired records, oldest first, and reclaims bytes after removing their index references. Version listings and expiry use numeric commit order to break ties between equal modification times.

The container image accepts these settings through its environment. Solid Suite deployments enable both services explicitly:

```sh
SOLID_SERVER_VERSIONS=1
SOLID_SERVER_TRASH=1
```

## Versions

Solid serves `GET /.versions/?resource=<absolute-resource-IRI>` as Turtle or expanded JSON-LD. LWS serves `GET /.lws/versions/?resource=<absolute-resource-IRI>` as `application/lws+json`. Percent-encode the query parameter. Each listing includes the retained states and the live resource as the final entry, with its ETag and modification time. Thus an initial state followed by two overwrites lists three states. LWS resources are initially created by POST, as in the existing protocol.

A retained state is read-only at `/.versions/<sha>/<id>` or `/.lws/versions/<sha>/<id>`. Its response includes its retained `ETag`, `Memento-Datetime`, and a `Link` with `rel="original"`. Reads of original resources advertise a `rel="version-history"` link. The catalog advertises `ssd:VersioningService` with an IRI endpoint (`/.versions/` or `/.lws/versions/`) and a separate literal `ssd:listingTemplate` valued `<endpoint>?resource={resource}`, alongside the `ssd:Versioning` capability. `ssd:listingTemplate` and the listing property `ssd:etag` are solid-sd draft additions. RDF listings identify the original resource with `http://www.iana.org/assignments/relation/original`. Versions are authorized against the original resource's current read permissions. An attached ODRL policy that denies reading the resource closes its versions too, and its copy in the trash, which a storage controller can then still list, restore and purge; a policy's permission opens neither.

To restore a version, GET it and PUT its bytes to the live resource with `If-Match` for the current live ETag. This creates another history entry. Containers, access-control documents ending in `.acl` or `.acr`, LWS metadata and service records are not versioned. At the index record ceiling an overwrite exchanges its oldest retained state for the newly retained state; when no retained slot exists, only the live state is kept. Blob storage admission still applies to newly written bytes.

## Trash

The Solid trash container is `/.trash/`; the LWS trash container is `/.lws/trash/`. GET lists visible entries. GET of a member returns its original bytes and `Link: <original-resource-IRI>; rel="original"`. Solid listings carry `dct:modified` equal to the trash time. LWS members expose it in their linkset's `self.modified` attribute, through `GET <member>.meta`.

Move a data resource to trash with either DELETE of the resource or POST to the trash endpoint:

```http
POST /.trash/
Content-Type: application/json

{"resource":"https://pod.example/note"}
```

POST uses the same authorization, preconditions and atomic move as DELETE, and returns `201 Created` with `Location` pointing to the trashed copy. In LWS mode, use `/.lws/trash/`. The catalog advertises `ssd:TrashService` and the `ssd:Trash` capability. A POST body must contain exactly one of `resource` or `restore`, valued as a URL string; both keys or neither returns `400 Bad Request`.

Restore a trash member with:

```http
POST /.trash/
Content-Type: application/json

{"restore":"https://pod.example/.trash/<id>"}
```

The response is `201 Created` with `Location` pointing to the original resource in Solid mode, or a fresh identifier under the original parent for an individual LWS data resource. The target must be absent and its parent must already exist; otherwise restore returns `409 Conflict`. Restore also requires create permission on the parent. Solid restore additionally requires Write on the target, using its inherited permissions. LWS restore takes the create path's locks. Parents are not created during restore.

DELETE of a trash member purges it. Purge and permanent resource deletion also remove that resource's retained history. History follows the resource through trash. A move emits a live Delete notification, sent to subscribers who could read the document when it was moved; restore emits Create; purge emits no live notification.

Trash entries are visible to a Solid caller with Control on the storage root, or the LWS owner. Under Web Access Control, a deleting agent may also access its own entry when it could read the resource at deletion time; [under ACP](access-control-policy.md) it may not. Listings apply the same permissions as member reads, restore and purge.

### Access rules of a document

On the Solid surface a document's own access rules (`<document>.acl`, or [under ACP](access-control-policy.md) `<document>.acr`) move to the trash with it, in the same transaction. While they are there they govern nothing and are not readable, neither at their old name nor below `/.trash/`. Restore puts them back with the document, and purge and expiry remove them with the entry.

A restore answers `409 Conflict` while access rules are stored at the name the document's own had when it was deleted, whether or not the document had rules of its own, and changes nothing. Replacing rules that somebody stored since would lose them, and keeping them could give the document more access than it had. Move or delete them, then restore. Entries stored by an earlier version left the rules in place; they restore as before, under the rules stored at that name.

### Recursive LWS deletion

With trash enabled, send `DELETE /folder/` with `Depth: infinity` to move a container and all its descendants into one trash member. A POST to `/.lws/trash/` with the same header and `{"resource":"https://pod.example/folder/"}` also returns the member URL in `Location`. Without the header, a nonempty container returns `409` and an empty container is deleted permanently. The catalog advertises `ssd:RecursiveDelete` independently of trash.

A data document whose name ends in `.acl` or `.acr` anywhere in the tree makes the entire move return `409 Conflict`. The tree stays live and the server creates no trash member. Containers named `reports.acl/` or `reports.acr/` are allowed.

Delete requires Delete on every resource and Read on every container. The owner can see the entire trash member. A deleting agent can see it only if they could read every resource at deletion. GET the member to browse its contained resources. Each folder links up to its parent in the trash hierarchy. Listings include `format` for data resources. Folder linksets omit `size` because the server generates the listing on request. Restore and purge operate only on the top-level member, and expiration purges the entire tree.

POST the member URL as `restore` to return the tree to its original URLs. This preserves linkset anchors, creators, types, links, content ETags and retained version history. The restore transaction sets a new live modification time for every resource and container. Conditional requests, listing dates and data linksets use that time. Retained versions keep their original timestamps. Restore requires Create on the original parent and on each restored container receiving children. A missing original parent or an occupied destination returns `409` and leaves the entry intact. On success the response is `201` with the original container URL in `Location`. A committed move announces Delete for each resource, descendants first. A committed restore announces Create, parents first.

## Storage API

`Store::trash_resource` returns the private member IRI committed by the atomic move; protocol adapters translate it to the public `Location` without listing trash. `HistoryConfig` configures `CompositeStore::with_history` before router assembly. `TrashFields::rules` names the document's own access rules, which move and return in the same transaction; it is `None` on the LWS surface and in entries stored before that field existed. The builder returns a result and refuses enabled history over an index that is not exclusively held, including the HTTP backend. The index trait exposes `replace_meta_retaining`, `move_to_trash` and `restore_from_trash`; their defaults return `SparqError::Unsupported`, with no sequence of ordinary writes substituted. Memory performs each operation under its index lock; embedded storage commits every effect through one journal transaction. `replace_meta_retaining` returns `Vec<String>` containing only blob keys pruned by its committed transaction, including the superseded key when no retained slot is available. The composite store reclaims those keys. `VersionEntry` and `TrashEntry` carry typed side fields without changing `ResourceMeta`. Private index IRIs stay outside live containment and map to public URLs on the history routes.

Permanent deletion also returns its retired history keys from the same index transaction through `delete_resource_retiring`, so `CompositeStore` can reclaim them without a separate history lookup, including when the services are disabled after an earlier run. Backends without history support retain their existing delete path while both services are off.

`Store::delete_with_rules` and `SparqClient::delete_with_rules` delete a document or an empty container, its versions and the access rules the caller names in one index operation, in every backend, and report absent and non-empty resources without a change. The Solid surface's `DELETE` and the removal of a trash entry use them. Their defaults refuse, so a store or index of your own must implement them, and a wrapper must forward them.

For native LWS subtrees use `history::Subtree::capture` with the locked live member IRIs in descendant-first order. `Store::change_subtree` delegates the complete `SubtreeOp` to `SparqClient::change_subtree`. Both supported indexes check the captured pointers and edges before applying the operation. Only the root carries trash fields. The private container holds its children under relative names and the metadata records remain separate from membership. Moving or restoring reuses the existing blob references and content quota slots. Both transactions update the original parent’s index timestamp with the containment edge. Listings use the later of this time and the LWS metadata timestamp, so a failed metadata write cannot bring back an older listing date on restart. `Subtree::retained` loads the private tree for restore or purge. `Store::restore_trash` and `Store::purge_trash` also accept the subtree member. A purge returns the retired blob keys for immediate cleanup. The transaction checks for surviving references, including holds, and marks each unreferenced key for recovery. If a request stops or an expiry pass times out after commit, history sweeps and LWS startup retry outstanding reclaims without requiring periodic orphan reconciliation. Each sweep processes expired records first, then rotates through pending keys with a separate batch limit and deadlines for the batch and each key. A timed-out key stays marked for retry.
