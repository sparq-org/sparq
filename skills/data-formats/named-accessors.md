# Named graph accessors

```rust
use sparq_core::Graph;
use oxrdf::{NamedNode, Term};

let name: Term = NamedNode::new("http://ex/graph").unwrap().into();
let mut dataset = Graph::new();
dataset.add_named(name.clone(), Graph::new()).unwrap();
assert_eq!(dataset.named().len(), 1);
assert!(dataset.named_graph(&name).is_some());
let position = dataset.named_graph_index(&name).unwrap();
dataset.apply_delta_to_named(position, &[], &[]).unwrap();
let removed = dataset.remove_named(&name).unwrap().unwrap();
dataset.set_named(name, removed).unwrap();
let members = dataset.take_named().unwrap();
dataset.extend_named(members).unwrap();
dataset.retain_named(|_, graph| !graph.is_empty()).unwrap();
```

`set_named` returns the replaced graph, if any. `extend_named` validates the
whole batch before insertion. `remove_named` and `retain_named` preserve order.
A directory-backed member keeps its manifest-recorded slot across sibling creates and
drops. A whole-image save, compaction or vacuum may assign a fresh layout. To use its contents in another dataset,
make an independent in-memory copy with `fork()`; mapped copies keep the original
store's lock while their mappings live.

A directory-backed root refuses in-memory insertion through `add_named`, `set_named`,
and nonempty `extend_named`. Create the slot with `ensure_named(&name)?` and insert
terms through `apply_delta_to_named(slot, &inserts, &deletes)?`. Use a dataset fork
when installing temporary views. A refused compaction retains the pending overlay
until a later swap publishes the new base.

## Durable layout and journals

Create and drop update only their own manifest entries. Removing an internal in-memory
attachment does not remove its declaration on disk; use durable drop methods to update the
persisted set. The public accessors refuse moving durable children. A named graph opens on
first access, so damage in one is reported there and not by the open; call `open_all_named()`
to check them all. Undeclared slots are cleaned under the exclusive directory lock only once
the complete declared tree, including nested named graphs, is open: by the open itself when it
leaves none unopened, otherwise by a compaction or vacuum. Cleanup preserves separate root stores, unmarked store images
and directories containing held locks. Read-only opens leave undeclared slots alone. A cleanup warning names any undeclared slot left in place.
An invalid manifest refuses the open. An invalid slot refuses access to that graph and stops
cleanup before it removes any slot. A linked `named/`
container is refused. Layout invalidation records accumulate between whole-tree rewrites;
ordinary slot removals do not scan those records, and a whole-tree swap prunes them.

With `mmap`, `TxnOp::Insert { slot, triple }`, `Delete { slot, triple }`, `Create(name)` and
`Drop(name)` are the ordered journal vocabulary. `slot: None` names the default graph;
`Some(name)` names a named graph. `commit_txn_ops(&ops)` records one frame;
`commit_txn_ops_checked(&ops)` reports errors as `(possibly_written, message)`: `false` for a
frame that was refused or not written in full, which a reopen drops. The caller
materializes those operations through the durable graph methods, then calls `finish_txn()`.
Call `clear_txn()` for an immediate checkpoint instead. Named layout changes within a
frame are published at checkpoint, after dirty WALs and new slot markers are synced.
If materialization fails, call `poison_txn()` and reopen the store before accepting more writes:
the reopen finishes the frame. `reopen_in_place(dir)` does that under the lock the graph holds,
also while forks of it are read. Only after a commit that failed to sync a whole frame
(`has_unsettled_txn()`) does it take the reopen to know whether the frame is kept.
A frame that creates graphs is refused before it is written when slot ids are nearly exhausted.
The existing tuple-based `commit_txn` methods remain available for triple-only operations.
Recovery reads the previous journal format as well as the operation format.

Named manifests from full saves use version 2. Journal checkpoints use version 3,
which adds checksummed slot changes to a full manifest image and folds accumulated
history in proportion to the live image. To recover an interrupted append, writable
open validates the stable manifest prefix and the recorded redo range before restoring
that prefix and replaying the journal. Read-only open applies the same recovery in memory.
Named manifest versions 1 and 2 remain readable. Re-save a legacy single-file dictionary
before atomic UPDATE journaling. Compaction packs eligible small named graphs. With
the outside lock held, it also migrates eligible full bases in a clean image and
copies the existing permutation indexes for bases that stay full.
For downgrade, use `Graph::open(current)?.save(fresh)?` with this build to create
a fresh image with a version-2 manifest and full child bases. `Graph::adopt_legacy_staging(path)` explicitly
adopts stem-based staging for a known store; use it only after confirming that staging belongs
to that store. Ordinary opens require recorded staging provenance for automatic recovery.
