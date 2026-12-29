# LWS server in GCP Confidential Space (evaluation)

> **Status: not yet run on Google Cloud.** The scripts and image definition are written against the
> vendor documentation cited in the
> [design record](../../../research/lws-confidential-computing.md). The release shim is tested
> offline against stub endpoints; no VM, key or identity pool has been created with these files.
> Use synthetic data only.

This recipe is designed to start `sparq-lws-core` in a Confidential Space VM whose key-encryption
key (KEK) Cloud KMS releases to the workload only when its container digest is allowed. It exercises
attested release with the existing `local` key provider, before a native attested provider exists.

## Two projects, two owners

| Project | Holds | Who may own it |
| --- | --- | --- |
| `KEY_PROJECT` | The KEK, its wrapped copy in a bucket, and the identity pool that checks attestation | People trusted with the data |
| `VM_PROJECT` | VMs, network, image registry and workload account | The people who run the VMs, with no role in `KEY_PROJECT` |

Attestation adds a way in for the workload; it takes no access away from anyone. **An owner of
`KEY_PROJECT` can decrypt or replace the KEK directly, without a VM or attestation.** The separation is
what keeps the VM's operators out, so check for access inherited from a shared folder or organisation,
or granted on the key ring, too.

The steps below assign `setup.sh key`, `policy.sh` and `teardown.sh key` to the `KEY_PROJECT` owner. If an
organisation administrator can still manage the project's policy, they can remove its owners between
those steps, and must restore one for each later allow, revoke, switch of hardware and teardown.

The scripts refuse one project for both roles. `ALLOW_SINGLE_PROJECT_DEMO=1` overrides that and prints
what is lost: the run then shows the mechanism working, and protects nothing from the project's owners.

## What it does not give you

- **No protection from `KEY_PROJECT` owners.** They can use the key, or allow any digest. The record
  covers the people and alerts this needs.
- **No durability.** Confidential Space offers no persistent disk. The index and blobs live on the
  VM's scratch disk, which the platform encrypts under a per-boot key, so stopping the VM loses
  them. Only the wrapped KEK survives.
- **No TLS.** The server speaks HTTP. The VM sits in its own network, whose only ingress rule admits
  Identity-Aware Proxy on port 3000. Google's proxy and network can see requests, and so can whoever
  administers `VM_PROJECT`, since they can change that rule.
- **No isolation of the KEK inside the server.** The server rereads the KEK from an open memory file for
  as long as it runs. Core dumps are limited to zero, but Linux ignores that limit when dumps are piped
  to a handler, and the production image's setting has not been checked.

## Files

| File | Purpose |
| --- | --- |
| `setup.sh` | `key`: KEK, bucket and identity pool; prints build arguments. `vm`: account, registry, network. |
| `Dockerfile` | Adds the shim to a `crypt` build of the server and bakes in all configuration. |
| `attested_kek.py` | Entrypoint: attestation token, token exchange, KEK release, then `exec` the server. |
| `policy.sh` | Allows or revokes one image digest. |
| `run.sh` | Creates one VM. |
| `check-operator.sh` | Checks that the signed-in VM operator cannot use the KEK. |
| `teardown.sh` | Lists, then deletes, the recipe's VMs (`vms`) or everything it created in one project (`vm`, `key`). |
| `common.sh` | Project checks and helpers shared by the scripts. |
| `test_attested_kek.py`, `test_scripts.py` | Offline tests; run each with `python3`. |

`setup.sh`, `policy.sh` and `teardown.sh` are written to be rerun after a partial failure.

Everything the scripts create is marked `sparq-confidential-space`, in a `created-by` label or, where a
resource has no labels, in its description. `setup.sh` stops at an existing resource without the mark
instead of adopting it, and `teardown.sh` never deletes one. The key ring can carry no mark, so an existing
`sparq-lws` ring is used as it is, and never removed.

## Steps

You need `gcloud`, Docker with Buildx, and Confidential VM quota. These steps create billable
resources. Run from the repository root, with the same settings for both people:

```sh
export KEY_PROJECT=my-keys VM_PROJECT=my-vms REGION=europe-west4 ZONE=europe-west4-a
RECIPE=deploy/gcp/confidential-space
REPO=$REGION-docker.pkg.dev/$VM_PROJECT/sparq-lws
```

The `KEY_PROJECT` owner runs `"$RECIPE/setup.sh" key`, which prints three `--build-arg` values. The
`VM_PROJECT` owner then runs:

