# A three-party engine for join-aggregate queries over many holders

**Status.** Design record. The code is `sparq_mpc::three_party`. No external
review has been done, and the crate's security tier does not change (sq-qhy4).

## Why a second engine

The Shamir engine (`shared_table`, `oblivious_join`) runs all parties in one process, by default with
a trusted dealer. Some of its entry points can use joint randomness of the parties instead
(`coin_toss`). It holds each key bit as its own field element, and it sorts with a comparison network. That
makes it a good reference for any number of parties. It is not a way to run a query between machines,
or on large tables.

This engine runs each computing party as its own program. It has no external dealer. It is made for one class
of queries, which covers sums, counts and thresholds over joins:

> `SUM` or `COUNT` over a join of a *fact* table with *register* tables, grouped by nothing or by a
> public key. Each holder knows the keys and values of its own rows.

Any number of holders can share a table. By default a row at two holders counts twice.
With `distinct facts` the first holder of each identity counts it. Different identities may
have the same join keys, group and value.
A chain `R(a) ⋈ S(a, b) ⋈ T(b)` is in the class, with `S` as the fact table. A join on a key that no single holder knows is not in the class. It needs
an oblivious sort, which this record leaves for later.

## Parties and threat model

- **Holders**, any number `h`. They send one round of input and take no further part.
- **Computing parties** `P0`, `P1`, `P2`. A holder may run one of them.
- **Recipient**: gets the opened result. All three computing parties are recipients.

