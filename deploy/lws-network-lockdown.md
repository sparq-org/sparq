# Lock down a native Solid or LWS deployment

Encryption at rest protects bytes that leave the server's control. This page covers the
rest: who can reach the operator routes, the data volume, the bucket and the keys, and
what the cloud records about it. Apply it together with
[encryption at rest](../skills/solid-lws-server/SKILL.md#encryption-at-rest).

## Threat model

Blob encryption protects lost or stolen volumes and snapshots, cloud or backup operators
who can read the byte plane but hold no key grant, and storage administrators without the
key-encryption key. It does not protect against root on the running host, who can read
process memory and the memory-mapped index.

**The index directory holds the RDF graph in plaintext on disk.** Put
`SOLID_SERVER_DATA_DIR` on a block volume encrypted with a customer-managed key (EBS,
Azure Disk, Persistent Disk or dm-crypt), and encrypt its snapshots with the same class of
key. Resource names, metadata and access-control documents are in that index.

## What the server guarantees

- Unless you turn on the read-replica feed, no operator route returns resource bytes or
  index rows. The feed is off by default and returns the whole index to whoever holds its
  token: see below. A snapshot answers with its timestamp, and an accepted drain or
  key-maintenance call with a status alone. A handover answers with a log position, a digest
  and names of replicas. `/livez` and `/readyz` report health only.
- An operator credential is not a data credential. Neither `SOLID_SERVER_SNAPSHOT_TOKEN`
  nor `SOLID_SERVER_DRAIN_TOKEN` opens a resource, a query endpoint or a key-maintenance
  route.
- `/sparql` in Solid mode and `/.lws/sparql` in LWS mode answer from the resources the
  caller may read. An operator route never widens that set.
- Wrapped data keys are internal index records. Only the read-replica feed
  returns them over HTTP. No resource path addresses them and query results never contain them.

`crates/sparq-lws-core/tests/lockdown.rs` checks the first two against the real executable
in both protocols, for the operator and probe routes a default build serves and, in a build
with `crypt`, for the key-maintenance routes over encrypted storage.
`tests/sparql_endpoint.rs` and `tests/lws_sparql.rs` in the same crate check the third, and
`src/store/blob_crypt/tests.rs` checks the last.

## Keep operator routes off the public listener

Reject `/admin/*` at the load balancer or ingress and call those routes on loopback or a
private management path with TLS.

- `/admin/snapshot` and `/admin/drain` have an operator token each and exist only while that
  token is set. Leave the token unset to remove the route. Inject each token from a secret
  manager and never reuse one for another purpose.
- `/admin/ship`, `/admin/ship/head` and `/admin/ship/image`, in builds with `log-shipping`,
  exist only while `SOLID_SERVER_SHIP_TOKEN` is set. They hand a read replica the index: names,
  metadata, access-control documents, RDF and, with encryption, wrapped data keys, but no
  stored bodies. Leave the token unset without replicas. With them, allow the routes only from
  the replicas over TLS, and protect the token and each replica's data volume like the writer's
  own index.
- `/admin/handover`, on a writer with the feed, takes the drain token. Whoever holds that
  token can stop the writer, by a drain or by a handover. Neither returns index rows.
- Key-maintenance routes below `/admin/crypt/`, in builds that serve them, have no operator
  token to unset. They accept a signed-in caller with Write access to the storage root
  (Modify in LWS mode), so grant that access only to administrators.

In both protocols a resource may be created below `/admin/`; blocking the prefix publicly
also hides such a resource.

Allow inbound traffic only from the load balancer. Allow outbound traffic only to the
OIDC issuers, identity documents and webhook targets the deployment needs, the storage
endpoint, and the key service. A private endpoint (AWS VPC endpoint, Azure Private
Link, Google Private Service Connect) keeps the storage and key traffic off the internet.

## Let only the server's identity reach storage

Give each server its own workload identity: an ECS task role, an Azure managed identity or
a Google service account. Do not share it with build, backup or administration jobs.

**Data volume.** Run the server as a dedicated operating-system user, `chmod 700` the data
directory, and mount the volume into that one workload. Keep the key-encryption key file
outside the data directory with mode `0600`, so a copy of the volume does not contain it.

**S3.** Turn on Block Public Access. Grant the task role only object reads, writes and
deletes below the configured prefix, and `s3:ListBucket` restricted to that prefix. Start
from [`aws/lws-blob-bucket-policy.json`](aws/lws-blob-bucket-policy.json), which denies the
data actions to every other principal and denies requests without TLS. Replace its
placeholders before applying it. It covers the whole bucket, whatever the prefix, so use a
bucket dedicated to this server. It leaves the bucket's own configuration to
administrators, so a mistake in it can be corrected.

A snapshot copy or a restore job needs its own role. Add that role to the policy for the
duration of the job.

**Azure Blob Storage.** Disable shared-key access and public blob access. Assign
`Storage Blob Data Contributor` to the managed identity at container scope. Give the server
a private endpoint or a virtual-network rule on the storage account, and only then set the
account's default network action to deny, which otherwise locks the server out too.

**Google Cloud Storage.** Enforce uniform bucket-level access and public access prevention.
Grant `roles/storage.objectUser` on the bucket to the service account alone, and remove the
legacy project-wide bucket bindings. Roles inherited from the project, a folder or the
organization still apply to the bucket: remove those that can read objects, such as
`roles/storage.admin`.

**Keys.** Only the server's identity may unwrap. Key administrators may manage and rotate
a key and hold no decrypt permission. Moving to another key needs further grants for the
server's identity ([AWS](aws/README.md), [Azure](azure/README.md)): remove them, and the
grants on the previous key, once the rewrap has succeeded.

None of this is a boundary against someone who can change the policies themselves. An
administrator can remove the bucket policy or assign themselves a data role, and then read
the objects. Keep those permissions to few people and alert on their use, as below.
Encryption at rest still protects the bodies from an administrator who cannot unwrap keys.

## Turn on audit logging

Audit logs show a direct read of the bucket or an unexpected unwrap, neither of which
passes through the server. Recording either needs a setting that is off by default.

| Cloud | Storage reads and writes | Key use | Policy and role changes |
| --- | --- | --- | --- |
| AWS | CloudTrail **data events** for the bucket's objects | CloudTrail management events, without excluding AWS KMS events | CloudTrail management events |
| Azure | Diagnostic setting on the blob service: `StorageRead`, `StorageWrite`, `StorageDelete` | Diagnostic setting on the vault: `AuditEvent` | Activity log |
| Google Cloud | Data Access audit logs for Cloud Storage: `DATA_READ`, `DATA_WRITE` | Data Access audit logs for Cloud KMS | Admin Activity audit logs |

Turn on the load balancer's or ingress's access log as well. A request refused there reaches
neither the server nor the storage, so none of the logs above records it.

Send the logs to an account or project that the server's identity cannot write to or
delete from. Alert on a principal other than the server that reads an object or uses the
key, and on every change to the bucket policy, the key policy and the roles that reach
either.

Object names are opaque blob keys, so the storage logs carry no resource names. The other
logs can. An access log records request paths. CloudTrail records a KMS encryption context
in clear, and a key provider that binds data keys to their pod puts the pod's name there.
Restrict who can read them.

## Check the result

1. From outside, `POST /admin/snapshot` must be refused by the load balancer.
2. As an administrator without the server's identity, a read of one object must be denied.
   If it succeeds, look for an inherited or self-assigned role.
3. The first attempt must appear in the load balancer's access log and the second in the
   storage audit log.
4. The volume and its latest snapshot must report the customer-managed key.