```sh
"$RECIPE/setup.sh" vm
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

The `KEY_PROJECT` owner decides whether to allow that digest, so they should build the image
themselves or review how it was built. A digest identifies an image; it does not say the image is safe.

Check that `ZONE` offers the machine type before you start; the defaults in `run.sh` ask for Intel
TDX. For the AMD SEV fallback, set `HWMODEL=GCP_AMD_SEV` for `setup.sh key` (rerun it to switch), and
`CC_TYPE=SEV` with `MACHINE_TYPE=n2d-standard-2` for `run.sh`. SEV without SNP lacks the
memory-integrity protection that TDX is designed to add.

## Check every direction

A release that succeeds proves little unless everything else is refused. Each check notes who runs it.

1. **Unlisted image (operator).** Before the digest is allowed, run
   `"$RECIPE/run.sh" "$REPO/confidential@sha256:<digest>"`. The shim should exit and the VM should stop
   without ever answering `/readyz`. The KMS audit log in `KEY_PROJECT` (enable Data Access logs) should
   show no successful `Decrypt`.
2. **Release (both).** The key owner runs `"$RECIPE/policy.sh" allow sha256:<digest>`. After the change
   has propagated, the operator starts another VM, opens the tunnel it prints and probes `/readyz`.
3. **The operator's own decrypt (both).** The key owner copies out the wrapped KEK, which is ciphertext:
   `gcloud storage cp "gs://$KEY_PROJECT-sparq-lws-kek/sparq-lws-kek.wrapped" wrapped`. The operator,
   signed in as themselves, runs `"$RECIPE/check-operator.sh" "$KMS_KEY" wrapped`, where `KMS_KEY` is the
   full name that `setup.sh key` printed for the build. It must report three refusals. If it reports
   anything else, the operator can reach the key without attestation, or the check was inconclusive; do
   not rely on the setup. Google's refusal reads the same for a key or bucket that does not exist, so
   the key owner must compare the two names it prints with the ones in the running image. It covers that account's use of the key, not its right to
   change policy, so also confirm that it holds no role in `KEY_PROJECT`.
4. **Revoked image (both).** The key owner runs `"$RECIPE/policy.sh" revoke sha256:<digest>`. After the
   change has propagated, a third VM should be refused. The second VM keeps serving until it is
   stopped: this shim obtains the KEK once, at boot.

**A stopped VM is not deleted for you.** `run.sh` sets a maximum run time, but it only applies while
the VM runs. Checks 1 and 4 end in a stopped VM whose disk is still billed. Run
`"$RECIPE/teardown.sh" vms` when you finish, or delete each VM with the command `run.sh` prints.

Server output stays inside the VM by default. To debug the shim with synthetic data, rebuild with
`--build-arg LOG_REDIRECT=always` and edit `run.sh` to append `,tee-container-log-redirect=serial` to its
`--metadata` value. That image has a different digest and must be allowed separately. While the VM runs,
follow its output with
`gcloud --project "$VM_PROJECT" compute instances tail-serial-port-output <vm> --zone "$ZONE"`.

## Upgrade

Build the new image, `policy.sh allow` its digest, start it, check it, delete the old VM, then
`policy.sh revoke` the old digest. Data does not carry over: durable upgrades wait for sealed
off-host snapshots.

If the old image is withdrawn for a security defect, revoking it is not enough, because it may have
exposed the KEK. Instead:

1. Delete its VMs.
2. Run `teardown.sh key` with the `REGION` that holds the key; it fails, without deleting anything, if the
   key is not there. Continue only when it exits 0; otherwise resolve what it reports and rerun it.
3. Run `setup.sh key`. It stops if the key has no enabled primary version but still allows a digest.
4. Allow the good digest.

That destroys the old key versions and wrapped KEK, and the next boot creates a new KEK.

## Conformance leg

The durable conformance suite stops and restarts the server process, which this image cannot do:
its entrypoint becomes the server. Run that suite on an ordinary Confidential VM of the same
machine type with `PSS_SPARQ_BACKEND=durable`, following the
[conformance guide](../../../crates/sparq-lws-core/conformance/README.md). That leg covers the
server on confidential hardware; the steps above cover key release. Neither covers both.

## Remove

```sh
"$RECIPE/teardown.sh" vm    # VM_PROJECT owner: VMs, network, registry and its images, account
"$RECIPE/teardown.sh" key   # KEY_PROJECT owner: grants, bucket, identity pool, key versions
```

Each prints every command it will run and then runs them; set `LIST_ONLY=1` to stop after the list. They
skip what is already gone, leave unmarked resources and a bucket of another project alone, try every
step, and exit non-zero if anything failed or was left. A VM's boot disk goes with it. A data disk that
you attached stays, unless you set it to be deleted with the VM. `vm` looks for a registry in every region,
and reports one outside `REGION` instead of deleting it.
A deleted identity pool keeps its name reserved for a while; `setup.sh key` restores it.

Cloud KMS destroys key versions after its scheduled delay. The scripts leave the empty key and key ring,
which their owner can delete once every version is destroyed and deleted. Deleting the key retires its
name: `setup.sh key` can then no longer create it in that project and region, and `teardown.sh key` stops
without removing anything, so let `teardown.sh key` exit 0 first.
