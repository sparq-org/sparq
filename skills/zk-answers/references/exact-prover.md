# Exact holder prover

The experimental holder is externally unaudited. Both implementations are variable-time. Build from the repository root.

The default `fast-prover` feature on `sparq-zk-answers` enables the same feature on `sparq-zk-exact`. Run the age fixture with the portable holder first and then with stock arkworks.

```sh
ROUTING_QUERIES=age cargo run --locked --release --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --example measure_routing -- 1 exact-g16
ROUTING_QUERIES=age cargo run --locked --release --manifest-path proof-methods/Cargo.toml -p sparq-zk-answers --no-default-features --example measure_routing -- 1 exact-g16
```

For the admitted `exact-g16` row check that `prover` and `draft.prover` both read `portable` on the first run and `arkworks` on the second. A refusal reports only the configured backend.
Cargo unifies features. When embedding, disable defaults on every dependency path that enables the portable holder and check `sparq_zk_exact::PROVER` before deployment. The routing driver rejects an unexpected selection.

The full routing script accepts `EXACT_PROVER=portable` (default) or `EXACT_PROVER=arkworks`. It passes that choice to the executable, which exits before setup on a mismatch. When run directly, the driver checks this variable only if set.

Give each checkout its own `CARGO_TARGET_DIR`. The wrapper uses Python 3 and `sha256sum` or `shasum`. It copies the executables reported by Cargo, including when targeting a specific triple, and checks both paths against each saved hash before use.
Leave `SPARQ_ROUTING_BUILD_ID` and `SPARQ_ROUTING_FRAMED` unset. The wrapper supplies a fresh ID at compile time and requests tagged output at run time. It checks every tag and method, removes the tags and publishes a step only after it succeeds. Direct runs keep the usual result format.

By default the wrapper expects one ordinary `exact-g16` row per fixture. Set `ROUTING_QUERIES` to a comma-separated list such as `age,flag` to limit the answers driver. Linkable rows are additional. Every exact row requires a Boolean `admitted` and the requested `prover`. Expect a result on admission and a reason on refusal. The age answer must be a true ASK with an identical result and prover in its nested `draft`.

TEE always runs all six licence queries. Each selected licence query needs one row each for `full`, `ecdsa-sd`, `bbs` and `zkrdf`, plus `circuit` unless `SKIP_CIRCUIT=1`. A draft-only selection such as `payment-bag` leaves the disclosure and circuit streams empty. Duplicate method and query pairs fail the step. Keep results only if the final `SPARQ-BENCH-DONE` reports `ok`. Its `routing_queries` and `skip_circuit` fields record the selection for offline checks.

Run both without the external circuit toolchain.

```sh
SKIP_CIRCUIT=1 proof-methods/bench-routing.sh
EXACT_PROVER=arkworks SKIP_CIRCUIT=1 proof-methods/bench-routing.sh
```

## Holder memory

Use `HolderCache::default()` for at most eight valid artifacts and one GiB of tables, `HolderCache::with_limits(n, bytes)` to set both limits, or `HolderCache::with_capacity(n)` for count only. Zero in either limit disables retention.
Eviction removes the least recently used approvals first. An oversized approval works for the current request without displacing retained entries. `evict(pin)` removes all matching entries. Existing handles stay valid.

`HolderCache::retained_bytes()` charges allocated vector capacities for key queries, the prepared verifier's public inputs and pairing coefficients, sparse matrices and prover tables. Shared buffers count once. `Approved::prover_table_bytes()` counts the portable tables including the domain transform, or zero for stock arkworks.
These figures exclude metadata, cached requests and plans, external handles, transient buffers and allocator overhead. Allow additional memory for validation and proving.

For incoming artifacts, `slot.receive(incoming, fetch, wallet, inputs, select)` retains no approvals. To reuse a caller-owned cache within one trust context, call `slot.receive_with_cache(&mut cache, incoming, fetch, wallet, inputs, select)`.
Both fetch the complete artifact inside the agreed release interval after public checks. A cache hit requires the same verifier pin and digest of all artifact bytes. Always budget for a cold check, since missed deadlines may reveal prior use. Avoid sharing caches across unrelated verifiers.
