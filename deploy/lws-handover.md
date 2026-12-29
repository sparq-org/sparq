# Hand over a native Solid or LWS data directory

Use one serving writer. Blue owns the index and WAL until its last handle closes.
Green may **wait** on the same filesystem. Only the lock holder can open the
index, initialize the byte plane and start serving. Sharing an object bucket
does not change this rule. To move the writer to **another host** without moving its
volume, use log shipping and
[hand over to a replica](../skills/solid-lws-server/references/read-replicas.md#move-the-writer-to-a-replica).

## Plan the switch

1. Pin the old and new images. Keep the public base URL, protocol, signing keys,
   encryption settings, data root and blob namespace identical. Verify both
   builds can reopen the checkpoint format and keep an offline backup before an
   upgrade. Avoid one-way format or encryption upgrades during a reversible flip.
2. Set `SOLID_SERVER_DATA_DIR=/data` and choose a positive
   `SOLID_SERVER_WAIT_FOR_LOCK_SECS` on green covering termination and
   compaction. The default is `0` (fail fast). Green validates `format.json`
   before waiting and rechecks it under the lock. An incompatible major fails
   startup without changing blue. Confirm green logs `waiting for index lock`
   **before** initiating drain. A waiting green has no listening port.
3. Give blue time to finish admitted work, compact, sync and shut down. Route
   probes to the origin's `/readyz` (serve only on 200) and `/livez`
   (liveness). Keep `/admin/drain` off public routes. On the private management
   path, use TLS or loopback. Set `SOLID_SERVER_DRAIN_TOKEN` from a secret
   containing a random operator token of at least 32 characters. For example,
   with the variable already injected into an operator shell on the same host,
   target **blue directly**. Set `DRAIN_URL` to blue's listener scheme and port:
   the default plain listener is `http://127.0.0.1:3000`, while in-server TLS
   (`SOLID_SERVER_TLS_*`) needs `https://localhost:<port>` and a `--cacert`
   that trusts its certificate.

   ```sh
   DRAIN_URL=http://127.0.0.1:3000
   printf 'Authorization: Bearer %s\n' "$SOLID_SERVER_DRAIN_TOKEN" |
     curl --fail --silent --show-error -X POST -H @- "$DRAIN_URL/admin/drain"
   ```

   The idempotent POST returns 202 for acceptance. The process exits after
   draining. Alternatively set `SOLID_SERVER_DRAIN_ON_SIGTERM=1` (or `true`) and terminate
   blue through the scheduler. Prevent it from relaunching the old writer.
4. Blue stops periodic blob reconciliation and any re-encryption or key rewrap
   immediately and fails readiness. Repeat an interrupted pass on green.
   It still serves reads while admitted requests finish and the actor compacts.
   A client that never finishes its request is cut off after ten seconds.
   New mutations receive `503 application/problem+json` with `Retry-After: 2`.
   Honor the delay and retry on green with the original preconditions and fresh
   request proofs. Never blindly replay a write with an unknown outcome.
5. Check blue's exit status and green's readiness. Verify a known resource's
   bytes and ETag before completing the switch. The single-writer transition
   includes a gap between listeners. Buffer or retry reads at a front proxy
   or client across this interval, including connection failures and health
   check propagation. A load balancer alone cannot guarantee uninterrupted
   reads. Reconnect long-lived subscriptions after the flip.
6. For rollback, repeat the same steps with the pinned previous binary waiting
   on the current data root. If a checkpoint failed, retain all recovery files
   and inspect logs before proceeding. Never delete the lock files or marker.

## Kubernetes

Use a filesystem on a ReadWriteOnce block PVC with local locking and fsync
semantics. Keep one replica per Deployment. The [Helm chart](helm/README.md)
uses `Recreate` with persistence. It stops blue before launching green, so test
compatibility on a restored copy beforehand and allow for volume attach time.
Set the startup probe budget to cover lock wait and recovery and
`terminationGracePeriodSeconds` to cover preStop and shutdown together. Add
the [drain time limits](../skills/solid-lws-server/references/native-storage.md#time-limits)
to the time compaction takes. With collaboration enabled this needs more than
the default grace period, because storing accepted edits alone can take 30
seconds when the store keeps failing.

The following **pod spec fragment** is an overlay for a rendered LWS Deployment.
Merge the environment entries with the existing configuration. For an explicit
preStop POST, supply an image with a static curl at the shown path and an existing
Secret containing both the raw `token` and a `header` file with the matching
Authorization line. The hook URL assumes the default plain listener on port
3000; match it to the listener's scheme and port, adding `--cacert` for
in-server TLS. A failing hook falls through to SIGTERM, so keep
`SOLID_SERVER_DRAIN_ON_SIGTERM` set as the fallback. The stock distroless
image can use just the SIGTERM setting without the helper, hook, token or
secret volume.

```yaml
containers:
  - name: sparq
    env:
      - name: SOLID_SERVER_DRAIN_ON_SIGTERM
        value: "1"
      - name: SOLID_SERVER_WAIT_FOR_LOCK_SECS
        value: "120"
      - name: SOLID_SERVER_DRAIN_TOKEN
        valueFrom:
          secretKeyRef: {name: lws-drain, key: token}
    volumeMounts:
      - {name: drain-header, mountPath: /run/drain, readOnly: true}
    lifecycle:
      preStop:
        exec:
          command: ["/usr/local/bin/curl", "--fail", "--silent", "--show-error",
                    "-X", "POST", "-H", "@/run/drain/header",
                    "http://127.0.0.1:3000/admin/drain"]
volumes:
  - name: drain-header
    secret:
      secretName: lws-drain
      items: [{key: header, path: header}]
```

For a warm waiter, use two independently controlled Deployments with distinct
selectors, one shared Service label and the same existing claim. Require green
on blue's node and verify the driver permits two same-node mounts of that RWO
volume. Otherwise use `Recreate`. Start green, confirm lock contention, then
scale blue to zero to invoke preStop and SIGTERM. Wait for green to become Ready.
Do not wait for a successful rollout before scaling down the lock holder.

## ECS and ALB

For overlap use ECS on EC2 with a single EBS filesystem mounted at a stable
host path. Place both tasks on that host, bind-mount the same path at `/data`
and give each task a distinct network address. Verify the volume is mounted
before either task starts. The [Fargate example](aws/README.md) provides no
such shared index. For separate hosts, stop blue and detach the volume before
reattaching it and starting green.

Use separate task revisions and target groups, an HTTPS listener and private
targets with health checks on `/readyz` matching 200. Use Secrets Manager for
the optional drain token, and send it only over TLS or loopback. Set the task stop
timeout to allow the same drain time limits plus compaction, and the health check
grace period to cover the wait. Associate both target groups with
the listener, giving green zero weight while it waits. Confirm lock contention
on green. Deregister blue with a delay covering
in-flight responses, then scale its service to zero with SIGTERM drain enabled
(or stop a standalone task). Direct the listener to green only once healthy.
Keep the old revision available for the reverse operation.
