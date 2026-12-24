# LWS server in GCP Confidential Space (evaluation)

> **Status: not yet run on Google Cloud.** The scripts and image definition are written against the
> vendor documentation cited in the
> [design record](../../../research/lws-confidential-computing.md). The release shim is tested
> offline against stub endpoints; no VM, key or identity pool has been created with these files.
> Use synthetic data only.

This recipe is designed to start `sparq-lws-core` in a Confidential Space VM whose key-encryption
key (KEK) Cloud KMS releases only to an allowed container digest. It exercises attested release
with the existing `local` key provider, before a native attested provider exists.

What it does **not** give you:

- **No durability.** Confidential Space offers no persistent disk. The index and blobs live on the
  VM's scratch disk, which the platform encrypts under a per-boot key, so stopping the VM loses
  them. Only the wrapped KEK survives.
- **No TLS.** The server speaks HTTP and is reachable only through Identity-Aware Proxy, whose
  endpoint sits outside the VM. Google's proxy and network can therefore see requests.
- **No protection from whoever edits the policy.** A project owner can allow another digest. The
  record covers the separation of duties this needs.

## Files

| File | Purpose |
| --- | --- |
| `setup.sh` | Key, bucket, identity pool, service account and firewall rule; prints build arguments. |
| `Dockerfile` | Adds the shim to a `crypt` build of the server and bakes in all configuration. |
| `attested_kek.py` | Entrypoint: attestation token, token exchange, KEK release, then `exec` the server. |
| `policy.sh` | Allows or revokes one image digest. |
| `run.sh` | Creates one self-deleting VM. |
| `test_attested_kek.py` | Offline tests: `python3 deploy/gcp/confidential-space/test_attested_kek.py` |

## Steps

You need `gcloud` signed in as a project owner, Docker with Buildx, and Confidential VM quota.
These steps create billable resources. Run from the repository root.

```sh
export PROJECT=my-project REGION=europe-west4 ZONE=europe-west4-a
RECIPE=deploy/gcp/confidential-space
REPO=$REGION-docker.pkg.dev/$PROJECT/sparq-lws

"$RECIPE/setup.sh"                      # prints three --build-arg values
gcloud auth configure-docker "$REGION-docker.pkg.dev"

docker build -f crates/sparq-lws-core/Dockerfile \
  --build-arg CARGO_FLAGS="--features crypt" -t "$REPO/server:eval" .
docker push "$REPO/server:eval"         # note the digest it prints

docker build "$RECIPE" -t "$REPO/confidential:eval" \
  --build-arg SERVER_IMAGE="$REPO/server@sha256:<server digest>" \
  --build-arg BASE_URL=http://localhost:3000 \
  --build-arg TRUSTED_ISSUER=https://<your issuer> \
  --build-arg WIF_PROVIDER=... --build-arg KMS_KEY=... --build-arg KEK_BUCKET=...
docker push "$REPO/confidential:eval"   # note this digest too
```

Check that `ZONE` offers the machine type before you start; the defaults in `run.sh` ask for Intel
TDX. For the AMD SEV fallback, set `HWMODEL=GCP_AMD_SEV` for `setup.sh`, and `CC_TYPE=SEV` with
`MACHINE_TYPE=n2d-standard-2` for `run.sh`. SEV without SNP lacks the memory-integrity protection
that TDX is designed to add.

## Check both directions

A release that succeeds proves little unless an unlisted image is refused.

1. **Refusal.** Before allowing the digest, run `"$RECIPE/run.sh" "$REPO/confidential@sha256:<digest>"`.
   The shim should exit and the VM should stop without ever answering `/readyz`. The KMS audit log
   (enable Data Access logs) should show no successful `Decrypt`.
2. **Release.** Run `"$RECIPE/policy.sh" allow sha256:<digest>`, wait for the policy change to
   propagate, and start the VM again. Use the tunnel command it prints and probe `/readyz`.
3. **Revocation.** Run `"$RECIPE/policy.sh" revoke sha256:<digest>`, wait, and start a third VM. It
   should be refused. The second VM keeps serving until it is stopped: this shim obtains the KEK
   once, at boot.

Server output stays inside the VM by default. To debug the shim with synthetic data, rebuild with
`--build-arg LOG_REDIRECT=always` and add `tee-container-log-redirect=true` to the VM metadata;
that image has a different digest and must be allowed separately.

## Upgrade

Build the new image, `policy.sh allow` its digest, start it, check it, stop the old VM, then
`policy.sh revoke` the old digest. Data does not carry over: durable upgrades wait for sealed
off-host snapshots.

## Conformance leg

The durable conformance suite stops and restarts the server process, which this image cannot do:
its entrypoint becomes the server. Run that suite on an ordinary Confidential VM of the same
machine type with `PSS_SPARQ_BACKEND=durable`, following the
[conformance guide](../../../crates/sparq-lws-core/conformance/README.md). That leg covers the
server on confidential hardware; the steps above cover key release. Neither covers both.

## Remove

Delete the VMs, then the firewall rule, bucket, repository, service account and identity pool.
Cloud KMS key rings cannot be deleted; schedule the key versions for destruction.
