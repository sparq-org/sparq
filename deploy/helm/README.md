# sparq Helm chart (`deploy/helm/sparq/`)

Helm chart for **sparq-server** (W3C SPARQL 1.1 Protocol HTTP server) and
**sparq-lws-core** (native Solid/LWS server).
Part of the cloud-deploy epic sq-3vjdr; see
`research/cloud-deploy-architecture.md` for the full design record.

## Secure-defaults posture (R9 — R1/R2/R4/R8)

> sparq-server is **open-by-default** at the image layer: it ships
> `SPARQ_ALLOW_REMOTE=1` and starts with NO auth unless `SPARQ_AUTH_TOKEN` is set.
> Anyone who can reach the published port can read AND write the dataset.
> **This chart enforces auth at the template layer** — do NOT remove the
> `auth.existingSecret` wiring.

The chart implements every applicable secure-default rule from the design record:

| Rule | What the chart does |
|------|---------------------|
| R1 — auth ON by default | `auth.existingSecret` is required for `server=sparq-server`; chart errors at render time if unset |
| R2 — no anonymous write | Token gates writes (set `auth.requireTokenForReads: true` to also gate reads); LWS is fail-closed by default |
| R3 — TLS at the edge | [GPT-5.6] The built-in ingress-nginx Ingress refuses to render without a TLS Secret and forces HTTP-to-HTTPS redirects |
| R4 — secrets in the store, never inlined | Token comes from an **existing** k8s Secret via `secretKeyRef`; no literal in `values.yaml` |
| R5 — least-priv identity | `ServiceAccount` created with `automountServiceAccountToken: false`; no cluster-admin |
| R6 — intended ingress only | [GPT-5.6] The Service is fixed to `ClusterIP`; public traffic can only use the optional TLS Ingress |
| R7 — per-server health path | `/health` (sparq-server) or `/livez`+`/readyz` (lws); parameterised in `_helpers.tpl`, never a shared constant |
| R8 — non-root + read-only rootfs | [GPT-5.6] Non-overridable workload settings use `runAsNonRoot: true`, `readOnlyRootFilesystem: true`, and `capabilities.drop: [ALL]`; `/data` and `/tmp` are separate writable volumes |

## Quick install (sparq-server)

```sh
# 1. Create the auth-token Secret (never commit this token to git)
kubectl create namespace sparq
kubectl create secret generic sparq-auth-token \
  --namespace sparq \
  --from-literal=SPARQ_AUTH_TOKEN=$(openssl rand -hex 32)

# 2. Install the chart
helm install sparq ./deploy/helm/sparq \
  --namespace sparq \
  --set auth.existingSecret=sparq-auth-token

# 3. Port-forward and query
kubectl port-forward -n sparq svc/sparq 3030:3030

# Leave the forward running. Run the query in a second terminal.
curl -H "Authorization: Bearer <your-token>" \
     -H "Content-Type: application/sparql-query" \
     --data "SELECT * WHERE { ?s ?p ?o } LIMIT 10" \
     http://localhost:3030/sparql
```

## Quick install (lws)

```sh
# lws is fail-closed: anonymous mutation rejected, DPoP required, HTTPS-only WebIDs.
# An external OIDC IdP and a public base URL are required at boot.
helm install sparq-lws ./deploy/helm/sparq \
  --namespace sparq \
  --create-namespace \
  --set server=lws \
  --set lws.trustedIssuer=https://solidcommunity.net \
  --set lws.baseUrl=https://lws.example.com \
  --set ingress.enabled=true \
  --set ingress.host=lws.example.com \
  --set 'ingress.annotations.cert-manager\.io/cluster-issuer=letsencrypt-prod' \
  --set ingress.tls.enabled=true \
  --set ingress.tls.secretName=lws-tls
```

## Plain-manifest quickstart (no Helm)

See `deploy/helm/quickstart/sparq-server-quickstart.yaml` for a plain workload
manifest. [GPT-5.6] Create the namespace and `sparq-auth-token` Secret with the
commands in its header before applying it; the committed manifest contains no
Secret value or editable credential placeholder.

## Key values

