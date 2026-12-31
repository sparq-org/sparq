# Signed status in exact answers

This experimental request option uses the expanded bits of a [W3C Bitstring Status List](https://www.w3.org/TR/vc-bitstring-status-list/) and a detached summary signed with the credential key. It works with hidden Baby Jubjub issuers and with the ML-DSA-44 registry issuers of the post-quantum method. The caller supplies the expanded list. The exact crate does not fetch or validate a whole status list credential.

## Issue and authenticate

Use a single purpose per list, one bit per entry, with index zero at the high bit of the first byte. Pass the exact expanded bit length between `Snapshot::MIN_SIGNED_BITS` and `Snapshot::MAX_BITS`. Leave unused low bits clear. Use Unix seconds for the list and request window.

```rust
use sparq_merkle_suite::columns::Purpose;
use sparq_zk_exact::{SignedSnapshot, Snapshot};

let list = Snapshot::new(url, &[Purpose::Revocation], expanded, bits)?;
let summary = list.sign(&issuer, &issuer_secret, as_of, expires)?;
let bytes = summary.encode();
```

For a registry issuer of `exact-whir` call `list.sign_registry(&issuer, &registry_key, as_of, expires)?` instead. The signature covers the issuer IRI, method, schema, list and both times, and not the registry root. Rotate the root without signing the lists again. `SignedSnapshot::read` picks the signature by the key type of `issuer`. A summary of one kind never counts for the other.

Distribute the expanded list and summary to all holders alike. A verifier uses `SignedSnapshot::read(&issuer, &bytes)?` with the independently authorized issuer. The reader rebuilds the tree digest and checks the signature. A holder can compare `summary.matches(&list)` locally. Never request an individual index.

## Request and present

For a request with a single issuer and a revocation list, use the following policy before generating setup.

```rust
use sparq_zk_exact::{Inputs, SignedSnapshot, SignedStatus, StatusList};

let snapshot = SignedSnapshot::read(&issuer, &bytes)?;
request.checks.signed_status = Some(SignedStatus {
    max_age_seconds,
    lists: vec![StatusList { issuer: 0, snapshot }],
});
let inputs = Inputs { snapshots: &[list], ..Default::default() };
```

Leave `checks.status` and `input_commitment` absent. For the subject age check call `request.subject_age_signed(cutoff, validity_time, lists)`. Order the summaries by zero-based issuer position in `request.issuers`, then purpose (revocation before suspension), then URL. Include at least one revocation list per key. Supply both purposes if an issuer signs both. Duplicate tuples are refused. The request accepts up to eight summaries.

Each list must be current by the start of the request, expire strictly after its inclusive end and be at most `max_age_seconds` old at that end. The status check applies at the signed as-of instant. A later revocation counts from the next summary. Cache lifetime cannot extend the request window. Use the stored request and the authoritative acceptance clock for online or offline acceptance.

A revocation-only request requires exactly one status entry per selected credential. It accepts up to seven minimum-length lists or a single maximum-length list. For mixed sizes the sum of the list lengths in bits, each rounded up separately to blocks of 19,683 bits, must fit 54 blocks. For a fixed query shape and credential capacity, all supported revocation-only layouts share a setup. When an issuer adds a list or changes its length, build a fresh request with the new summaries and reuse the approved key. The post-quantum method has no setup, and its verification key also stays the same. Replace every setup for signed status made by an earlier build, with or without suspension. Upgrade both endpoints together and update their pins.

Including any suspension summary selects the full check with its own setup. Every selected credential needs a revocation entry, may also have a suspension entry, and every entry must match a signed summary for its issuer, URL and purpose. Missing local data, set bits and out-of-range indices cause refusal.

Use [the stored request flow](../SKILL.md#exact-bounded-answers) with `present_many`, or `present_pq` for the post-quantum method. Inspect `request.checks.signed_status` and each `snapshot.list()` before selecting credentials. Show all names to the holder. The request discloses the eligible lists and issuers. A presentation shows that each selected credential qualifies within that set. A single named list can identify the cohort. The holder is hidden among the clear entries of the eligible lists and nowhere else: a list with a single clear entry identifies its holder. `list.clear()` counts them on the expanded list. It is an upper bound: it includes entries that were never issued, and the list does not show which those are. Compare summaries from different requests with `summary.conflicts(&other)`. An issuer that signs two different summaries for one list at one instant may be singling out holders, so refuse both. `conflicts` does not compare summaries for different instants. `bits()` and `expires()` give the other signed terms. The status proof adds no selected index, list or issuer to the answer. The query and answer themselves may identify one.
