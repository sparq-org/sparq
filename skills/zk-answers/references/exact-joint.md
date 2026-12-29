# Joint exact answers

Several holders answer one request together. Three computing parties evaluate the query and make the Groth16 proof on secret shares. The verifier receives an ordinary `exact-g16` presentation and checks it with the ordinary code. Experimental and externally unaudited.

## Run

This starts three holders, three computing parties and a verifier as separate programs on one machine. `DIR` must not exist yet.

```sh
cargo run --locked --release -p sparq-zk-exact --example joint -- run DIR total
```

`limit` asks whether the total exceeds a bound, and `plain` sums one column without a join. A number after the query holds each message between two parties back for that many milliseconds. The example uses plain TCP and files where a deployment needs confidential, authenticated channels.

## Use

1. The verifier creates the setup and the request as for one holder. Set `max_credentials` to the number of credential slots (two to four) and `min_credentials` to how many the answer must cover.
2. Every holder and every computing party reads the same request with `StoredRequest::read`, prefetches the pinned key and calls `approved.joint(stored.request(), origin)?` to get a `joint::Session`. A request that cannot run jointly fails here, before any credential is touched. This call reads no clock, so check first that the current time is within the request's `from` and `until`.
3. Each holder calls `session.digest(&credential)?`, which fails if the credential's issuer or validity does not meet the request. The holders publish the digests and agree on one order.
4. Each holder calls `session.contribute(&digests, slot, &credential)?` for each of its credentials and sends piece `i` to party `i` only. Calling it is the holder's consent to release this request's answer, so check the time again. If it fails, no piece leaves the holder, but the others already have the digest. Send the pieces of one call only. If the parties hold pieces of different calls, they stop.
5. Each party implements `joint::Link` for its channels to the other two and calls `session.compute(id, &digests, &pieces, &mut link)?`. `joint::Local::trio()` connects three threads for tests.
6. Any party turns the returned evidence into a presentation with `stored.present_joint(&evidence)?`. The verifier calls `StoredRequest::verify` as usual.

Holders can also be the computing parties. No party may receive the pieces of another party, and no two parties may be run by one organization, because any two pieces of a contribution reveal the credential's table.

## What it covers

ASK over joins, SUM, COUNT, COUNT DISTINCT and thresholds on them, and SELECT queries that always give one row, such as a total without GROUP BY. Its cells can be constants, aggregates and expressions over them.

`Approved::joint` refuses these with `Error::UnsupportedQuery` or `Error::UnsupportedChecks`:

- SELECT queries with several possible rows, because which row is filled would tell who contributed it
- SELECT queries that can return a signed term, such as MIN, MAX and SAMPLE over a credential's values, because the parties see only its hash.
- CONSTRUCT, the fixed age check and requests for one credential
- queries whose circuit takes a value from the prover that the parties cannot compute on shares, such as AVG
- the linkable and post-quantum methods, holder binding, pseudonyms, status and revocation lists, data conditions and pre-agreed input commitments

The limits of the method itself still apply, see [exact answers](../SKILL.md#exact-bounded-answers). In particular the answer covers the presented credentials, not everything that the holders have.

## Who learns what

| Participant | Learns |
| --- | --- |
| Verifier | What one holder's presentation shows: the request, the answer and that it was proved |
| Another holder | The digest of each credential and the number of credentials |
| One computing party | The above, the answer before the verifier has it, the blinder of the commitment, and one bit if a check fails |

A digest hides the content behind the issuer's salt but is the same in every joint answer that uses the credential, so co-provers can link those answers.

The answer is as sound as one holder's: even three colluding parties cannot make a false one without breaking the issuers' signatures, the proof system or its setup. Privacy is weaker than soundness. It assumes that at most one computing party is corrupt and that it follows the protocol. A party that sends wrong messages cannot get a false answer accepted, but this protocol gives no guarantee about what such a party can learn.
