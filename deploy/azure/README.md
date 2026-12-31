<!-- [SONNET-4.6] sq-zcou4 — Azure Container Apps Deploy-to-Azure for sparq-server + sparq-lws-core. -->
<!-- [GPT-5.6] Stronger-tier IaC security/correctness review fixes. -->

# Azure one-click deploy (sq-zcou4)

Bicep templates (with compiled ARM JSON) for running sparq on **Azure Container Apps**
with managed HTTPS. The sparq-server deployment creates a dedicated Key Vault and a
user-assigned identity with get-only access; LWS needs no Azure runtime identity or secret.

Two templates:

| Template | Image | Port | Health path | Status |
|---|---|---|---|---|
| `sparq-server/` | `ghcr.io/sparq-org/sparq-server` | 3030 | `GET /health` | Available |
| `lws/` | `ghcr.io/sparq-org/sparq-lws-core` | 3000 | `GET /livez` + `GET /readyz` | Ready for evaluation: pods are kept in memory |

---

## Secure-defaults notice (R1/R2/R4/R9)

> **sparq-server is open-by-default at the image layer.** It bakes `SPARQ_ALLOW_REMOTE=1`
> and ships with no auth. Anyone who reaches the published port can read AND write the
> dataset. **The sparq-server template enforces auth ON** by storing `SPARQ_AUTH_TOKEN` in
> a dedicated Azure Key Vault, exposing it to Container Apps through a managed-identity
> Key Vault reference, and injecting it via `secretRef`. The literal value never appears in
> template outputs or logs. Do not remove the Key Vault or `secretRef` wiring.

Secure defaults enforced per `research/cloud-deploy-architecture.md`:

- **R1 (auth ON):** `SPARQ_AUTH_TOKEN` is a required `secureString` with a minimum length,
  written to the template's dedicated Key Vault, and always injected through `secretRef`.
- **R2 (no anonymous write):** Unauthenticated writes return 401. sparq-lws-core is
  fail-closed by design; anonymous mutation is rejected at the image layer. No dev escape
  hatches (`SOLID_SERVER_ALLOW_LOOPBACK`, `SOLID_SERVER_SEED_*`) appear in any template.
- **R3 (TLS at edge):** Container Apps terminates HTTPS automatically on the
  `*.azurecontainerapps.io` FQDN. `allowInsecure: false` is set on both templates, so Azure
  redirects plaintext HTTP to HTTPS before credentials reach the application.
- **R4 (Key Vault):** No literal token, password, or key exists in any committed file. The
  sparq-server runtime token lives in a dedicated Key Vault; the sample parameter file shows
  how an existing vault can securely supply the deployment input.
- **R5 (least privilege):** sparq-server gets a dedicated user-assigned identity whose access
  policy permits only `secrets/get` in its one-secret vault. LWS requires no cloud API access,
  so it creates no identity or role.
- **R6 (ingress on app port only):** External ingress is enabled on the app's `targetPort`
  only (3030 for sparq-server, 3000 for lws). Management or debug ports are not public.
- **R7 (health probes):** Container Apps liveness + readiness + startup probes wired per
  server: `healthPath=/health` (sparq-server) and `livenessPath=/livez` plus
  `readinessPath=/readyz` (LWS). These are separate, server-specific parameters.
- **R8 (non-root / rootfs):** Both images run non-root and the templates never override the
  image user. Container Apps API `2024-03-01` does not expose Kubernetes-style
  `securityContext` or `readOnlyRootFilesystem` on a container, so the templates do not emit
  unsupported properties that Azure would reject or ignore.

---

## sparq-server — Deploy to Azure

<!-- [GPT-5.6] Keep the single-writer constraint visible beside the deployment entry point. -->
> **Note on replicas:** sparq-server keeps a separate in-memory dataset in every replica. This
> template pins both `minReplicas` and `maxReplicas` to `1` so SPARQL UPDATE requests cannot
> silently diverge across replicas. Raise these limits only after wiring a shared persistent
> backing store; this template does not provision one.

### Prerequisites

1. An Azure subscription with the `Microsoft.App`, `Microsoft.OperationalInsights`,
   `Microsoft.KeyVault`, and `Microsoft.ManagedIdentity` providers registered.
2. A resource group in the target region.
3. The auth token value you will inject (generate one: `openssl rand -hex 32`).

### Deploy-to-Azure button

