# Checking a snapshot without the history

**Status:** design record for the BR profile of [`e2ee-sparql.typ`](../site/specs/e2ee-sparql.typ)
(`BR-7`, `ED-10`). Step 1 is built, in `sparq-e2ee-ng` and `sparq-e2ee-sync`. Steps 2 and 3 are proposals.
Nothing here has been audited, and nothing here is a security proof.

## The question

A member who gets no access to earlier epochs starts from the snapshot that a transition commit names. The
administrator signs that commit, and so the root digest of the snapshot. The snapshot is a claim: it says
which statements the branch had, with their dots, the causal context and the transitions before it. Every
other member replays the signed commits and never looks at it.

So a false snapshot harms only those who start from it. It can come from an administrator who lies, from
someone who has the administrator key, or, most likely, from a fault in the administrator's client. What
could a new member check?

The new member does not know the keys of the writers from an independent source either. The transition
record names them, and the administrator signs that, too. **Whatever a new member checks against these keys
only, an administrator who lies can make up.** A check helps against a lying administrator only if it ends
at something that did not come from the administrator: a person, a key or a commit known from elsewhere.

## Options

| | What the new member learns | Against a faulty client | Against a lying administrator | Cost |
|---|---|---|---|---|
| A. Access to all epochs | everything, by replaying it | yes | only with writer keys from elsewhere | download of the whole history, including what was deleted since |
| B. Ask a member | that this member's history gives the same snapshot | yes | yes, if the new member trusts that member and the channel | one question to a person |
| C. Signed confirmations | that the holders of some writer keys found it right | yes | only with writer keys from elsewhere | one small commit per member and epoch, seen by the relay |
| D. Origin of each statement | that a writer signed each statement in it; not that none is left out | partly | only with writer keys from elsewhere | grows with the dataset, and shows who wrote what |
| E. Running digest in every commit | that the last writers saw the same state | yes | only with writer keys from elsewhere | every edit updates and carries it; concurrent edits have no common one |
| F. Proof that the replay is right | that it follows from signed commits | yes | only with writer keys from elsewhere | far beyond what is practical for a branch in use |

A is available today: an administrator who invites with access since epoch 0 needs no snapshot. It is the
right choice where earlier content may be shown to the new member.

D gives the least where it matters, since leaving something out is as easy as adding something. E looks
cheap, but a digest that a careless writer gets wrong cannot be told from a false snapshot, and
at a frontier with several heads nobody has signed the joined state. F needs the proof system to cover
signatures, decoding and the whole merge rule.

## Decision

**Step 1, built: every member who has the history compares.** The snapshot record is canonical, so the
expected one can be computed and compared octet by octet (`Repo::expected_snapshot`). The client does this
once for each transition that counts, and reports a difference (`SyncReport::wrong_snapshots`). It changes
nothing else: if it did, members with different histories would count different commits.

**Step 2, built as far as the client goes: ask a member (B).** `Client::started_from` names the transition
commit. Its identifier fixes the signed commit, and this fixes the snapshot. If a member with the history
has this same identifier in `Client::snapshots` as `Same`, the new member's start is right. An application
can show the identifier as a short code or a QR code. The answer has to come over a channel that the
administrator and the relay do not control, like the comparison of frontiers in `SEC-1`. This also finds a
second transition that was shown to the new member only: the other member does not know its identifier.

A commit can be sealed again under another identifier. Then the two differ although the snapshot is
the same. That is a false alarm, never a false confirmation.

**Step 3, not built: signed confirmations (C),** as a convenience on top of step 1. A member whose
comparison found no difference signs the digest of the snapshot record together with the content digest of
the transition, and publishes this in the new epoch. The client of a new member shows which writers
confirmed, and marks those whose keys it knows from elsewhere. Rules that such a design needs:

- A confirmation changes no dataset and decides nothing about which commits count.
- A client must not show a number of confirmations as if it were a number of people. The administrator
  can add writers at will.
- "No confirmation" is normal, as members can be offline. "This writer found a difference" is worth a
  warning, and needs a signature as well.
- It costs a commit per member and epoch, so the relay learns which members came back after an epoch began.
  It sees that anyway when they fetch.

Step 3 is worth building once an application has a source for writer keys besides the administrator, such
as a WebID document. Without one, it helps only against faults, and step 1 already shows these to everybody else.

## What stays open

- A member who started from a snapshot itself can confirm only what changed since. `started_from` says so
  about the asking client, and it should be asked of the answering one, too.
- The list of covered commits in a snapshot that a delta commit carries (field 6) grows with the epoch.
  The sync client publishes no such snapshot.
