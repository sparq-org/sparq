# When a client of an encrypted branch may forget its history

**Status:** design record for the BR profile of [`e2ee-sparql.typ`](../site/specs/e2ee-sparql.typ)
(`ED-8`, `ED-10`, `ED-14`), and the answer to issue #4216. Built in `sparq-e2ee-sync`
(`Settings::prune`). Nothing here has been audited, and nothing here is a security proof.

## What grows

| | Grows with | Bounded by |
|---|---|---|
| The dataset | live quads, and one entry per replica in the causal context | what the branch says now. A removed quad leaves nothing behind |
| The commits in a store and in memory | every edit ever made | this record |
| The covered commits that a snapshot lists | commits of the epoch it was made in | the epoch. The snapshot of a transition lists none |
| The transitions that a snapshot lists | epochs | one small entry for each |
| The dots of own edits, for making a lost one again | own edits | nothing. They are kept |

So the question is only which commits a client may drop, and when.

## Not while the epoch goes on

A commit may name any earlier commit of its epoch as a parent. And which commits of an epoch count is
decided by the transition that closes it, which counts only its own ancestors. Until then a client cannot
know that a commit is final, however old it is and however many members have seen it.

Causal stability, the usual answer for CRDTs, does not help. It asks which commits every replica has seen.
Readers send nothing, so nobody knows what they have seen, and a member who has been offline for a year would
stop it for everybody. It also says nothing about the transition: the administrator may close the epoch
from a device that has not seen a commit which all others have.

This also settles the list of covered commits in a snapshot that a delta commit carries. If the list left
out a commit, a client that starts there could neither place a commit that builds on it nor recognise it
when a relay sends it again. The list stays complete, and the epoch bounds it.

## At a transition, once its snapshot is checked

A transition that counts makes the epoch before it final. If it also carries a snapshot, the client can
replace everything before it by that snapshot. It then has what a member has who joined at that transition,
and that case has to work anyway.

But a joining member has to believe the snapshot, and one with the history does not. So a client drops its
history only for a snapshot that it made itself, or that it has compared with its own history and found the
same ([how](./e2ee-snapshot-verification.md)). A client that dropped it unchecked would turn the claim of
an administrator into the only thing it knows.

The rule, in full. At the end of a sync a client drops the history before the latest transition

1. that counts,
2. whose snapshot it made or found to be the same, and can start from within its own limits,
3. as long as it knows of no transition that it has not been able to judge.

An epoch that began with `ForwardOnly` has no snapshot, so nothing is dropped there. The next epoch that
begins with one makes up for it. An administrator who wants a checkpoint begins an epoch with the same
members and `HistoryRekeyed`.

## What stays

- **The client's own edits.** Nobody else may have them. `lost_writes` needs them, and so does the check
  that no replica identifier is used by two stores.
- **The transitions, without their snapshots.** `ED-8` needs them to judge a competing one that comes late.
- **The results of comparing.** Other members ask for them (`Client::snapshots`).
- **Which own edits did not count,** since the commits that tell are gone.

A client that dropped history gives the same answers, has the same lost writes and makes the same
snapshots as one that did not. A test runs both side by side through random histories, with competing
transitions and restarts, and compares. The one difference is `Gaps::skipped`: skipped commits that were
dropped are no longer listed.

## If another transition wins later

Two devices of the administrator can begin the same epoch. The transition with the smaller digest counts, and a
client may learn of it after it has dropped the history for the other one. It then has nothing to replay.
Two cases:

- The transition that wins has a snapshot, or one after it has. The client starts from the first one it can
  get, as a new member would. It could not compare that snapshot, and `Client::started_from` says so.
- There is none. The client keeps its last state, says that its epoch is closed, and refuses edits until
  there is one. Without dropping history it would have followed at once.

The second case is the price of dropping history. It takes two devices that begin the same epoch, a client
that heard of only one of them for a whole sync, and `ForwardOnly`. A client could ask the relay for the old
commits again. But the relay deletes these after an epoch that began with `HistoryRekeyed`, so this would
work only sometimes, and we did not build it.

This is why dropping is off by default.

## If the client stops in between

The snapshot is stored with its transition first, then a record that says where the history starts and what
of the client's own edits did not count, both synced to the disk. Only then are commits removed. When a store
is opened with that record, what is left from before the start is removed. A commit that comes back after a crash
is not a problem, because the record decides.

## What this does not do

- It does not take back what somebody has read or copied. The relay and other members keep what they have.
- It does not erase: a file system or a database may keep deleted records for a while.
- It does not shrink what a member keeps who writes a lot, since own edits stay. Dropping those that count
  would need another answer to a store that was copied or restored.