[![Deploy to Azure](https://aka.ms/deploytoazurebutton)](https://portal.azure.com/#create/Microsoft.Template/uri/https%3A%2F%2Fraw.githubusercontent.com%2Fsparq-org%2Fsparq%2Fmain%2Fdeploy%2Fazure%2Fsparq-server%2Fazuredeploy.json)

The portal will prompt you for parameters including `authToken`. Supply a strong random
value — the portal sends it to ARM as a `securestring`, and the deployment writes it into
the dedicated Key Vault. It is not logged or exposed in deployment outputs.

### CLI deploy

```bash
# 1. Create a resource group (if needed)
az group create --name sparq-rg --location eastus

# 2. Deploy — supply the auth token directly (it is a securestring; not logged)
az deployment group create \
  --resource-group sparq-rg \
  --template-file deploy/azure/sparq-server/main.bicep \
  --parameters authToken="$(openssl rand -hex 32)"

# Or, using the compiled ARM JSON:
az deployment group create \
  --resource-group sparq-rg \
  --template-file deploy/azure/sparq-server/azuredeploy.json \
  --parameters authToken="$(openssl rand -hex 32)"
```

### Supply the deployment parameter from an existing Key Vault

The template always creates a dedicated runtime Key Vault. To avoid passing the initial token
on the CLI, an existing source vault can provide the secure deployment parameter. ARM parameter
references require template-deployment access on that source vault:

```bash
# Create a key vault and store the token
az keyvault create --name sparq-kv --resource-group sparq-rg --location eastus \
  --enabled-for-template-deployment true
az keyvault secret set --vault-name sparq-kv --name sparq-auth-token \
  --value "$(openssl rand -hex 32)"

# Deploy using the parameters file (edit azuredeploy.parameters.json with your vault ID)
az deployment group create \
  --resource-group sparq-rg \
  --template-file deploy/azure/sparq-server/main.bicep \
  --parameters @deploy/azure/sparq-server/azuredeploy.parameters.json

# No post-deploy grant is needed: the template creates the runtime identity and its
# get-only access policy before Container Apps resolves the runtime secret reference.
```

### Post-deploy

The deployment outputs `fqdn`, `sparqlEndpoint`, and `keyVaultName`. Your SPARQL endpoint is:

```text
https://<fqdn>/sparql
```

Test with the auth token:

```bash
curl -H "Authorization: Bearer <your-token>" \
  --get --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 1' \
  "https://<fqdn>/sparql"
```

---

## sparq-lws-core — Deploy to Azure

**Durability limit:** the template mounts no persistent volume, so the server keeps its pods in
memory. When the replica is replaced, or scaled to zero, they are gone. For lasting data, run the
image where it can have a
[block volume of its own](../../skills/solid-lws-server/SKILL.md#running-durably-in-a-container).
Azure Files is not one.

Before production, apply the [network lockdown](../lws-network-lockdown.md): operator routes off the public
listener, storage reachable only by the server's identity, and audit logging on.

> **Note on replicas:** the template hard-pins `maxReplicas: 1`, because every replica has its own
> pods: two behind one address would answer from different data. A shared Redis
> (`SOLID_SERVER_REPLAY_REDIS_URL`) does not change that. It only shares the check for replayed
> DPoP proofs. To serve more reads, add [read replicas](../../skills/solid-lws-server/references/read-replicas.md).

### Deploy-to-Azure button

[![Deploy to Azure](https://aka.ms/deploytoazurebutton)](https://portal.azure.com/#create/Microsoft.Template/uri/https%3A%2F%2Fraw.githubusercontent.com%2Fsparq-org%2Fsparq%2Fmain%2Fdeploy%2Fazure%2Flws%2Fazuredeploy.json)

### CLI deploy

```bash
# LWS requires a trusted HTTPS OIDC issuer. By default, the template derives its public HTTPS
# base URL from the Container Apps environment during the first deployment. After configuring
# a custom domain, pass its HTTPS origin with --parameters solidBaseUrl=https://solid.example

az group create --name sparq-lws-rg --location eastus

az deployment group create \
  --resource-group sparq-lws-rg \
  --template-file deploy/azure/lws/main.bicep \
  --parameters solidTrustedIssuer="https://YOUR-OIDC-ISSUER"
```

---

## Customer-managed blob encryption keys (Azure Key Vault)

The published image has this provider. Set
`SOLID_SERVER_CRYPT_PROVIDER=azure-kv` plus `SOLID_SERVER_CRYPT_AZURE_KEY_URL` to the
versionless key URL (`https://<vault>/keys/<name>`). The server calls `wrapKey`/`unwrapKey`
with a managed identity; `SOLID_SERVER_CRYPT_AZURE_WRAP_ALG` chooses `RSA-OAEP-256`
(default) or `A256KW`, the latter for an AES key on Managed HSM. Set
`AZURE_CLIENT_ID` to the client id of the user-assigned identity that holds the grant below.
App Service and Container Apps always need it: without it they answer for the system-assigned
identity, even when only a user-assigned one is attached. A virtual machine needs it when it
has more than one identity.

**Choosing the algorithm.** Both keep data keys confidential and bind each genuine wrapped key
to its pod and storage scheme. Only `A256KW` also authenticates it. `RSA-OAEP-256` is
public-key encryption, so someone who can write the index volume **and** read the RSA public
key (any principal with `keys/read`) can install a wrapped key holding a data key they chose.
The server would then encrypt that pod's new bodies under a key they know. Use `A256KW` on
Managed HSM where that matters; otherwise restrict write access to the index and `keys/read`
on the vault.

`crypt-key-vault-access.bicep` grants that identity the two data-plane operations the provider
calls on a Key Vault key:

```bash
az deployment group create --resource-group sparq-lws-rg \
  --template-file deploy/azure/crypt-key-vault-access.bicep \
  --parameters vaultName=<VAULT> keyName=blob-kek \
               workloadPrincipalId=<IDENTITY_PRINCIPAL_ID> rbacAuthorization=true
```

On an RBAC vault the assignment is scoped to the single key and uses the built-in **Key Vault
Crypto Service Encryption User** role: read key metadata, wrap and unwrap. On a legacy
access-policy vault the snippet writes a policy listing only `wrapKey` and `unwrapKey`;
access policies cannot be scoped to one key, which is a reason to prefer an RBAC vault.

Neither path grants a human principal `unwrapKey`, and neither removes a grant that already
exists. The Key Vault Administrator, Key Vault Crypto Officer and Key Vault Crypto User roles
all include it, so review who holds them, and who can assign roles, on this vault.

A Managed HSM does not use Azure RBAC for keys, so the Bicep file does not apply to it. Assign
the equivalent local role on the one key instead, and set
`SOLID_SERVER_CRYPT_AZURE_WRAP_ALG=A256KW`:

```bash
az keyvault key create --hsm-name <HSM> --name blob-kek \
  --kty oct-HSM --size 256 --ops wrapKey unwrapKey
az keyvault role assignment create --hsm-name <HSM> --scope /keys/blob-kek \
  --role "Managed HSM Crypto Service Encryption User" \
  --assignee-object-id <IDENTITY_PRINCIPAL_ID> --assignee-principal-type ServicePrincipal
```

**Rotation.** A new key version in the vault applies to new data keys at once. Existing records
keep the version that wrapped them, which must stay enabled until POST `/admin/crypt/rewrap`
answers 204, or, if it times out first, the server log says `key rewrap complete` for it: that
wraps each data key again under the current version. Give the server the
versionless key URL, or the pinned version keeps being used.

To move to a different key, also from Key Vault to Managed HSM, grant the identity both keys,
set `SOLID_SERVER_CRYPT_AZURE_PREVIOUS_KEY_URL` to the old key URL and
`SOLID_SERVER_CRYPT_AZURE_KEY_URL` to the new one, and restart. `SOLID_SERVER_CRYPT_AZURE_WRAP_ALG`
names the algorithm of the new key; each record states its own. After the rewrap succeeds,
unset the previous key, restart, and remove its grant. Keep the previous key or version enabled
for as long as a backup or online snapshot from before the rewrap may be restored.

Only the public Azure cloud is supported: the token audience is fixed to `vault.azure.net` or
`managedhsm.azure.net`, so a vault in a sovereign cloud refuses the server's token.

Key Vault's wrap operations accept no additional authenticated data, so the server seals a
commitment to the pod and storage scheme alongside the data key inside the wrapped block and
checks it after unwrapping; a data key it issued for one pod fails closed under another pod's
context.

Turn on the vault's `AuditEvent` diagnostic setting so each `unwrapKey` is auditable. **The
sparq index directory holds the RDF graph in plaintext on disk**, so it must sit on a
CMK-encrypted Azure Disk; byte-plane encryption does not protect against a root
administrator on the running host.

---

## Rebuilding the ARM JSON from Bicep

The `azuredeploy.json` files are compiled outputs of the Bicep sources. To rebuild:

```bash
az bicep build --file deploy/azure/sparq-server/main.bicep \
  --outfile deploy/azure/sparq-server/azuredeploy.json
az bicep build --file deploy/azure/lws/main.bicep \
  --outfile deploy/azure/lws/azuredeploy.json
```
