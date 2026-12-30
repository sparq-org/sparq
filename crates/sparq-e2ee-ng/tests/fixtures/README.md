# Conformance fixtures for encrypted sync

Cases for any implementation of [`site/specs/e2ee-sparql.typ`](../../../../site/specs/e2ee-sparql.typ),
as plain JSON. `manifest.json` lists the files by class:

| Class | Needs | Run by |
|---|---|---|
| `objects` | opening and sealing objects | `tests/fixtures/` in this crate |
| `capabilities` | unwrapping and checking capabilities, narrowing a grant | the same |
| `replay` | deciding which commits of a branch count, and the dataset they give | the same |
| `relay` | a relay | `tests/fixtures.rs` in `sparq-e2ee-ng-broker` |
| `requests` | a client that takes SPARQL requests | `tests/fixtures.rs` in `sparq-e2ee-sync` |

The fixtures show behaviour that can be seen from outside. **They do not show that anything stays
secret, and no fixture claims it.** The construction has no security proof and no external audit.
Passing all of them is not a proof of conformance either.

## What is not covered

- `RL-4` says what a relay must not offer or claim. There is no exchange to test.
- `BR-7` to `BR-11`, `ED-9` and `ED-13` are for a whole client with its storage and its user. The
  tests of `sparq-e2ee-sync` cover them for that client only.
- A start at the snapshot of a commit that is not a transition commit (`BR-7`), and the check of a snapshot
  against the history (`ED-10`).
- Clauses that the draft marks as a proposal, except the part of `ED-10` that `replay` needs.
- Fixed limits of Annex A that need more than about 100,000 octets in a case: the length of a commit record, a
  transition record or an envelope, the sum of the padding classes, and the number of publishers, quads
  and dots. The Rust tests compare those limits with the draft.

## Two files for a case

`<name>.json` is written by hand. It says what there is, what happens and what has to come out.
`<name>.sealed.json` is generated from it and has the exact octets, for the classes `objects`,
`capabilities` and `replay`. An implementation reads the octets from the second file, treats them as
the first one says, and compares the outcome. It never has to seal a fixture itself.

- **The expected outcomes** were worked out by hand from the clauses in `requirements`, and `why`
  gives the argument. They are not output of this crate. If an implementation disagrees with one, the
  text of the draft decides.
- **The octets** were made with this crate's key schedule and cipher. The test vectors in
  `tests/vectors.rs` are the place to compare those step by step.

Every key, identifier and nonce is the SHA-256 digest of `sparq-e2ee-fixtures/1 <what> <name>`,
cut to 24 octets for a nonce. So the same description always gives the same octets, and the test
fails if the two files do not belong together. **This is for fixtures only: such keys and nonces
protect nothing.** The signing key of `alice` is the digest of
`sparq-e2ee-fixtures/1 signing key alice` as an Ed25519 seed, and the X25519 key of the recipient Bob
that of `sparq-e2ee-fixtures/1 recipient key bob`. The administrator is `admin`. `setting` in the
generated file has the other values that a receiver needs. Identifiers, digests and keys are in
hexadecimal, blocks and capabilities in unpadded base64url.

After a change to a description, write the generated files again and read the difference:

```sh
UPDATE_FIXTURES=1 cargo test -p sparq-e2ee-ng --features crdt --test fixtures
```

In every class `requirements` names the clauses, and `epochs` gives the epochs with their number and
publishers. A member that is left out has the correct or usual value, so each case shows what is
special about it.

Blocks, capabilities, wrapped secrets and all records of `replay` are maps with numbered fields. These
members describe a malformed one:

| Member | Meaning |
|---|---|
| `fields` | replaces fields by their number, before anything is signed or hashed. `null` removes one |
| `changedAfterwards` | the same, after that |
| `encoding` | breaks a rule for encoding, such as a longer integer for the version or two fields that change places |
| `ignored` | a value under the key -1. A receiver ignores it, but refuses all if the value itself breaks a rule. No signature or digest covers it. `map of`, `array of` and `levels` give its number of entries, elements or nested arrays |

A value in `fields` is a number, a text, a list, a map with numbered keys, `{"octets": n}` for a string of
n octets, or one of the names that the class defines.

## `objects`

Each entry of `cases` is one object of kind `operation`, or of `kind`. Its root has the digest `root`
and the blocks are in `blocks`, in the generated file. The receiver has all of them, or those in
`received`.

| `expect` | Outcome |
|---|---|
| `opens` | the object is valid and has this `plaintext` |
| `invalid` | the object breaks a rule, and no further block can change that |
| `incomplete` | a block is missing |
| `not processed` | the object exceeds `localLimit`, the most plaintext octets that this receiver takes. It must not call the object invalid |

`openedAs` says what the receiver expects instead of the truth: another `kind`, `repository`,
`branch`, `epoch` or `readSecret`. A commit that names an invalid operation object still counts, and
the object is skipped. One that names an incomplete object waits.

The description of a block has its `name` and either `text` (a leaf) or `children` (an inner block).
The blocks are in the order of their positions. `levels` stands for one inner block per level above a
single leaf. Everything else in a block is a deviation: a wrong value (`position`, `count`, `level`,
`octetsBelow`, `nodeVersion`, `suite`, `length`, `class`, `filler`), the identifier or
object of another block (`identifierOf`, `object`), more padding (`paddedTo`), a context that differs
from the visible fields (`sealedFor`), a commitment to another key (`commitsTo`), a malformed encoding,
or one changed bit. The author made the change if it is in `changed`, so that the digest covers it,
and somebody else if it is in `changedOnTheWay`. The digest of a malformed block is that of its fields in
the correct encoding or, with `"digestOf": "these octets"`, that of the malformed one: a receiver has to refuse both.
A child can have a wrong `identifier`, `position` or `digest`.

