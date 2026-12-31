<!-- [SONNET-4.6] sq-17rgw — AWS CloudFormation Launch-Stack deploy for sparq-server + sparq-lws-core. -->
<!-- [GPT-5.6] Provider-specific security/correctness review fixes. -->

# AWS CloudFormation deploy (sq-17rgw)

CloudFormation templates for running sparq on AWS **ECS Fargate** with an
**Application Load Balancer** and **HTTPS via ACM**.

Two templates. Run the commands from the repository root. Both servers keep their data in
memory here, so an update of the stack empties them. For the Solid server ECS stops the old task
first, so that two tasks never answer with different pods: expect a short downtime.

| Template | Image | Port | Health path | Status |
|---|---|---|---|---|
| `sparq-server.yaml` | `ghcr.io/sparq-org/sparq-server` | 3030 | `GET /health` | Available |
| `sparq-lws.yaml` | `ghcr.io/sparq-org/sparq-lws-core` | 3000 | `GET /readyz` | Ready for evaluation: pods are kept in memory |

---

## Secure-defaults notice (R1/R2/R4/R9)

> **sparq-server is open-by-default at the image layer.** It bakes `SPARQ_ALLOW_REMOTE=1`
> and ships with no auth. Anyone who reaches the published port can read AND write the
> dataset. **These templates enforce auth ON** by injecting `SPARQ_AUTH_TOKEN` from AWS
> Secrets Manager (ValueFrom — the literal value never appears in CloudFormation). Do not
> remove the Secrets Manager wiring or set a default token value in the template.

Key rules applied:

- **R1 (auth ON):** `SPARQ_AUTH_TOKEN` is required and comes from Secrets Manager — never
  a template parameter value.
- **R2 (no anonymous write):** Unauthenticated writes return 401/403. sparq-lws-core is
  fail-closed by design; anonymous mutation is rejected at the image layer.
- **R3 (TLS at edge):** The ALB terminates HTTPS (TLS 1.2+ with TLS 1.3 preferred) via an
  ACM certificate. [GPT-5.6] No port-80 listener or security-group rule exists, so credentials
  cannot be sent to a public plaintext endpoint. The private task hop is restricted to the ALB SG.
- **R4 (secrets in Secrets Manager):** No literal token, password, or key in any committed
  file. Secrets are referenced by ARN only.
- **R5 (least-privilege IAM):** [GPT-5.6] The execution role can read only the selected
  secret and write only this stack's log streams. The application task role has no AWS API
  permissions. Neither role uses the wildcard AWS-managed ECS execution policy.
- **R6 (ingress only on app port from ALB SG):** Tasks run in private subnets (no public
  IP). The ALB SG allows 443 from the internet; the task SG allows the app port only from
  the ALB SG.
- **R7 (health check):** ALB target group health check on `/health` (sparq-server) or
  `/readyz` (LWS), matcher 200. The sparq-server task also uses its built-in `--health-probe`;
  [GPT-5.6] LWS service health follows the ALB because its image contract has no probe command.
- **R8 (non-root):** Both images run as non-root; `ReadonlyRootFilesystem: true` and a
  drop-all Linux-capability set are enforced. [GPT-5.6] sparq-server receives a writable,
  task-local `/data` volume while the rest of its root filesystem stays read-only.

---

## sparq-server — Launch Stack

### Prerequisites

1. An ACM certificate covering the domain you will serve (must be in the same AWS region).
2. A Secrets Manager secret holding the bearer token:

   ```bash
   aws secretsmanager create-secret \
     --name /sparq/server/auth-token \
     --secret-string "$(openssl rand -hex 32)"
   # Note the ARN from the output.
   ```

### Quick-create link

CloudFormation quick-create links accept templates stored in Amazon S3, not raw GitHub URLs.
[GPT-5.6] Upload the reviewed template to a bucket you control, then URL-encode its S3 HTTPS
URL in the following link format:

```text
https://<REGION>.console.aws.amazon.com/cloudformation/home?region=<REGION>#/stacks/create/review?templateURL=<URL_ENCODED_S3_TEMPLATE_URL>&stackName=sparq-server
```

The repository does not currently publish these templates to a project-owned S3 bucket, so it
does not claim a working public Launch Stack button.

### CLI deploy

```bash
aws cloudformation create-stack \
  --stack-name sparq-server \
  --template-body file://deploy/aws/sparq-server.yaml \
  --capabilities CAPABILITY_IAM \
  --parameters \
    ParameterKey=AuthTokenSecretArn,ParameterValue='arn:aws:secretsmanager:<REGION>:<ACCOUNT>:secret:/sparq/server/auth-token-XXXXXX' \
    ParameterKey=AcmCertificateArn,ParameterValue='arn:aws:acm:<REGION>:<ACCOUNT>:certificate/<UUID>'
```

### Post-deploy

1. The stack outputs `AlbDnsName`. Create a CNAME from your domain to that value (or use
   Route 53 alias with the `AlbHostedZoneId` output).
2. Test the SPARQL endpoint:

   ```bash
   TOKEN=$(aws secretsmanager get-secret-value --secret-id /sparq/server/auth-token --query SecretString --output text)
   curl -H "Authorization: Bearer $TOKEN" "https://<your-domain>/sparql" \
     --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 1'
   ```