In the default mode the adversary is semi-honest. It sees everything at **at most one computing party and at any set of
holders**, which may work together. A holder that runs a computing party counts as both. Two
computing parties that work together learn every input. The optional [checked mode](#checked-mode)
is designed for one computing party that deviates.

The parties trust holders to supply well-formed input and consistent identities. A holder that breaks this
rule can change the result. The parties also trust the network links to be private and
authenticated. The code opens plain TCP connections, so a deployment has to put them inside a
protected channel.

**A stop is visible.** A holder checks its rows before it sends anything, and stops if they do not fit
the plan: too many rows, a value or amount above its limit, or a group that is not in the list. A holder
that starts from a SPARQL query also stops at a join key that is a blank node or has no value, and at a
value that is not a whole number from 0 on. Everybody then sees that this holder did not take part, which
says something about its data. The limits and the list of groups should be chosen so that they hold for any
data that the holders may have. The failure bound below covers two more reasons to stop.
Message timing can also depend on private data. The programs do not run in constant time.

## Sharing

Write `p = 2^61 − 1`. Arithmetic on amounts and totals is in the field of integers modulo `p`
unless another modulus is given. A holder splits a value `x` into three parts with sum `x`.
Party `i` has parts `i` and `i+1`, with indices modulo three [1]. For binary columns replace
addition by exclusive or (XOR, written `⊕`). Each pair has a shared random seed.
A holder also gives each party two of its three seeds. ChaCha20 expands the seeds.

For a product of two shared values, a party with parts `a,b` of one and `u,v` of the other
computes `a(u+v)+bu`. The three summands include all nine terms once. A party can add
summands locally. To return to replicated shares, it adds a mask from one seed and
subtracts one from the other. It sends the result to the previous party. The masks cancel
in the sum. The same rule works for XOR with two XOR masks.

## The join

Holders sort register rows by key and merge duplicates. For pairs they sum the amounts.
For distinct facts each row carries an extra key after the explicit join keys. This identity
must determine the other keys, group and value across holders. A holder rejects any repeat
in its own facts before merging or sending. With only one fact holder the check suffices.
The holder then drops the identity. With several it keeps it as the last join key.
Fact holders sort rows by the keys in step order and then by group. They merge equal
rows and sum the values. Compare each key by its four little-endian words in order.
A holder finds local matches by walking the sorted keys of both tables together.
Each join has `M ≥ 2` buckets of `l` consecutive bins, with `l` equal to 8 or 4.
There are `B = l M` bins. A key has two different candidate buckets and a
128-bit row for each. This is blocked cuckoo hashing [15]. All bins of a
bucket use the same row and window for that key, so two buckets need two
equations per register key, half as many as four individual candidate bins.

The fact holder takes distinct keys in increasing order. For each new key it
searches in breadth-first order. Visit its buckets in candidate order, skipping
buckets seen earlier in this search. Visit the bins of each bucket in order.
The first free bin ends the search. If all are full, add their owners to the
queue in bin order. Move the keys along the path back from the free bin.
This finds a placement whenever one exists. Every bin holds at most one key.
An empty bin has a zero row.

**Fact tables.** With the column layout of the next sections each fact holder shares one table.
With individual rows it shares `s = 1` or `s = 3` tables. The plan fixes `s` for all holders.
Let `N` be the largest fact row limit. Each table has room for `N' = ceil(N/s)` rows.
Table `i` takes the merged rows from `iN'` up to `(i+1)N'`, in the order above, and may be
short or empty. Rows with the same key can end up in two tables. Every table has its own
placement, bins and maps, all of the same size, so the split shows nothing.

With `n` fact holders there are `F = sn` fact tables. Number the holders with positive limits
from zero in plan order. Table `i` of holder number `e` has the number `f = i·n + e`.
Thus the first tables of all holders come first. With three tables per holder, each computing
party deals for one table of each holder.

**Tested pairs.** Count only positive limits. For an explicit join use the following rule. Let `R_J` be the set of register
holders for join `J`. Each fact holder already knows which of its keys occur in its own register. When `|R_J| ≥ 2`, the parties test
the tables of each fact holder against every register holder except itself. With a sole register
holder they test every pair, including that holder against itself. Every fact
table thus has at least one factor in each explicit join.

Let `L_J` count the skipped pairs of a fact table and a register. For register holder `h`, let
`F_Jh` count the fact tables tested against it. This is `F−s` if its own tables are skipped and `F`
otherwise. The number of tested pairs is `P_J = Σ_h F_Jh = F |R_J| − L_J`. Write `H_J` for
the register holders with `F_Jh > 0`. A holder outside `H_J` still checks its
limits and uses its own rows locally where required. It sends no register table
or commitment for this join. Its row limit stays in the plan text and digest.
`Plan::tested` lists pairs of holders in fact holder order, then register holder order.
`Plan::shares_register` says whether a holder sends a store for a join.

**Distinct step.** With distinct facts and `n ≥ 2`, append one `Absent` join after the
explicit joins. Its register consists of the fact identities and has the fact row limits.
Fact holder at position `i` tests only the registers at positions `j < i`. There is no
local match. Each table of holder `i` has `i` factors. The store at position `j` serves
`s(n−1−j)` tables. The last holder sends no store. In all, `P_J = sn(n−1)/2`.
Exactly the first holder of an identity has no earlier match. The parties open neither
the match nor the identity. The step counts toward the limit of eight joins, the test
limit, the layout choice and the failure bounds. It can be the only step.

Write `A_J` for the number of tables with at least one factor. It is `F` for an
explicit join and `F−s` for the distinct step. A table with zero factors has weight
one everywhere. It needs no placement, binary row, product of match words, zero
test, resharing or maps for that step. It causes no draws or messages in that step.
Its values and any indicators still enter the sum. In columns each party simply adds
its first share. In rows the weight enters the final product as one at P and zero
at Q and the dealer. The ordinary product over steps still uses all its factors.

Each holder in `H_J` builds a binary store `S` with 63 bits per column. For step `q`,
bucket `u` uses 128 consecutive columns from `start(u) = 4 floor(uq/64)`.
The store length is `start(M−1)+128`. For each register key and each of its
two buckets the XOR of the columns selected by the row must be zero.
For pair counting a second store `T` has the same equations with the
key's amount on the right. Its width `a_bits` is the bit length of the
holder's row limit times the largest amount per row, with a minimum of one bit.

The encoder divides the buckets into consecutive segments. It uses one segment
for small stores. Otherwise each segment has at least 1,024 buckets and there are
at most four per worker. It groups the equations by
segment, then processes the segments in parallel. Each segment works in bucket order
on its own slice of the pivot table. It eliminates the lowest set bit against the
pivot for that column, or stores the row as its pivot. If the leading column leaves
the slice, set the equation aside. Insert these equations into the full table in
segment order after the parallel work. Two rows with the same leading column still
fit in 128 bits after XOR, even for a late insertion. A row reduced to zero stops
the run even if its right side is zero.

Back substitution runs from right to left in blocks of four columns. Within the
current block it uses the solved columns directly. For the next 32 blocks it keeps
tables of the 16 possible subsets of each block. Free columns of `S` use the public
stream described below. Free columns of `T` are zero. A column is a pivot exactly
when it increases the rank of the prefix of columns. The pivot set and the solution
with fixed free values therefore do not depend on the order of elimination.

Each party evaluates both stores locally. Bin `i` uses bucket `floor(i/l)`. Let `a,b` be its two row parts and `u,v`
its two parts of a store window. Its summand is the XOR over positions `j` of
`a[j]·(u[j] ⊕ v[j]) ⊕ b[j]·u[j]`. A bit times a word selects that word or zero.
The code tabulates all 16 subsets of each four columns, for both inputs, in chunks of
bins. Each bin takes 32 lookups in each table.

**Presence and absence.** For `Once` a key in any register counts once across all holders.
For `Absent` a key counts once exactly when it occurs in none of them.
For a skipped pair a zero row counts as a match without a test of the holder's
own register. The holder writes zero for a key in that register and keeps its
value and any presence indicator. It uses the chosen candidate row for every
other key. The parties still test the product for each bin. Every remaining
store evaluates to zero on a zero row, so the match bit is one even if other
holders have the key too. The weight is then one for `Once` and zero for `Absent`.

No computing party can tell if a holder wrongly zeroed an occupied row.
The rule that the key must be in the holder's own register relies on an
honest holder or a proof about its input. An audit needs the holder's source
tables. A register tested against nobody has no commitment.

The parties multiply the match results in the binary field
`GF(2^63) = GF(2)[x]/(x^63 + x + 1)`. The product is zero exactly when a factor is zero.
The field test checks irreducibility by Rabin's criterion. Products use groups of at most
four factors per round. Each group uses the roles below. For factor `i` the dealer keeps
`s_i` and the other two exchange summands to get `t_i`. The dealer shares the product
of the `s_i` for each nonempty subset. First and second expand `∏(s_i ⊕ t_i)` locally
from these shares and the complementary products of `t_i`. First includes the term
with no `s_i`. The dealer contributes zero. Singleton groups pass through unchanged.

Group tested fact tables by their number of factors, smaller count first. For each class,
concatenate the bins in fact table order. Factor `i` of each table is its `i`-th
tested register in plan order. Classes and joins share rounds. A class that finishes
early waits. Put the products back in fact table order and run one batch of zero
tests over the `A_J` tables.

**Pair counting.** Keep every chosen candidate row. For each `h` in `H_J` run one
test with amounts over the bins of its `F_Jh` fact tables in order. Each weight
is the match bit times the evaluated amount. Add weights at their original bin
positions. For a skipped pair let `a(b)` be the sum of the holder's own amounts
for the key of bin `b`, zero for a missing key or an empty bin.

- When summing by bin the holder shares `Σ_b a(b) v_k(b) mod p` for each value
  column `k`, including presence indicators. Each party adds its first part
  of these sums to its totals, also when the parties reshare weights first.
- For individual rows the holder shares `a(b)` by bin. The dealer `c` of this
  holder and join adds nothing. Party `c+1` adds both its parts to its weight.
  Party `c+2` adds part `c`. These are all three parts exactly once, and the
  dealer's summand stays zero for reordering.

A fact row's weight is the product of its weights across joins. The holder uses
only its own data. The missing share hides zero rows and local amounts just like
other inputs. These steps open no match bits.

**Empty bins.** A zero row selects no columns. Its match word is zero for every
register holder. A tested empty bin has weight one for `Once` and zero for `Absent`. For pairs
its amount is also zero, since `T·0 = 0`. In both ways of summing by bin, the
value and the group indicator of every empty bin are zero. For individual rows, no
real row takes an empty bin's weight. Padding and markers can inherit either weight.
Their values and indicators are zero, so they contribute nothing. This also holds in
each part of a split table and for the constant weights of an untested table.

## Three-round tests

Use thirds for the three ranges except for match tests and amounts that feed
individual rows. Those ranges follow the fact tables as described below.
In range `o`, party `o` is the dealer, party `o+1` is first
and party `o+2` is second. Every exchange of input summands uses fresh cancelling masks.
The dealer shares a number by giving second a random share from their seed and sending
first the complementary share. Every table is used once.

**Zero test.** In round one the dealer keeps its summand `s`. First and second exchange
summands to get `t`. For a binary match compare `t` with `s`. For a group count compare
`t` with `−s mod p`. The dealer shares each target bit modulo 64 in six bit planes.
It XOR-shares a table with a single one at `r = r1+r2 mod 64`. Each side knows one
random shift from its seed with the dealer.

In round two each side sums the shares of bits where `t` is zero and the shares of
their complements where `t` is one. First supplies the constant for each complement.
The sides add their shifts and exchange the counts modulo 64. The number of differences
is at most 63. The table bit at the opened position therefore equals the zero test `c`.

In round three each side takes its share at that position. For an internal result it
XORs in its own mask bit from the high bit of its shift word and sends the bit to its peer.
Both learn `h = c ⊕ κ`, where the dealer knows the XOR `κ` of the masks and shared it
in the prime field in round one. For a public answer the sides instead use the same
random bit from their common seed and send their shares to both neighbours. The dealer
sends no share of this range. The two masks cancel and only the result opens.

For `Absent` both sides replace `h` by `h ⊕ 1 = (1−c) ⊕ κ` after the lookup.
The formulas below then give `1−c` and `(1−c)v` with the same mask. The change
costs no message, round or opening.

**Bits and values.** Let `v_c` be part `o+2` of a value, common to both sides.
The dealer has the other two parts with sum `v_D`. First has part `o+1` and second
has part `o`. To sum during the test the dealer also shares `κv_D` in round one.
The sides can now compute summands of `cv = hv + (1−2h)(κv_c + κv_D)`.
For a weight alone use `v_c = 1` and `v_D = 0`.

**Amounts.** For pair counting let the binary amount be `a = s ⊕ t`, separate from the
match input. In this conversion let `M = a_bits+1`. The following messages go in the same three rounds.

1. First and second exchange packed summands to get `t`. The dealer shares each bit
   `s_j` modulo `2^(M−j)`. Pack the shares from low to high `j`, with no gaps.
   Each row starts a new word and uses `a_bits(a_bits+3)/2` bits. Each side has an independent bit `ρ_i` and field element
   `μ_i` from its seed with the dealer. Write `μ = μ1+μ2`. The dealer shares `ρ1ρ2`
   and `κμ` in the field. For sums it also shares `κv_D`, `μv_D` and `κμv_D` per column.
2. Each side forms `y = [first]t + Σ_j (1−2t_j) 2^j share_j mod 2^M`.
   Their sum modulo `2^M` is `a`. Let `m_i` be the high bit of `y_i`.
   Since `a < 2^(M−1)`, the integer sum wraps exactly when either high bit is set.
   The sides exchange `u = m1 ⊕ ρ1` and `w = m2 ⊕ ρ2`. They use
   `m1m2 = uw + w(1−2u)ρ1 + u(1−2w)ρ2 + (1−2u)(1−2w)ρ1ρ2`.
   This gives field summands `α_i` of `a = y1+y2 − 2^M(m1+m2−m1m2)`.
3. They exchange `α_i + μ_i` and learn `A = a+μ`. They compute summands of
   `ca = hA − hμ + (1−2h)(Aκ − κμ)`. First supplies the public term.
   For sums use `cav = ca·v_c + hA·v_D − h·(μv_D) + (1−2h)(A·(κv_D) − (κμv_D))`.
   Parenthesised products use the shares from round one.

**Threshold.** To open whether `s+t mod p` exceeds `L`, the dealer computes
`e = L−s` and `f = p−1−s` in the field. The answer is
`[t>e] ⊕ [t>f] ⊕ [e>f]`. The last bit accounts for the interval wrapping at zero.
For each comparison and each bit position count how many higher bits differ, plus
one if the current bits fail to be one in `t` and zero in the target. At most one
position has count zero. With `d` higher bits the lookup table has the smallest
power of two at least `d+2` entries. The dealer shares the targets and shifted
tables in round one. It flips both entries of the smallest first table if `e>f`.
The sides exchange shifted counts in round two, reducing each index modulo its
table length. They XOR their lookup bits and open one bit in round three.

## Groups and chains

`GROUP BY` with a public list of `G` groups needs one sum per group. Which row is in which group is
private.

- **Columns.** The fact holder shares one value per bin and group.
  The parties sum during the tests or take inner products with the shared weights.
- **Rows.** The holder knows the order that puts rows in groups.
  The parties apply that order without seeing it, take running sums and pick the group ends.

**Hidden reordering.** A holder chooses `len` distinct places from `0..from`.
Its map `M` gives `y[j] = x[M[j]]`. Write `x∘s` for the vector with entries `x[s[i]]`.
The holder chooses independent random permutations `s1` and `s2` of all `from`
places and solves `M[j] = s1[s2[s3[j]]]`. Parties A and B know `s1`, B and C
know `s2`, A and C know `s3`. Each party misses one stage. Its two stages
alone have the same distribution for any map of these dimensions.

A and B hold summands `xA` and `xB` of `x`. They draw fresh field vectors
`ρ` and `z` in that order from their shared seed. B and C draw `m` from
theirs. All vectors have length `from`. In one round they send

| Link | Words |
|---|---|
| A to C | `xA∘s1 − ρ + z` |
| B to C | `xB∘s1 − z` |
| B to A | `ρ∘s2 − m` |

A selects places `s3` of its message. C adds its messages to get
`d = x∘s1 − ρ` and takes `d[s2[s3[j]]] + m[s3[j]]`. The masks cancel
in the sum of the two outputs, leaving `y[j]`. C lacks both `ρ` and `z`,
so it sees a uniform sum and a uniform split of that sum. A lacks `m`.
B receives nothing. Even the holder does not know the seeds between parties.

**One key, several rows.** All sizes here are for one fact table with room for `N'` rows.
Without groups `wide = N'`. With groups `wide = N'+G`, including one marker
per group. For a join with `B` bins put `spread = max(B+N', wide)`.
Form differences in bin order, starting with `d[0] = w[0]` and continuing
with `d[b] = w[b] − w[b−1]`. Append zeros to length `spread`.

The first map puts each bin's difference at the start of its run. The run
has one place for the bin and one extra place for each further row of
its key. Extra and trailing places take zeros. Running sums restore the
weight throughout each run. Even an empty bin has one place. The next
difference cancels its weight. The last map brings the rows into one order
of length `wide` for all joins. Each unused row takes its own spare place.
Its weight has no effect because its value and indicator are zero.
Both maps apply to every tested table, including the first join without groups.

**Roles.** For fact table `f` of `F` let `t = floor(3f/F)` be its block and `c = (t+J) mod 3`
its dealer in join `J`, starting at zero. Block `t` starts at table
`ceil(tF/3)` and ends before `ceil((t+1)F/3)`. Omit skipped tables from
their blocks, including tables with no factors. Keep each remaining table's original
block and dealer. With `s = 3` block `t` is table `t` of every holder, so an
omission also leaves the blocks equal. A dealer can have an empty range. The same ranges
apply to the amounts. The dealer contributes zero to each weight.
The other two already have a split, so no resharing round is needed.

| `(t−c) mod 3` | Spread (A, B, C) | Last (A, B, C) |
|---|---|---|
| 0 | `(c+1,c+2,c)` | `(c+1,c,c+2)` |
| 1 | `(c+1,c+2,c)` | `(c,c+1,c+2)` |
| 2 | `(c+2,c+1,c)` | `(c,c+2,c+1)` |

All party numbers wrap modulo three. C of the first map is `c`.
B of the second is `t`. All weights now have summands at `P=t+1` and
`Q=t+2`. For a value or indicator, P adds its replicated parts `P,Q`
and Q takes the remaining part `t`.

**Row products.** Dealer `t` knows both parts of each fresh mask
`a = a_P + a_Q`. P draws `a_P` from its seed with `t`. Q draws `a_Q`
from its own seed with `t`. In one round they exchange `x_P − a_P`
and `x_Q − a_Q` per factor and row. Neither knows the other mask part.
The dealer receives neither message. For each needed subset of at least
two factors, P draws a new share from its seed with the dealer. The dealer
subtracts this share from the product of the subset's masks and sends
the result to Q. That share hides the product from Q.

Both sides expand `∏((x−a)+a)` locally. Each multiplies its share of a mask
product by the public differences of the complementary factors. P supplies
the term with no masks. Only P and Q see these differences. The weight
factors and their mask products are shared once across value and indicator.
No product contains both value and indicator.

While more than three weights remain, multiply them in `ceil(count/4)`
evenly filled groups per level. Intermediate products stay per row.
The final level includes the value or indicator. Without groups, only
the term containing all masks has constant coefficient one in every
row of the final sum. For that term the dealer shares one sum over
all rows of all tables in its block. An empty block sends nothing.

With groups the parties take local running sums of each product column.
The marker map selects the `G` group ends from `wide` places with roles
`(t+1,t+2,t)`. Each column uses new masks. Neighbour differences give
the group sums. Each party adds its summands over tables. The opening
step masks the resulting three summands as usual.

**Message and draw order.** Each nonempty directed link carries one
message per computing round. The first such round also carries the
commitment comparison at the front of every link. For each purpose
process explicit joins in plan order, then the distinct step if present.
For `Once` and `Absent` process classes by increasing positive factor count. For pair counts take tested registers in plan order.
Within a batch take fact tables in order and bins in order. For maps
and row products finish one column, factor or set before the next, and
take its rows in order. Both parties use each seed in the same order.
Each test covers contiguous ranges of its batch. When summing by bin
use thirds of the batch after any omission. The zero test precedes
its amount step in each round.

A binary product comes before the tests. A group with one factor draws
and sends nothing. For `d` factors each party first draws one cancelling
XOR mask per factor, in factor order, over all bins of the class. Cut
these bins at `floor(n/3)` and `floor(2n/3)`. Dealer `j` has range `j`.
Then `k_j` gives the second party's shares for dealer `j`: `2^d−1` words
per bin, bin by bin, with the sets in increasing order and bit zero for
the first factor. The dealer sends the first party's shares in the same
layout. First and second exchange their summands factor by factor.

Each seed `k_j` between parties `j−1` and `j` has the following draw
order in a match test. A zero-length range of a batch still uses a draw.
A table omitted from a batch contributes no positions to these draws.

1. Draw the cancelling XOR mask for all bins of the batch, `F_Jh·B` for
   pairs and `A_J B` for `Once` or `Absent`. Draw the second party's
   table shares and shift words for dealer `j`, then the first party's
   shift words for dealer `j−1`. Draw the second party's field shares
   of `κ` for dealer `j`.
2. For amounts draw a separate cancelling XOR mask for all bins of the batch.
   For dealer `j` draw the second party's bit shares, field product
   shares, packed `ρ₂` and field mask `μ₂`, in order. For dealer `j−1`
   draw the first party's packed `ρ₁` and field mask `μ₁`.
   The field product shares go bin by bin: `ρ₁ρ₂`, `κμ`, then `κv`, `μv`
   and `κμv` for each value column that is summed during the tests.
3. For `Once` or `Absent` with sums during the tests, draw for dealer `j` the
   second party's shares of `κv`, one value column after another.

If the weights are reshared, each party draws one cancelling field mask
over the `A_J B` tested bins after the tests.

For each map column draw `ρ`, `z` and `m` as above. For each row product
group draw one vector per factor, weights first and then the value and
any indicator. Use increasing subset numbers for the product shares,
with bit zero for the first factor. Skip singleton sets and sets with
both final columns. In the ungrouped final level draw the single share
of the full product sum at the last table in the block. Process marker
columns in value then indicator order.

## From SPARQL to a run

Each graph of each holder is a separate named graph. A triple on the default graph
uses their merge. The planner tries `GRAPH ?m { … }` blocks in order, then
`SELECT DISTINCT` blocks in order. It takes the first complete assignment.
The graph name variable must be private to its block. The fact block binds the
aggregate argument and group if present. It shares a key with each register.

A plain graph register counts pairs. A DISTINCT register returns only join keys and
counts once. A DISTINCT block selects from one GRAPH or one triple pattern on the merge.
As a fact table it returns all projected variables in projection order, including those
that no join uses. Unbound values have their own marker. An identity containing a
blank node also includes random digits of its holder, so it equals no identity of
another holder. Join keys must be bound and may contain only IRIs and literals. Holders stop on bad keys.

Each outer FILTER conjunct without EXISTS moves to one input block exposing its
variables, preferring the fact block. Only returned variables are visible for DISTINCT.
Functions must be deterministic, independent of the evaluation and defined by the engine
as SPARQL built-ins. Each separate EXISTS or NOT EXISTS conjunct supplies a `Once`
or `Absent` register. A variable that it shares with a joined table must be in the fact
table. Its register, like that of MINUS, lists each key once. It takes one merged
triple or one GRAPH with triples, paths, joins, unions and filters. Each shared variable
must be bound on every branch. A filter can use only variables certainly bound in its
own input. A zero-length path with two variable ends can yield a substituted node absent
from the graph. The planner refuses such a shared endpoint unless another pattern
requires it to be a graph node.

MINUS on the left spine supplies an `Absent` register. Its right side is one register
block or one merged triple. The fact block must be on the left and contain every
shared variable. Without a shared variable MINUS removes nothing. The planner refuses
that case and variables shared only with later blocks. Registers are numbered in text
order, with those of EXISTS and NOT EXISTS after all others. The identity register takes
no extra input. `SumQuery::table` describes its key last on the fact table.

Filters take the effective boolean value of SPARQL 1.2 and read a date or dateTime
without a time zone as UTC. A `VERSION` other than "1.2" is refused.

**Agreement.** Each holder fixes its rows before it learns the run identifier.
`SumQuery::rows` records a hash of the exact query bytes and the group terms in
order. Even white space matters. `SumQuery::plan` puts the same hash in the plan.
Before sharing, each holder checks that its rows and the plan have the same
source. Before interpreting an answer, `SumQuery::solutions` checks that the plan
has the source of this query and group list. The parties compare plan digests.

**Groups without a row.** SPARQL has no solution for a group in which no row counts. If the totals of
several groups are opened, a total of zero does not say whether the group exists. The run then also
sums a 1 for each row and opens whether that sum is zero. With `HAVING (SUM(?v) > c)`, a group without
a row and a group below the threshold look the same in the answer, so nothing more is opened. A list with a
single group gets a second one that no row is in, because a plan with one group stands for a query
without groups.

## What is opened

| Step | Opened | To whom |
|---|---|---|
| input, evaluation, zero test, weights, sums, reordering | nothing | |
| threshold | the decision, one bit for each group | the recipient |
| total, if the query asks for it | the total, one for each group | the recipient |
| total with more than one group | also whether the group has a row that counts | the recipient |

**Public before the run.** The plan gives the holders, row limits for each table,
group count, threshold or total request, value and amount limits, run identifier
and optional source hash. It can also request a layout. The tested pairs, classes,
dealer ranges, layout, bin counts `B`, bucket sizes `l` and steps `q` follow from the plan.
For SPARQL the query and ordered list of group terms are public too.
The message sizes and order depend only on the plan.

## Failure

A fact holder stops if it cannot place its keys. A register holder stops if its equations are
dependent. Whether a holder stops depends on its private keys, so the
probability has to be negligible. Both bounds below hold for a hash function that behaves as a random
function and is **chosen after the holders have fixed their data**. The run identifier chooses it. Nobody
may be able to pick this identifier, because a seed that is picked can make a guessed set of keys fail,
and the stop then confirms the guess. So all holders and computing parties first commit to random
numbers and then reveal them, and the identifier is a hash of all of them. This happens before the
engine starts, which takes the 32 bytes as given.

**Placement.** Assume independent uniform choices of two distinct buckets per key.
By Hall's theorem, placement fails exactly when some set of `j` buckets contains
both choices of at least `k = lj+1` of the `n` fact keys. For a fixed set each key
has probability `p = j(j−1)/(M(M−1))` of this event. Count subsets of `k` keys,
or use the binomial upper tail bound. For `a = k/n`, let

`KL(a ‖ p) = a ln(a/p) + (1−a) ln((1−a)/(1−p))`.

The second term is zero at `a = 1`. Take `T_j` to be the least of one,
`C(n,k) p^k` and, only for `a > p`, `exp(−n KL(a ‖ p))`.
Sum `C(M,j) T_j` over `2 ≤ j < M` with `k ≤ n`. This is a proved union
bound over sets of buckets under the stated assumptions. The planner evaluates
it numerically for each plan. The numbers below come from the formula.
The logarithm is base two. With fewer than two buckets or more keys than
bins the function returns positive infinity. With at least two buckets
and `n ≤ 2l` placement always succeeds, giving negative infinity.

For fewer than 4,096 keys find the smallest bucket count with bound at most
`2^−45`. For larger tables start at `ceil(41n/40)` bins for eight bins per
bucket or `ceil(9n/8)` for four. Round up to whole buckets. Check the bound
at that size. If it fails, add `ceil(M/800)` buckets and check again until
it passes. The table gives rounded values at these starting sizes, before any growth
for the register stores. These are computed bounds, independent of observed failure rates.
The planner compares every bound with `2^−(45+10^−6)`, which leaves room for rounding.

The bound still holds when `M` grows. If it is below one then every `T_j` is below
one, and each `C(M,j) T_j` falls from `M` to `M+1`. To see this let `x = j/M` and let
`L = n/(lM)` be the load, so `x < L`.

- `C(M,j)` grows by the factor `1/(1−j/(M+1)) < 1/(1−x)`.
- `p` changes by the factor `(M−1)/(M+1) ≤ exp(−2/M)`. So `C(n,k) p^k` falls at least by
  `exp(−2lx)`.
- `n KL(a ‖ p)` has the derivative `−n(a−p)/(1−p)` with respect to `ln p`. With `a ≥ x/L` and
  `p ≤ x²` it grows by at least `(2n/M)(x/L−x²)/(1−x²)`. This is at least both `2lx(1−Lx)` and
  `2lLx/(1+x)`.

It remains to compare these with `−ln(1−x)`, which is at most `−x ln(1−L)/L`. For `L ≤ 1/2`
use `2lx(1−Lx) ≥ 3lx/2`. For larger `L` use `2lLx/(1+x) ≥ lLx`. Then
`lL² + ln(1−L) ≥ 0` is enough. For `l = 8` it holds up to a load of 0.99 and for `l = 4` up to
0.97. The starting sizes have smaller loads. For `n ≤ 2l` placement never fails.

| Keys | Bins per key, 8 | Log bound, 8 | Bins per key, 4 | Log bound, 4 |
| ---: | ---: | ---: | ---: | ---: |
| 16 | 1 | −∞ | 4.75 | −45.86 |
| 64 | 1.625 | −49.32 | 2.875 | −45.43 |
| 256 | 1.15625 | −53.61 | 1.578125 | −45.07 |
| 1,024 | 1.046875 | −45.08 | 1.148438 | −47.24 |
| 4,096 | 1.025391 | −56.19 | 1.125 | −65.19 |
| 2^20 | 1.025002 | −237.48 | 1.125 | −121.19 |

**Store.** Bound both a dependence among register equations and a placed
row of a nonmember in their span. The latter gives a dependence with one
extra row. Condition on the candidate buckets. Placement uses no row bits.

Cut any nonempty zero sum at each gap between its windows. The two sides have no column
in common, so each connected part sums to zero by itself. With an extra row, keep the
connected part that contains it. It suffices to count connected sets.

Let the extreme buckets be `i ≤ j`. Put `n = j−i+1` and `c = q/16`. A connected set covers
every column from `start(i)` through `start(j)+127`. This is more than
`v = 128+c(n−1)−4` columns, allowing for rounding. Each covered column has at least
one independent uniform bit. A fixed set sums to zero with probability at most `2^−v`.
If the interval has `N` register equations, at most `2^N` subsets are possible, also
when including a fixed extra row. For `0 < θ ≤ ln 2` the probability is at most
`min(1, 2^(N−v)) ≤ exp(θ(N−v))`.

For `K` register keys set `λ = 2K/M`. Each key samples two buckets without replacement.
Thus `E exp(θN) ≤ exp(λ n (exp(θ)−1))`. Take `g = cθ−λ(exp(θ)−1) > 0`. Sum over at
most `M` starting buckets and over `n ≥ 1`. For store `h` of join `J` the extra row has
at most `F_Jh l n` possible locations, one placed key per bin and tested fact table.
A zero row deliberately used for a local match needs no nonmember test.
The resulting two geometric sums are

`M exp(−θ(124−c)) / (exp(g)−1) + F_Jh l M exp(−θ(124−c)) exp(g) / (exp(g)−1)^2`.

The planner minimises the logarithm of this sum over θ. It takes the smallest positive
integer step with `c ≤ 64` and bound at most `2^−45`. For each bucket size the planner
starts at the placement size above. It grows `M` by `ceil(M/4)` until every
tested register has a step, then keeps growing it while cost falls. Take
the cheaper of the two results for each join. Eight wins a tie.

**Wrong matches.** Outside the span, a fact row reduces to a nonempty combination of
free columns. Their public random words are independent of the rows in the random
stream model. The XOR is zero with probability `2^−63`. A real match always evaluates
to zero and its amount is exact. Empty bins do not contribute.

Leaving out register rows gives no way to select a false match. The holders fix
their rows before learning the run identifier on each try. For a given foreign
key still absent from that register, each fresh try has the same chance of a
false match, about `2^−63` outside the failure events above. Over `t` tries the
chance of such a match is at most `t·2^−63`, plus the failure terms for those
tries. The engine relies on the holders following this order.

Let `B_J = l_J M_J` be the bins per fact table for `M_J` buckets of size `l_J`.
Write `K_Jh` for the key limit of register holder `h`
and `N'` for the row limit of a fact table. The planner requires
`Σ_J B_J P_J ≤ MAX_TESTS = 2^31`, including each tested factor of a product.
Outside the span events the chance of any wrong match in a run is at most
`2^31 · 2^−63 = 2^−32`. A wrong match can give a wrong answer without an error.
A plan within the limit can still need more memory than one machine has.

For rows within the limits, a placement stop has probability at most `2^−45`
per fact table and join. A store stop has probability at most `2^−45` per
store. The latter bound also covers a nonmember in the span, which can match
without a stop. The chance of any such stop or span event is at most
`Σ_J (A_J + |H_J|) · 2^−45` in the same model.

With distinct key hashes, uniform candidates and independent random rows and
streams, one bound on failure or a wrong answer for the whole query is

`Σ_J ( Σ_f 2^placement_bound(N',B_J,l_J) + Σ_{h∈H_J} 2^store_bound(K_Jh,M_J,l_J,q_Jh,F_Jh) + B_J P_J 2^−63 )`.

Here `f` ranges over the `A_J` tested fact tables of each step, including the distinct step. No independence between tests is needed.
This model idealises the hashes and stream. For uniform 64-bit words the actual bucket
mapping rounds probabilities. Each draw has probability at most `1+M_J/2^64` times
its ideal probability. A conservative correction multiplies each join's bound by
`(1+M_J/2^64)^(2(A_J N' + Σ_{h∈H_J} K_Jh))`. For `U` distinct input keys add
`U(U−1)/2^257` for a collision of their random 256-bit hashes.

**Overflow.** The plan refuses a query unless every possible total and intermediate
weight is below `p`.

## Cost and rounds

Count 64-bit words over all links. Each shared column costs two copies. Write `D`
for the store length `start(M−1)+128` and `r = floor(64/a_bits)`. Each holder in `H_J` sends
`2D` words and, for pairs, `2 ceil(D/r)` more. The tested fact tables cost `4A_J B` words per join.
In columns all fact tables together send another `2FBC`, with `C` value columns including
any group indicators. For pairs add `2L_J C` words for the local sums over
all fact tables. With individual rows add `2L_J B` for local amounts instead.
The map and value costs for individual rows are below.

In the next table `U` counts bins in one batch. For a binary product use
`B` times the number of fact tables in its class. For the zero test and
sums for `Once` and `Absent`, and for resharing weights, use `U = A_J B`.
For pairs count a zero test, amounts and any sums during tests for each
`h` in `H_J` with `U = F_Jh B`. Let `P(k)` be twice the sum of
`ceil(range length/k)` over the three dealer ranges in that batch,
including empty ranges. These costs count all three parties together.
They omit headers, commitments and other costs independent of the choice.

| Step | Rounds | Words |
|---|---|---|
| Local evaluation | 0 | 0 |
| Binary product group of `d` factors, 2 through 4 | 1 per level | `U(2^d−1+2d)` per group |
| Zero tests | 3 | `10U + P(10) + P(64)` |
| Amounts per register holder | same 3 | `U(ceil(a_bits(a_bits+3)/128)+4) + P(r) + P(64)` |
| Sum during tests, once or absent | same 3 | `UC` |
| Sum during tests, pairs | same 3 | `3UC` per register holder |
| Reshare weights first | 1 more | `3U` |

Each level splits the factors evenly into `ceil(count/4)` groups. A class
with `d > 0` factors takes `ceil(log₄ d)` product rounds. Pair counting skips
the product. Take the maximum over all classes and joins. The tests then
share three rounds. The planner uses the same word cost for bin selection
and for choosing when to sum. It sums during tests when that costs at most
`3A_J B + 2^17` extra words. Otherwise it reshares the weights once at a cost
of `3A_J B` words and one extra round. Local sums need no round on either path.

For individual rows write `W = wide`, `S_J = spread` for join `J` and `H`
for the number of columns per row, one for the value and possibly one for
the indicator. A map of length `m` costs the holder `2 ceil(m/2)` words.
When choosing bins the planner includes the spread map, both computing
rounds and the local amounts. The costs of the last map, the values, the
products and the markers are independent of the bin count.

| Step | Rounds | Words over all links |
|---|---|---|
| Fact values and maps | input | `2FHW + 2 Σ_J A_J (ceil(S_J/2) + ceil(W/2))` |
| Marker maps with groups | input | `2F ceil(G/2)` |
| Spread | 1 | `3 Σ_J A_J S_J` |
| Last order | 1 | `3 Σ_J A_J S_J` |
| Intermediate product of `d` weights | 1 per level | `FW(2d + 2^d−1−d)` per product |
| Final products with `d` weights | 1 | `FW(2(d+H) + 2^d−1−d + H(2^d−1))` before summing |
| Marker selection with groups | 1 | `3FHW` |

In the final product count the shared weight subsets once. Without groups
subtract `FW` and add `min(F,3)` for the full mask product sums. Each map
uses three messages of its input length before batching. Each product has
two directions between P and Q for factors and one from the dealer to Q
for mask products. All joins and tables share the rounds. After any
binary products, the tests take three rounds, the two maps take two, and
up to three joins take one product round. Groups add one marker round.
Opening one total takes one round. Opening totals with group presence or opening
threshold bits takes three. Input and connection setup are outside the round count.
Commitment comparison shares the first computing round.

**Choosing the layout.** Count the distinct step as a join. Several joins require rows. A single join without
groups requires columns. A plan that requests an incompatible layout is refused.
For one join with groups, the default is to find the best sizes for columns, for rows
with `s = 1` and for rows with `s = 3`. Leave out a choice above `MAX_TESTS` and take the
lowest cost, with the earlier one in this list winning a tie. Several joins, or a request
for rows, compare only the last two. Each extra round costs
`ROUND = 2^17` words in this comparison. Columns include any resharing round.

A round lasts as long as its busiest party. With columns the ranges are thirds
of all bins. With rows a party deals for whole tables, up to `ceil(F/3)` of them. So the
planner multiplies the words for rows by `3 ceil(F/3) / F`, rounded down, before it adds the
rounds. The factor is one with `s = 3`, or if `n` is a multiple of three. This is an
estimate, because the messages within a step differ between the roles. With four or more fact
holders the busiest party can send slightly more with the chosen `s` than with the other.

For rows the variable cost already includes local amounts, the spread maps and
the traffic of both map rounds. Add the following terms. Here `k` is the number of joins
and `w = k`, or `w = ceil(k/4)` if there are more than three. This leaves out the products on
earlier levels, which hardly depend on `s`.

| Remaining cost | Words |
| --- | --- |
| Values and a last map for each join | `2FHW + 2 ceil(W/2) Σ_J A_J` |
| Products | `FW(2(w+H) + 2^w−1−w + H(2^w−1))` |
| Without groups, sum of the full product | `−FW` |
| With groups, marker map and selection | `F(2 ceil(G/2) + 3HW)` |
| Two maps, products and marker selection | `4 ROUND` |

For openings let `G` be the group count and use the same packing function `P`
on thirds of `G`. Sending totals costs `6G` words. Group presence adds
`10G + P(10) + 2P(64)` words. A threshold instead uses two targets per group.
Each takes six planes and 41 table words. The two sides each send seven count
words per target. Including the two summands and the public opening gives
`124G + 2P(64)` words.

## Checked mode

The optional plan line `security checked` selects a second protocol for the same inputs and the same answer.
Without the line nothing changes. The code is in `three_party/checked` and `three_party/proof`. It is
experimental and nobody outside the project has reviewed it.

### What it is designed to give

The attacker controls **at most one computing party**, together with any number of holders and recipients, and may
deviate in any way. The recipient gets the answer that belongs to the shares the holders sent, or the run stops
before the answer opens. Whether and where a run stops depends only on what the attacker did.

It does not cover:

- two computing parties that work together;
- a holder that gives wrong data or a wrong encoding. The parties check ranges, permutations and equal
  copies, not the meaning. An amount above the plan's limit goes unnoticed, and an opened total can then
  tell such a holder which of its keys the others have. The input proof is the tool against this;
- fairness and a guaranteed answer. The attacker can always stop the run, and can keep an opened answer from others;
- the error terms of [Failure](#failure), which stay. In addition a cheating dealer can write zero as `p` when it shares the bits
  of a summand. That changes the bit of a group with probability at most `2/p`.

### Idea

Everything that a computing party `C` uses is also known to one of the other two: each input part, each seed and
each message it received. So all messages of `C` are a fixed function of data that the other two hold between
them. After the last computing round `C` proves to both that it sent exactly these messages. This is a distributed
zero-knowledge proof [16, 17], which is short compared with the run (see [Batches](#the-proof)).

Every relation is written as a sum of products `x·y`, where one verifier knows `x` and the other knows `y`, plus
terms that one of them computes alone. Two identities do most of the work. If one verifier has a bit `b1` and the
other has `b2`, then `b1 ⊕ b2 = b1 + b2 − 2 b1 b2` is a bit in every field. And a permutation can move to the
coefficients: `Σ_j α_j x[s[j]] = Σ_l α_{s⁻¹(l)} x[l]`.

### The proof

Each party makes two proofs for the whole run: one over `GF(2^128)` for binary steps, one over
`GF(p²)` for the others. `V1 = C+1` and `V2 = C−1` are the verifiers. The statement is `⟨P, Q⟩ = Z1 + Z2`, where `V1` knows
`P, Z1` and `V2` knows `Q, Z2`. Independent random coefficients join all relations into it.

- **Binding.** `C` sends each verifier a salted hash of its whole link with the other verifier, in both directions. Each
  verifier checks the hash of its own link. The coefficients come from the plan digest, the input commitments, the
  field, the number of `C` and both hashes.
- **Folding.** Cut `P` and `Q` into `k` blocks and take `p(X) = Σ_a X^a P_a` and `q(X) = Σ_b X^(k−1−b) Q_b`. The coefficient of
  `X^(k−1)` in `⟨p, q⟩` is `⟨P, Q⟩`. `C` shares the other `2k−2` coefficients, `V2`'s shares from their seed. The next challenge is a hash
  over the previous one and these messages. Each verifier folds its own vector. Repeat until one element is left. One
  fold in each proof takes more blocks, 64 for the tables and ten for the digits of pair amounts, all others take two.
- **Batches.** The vectors are never in memory as a whole. A fold works on one batch of rows at a time: all other rows count
  as part of a single block whose partner is zero, so they only pick up a known factor. A batch is generated
  from the tape, folded to one element and dropped. There is still one claim and one pair of pads, but there are more folds than
  without batches: `log2 S` for each batch of `S` rows, and `log2` of the number of batches at the end. `S` is a power of two, at least
  `2^17`. It grows with the input so that a proof has at most about 97, 65 or 33 batches, depending on the number of rows. So the size of a
  proof grows with the input up to that limit and with `log2 S` beyond it.
- **Pads.** `P` ends in `(π, 0)` and `Q` in `(0, θ)`, with `π` and `θ` from the seeds that `C` shares with `V1` and `V2`. The product
  doesn't change and the last elements are uniform for the other verifier.
- **Check.** The verifiers exchange their last element, their share of the claim and the last challenge. Both check them.

A false statement passes with probability at most `(4 + Σ(2k−2)) / |K|` for each try at the hash, which is
modelled as a random oracle. The sum goes over all folds of all batches. Two of the four come from the coefficients that join the relations: each is one random element or a
product of two, and no two relations share the same product. The limits on the number of batches keep the bound below `2^-110`.

The arithmetic uses carry-less multiplication and 512-bit integer instructions where the processor has them, chosen at run time. The
portable code gives the same results and is tested against them.

### Steps that differ

| Step | Difference |
|---|---|
| Setup | two rounds: commitments to fresh seed contributions, then the contributions and the input commitments, which are compared before any other message |
| Binary product | messages of the same number and size, but the products are in `GF(2^64) = GF(2)[x]/(x^64 + x^4 + x^3 + x + 1)`, the subfield of `GF(2^128)`. A product is again zero exactly when a factor is |
| Zero test | tables on 16, four and one groups of four bits, and only XOR; four rounds instead of three |
| Amounts for pairs | the dealer also sends its masked summand and carries, a side its low bits and quotient, all as XOR shares; amounts have at most 53 bits |
| Map | party `C` also shares its intermediate column: one more vector |
| Threshold, group presence | the dealer shares the bits of its target; tables on pairs of bits (equal, greater); four rounds before the opening |
| Total | the shares are first remasked, one round |
| End | three rounds: the proofs, the check values, the opening |

The extra shares that only the proof needs travel with the proofs. An opened value comes from two parties. The recipient stops if they
differ.

### Rules against leaks through a stop

Checks that come after an error can reveal a secret if two honest parties compare values that the error
made different [18]. The protocol follows these rules.

1. Every message up to the check values is masked by a number that its receiver doesn't know, or is a hash with a secret
   256-bit salt. If a value is split for the two verifiers, the part sent to one is masked by the seed that `C` shares with the other. The plan
   alone fixes how much of each seed a step uses.
2. The statement of an honest party says that it computed its messages from what it really received. It is
   true for *every* message of the right length and range that the attacker can send. See below.
3. Both holders of a value got it from one message between them, from their seed, or compared it first.
4. A verifier takes the challenge only from the prover's messages.
5. Before the proof no honest party rejects a value that it computed from received messages and its own data.
   It reduces or cuts the value and goes on. Checks on a received message alone are fine, because its sender
   knows the result.

A corrupted party gets check values only about the proof of an honest party, from the other honest one. The last
element there is uniform for it, and the share of the claim follows from that element and data it has. The check
about its own proof goes between the two honest parties. So public coefficients are enough.

**Why rule 2 holds.** This carries the argument: if a received message could make an honest statement false, the share
of the claim would contain an error that depends on secrets. The relations for XOR shares and tables hold for any bits. Those for products and
sums hold for any field elements. Table indices are groups of four bits, and maps are checked with the input. The only relation over the
integers is the one for pair amounts. With an amount width `a`, prover and verifiers both cut each received share to its width before they
use it. Then `X + 2^M o(t)` lies between zero and `(a+1) 2^M`, where `M = a+1`, so the quotient always fits its bits. The tests replace each kind of message by random
words and require that both honest proofs pass at every verifier and only the attacker's fails.

At the opening every part has to arrive from both other parties. A missing copy stops the run like a different one.

A stopped run may start again with new seeds. The error terms count for each attempt, so a deployment should limit the attempts.

### Memory and tests

A party keeps what it received until the proof. It drops its own proof-only messages once they are sent. The tests predict the words of every round from the public sizes
and compare them with the measured ones. They change messages of each step and party and require a stop before
the opening. They also compare the vectors of prover and verifiers with a slow reference.

## Messages of a holder and the relation `Enc`

A proof that a holder's input follows from its credentials has to speak about what it sent. This section
fixes that. Words are 64-bit little-endian, and field elements are words below `p`. `H` is SHA-256. Each
domain tag is ASCII and ends with a zero byte.

**Source.** Write `L(x)` for the byte length of `x` as one word followed by its bytes.
For the original query text `Q` and the N-Triples spellings `g_i` of the group terms,
the SPARQL source is

`H("sparq-mpc/three-party-sparql/1" ‖ L(Q) ‖ m ‖ L(g_0) ‖ … ‖ L(g_{m−1}))`.

Use UTF-8. The word `m` counts the supplied terms, in order, before any padding.
It is zero without groups. The source is independent of the run identifier.

**Plan digest.** Compute `D` with `H` over the tag `sparq-mpc/three-party-plan/6`,
the bytes of `Plan::to_text()`, then one line `sizes B l h:q ...` per step with
the register holders in `H_J` in order. Distinct facts add the line `distinct facts`
after `fact`. Explicit absent registers use `register absent` followed by limits.
The derived identity register has a sizes line only. Append `layout columns`,
`layout rows 1` or `layout rows 3` for the chosen layout and the number of tables per fact
holder. If the layout is forced, the plan text itself has a line `layout columns` or
`layout rows` just after `groups`, without a number. The sizes are decimal. Each line ends
with a newline. If present, `source` followed by a space and 64 lowercase hex
digits is the last line of the plan text, after `run`. A plan made with
`Plan::new` omits this line unless given a hash with `Plan::with_source`.
Thus `D` covers the run identifier and any source. `digest_hex` writes the
32 hash bytes in order, two lowercase hex digits per byte. Each word of
`Outcome::plan` supplies eight bytes in little-endian order. This is the
`plan` field in the example's JSON output.

**Seeds.** The holder draws seeds `k_0, k_1, k_2` of 32 bytes. Party `P_i` gets `k_i` and `k_{i+1}`. Seed
`k_j` is used through a ChaCha20 key `H("sparq-mpc/three-party-stream/1" ‖ D ‖ k_j)`. Draw number `d` from
it is cut in chunks of 4,096 words, and chunk `c` uses the nonce `d · 2^32 + c`, from block 0. A draw of field
elements takes the low 61 bits of each word and skips the value `p`. A draw of a permutation of `n` places
starts with `0, 1, …, n − 1`. For `i` from `n − 1` down to 1 it swaps the elements at `i` and at `r mod (i + 1)`,
where `r` is the next word, or the first one after it, that is below `m − (m mod (i + 1))` with `m = 2^64 − 1`.
It uses the nonce of chunk 0 for all its words.

**Tables.** The holder sends its plan digest, holder number and the two seeds to
each party. It processes its register tables in join order, then its fact tables, if
any, in order. A register holder outside `H_J` skips that table, its seed draws and
its commitment. For each table sent it takes a salt of four words as the next
draw of each seed.

- A register table has the XOR column `S`, then for pair counting the packed XOR column `T`.
- A fact table has one XOR column per step in which it is tested, then the field column `v`.
  For each skipped pair in a pair-counting join, append a field column in
  join order. It holds local sums when summing by bin and local amounts for
  individual rows. `Once` and `Absent` use no extra column. For individual rows,
  each tested step in order then contributes the spread map and the last map.
  A single marker map follows if there are groups.

Cut each column of `n` words at `floor(n/3)` and `floor(2n/3)`. In range `o`, parts
`o` and `o+1` are draws from those two seeds. For XOR columns draw full words and
compute the third part by XOR. For field columns draw field elements and subtract
both parts from the value. Send part `o+2` to the two parties that hold it, in range
order in one message per column. Even an empty column uses up
its two draws of each seed. Each empty range still takes its two prescribed draws.

For each map use the roles above. The holder draws `s1` from its seed
shared with A and B and `s2` from the one shared with B and C. It sends
`s3` to A and C. The receivers reject any place outside `0..from` or used
twice. A stage known to parties `X` and `X+1` goes into commitment part
`X+1` at the position of this map in the item order. The message and the
commitment pack two places per word, low half first, with an unused high
half set to zero.

**Commitments.** The commitment to part `j` of table `T` is
`c_j = H("sparq-mpc/three-party-commitment/1" ‖ D ‖ holder ‖ T ‖ j ‖ salt_j ‖ words)`, with the words of
part `j` of all columns and reorderings of the table in their order. Holders and tables count from 0,
and register numbers follow the steps. The identity register follows the explicit joins.
A missing store keeps its number. Fact table `i` of a holder has the number of steps plus `i` as `T`. The commitment to the table is `(c_0, c_1, c_2)`. The
holder sends all of them to all parties at the end. Each party checks the two that it can compute, and
the parties compare a hash of all commitments of all holders. This check finishes before
any answer opens. The salt of a part is known to the two parties that hold it, so the third cannot test a guess against `c_j`.

**Relation.** The rows and plan must have the same source, including its absence.
For SPARQL recompute it from the query and the ordered group terms and check
that the rows follow from those inputs and the holder's graphs. A table made
by hand in the example takes its source from the plan and has no query to check.
Reconstruct `v` and the local amount or sum columns by addition modulo `p`.
Reconstruct the binary columns by XOR.
For key text `k` use the N-Triples form of the terms with one space between terms.
For identities write `UNDEF` for each unbound variable in its own place.
If an identity contains a blank node, its text starts with 64 random hexadecimal digits and a
space. The holder draws the digits once for each table.
Let `K = H("sparq-mpc/three-party-key/1" ‖ k)`. For step number `J` compute

`h = SHA-512("sparq-mpc/three-party-run-key/3" ‖ run ‖ J ‖ K)`.

For `i = 0,1`, word `w_i` of `h` chooses place `floor(w_i (M−i) / 2^64)`
in the increasing list of remaining buckets. Remove the selected bucket `u_i`.
Bytes 16 through 31 and 32 through 47 give the two little-endian rows `r_0`
and `r_1`. There is no byte after `K` in the hash input.

*Register table.* Check the row limit before merging and, for pairs, the amount limit.
Check these limits also when the holder sends no store. Use the same register
rows for the local computation and for any store. For `h` in `H_J` use both
equations of each distinct key. Row `r_i` selects columns
`start(u_i)+j` for its set bits `j`, least significant first. The selected words of
`S` XOR to zero. Bit 63 of each reconstructed word is zero and evaluation ignores
that bit. For pairs the selected entries of `T` XOR to the sum of that key's amounts.
Pack `floor(64/a_bits)` entries per word, low first, with zero padding.

Require independent rows and the free columns given by lowest-bit elimination.
For free column `j` use zero in `T` and the low 63 bits of word `j` of draw zero
in `S`. The public ChaCha20 key is
`H("sparq-mpc/three-party-store/1" ‖ D ‖ holder ‖ J)`, with the same chunks as above.
The functions `JoinKey::store_rows`, `store_key` and `encode_store` compute this
relation without links. The encoder takes the bucket count `M` and returns unpacked amounts.
In the example file `bucket` names the bucket size and `l` names the amount width.
The file `crates/sparq-mpc/tests/data/three-party-store.txt` gives a worked
example with both stores and two fact lookups. It also shows a holder's
local matches, both forms of the local amount column and the tested pairs.
It repeats the fact lookups for a holder that shares three tables.
A second plan at the end has buckets of eight bins, windows with different
starts and a key in its second bucket.

*Fact tables.* Check the row count before merging, and the values and groups, against their limits.
For distinct facts check local uniqueness and derive any identity register from these rows.
Sort and merge all rows as above, then cut them into `s` tables of at most `N'` rows. No table
may be left short while a later one has rows. The rest applies to each table with its own rows.

Its opening contains `placement`, one list of distinct keys and their bins
per join, sorted by key. A register opening has no such lists. They stay private
to the holder and provide a witness for the proof. A zero row alone cannot
identify the key. No placement list is sent or added to the commitment.

- For a step with no factors the list is empty. In columns assign these rows
  consecutive places from zero in merged order. No XOR column or maps are shared.
- For each tested step check that the list gives an injective map `β` of all distinct
  keys to bins. For `β(k) = b` require `floor(b/l) = u_i` for one candidate.
  Write `r_i` in the two words of bin `b`, low word first.
  For `Once` and `Absent` write two zero words instead exactly when the holder skips its own
  pair and `k` occurs in its register. This bin remains occupied. Every bin
  outside the image of `β` is empty and contains two zero words.
- For each skipped `Pairs` test compute `a(b)` by summing all amounts in this
  holder's register for the assigned key. Use zero for a missing key or an empty
  bin. For individual rows the local column is these `B` numbers in bin order.
  For sums by bin it is `Σ_b a(b) v_k(b) mod p` for each column `k` of `v`,
  in group order followed by any presence indicators in group order.
- *Columns.* `v` has `G · B` elements. `v[gB + β(k)]` is the sum of the values of
  the rows with key `k` and group `g`, and all other elements are 0. If the plan opens which groups have
  rows, `G · B` more elements say with 1 or 0 whether there is such a row.
  In every group the zero row of an empty bin forces both its value in `v`
  and its row indicator to be zero. A local match keeps both entries.
- *Rows.* Take the merged rows of this table in key order, with ties
  broken by group. With groups, put the groups in order,
  keep key order within each group and append a marker after each group,
  even an empty one. Pad at the end to `wide`.
  Column `v` contains values in that order. When presence is needed,
  append an indicator column in the same order with one per real row.
  Markers and padding have zero in both columns.
  - For each tested step the spread map is a permutation of `0..spread`.
    In increasing bin order take place `b` once and then one zero place
    per additional row assigned to that bin. Fill the tail with zero
    places. Take all zero places in increasing order starting at `B`.
  - The last map selects distinct places from that spread order. Assign the
    places of each bin to its rows in merged order, before grouping. No real
    row can select an empty bin or the tail. Markers and padding use spare
    places in increasing order. Check every join against the same rows.
  - The marker map selects exactly the marker positions in group order.
    Check all maps by composing `s1[s2[s3[j]]]` with the prescribed
    seed draws and checking the commitment part of each stage.

The credential-backed input proof excludes distinct facts, absent weights and outer
filters. For its supported queries an input proof must establish the whole relation, including the prescribed
free columns and every word of all three parts. The key equations alone allow
many stores. Some of them also match keys outside the register.

## Closest systems

The binning step is related to private set intersection [2, 3]. Moving sums through
joins is related to Secure Yannakakis [4].

The binary store solves equations that each touch one short random window, as Dietzfelbinger and Walzer
do [8]. Bienstock, Patel, Seo and Yeo build oblivious key-value stores from such systems for private set
intersection [9]. Here nobody but its holder sees the store: the parties evaluate it on shares, which
costs no message because both the store and the rows are shared bit by bit.

The three-round zero test looks up a masked index in a one-time truth table, a technique of Ishai et
al. [10]. Couteau shrinks an equality test step by step in a related way [11]. That the third party
deals the correlated randomness follows SecureNN [12]. Here the parties rotate the dealer
over thirds or blocks of whole fact tables.

Chase, Ghosh and Poburinnaya [13] use one-time correlations for a
permutation known to one side. Laur, Willemson and Zhang [5] and Asharov
et al. [14] use resharing for three-party shuffles. Here the map belongs
to an input holder in a separate role from the computing parties. Each
computing party misses one stage.

- **LINQ** [6] has the same trust model, three parties of which one may be corrupt, and evaluates
  join-aggregate queries at linear cost. An owner hashes and sorts its table before sharing it, and the
  parties then merge two sorted tables. Its section 7 has a variant for many data owners. A join without an
  oblivious sort is therefore not new. Here a table can be split by row over many holders, `DISTINCT`
  counts across all of them without showing repeats, and the plan follows from a SPARQL query over
  graphs that stay with their holders.
- **ORQ** [7] sorts and joins obliviously and covers many more queries, among them joins on keys that
  no holder knows.

## Later

- **Oblivious sort** for keys that no holder knows, and for hidden group keys: shuffle with three
  random permutations, then sort in the open by comparison bits.
- **Two deviating parties, fairness and guaranteed output**: out of scope here, see
  [`mpc-malicious-security-design.md`](./mpc-malicious-security-design.md).

## References

The numbered references cover sharing, binning, reordering and related systems.

1. Araki, Furukawa, Lindell, Nof, Ohara. High-Throughput Semi-Honest Secure Three-Party Computation
   with an Honest Majority. CCS 2016. <https://doi.org/10.1145/2976749.2978331>
2. Chen, Laine, Rindal. Fast Private Set Intersection from Homomorphic Encryption. CCS 2017.
   <https://doi.org/10.1145/3133956.3134061>
3. Pinkas, Schneider, Tkachenko, Yanai. Efficient Circuit-Based PSI with Linear Communication.
   EUROCRYPT 2019. <https://doi.org/10.1007/978-3-030-17659-4_5>
4. Wang, Yi. Secure Yannakakis: Join-Aggregate Queries over Private Data. SIGMOD 2021.
   <https://doi.org/10.1145/3448016.3452808>
5. Laur, Willemson, Zhang. Round-Efficient Oblivious Database Manipulation. ISC 2011.
   <https://doi.org/10.1007/978-3-642-24861-0_18>
6. Luo, Wang, Dong, Yi. Secure Query Processing with Linear Complexity. 2024.
   <https://arxiv.org/abs/2403.13492>
7. Baum, Buxbaum, Mathai, Faisal, Kalavri, Varia, Liagouris. ORQ: Complex Analytics on Private Data with
   Strong Security Guarantees. SOSP 2025. <https://doi.org/10.1145/3731569.3764833>
8. Dietzfelbinger, Walzer. Efficient Gauss Elimination for Near-Quadratic Matrices with One Short Random
   Block per Row, with Applications. ESA 2019. <https://arxiv.org/abs/1907.04750>
9. Bienstock, Patel, Seo, Yeo. Near-Optimal Oblivious Key-Value Stores for Efficient PSI, PSU and
   Volume-Hiding Multi-Maps. USENIX Security 2023. <https://eprint.iacr.org/2023/903>
10. Ishai, Kushilevitz, Meldgaard, Orlandi, Paskin-Cherniavsky. On the Power of Correlated Randomness in
    Secure Computation. TCC 2013. <https://doi.org/10.1007/978-3-642-36594-2_34>
11. Couteau. New Protocols for Secure Equality Test and Comparison. ACNS 2018.
    <https://doi.org/10.1007/978-3-319-93387-0_16>
12. Wagh, Gupta, Chandran. SecureNN: 3-Party Secure Computation for Neural Network Training. PoPETs 2019.
    <https://doi.org/10.2478/popets-2019-0035>
13. Chase, Ghosh, Poburinnaya. Secret-Shared Shuffle. ASIACRYPT.
    <https://doi.org/10.1007/978-3-030-64840-4_12>
14. Asharov et al. Efficient Secure Three-Party Sorting with Applications to Data Analysis and Heavy Hitters.
    CCS. <https://doi.org/10.1145/3548606.3560691>
15. M. Dietzfelbinger, C. Weidling. Balanced allocation and dictionaries with tightly packed
    constant size bins. Theoretical Computer Science 380(1–2), 2007, pp. 47–68.
    <https://www.sciencedirect.com/science/article/pii/S0304397507001570>
16. Boneh, Boyle, Corrigan-Gibbs, Gilboa, Ishai. Zero-Knowledge Proofs on Secret-Shared Data via Fully
    Linear PCPs. CRYPTO 2019. <https://doi.org/10.1007/978-3-030-26954-8_3>
17. Boyle, Gilboa, Ishai, Nof. Practical Fully Secure Three-Party Computation via Sublinear Distributed <!-- privacy-claims-allow: title of a cited paper -->
    Zero-Knowledge Proofs. CCS 2019. <https://doi.org/10.1145/3319535.3363227>
18. Brüggemann, Schneider. When Trying to Catch Cheaters Breaks the MPC. EUROCRYPT 2026, LNCS 16543,
    pp. 457–487. <https://eprint.iacr.org/2026/234>