`seals` in `sealing.json` is for senders: seal that many octets twice, and check what `why` says.

## `capabilities`

Each entry of `cases` is a capability that the administrator wrapped for Bob, in `wrapped`, or with
`"form": "grant"` a public grant, in `grant`. `accepted` is `false`, or what the capability lets Bob do:
its `epoch` and `branches`, whose read secrets it has (`reads`), as whom it publishes (`publishesAs`) and
whether it `administers`. Nobody may use a read secret from it in another epoch.

The first members describe a valid capability. Values in `fields` can also be `branch`, `topicOf`,
`readSecretOf`, `digestFor` (`asBranch` and `asEpoch`: computed for those), `publicKeyOf` and
`privateKeyOf`. `signedBy`, `wrappedFor`, `purpose`, `commitsTo`, `ephemeralKey` and `changed` are
deviations in the signature and the wrapping, and `wrapping` describes a malformed wrapped secret.

An entry of `delegations` has no generated octets. `parent` is a grant, and somebody asks `signedBy` for a
narrower one that differs in `asks`. `delegated` is the grant that results, or `false`.

## `replay`

`commits` describes signed commits by name: the author (`by`), the epoch they are sealed `in`, `parents`,
`clock`, and the `deltas` they name, written as in SPARQL-CRDT without `format`, `dataset` and `epoch`.
A transition commit `closes` an epoch, and `snapshotOf` lists the commits whose effect its snapshot has.
`sealedAgain` is a copy of a commit under another identifier. Everything else is a deviation:
`signedBy`, `recordsEpoch`, `kind`, `sealedUnder`, `operation` (plain text in place of a delta),
`operationSealedAs`, and a malformed commit record. `record` describes a malformed transition record and
`snapshotRecord` a malformed snapshot record. Values in their `fields` can also be `identifiersOf` these
commits or `contentDigestsOf` them, in an `order`, a number of `made-up identifiers`, and
`readSecretDigestOf` an epoch.

`access` are the epochs whose read secrets a replica has. `e0` is the first epoch: every replica knows its
topic, publishers and digest of the read secret. A replica with `startsAt` begins at the snapshot of
that commit instead. As long as it cannot, its state has no `epoch`, `frontier` and `store`.

| Step | Meaning |
|---|---|
| `receive` | `at` gets the blocks of `commits`, or only those of their `objects` |
| `access` | `at` gets the read secret of `epoch` |
| `state` | every replica in `at` is in this state |
| `everyOrder` | for each permutation of `of`, a new replica gets these commits in that order and is in this state at the end. `access e1` in the list is the moment at which it gets that read secret |

A state sorts all commits that the replica has received:

| Member | Commits |
|---|---|
| `counts` | they decide the dataset |
| `closedOut` | valid, but a transition commit that counts does not have them as ancestors |
| `rejected` | invalid. This applies to the copy, not to the signed commit in it |
| `waiting` | a parent or a block is missing |
| `unread` | their root block opens under no read secret at hand |
| `skipped` | they count, but their operation object has no effect |
| `competing` | transition commits of which another one counts |

`epoch` is the current epoch, `frontier` the commits that count and have no child that counts, and
`store` maps each visible quad to its live dots.

## `relay`

The draft fixes no encoding for a relay, so these fixtures name abstract steps. A test translates
them into the protocol of its relay. Every name is a party with a key of its own.

`topics` gives the epoch of each topic. `admissions` says to which topic the administrator admits whom,
and for which time (`from`, `until`, both inclusive). With `signedBy` another key signed the
admission. The record names that key as the administrator's, unless `inTheNameOf` says which one it names.
A party presents its admission when it first acts on the topic. `blocks` are blocks with
some content. One with `identifierOf` has the identifier of another block.

| Step | Meaning |
|---|---|
| `clock` | the time at the relay from here on. It starts at 0 |
| `store` | `by` stores `blocks`. The relay accepts all or none |
| `fetch` | anybody who knows the topic asks for blocks by `identifiers` or by `digests` and gets exactly these, octet for octet |
| `announce` | `by` announces the commit whose root block is `commit`, signed by `signedBy` if it is not the same party. The announcement names the key that signed it, or that of `inTheNameOf` |
| `subscribe` | `as` wants to hear of the commits that are announced from now on, or `after` a certain one |
| `hears` | all that this subscriber got since the last such step, in this order |
| `list` | the commits that were announced on the topic, in this order |
| `endEpoch` | `by` signs and sends the epoch advance from the topic `of` to `next`, `with` this transition commit |

`expect` is `accepted` or `refused`. `retiredBy` is the transition commit that the relay names when a
topic is retired. The identifiers of the topics in `doesNotName` must not occur anywhere in what the
relay sent for that step. And for every fixture: nothing that is sent to the relay or comes from it
contains the identifier of the repository or the branch.

## `requests`

Each entry of `cases` is a `query` or an `update` for a client that may write to an empty branch.
`evaluated` means that the client answers or applies it, whatever the result is. `refused` means that it
contacts nobody, says why, and leaves the dataset as it was.