3. Confirm an unauthenticated write is rejected:

   ```bash
   curl -X POST "https://<your-domain>/sparql" \
     -H 'Content-Type: application/x-www-form-urlencoded' \
     --data-urlencode 'update=INSERT DATA { <urn:x> <urn:y> <urn:z> }' \
     -w "%{http_code}"
   # Expect: 401 or 403
   ```

### Parameters

| Parameter | Required | Default | Description |
|---|---|---|---|
| `AuthTokenSecretArn` | Yes | — | ARN of Secrets Manager secret holding the bearer token |
| `AcmCertificateArn` | Yes | — | ARN of ACM certificate for HTTPS |
| `ImageRef` | No | `ghcr.io/sparq-org/sparq-server:latest` | Full image reference |
| `TaskCpu` | No | `512` | Fargate CPU units |
| `TaskMemory` | No | `1024` | Fargate memory (MiB) |
| `DesiredCount` | No | `1` | Fixed at one for task-local dataset consistency |
| `HealthCheckPath` | No | `/health` | ALB health path for sparq-server |
| `AuthTokenRead` | No | `""` | Set `"1"` to also gate reads |
| `CorsAllowOrigin` | No | `""` | Value for `SPARQ_CORS_ALLOW_ORIGIN` |
| `MaxConcurrent` | No | `16` | Max concurrent query workers |
| `QueryTimeoutSeconds` | No | `30` | Per-query timeout |

---

## sparq-lws-core (Solid server) — Launch Stack

