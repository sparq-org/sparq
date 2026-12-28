# Inputs of an MPC run, proved from signed credentials

In a run of the [three-party engine](../../../research/mpc-three-party-engine.md) each data holder
commits to the shares that it sends. This crate has the relation that connects these commitments to
credentials that an issuer signed. Three other places use it:

- [`proof-methods/mpc-input`](../../../proof-methods/mpc-input/src/lib.rs) builds the public `Statement`
  of a holder from the query, the limits and the plan, and tests the relation against the engine,
- `../methods/guest-mpc-input` is the guest that runs it, with its own image,
- `../host` proves and verifies it in the module `mpc_input`, behind the feature `mpc-input`.

A proof is about one holder in one run. It shows that the holder has credentials signed by keys the
verifier listed, and that every commitment of the holder opens to shares of an encoding of exactly the
rows that the plan's queries return on these credentials. It publishes the commitments, the
`Statement`, the digest of the request and a salted commitment to the credentials.

**Experimental, and not externally audited.** The privacy of the rows rests on RISC Zero's proofs, with
the limits that the [evaluator](../README.md) describes.

## Use

1. All participants agree on the query, its limits and a run identifier. They give the `Plan`.
2. The holder and the verifier each call `statement(query, limits, plan, holder)`. It refuses queries
   and sizes that cannot be proved, and a plan whose `source` line is not the hash of this query and its
   groups, so the holder calls it before the run.
3. The holder calls `share_rows_with_openings` in place of `share_rows`, and keeps the openings.
4. The verifier puts the `query` of the statement in a request with the issuers and keys it accepts.
5. The holder calls `mpc_input::prove` with its credentials and openings.
6. The verifier takes the commitments of the holder from `Outcome::commitments` of a computing party
   that it trusts for this, and calls `mpc_input::verify`.

```bash
cargo run --release --manifest-path proof-methods/Cargo.toml -p sparq-mpc-proved-input \
  --example flatmates -- "$NEW_FOLDER"
cargo run --release --manifest-path zk/sparql-evaluator/Cargo.toml -p sparq-proved-evaluator \
  --features mpc-input --example prove_mpc_input -- "$NEW_FOLDER/holder-0.json" "$R0VM"
```

The word `cycles` as a last argument counts the cycles of the guest and makes no proof.

## What the relation checks

Version 3 uses the [binary store encoding](../../../research/mpc-three-party-engine.md#messages-of-a-holder-and-the-relation-enc)
and plan digest `/4`. Use a statement and openings from the same run and an approved guest image
for this version.

The relation derives four candidate bins and a 128-bit row for each candidate from the key's
N-Triples text, the run identifier and the join number. It checks all three part lengths and
hashes each original part with its salt, the plan digest, holder, table and part number.

- **Shared register.** The statement gives the bin count `B` and this holder's step `q`. The match store has
  `L = 4 floor((B − 1) q / 64) + 128` words. The relation merges duplicate keys, eliminates the four
  equations per key in bin order using the lowest set bit, and refuses dependent rows. It solves
  from right to left. Free columns take the low 63 bits of their public ChaCha20 words, keyed by the
  plan digest, holder and join. The relation compares the entire store with the XOR of the parts.
  Checking only the equations for the presented keys would also allow stores for additional keys.
- **Pair counts.** Each register row from `SumQuery` contributes one. The second store uses the
  same pivots with the merged counts on the right and zero in free columns. Its entry width is the
  bit length of `max_rows × max_amount`, at least one bit. Each word holds as many whole entries as
  fit, low entry first. The relation checks the packed XOR words including zero padding. A register
  that counts each key once has no second store.
- **Facts.** The relation repeats the holder's placement in sorted key order. The first `2B` words
  hold two XOR words per bin for the selected row, low word first. Next come the group sums and,
  when the plan requests them, the presence indicators. Each of these shares must be below
  `2^61 − 1` and the three shares add modulo that prime. Empty bins have zero rows, sums and indicators.

When a join has several register holders, the parties skip testing a fact holder against its own
register. The relation checks and merges the register rows once for both the local computation and
any shared store. A register used only locally keeps its query branch and table in the statement.
It has no store, opening or commitment.

- **`Once`.** A placed key in the holder's own register has a zero binary row. The bin keeps its
  values and presence indicators.
- **`Pairs`.** The binary rows stay in place. A final column holds one sum per group followed by
  one per presence indicator column, if present. For each column the relation multiplies each bin's
  value by its key's merged register amount (zero for a missing key) and adds the products modulo
  `2^61 − 1`.

## Limits

- Queries with one join and at most 32 groups. Others need hidden reorderings, which the relation does
  not cover.
- Between 1 and 4 credentials for each holder, with the sizes of the
  [credential relation](../../../skills/zk-query-proofs/references/authenticated-rdf-model.md). A holder
  that takes part without a credential cannot prove that it has no rows.
- At most 4,096 rows for all tables of a holder together, and 8,192 bytes of query text.
- The plan may reserve more space than the rows use. The statement admits up to 8,192 fact bins
  and 131,072 words per register part, including packed amounts, and at most 400,000 words per part for
  both tables together.
- The request holds the query as text, and the printer of the SPARQL parser leaves out some brackets.
  `statement` refuses a query whose text would mean something else, such as one with `(?a + ?b) * ?c` or
  with a `FILTER` in a nested group.
- A key, a group or a value is an IRI or a literal. Any blank node in the credentials rules out a query
  with `EXISTS` or `NOT EXISTS`.

`statement` cannot check the limits on credentials, rows and terms, because it does not see the data.
The host also limits the cycles of a proof. The largest tables take about half of them, and the rest is
for the credentials and the query. Before the run, a holder with large credentials should share its rows
with three listeners of its own, under a plan with another run identifier, and count the cycles.

## What a proof does not show

- That the holder has no other credentials that belong in the run.
- That two holders use different credentials.
- That a credential is still valid, or that the holder is its subject.
- That the computing parties computed the answer correctly from the inputs.
