# Inputs of an MPC run, proved from signed credentials

Each holder in the [three-party engine](../../../research/mpc-three-party-engine.md)
commits to the shares it sends. This proof connects one holder's commitments in one run
to credentials signed by keys the verifier accepts. The shares encode exactly the rows
that the plan's queries return on those credentials. The queries use the
[V5 SELECT rules](../../../skills/zk-query-proofs/references/authenticated-rdf-model.md#select-results),
including UTC for a missing time zone and term order for unordered rows.

The journal contains the statement, the request digest, the table commitments and a
salted commitment to the credentials. The credentials, rows, shares and fact placement
stay private.

**Experimental and externally unaudited.** Privacy depends on the RISC Zero proof
and the [evaluator's limits](../README.md). The engine assumes an honest majority
and semi-honest computing parties.

## Use

1. Agree on the query and its limits. For a grouped query, set
   `Limits::layout` to `Layout::Columns` or put `layout columns` in the limits file.
   Fix the input rows before drawing the run identifier. Build the plan with
   `query.plan(&limits, run)`.
2. The holder and verifier each call
   [`sparq_mpc_proved_input::statement`](../../../proof-methods/mpc-input/src/lib.rs)
   with the query, limits, plan and holder number. Do this before sharing. The function
   checks the plan, including the source hash of the query and ordered group terms.
3. The holder calls `share_rows_with_openings`. Convert each opening in order with
   `sparq_mpc_proved_input::opening`. Keep the results in the private `Witness`.
4. The verifier puts the statement's query in a request and lists the accepted issuer keys.
5. The holder calls `mpc_input::prove` with the witness. Enable the `mpc-input` feature
   of [the host](../host). Use an approved image of the [input guest](../methods/guest-mpc-input).
6. The verifier gets the holder's commitments from a trusted computing party's
   `Outcome::commitments` and calls `mpc_input::verify` with its own request and statement.

Draw a new random salt in `PrivateCredentials` for each proof. The credential commitments of
two proofs with the same salt, credentials and policy are equal, which links the runs.

```bash
cargo run --release --manifest-path proof-methods/Cargo.toml -p sparq-mpc-proved-input \
  --example flatmates -- "$NEW_FOLDER"
cargo run --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator \
  --features mpc-input --example prove_mpc_input -- "$NEW_FOLDER/holder-0.json" "$R0VM"
```

Pass `cycles` as the last argument to count the guest's cycles without making a proof.

CI runs the guest in the executor and makes no proof. It exports no image of this guest
either, so a verifier has to build and approve one. The ignored test
`a_real_proof_verifies_only_for_its_own_run` makes a proof and needs a large machine.

## What the relation checks

Version 1 uses plan digest `/6` and the engine's
[binary store encoding](../../../research/mpc-three-party-engine.md#messages-of-a-holder-and-the-relation-enc).
A fact table has `B = sizes.bins` bins. Each bucket holds `sizes.bucket` consecutive
bins. The table must have exactly `M = B / sizes.bucket` full buckets, with `M ≥ 2`.

The guest hashes the key's N-Triples text. It combines that hash with the run identifier
and join number under the tag `sparq-mpc/three-party-run-key/3`. The first two words
of the SHA-512 digest select two distinct buckets. Bytes `16..32` and `32..48` give
their respective 128-bit rows in little-endian order.

- **Shared register.** The statement gives `M` and the holder's step `q`. The match
  store has `L = 4 floor((M − 1) q / 64) + 128` words. Each distinct key supplies two
  equations. The guest eliminates them in bucket order using the lowest set bit.
  It rejects dependent rows and solves from right to left. Free columns take the low
  63 bits of public ChaCha20 words keyed by the plan digest, holder and join. The guest
  checks the entire store against the XOR of the parts. The register placement is empty.
- **Pair counts.** Each register row from `SumQuery` contributes one. The second store
  uses the same pivots with the merged counts on the right and zero in free columns.
  Each entry takes the bit length of `max_rows × max_amount`, with a minimum of one bit.
  Each word holds as many whole entries as fit, low entry first. The guest checks
  the packed XOR words and zero padding. A register that counts keys once has no second store.
- **Facts.** The private placement gives one bin per distinct key in increasing
  `JoinKey` order. Bins must be distinct and below `B`. Each bin must belong to one
  of its key's two buckets. The first `2B` words hold that bucket's row in two XOR
  words per bin, low word first. Group sums follow, then any presence indicators.
  The guest checks them against the same placement. Each field share is below
  `2^61 − 1`. The three shares add modulo that prime. Empty bins have zero rows,
  sums and indicators.

The guest checks the lengths of all three parts. It hashes each part with its salt,
the plan digest, holder, table and part number. The placement stays out of the hash.

When a join has several register holders, the parties skip testing a fact holder
against its own register. The guest merges register rows once for both the local
computation and any shared store. A register used only locally keeps its query
branch and table in the statement. It has no store, opening or commitment.

- **`Once`.** A key in the holder's own register has a zero binary row. Its bin stays
  occupied and keeps its values and presence indicators.
- **`Pairs`.** The binary rows stay in place. For each value or presence column, the
  guest multiplies each bin's value by its key's merged register amount. A missing key
  contributes zero. The final column holds the sums of these products modulo `2^61 − 1`.

## Limits

- The proof covers one join with the columns layout. For more than one plan group,
  `statement` rejects both row layout and automatic selection. The public query does
  not reveal which layout the planner picks automatically. Even a single supplied
  group gets a padding group.
- The word limits bound the group count. A holder can have up to 8,192 fact bins
  and 131,072 words per register part, including packed amounts. Each part across
  both tables can contain at most 400,000 words. Long group terms lower this,
  because the guest reads them with the words. `statement` counts both.
- Each holder needs one to four credentials within the
  [credential limits](../../../skills/zk-query-proofs/references/authenticated-rdf-model.md).
  This also applies to a holder with no rows.
- The query text can contain up to 8,192 bytes. All tables of a holder together
  can return up to 4,096 rows.
- The request carries the query as text. The SPARQL printer leaves out some brackets.
  `statement` rejects queries that change meaning when printed and parsed again.
- A property path sequence with an optional step, such as `<urn:a>/<urn:b>*`, is
  [not covered](../../../skills/zk-query-proofs/references/nullable-paths.md).
- A key term, group or value must be an IRI or a literal.
- `statement` refuses `EXISTS` and `NOT EXISTS`, because every table reads a `GRAPH`
  block. `MINUS` is covered.
- Each credential needs a `credentialSubject`.
- `ecdsa-sd-2023` credentials are not covered, because that suite answers only `ASK`.

The statement builder cannot see the holder's data. The guest checks the limits
on credentials, rows and terms. The host also limits witness size and guest cycles.

## What a proof does not show

- That the holder has no other credentials that belong in the run.
- That the holder chose its credentials before it learned the run identifier.
- That a fact counts once. It counts for each credential that states it, also when two
  holders have the same credential or one holder has a reissued one. Only two credentials
  with the same document are refused.
- That a credential is still valid, or that the holder is its subject.
- That the computing parties compute the answer correctly from the inputs.

The receipt also has a `control_id`, which says something about how long the guest ran.
See the [evaluator's limits](../README.md).
