# Incremental SELECT results from the final join

For a large SELECT, the first solutions can reach the client while the engine is
still probing the last join. This record covers evaluation (#2584, #3556, #2812).
[Response delivery](wave-d-pull-streaming-response-body.md) covers the bounded
channel and HTTP body.

## Decision

Use the ordinary plan. A separate driver once planned a seed scan and selective
index probes before the evaluator ran. A rejected query could pay for planning
twice, and a large hash join never qualified. The driver also imposed its own
solution order. Removing it lets the operator that knows the actual input sizes
choose how to return its rows.

`eval_select_json_emit` can pass a borrowed `Sink` down the SELECT evaluation
path. This is an output choice local to the call. The planner still picks the
tree and its access methods. Only the last binary join gets a `JoinSink`.
Intermediate joins produce the same tables as before. A join that declines
returns its usual table, without a trial execution, another estimate or an
allocation for streaming. The JSON document and DISTINCT state are created
only when a join accepts.

The single-pattern export path and the small inline server path keep their own
entry points. The evaluator still tries its shortcuts first, including a DISTINCT
it can answer without joining, a selective indexed plan, and a capped driver for
a small LIMIT. A large LIMIT can use the final join of each capped driver block.
Counting solutions does not ask for JSON output.

## Scope

The native JSON emitter accepts a projection over a conjunctive group, optionally
with DISTINCT or REDUCED and an outer slice. A UNION of such groups can use the
same writer across branches. Scans can consume pushed filters. Residual tests
must be deterministic and row-local. A positive regular expression can leave
very few solutions even after a large join, so that shape stays buffered.

The greedy planner already has a running cardinality estimate. For a join tree
the evaluator can use the sizes of the two inputs, or a driver size and a
prepared index range. A large range opposite a point lookup is poor evidence
of a large result. These checks are deliberately conservative. Missing the
threshold changes when the client sees the answer.

Sorting, grouping, arbitrary expressions, OPTIONAL, paths, triple term
decomposition and whole-table operators keep their existing evaluation paths.
So do tracing, proof recording, active dataset views and strict evaluation
capacity profiles. A dataset clause can already have built its own active graph
before evaluation starts.

## Order and storage

The ordinary probe loop can drain completed rows into a bounded block, even in
the middle of a single key. A hash join follows the probe input and the build
postings in their original order. This also holds for a direct index and for the
capped driver's cached hash index. Merge visits equal keys in order, with left
rows outside right rows. Bind visits the sorted driver keys, then the matching
index entries and the driver rows for each match.

Blocks start small and grow to a fixed bound. Each block passes through the
remaining filters. Projection selects the columns for JSON and for the
first-occurrence DISTINCT set. REDUCED keeps the evaluator's usual multiplicity.
OFFSET consumes surviving solutions before LIMIT. Workers encode disjoint
ranges, and the caller delivers their fragments in range order. If workers are
busy, the caller can encode the rows itself.

UNION visits the left branch first. Earlier buffered branches form a prefix
until a join accepts. Later branches write into the same document, with absent
variables omitted from JSON and represented as unbound in the DISTINCT key.
The DISTINCT set and slice counters span all blocks and branches. They also
cover branches that produce an ordinary table.

For a deterministic query the same plan visits the same solutions in the same
order with either output. Thread count and worker completion order do not
choose which solutions a slice keeps. Different plans, including the server's
inline path, can have different orders. Request `ORDER BY` for an ordering
guarantee across plans.

### ORDER BY without a sort

The last join gives its solutions in the order of its probe rows. If these
already satisfy the ORDER BY keys, the solutions need no sort and can stream
(#2811). This is checked on the rows with the comparison that the sort uses.
The plan and the order of the ids prove nothing, because only small integers
have ids in value order.

Every key has to be a variable of the probe rows. A few rows from the whole
table rule out most tables at once. The other rows are compared only when the
join has found many solutions for its size, or as many as LIMIT and OFFSET need.
Until then, and if a row is out of order, the solutions are kept and sorted as
usual. A bind join repeats a run of rows with the same join value for each
match, so rows of one run must not differ in a key.

Ties come in the order of the join, as after the usual stable sort. UNION and
the canonical answer mode are always sorted. LIMIT ends the join early, so a
query can now pass under a cap that its full join exceeds.

The final joined table is never stored in full on this path. Its inputs and
indexes still take space. DISTINCT can retain one key per unique solution.
The collecting API also retains the encoded chunks. The callback API hands
them to the consumer as they become available.

## Budgets and stopping

A row or byte cap can allow one retry with the ordinary plan. Once a plan has
requested that option through `budget::keep_ordinary_plan`, the evaluator keeps
its result private until it has passed the checks that could trigger a retry.
The output decision also checks for a change of plan inside the hash operator.
With these caps a UNION buffers earlier branches, since a later branch could
still trigger a retry. If the last branch can stream, it charges the combined
row count at the union's width. Capped LIMIT evaluation keeps its ordinary
working-set checks.

Checks count cumulative joined rows at the join width before residual filters
or DISTINCT can remove them. A slice cannot hide an oversized intermediate.
Time and cancellation checks continue through probing and JSON encoding.
A consumer that returns `ControlFlow::Break` stops further delivery and probe
work. A failure before delivery can still determine the HTTP status. After
delivery starts, an error ends the stream without the closing JSON delimiter.
A single-chunk response retains its length.

## Verification

`stream_pipeline_equivalence` compares live and collected JSON with buffered
evaluation, including randomized queries, pending graph edits, compressed
indexes, skewed keys, branch layouts, slices and budgets. The tests observe
the number of joined rows when the consumer first sees output and when it
stops. The retry test checks that output never escapes from a discarded plan.
`json_deadline_pool` exercises delivery while other queries occupy the workers.
`stream_first_solution` compares the first chunk and completion on the same
queries with block output enabled and disabled.