> **Durability limit:** this template mounts no persistent volume, so the server keeps its pods
> in memory. When the task is replaced, they are gone. For lasting data, run the image where it
> can have a [block volume of its own](../../skills/solid-lws-server/SKILL.md#running-durably-in-a-container).

Before production, apply the [network lockdown](../lws-network-lockdown.md): operator routes off the public
listener, storage reachable only by the server's identity, and audit logging on.
For an S3 blob store, start from [`lws-blob-bucket-policy.json`](lws-blob-bucket-policy.json).

The LWS server requires an external OIDC issuer (`SOLID_SERVER_TRUSTED_ISSUER`) — it cannot
self-issue. This is a required parameter. Store the issuer URL in Secrets Manager:

```bash
aws secretsmanager create-secret \
  --name /sparq/lws/trusted-issuer \
  --secret-string "https://your-solid-oidc-provider.example"
```

### CLI deploy

```bash
aws cloudformation create-stack \
  --stack-name sparq-lws \
  --template-body file://deploy/aws/sparq-lws.yaml \
  --capabilities CAPABILITY_IAM \
  --parameters \
    ParameterKey=AcmCertificateArn,ParameterValue='arn:aws:acm:<REGION>:<ACCOUNT>:certificate/<UUID>' \
    ParameterKey=SolidBaseUrl,ParameterValue=https://solid.example.com \
    ParameterKey=SolidTrustedIssuerSecretArn,ParameterValue='arn:aws:secretsmanager:<REGION>:<ACCOUNT>:secret:/sparq/lws/trusted-issuer-XXXXXX'
```

### Single-replica constraint

The template fixes `DesiredCount` at one, because every task has its own pods: two tasks behind
one load balancer would answer from different data. A shared Redis
(`SOLID_SERVER_REPLAY_REDIS_URL`) does not change that. It only shares the check for replayed DPoP
proofs. To serve more reads, add [read replicas](../../skills/solid-lws-server/references/read-replicas.md).

### Parameters

| Parameter | Required | Default | Description |
|---|---|---|---|
| `AcmCertificateArn` | Yes | — | ACM certificate for HTTPS |
| `SolidBaseUrl` | Yes | — | Public HTTPS base URL (`https://solid.example.com`) |
| `SolidTrustedIssuerSecretArn` | Yes | — | Secrets Manager ARN for the OIDC issuer URL |
| `ImageRef` | No | `ghcr.io/sparq-org/sparq-lws-core:latest` | Full image reference |
| `SolidAudience` | No | `""` | `SOLID_SERVER_AUDIENCE` (defaults to `SolidBaseUrl`) |
| `TaskCpu` | No | `512` | Fargate CPU units |
| `TaskMemory` | No | `1024` | Fargate memory (MiB) |
| `DesiredCount` | No | `1` | Fixed at one: every task has its own pods |
| `HealthCheckPath` | No | `/readyz` | ALB readiness path for sparq-lws-core |

---

## Customer-managed blob encryption keys (AWS KMS)

The published image has this provider. Set
`SOLID_SERVER_CRYPT_PROVIDER=aws-kms` plus `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID`. The server
signs `GenerateDataKey`/`Decrypt` with the task role's credentials, taken from the ECS /
EKS Pod Identity container credential endpoint; no static access key belongs in the task
definition. Every call carries an encryption context of `{pod, scheme}`, so a wrapped data
key issued for one pod cannot be decrypted under another pod's context.

Three policy snippets accompany the templates. Substitute the placeholders:

| File | Attach to | Grants |
|---|---|---|
| `crypt-kms-task-policy.json` | the ECS task role (the workload identity) | `GenerateDataKey` and `Decrypt` on the one key, only with an encryption context whose keys are `pod`/`scheme` |
| `crypt-kms-key-policy.json` | the KMS key itself | key administration for a named admin role, data-plane use for the task role only, and an explicit deny of `Decrypt`/`GenerateDataKey`/`ReEncrypt*`/`CreateGrant` for every other principal |
| `crypt-kms-key-change-policy.json` | the task role, only while moving to another key | `Decrypt` and `ReEncryptFrom` on the previous key, `ReEncryptTo` on the new one, under the same encryption context condition |

The key policy's deny statement keeps every other principal, including a key administrator
or an account administrator, from unwrapping a data key **until the key policy is changed**.
The key administration statement grants `kms:Put*`, which includes `PutKeyPolicy`, so that
role can remove the deny and then grant itself `Decrypt`. CloudTrail records the policy
change; alert on `PutKeyPolicy` for this key. Rotate the role ARN in both the deny condition
and the allow statement together; a stale ARN in the deny statement locks the running service
out of its own key.

Set `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` to the key ARN rather than an alias. Pointing an
alias at a new key makes KMS refuse every data key the old one wrapped, and the server then
reports `wrong KEK`. The default endpoint is in the `amazonaws.com` domain; a key in another
partition (`arn:aws-cn:`) needs `SOLID_SERVER_CRYPT_AWS_KMS_ENDPOINT`. The endpoint must be
`https`, except towards a loopback address.

**Rotation.** KMS automatic and on-demand rotation keep the key and its earlier material, so
they need no configuration change and no rewrap. To move to a different key in the same region:

1. Create the new key with `crypt-kms-key-policy.json`, and grant it to the task role with
   `crypt-kms-task-policy.json`. Attach `crypt-kms-key-change-policy.json` to the task role. The
   key policies name their actions too: for the time of the move, add `kms:ReEncryptFrom` to the
   task role's statement on the previous key and `kms:ReEncryptTo` to the one on the new key.
2. Set `SOLID_SERVER_CRYPT_AWS_KMS_PREVIOUS_KEY_ID` to the value that
   `SOLID_SERVER_CRYPT_AWS_KMS_KEY_ID` had, spelled the same, set the latter to the new key ARN,
   and restart.
3. POST `/admin/crypt/rewrap` and wait for a 204, or, if it times out first, for its
   `key rewrap complete` line in the server log. Then unset the previous key, restart, and
   take the extra grants away. Keep the previous key enabled for as long as a backup or online
   snapshot from before the rewrap may be restored.

The same steps, with the alias as the previous key id, replace an alias by the ARN of its key.

CloudTrail logs KMS calls, including each `Decrypt`, as **management events**: use a trail
that records read and write management events and does not exclude KMS. Keep the data volume
and blob bucket reachable only from the task's own identity. **The sparq index
directory holds the RDF graph in plaintext on disk**, so it must sit on a CMK-encrypted EBS
volume; byte-plane encryption does not protect against a root administrator on the running
host.

---

## Architecture

```
Internet
  │ HTTPS 443
  ▼
ALB (public subnets A+B)
  │ HTTP 3030 (sparq-server) or HTTP 3000 (LWS)
  │ ALB SG → Task SG (source-based, not CIDR)
  ▼
ECS Fargate task (private subnets A+B, no public IP)
  │ egress via NAT Gateway → GHCR (image pull) + Secrets Manager + CloudWatch
  ▼
CloudWatch Logs (/ecs/<stack>/sparq-server or sparq-lws)
```

Each template provisions a self-contained VPC. To deploy into an existing VPC, extract the
networking resources and supply your own subnet IDs — a future enhancement (note created as
discovered work).

---

## CI validation

These templates are validated by `cfn-lint` (exit 0 on both). [GPT-5.6] The
`aws cloudformation validate-template` call requires `cloudformation:ValidateTemplate` IAM
permission and a live AWS endpoint — the dev box IAM role does not allow this, so it is
documented as manual validation.

Secret hygiene: `grep -rniE "SPARQ_AUTH_TOKEN\s*[:=]\s*['\"][a-zA-Z0-9+/]{16,}" deploy/aws/`
returns no matches.

A CI workflow for automatic cfn-lint on `paths: deploy/aws/**` is tracked as discovered work
(see below).

---

## Discovered work

The following was noted during implementation but is out of scope for this bead:

- A `deploy/aws/` CI workflow running `cfn-lint` on `push`/`PR` for `paths: deploy/aws/**`
  (non-gating, `workflow_dispatch` + path filter as per design record §4).
- Parameterising the VPC so operators can supply an existing VPC + subnets instead of having
  each stack create its own.
- [GPT-5.6] An EC2 fallback template behind ALB/ACM for operators who prefer EC2 over
  Fargate. A direct public EIP path must not expose the credentialed service over plaintext.
- Auto-generation of a random token at stack deploy time (via CloudFormation custom resource
  or Lambda-backed resource) so the `AuthTokenSecretArn` parameter is not required upfront.