| Value | Default | Description |
|-------|---------|-------------|
| `server` | `sparq-server` | `sparq-server` or `lws` |
| `image.repository` | selector-dependent | [GPT-5.6] Empty selects `ghcr.io/sparq-org/sparq-server` or `ghcr.io/sparq-org/sparq-lws-core`; set only for a fork/private registry |
| `image.tag` | `""` (chart appVersion) | Image tag |
| `replicaCount` | `1` | [GPT-5.6] Fixed for both servers; neither current writable data path is safe to replicate behind one Service |
| `auth.existingSecret` | `""` | **Required** for `server=sparq-server` — name of an existing k8s Secret |
| `auth.tokenKey` | `SPARQ_AUTH_TOKEN` | Key within the Secret |
| `auth.requireTokenForReads` | `false` | Also gate reads with the token |
| `service.type` | `ClusterIP` | [GPT-5.6] Fixed value; direct `LoadBalancer`/`NodePort` exposure is rejected |
| `service.port` | server port | Optional cluster-internal Service port override |
| `ingress.enabled` | `false` | Enable the ingress-nginx Ingress; host and TLS values then become required |
| `ingress.tls.enabled` | `false` | Must be `true` whenever the Ingress is enabled |
| `persistence.enabled` | `false` | PVC at `/data` for either server; LWS sets `SOLID_SERVER_DATA_DIR=/data` and uses `Recreate` |
| `persistence.existingClaim` | `""` | Existing PVC to mount instead of creating one; requires `persistence.enabled=true` |
| `persistence.storageClass` | `""` | Cluster default; for LWS choose a block volume (EBS, PD, Azure Disk), never EFS, Azure Files, or NFS |
| `persistence.accessMode` | `ReadWriteOnce` | Required for LWS; the index needs file locking and fsync semantics on a block volume filesystem |
| `persistence.size` | `10Gi` | Requested capacity when creating a PVC |
| `lws.trustedIssuer` | `""` | **Required** for `server=lws` — OIDC IdP URL |
| `lws.baseUrl` | `""` | **Required** for `server=lws` — public https base URL |

Full value reference: `deploy/helm/sparq/values.yaml`.

## Replica safety

[GPT-5.6] The chart rejects `replicaCount` values other than one. `sparq-server`
has an independent writable in-memory store per pod. The LWS index and blob
store are single-instance; Redis replay protection alone does not make them safe
to share across replicas. With `server=lws` and `persistence.enabled=true`, the
chart sets `SOLID_SERVER_DATA_DIR=/data` and uses `Recreate` to stop the previous
pod before opening the same data directory. Persistence remains disabled by default.

With `server=sparq-server` and `persistence.enabled=true` the chart uses `Recreate`
too, because the volume and the store on it belong to one pod. Expect a short
downtime during an upgrade. The volume alone only holds files that you load at the
start. To keep SPARQL updates across restarts, add these values. The store needs a
folder of its own on the volume, because the server puts its lock beside it and
renames it when it compacts:

```yaml
persistence:
  enabled: true
sparqServer:
  extraArgs: ["--persist", "/data/store"]
```

Reuse the top-level `persistence` values for either server; there is no separate
`lws.persistence` block. Add these values to the LWS configuration above to
persist the embedded index, filesystem blobs, and format marker together:

```yaml
server: lws
replicaCount: 1
persistence:
  enabled: true
  accessMode: ReadWriteOnce
  # storageClass: <your block-volume StorageClass>
  # existingClaim: <your pre-provisioned block-volume PVC>
```

Before production, apply the [network lockdown](../lws-network-lockdown.md): operator routes off the public
listener, storage reachable only by the server's identity, and audit logging on.

The index requires a filesystem on a **block volume** (EBS, PD, Azure Disk).
**Network filesystems (EFS, Azure Files, NFS) are unsupported** because file
locking and fsync semantics are part of the storage contract. `ReadWriteOnce`
alone does not establish the filesystem type; verify the StorageClass and any
existing claim. Keep one replica and **stop the server before backing up** the
whole volume, including `index/`, `blobs/`, and `format.json` (backup procedure: P0-8 of issue #7188).

## CI validation

`helm lint`, adversarial `helm template` cases, and strict `kubeconform` validation
run in `.github/workflows/deploy-lint.yml` after a merge that changes `deploy/helm/**`,
or when it is started by hand.
The schema checks the selector, HTTPS URLs, TLS settings, Secret refs,
Service exposure, and single-replica LWS storage settings before Kubernetes sees a
manifest. The workflow is separate from the native Rust engine gate (`ci-fast`).

To run locally:

```sh
helm lint ./deploy/helm/sparq --set auth.existingSecret=my-secret
helm template sparq ./deploy/helm/sparq --set auth.existingSecret=my-secret
```
