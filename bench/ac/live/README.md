<!-- internal-stub -->
# ac-bench-live

> `publish = false` — dev-only live driver for the AC-query benchmark (bead sq-kvvcl).

This is the **live** counterpart to `bench/ac/` (the oracle-only harness, bead sq-i6du2.7).
It links `sparq-solid` (with `odrl-bridge` ON) and runs the real WAC/ACP/ODRL engine.

## What it does

- **W2 live**: builds a `PodStore` from the generator's intent table, materializes the auth
  view (WAC/ACP statically, ODRL through `materialize_odrl_policy` on a FRESH store per
  request), and runs `query_as` for each expected decision under the mode of its request
  (ODRL: the read requests). Hard fail-closed gates: any over-share (oracle=Deny but engine
  returns rows) and, for WAC and ACP, any under-share (oracle=Allow but no rows) exits
  non-zero, and an ODRL lane that materializes zero allow-rows FAILS as vacuous.
- **W2 queries**: loads the generated data, each statement in the graph of its subject, and
  runs the generator's own queries (a lookup, a scan, a join and a count over many resources)
  through `query_as`. For WAC and ACP the rows must be exactly those the oracle allows; for
  ODRL a row too many fails, as does an answer that is empty for every query.
- **W4 concurrent**: wraps the `PodStore` in `Arc` and spawns N threads that concurrently
  call `decide_batch` + `query_as` via the `&self` read-side, asserting consistency.
- **Anti-vacuity**: a `PodStore` with no policy must deny all queries.

## Honest scope boundary

For WAC and ACP the engine must agree with the oracle on every request. For ODRL,
under-share (oracle=Allow, engine=Deny) is logged as advisory, not a failure: the driver
supplies group membership from the generators as explicit request evidence, but no
world-state evidence for subtree / temporal / purpose / count intents — see the translation
contract at the top of `src/main.rs` (issue #4415) for why each rewrite is faithful or
narrowing. The bridge also refuses to persist non-lasting grants, including
membership-dependent evaluator allows; these remain under-share advisories. The
security-critical check (over-share) is fully fail-closed for all three models.

## Running

```
cd bench/ac && bash run.sh --smoke
```

From `bench/ac/live/`, run `cargo run -- --smoke --threads 4` to select the W4
reader count directly. The wrapper runs the oracle first and accepts only shared options.

## License

MIT — see the workspace root `LICENSE` file.
