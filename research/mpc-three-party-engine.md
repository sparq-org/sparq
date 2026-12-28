# A three-party engine for join-aggregate queries over many holders

**Status.** Design record, 28 December 2026. The code is `sparq_mpc::three_party`. No external
review has been done, and the crate's security tier does not change (sq-qhy4).

## Why a second engine

The Shamir engine (`shared_table`, `oblivious_join`) runs all parties in one process, by default with
a trusted dealer. Some of its entry points can use joint randomness of the parties instead
(`coin_toss`). It holds each key bit as its own field element, and it sorts with a comparison network. That
makes it a good reference for any number of parties. It is not a way to run a query between machines,
or on large tables.

This engine runs each computing party as its own program. It has no dealer. It is made for one class
of queries, which covers sums, counts and thresholds over joins:

> `SUM` or `COUNT` over a join of a *fact* table with *register* tables, grouped by nothing or by a
> public key, where each fact row belongs to one holder who knows its own keys and values.

Each table may be split over any number of holders. A chain `R(a) ⋈ S(a, b) ⋈ T(b)` is in the class,
with `S` as the fact table. A join on a key that no single holder knows is not in the class. It needs
an oblivious sort, which this record leaves for later.

## Parties and threat model

- **Holders**, any number `h`. They send one round of input and take no further part.
- **Computing parties** `P0`, `P1`, `P2`. A holder may run one of them.
- **Recipient**: gets the opened result. All three computing parties are recipients.

The adversary is semi-honest. It sees everything at **at most one computing party and at any set of
holders**, which may work together. A holder that runs a computing party counts as both. Two
computing parties that work together learn every input.

Holders are trusted to send well-formed input, because nothing checks it. A holder that breaks this
rule can change the result. The parties also trust the network links to be private and
authenticated. The code opens plain TCP connections, so a deployment has to put them inside a
protected channel.

**A stop is visible.** A holder checks its rows before it sends anything, and stops if they do not fit
the plan: too many rows, a value or amount above its limit, or a group that is not in the list. A holder
that starts from a SPARQL query also stops at a join key that is a blank node or has no value, and at a
value that is not a whole number from 0 on. Everybody then sees that this holder did not take part, which
says something about its data. The limits and the list of groups should be chosen so that they hold for any
data that the holders may have. The section on failure has two more reasons to stop, which are so rare that
they say nothing. The time at which a message comes can also depend on private data, because the programs
are not written to run in constant time.

## Sharing

A value `x` in `F_p`, `p = 2^61 − 1`, is split as `x = x0 + x1 + x2`. Party `Pi` holds `x_i` and
`x_{i+1}`, with indices modulo 3 [1]. Bits use the same split with XOR, 64 to a word.

- **Seeds.** Each pair of computing parties has a common random seed, and so has each holder with
  each party. Everything random is expanded from seeds with ChaCha20.
- **Input.** A holder and the parties derive two of the three parts from seeds. The holder sends
  only the third part, to the two parties that hold it.
- **Multiplication** and **inner product**. Each party sends one element to one other party, in one
  round. An inner product of any length costs the same as one multiplication.
- **Input by one computing party** costs one element, to one other party. A value known to two of
  them is a sharing without any message.

## The join

One pass matches a fact holder's keys with one register holder's keys.

1. **Merge.** Each holder merges its own rows with equal keys, in the clear. A register row then has
   a count, and a fact row a sum. Rows are filled up to the holder's public row limit.
2. **Bins.** The fact holder puts each of its `n` keys in one of `B` bins, out of four candidates
   given by a public hash function (cuckoo hashing). The register holder puts each of its keys in all
   four candidates. A bin then holds at most one fact key and at most `L` register keys.
3. **Polynomials.** For each bin, the register holder computes the polynomial `Q(z) = ∏ (z − y)` over
   the keys `y` in the bin, times a power of `z` that brings the degree to `L`. No key is 0. The
   leading coefficient is 1, so the holder shares `L` coefficients. The fact holder shares powers of
   its key `x`, or of 0 for a bin without a key, whose value is 0 too.
4. **Evaluation.** `Q(x)` is an inner product of shared coefficients and shared powers. For a key `x`
   it is zero exactly when the bin holds `x`.
5. **Weights.** A zero test turns `Q(x)` into a shared bit `m`.
   - *Each fact row once* (`DISTINCT` register): the parties first multiply the `Q_i(x)` of all
     register holders. The product is zero exactly when at least one of them has the key. One zero
     test is enough, however many holders there are.
   - *Every matching pair*: a second polynomial `C_i` with `C_i(y) = count of y`, or any other number
     that the register holder wants to attach to `y`. If two keys of a bin have the same number, it takes
     the sum of their counts. The weight is `Σ_i m_i · C_i(x)`.
6. **Sum.** The weights and the shared values `v` give `Σ weight · v` as one inner product.

Bins with polynomials come from private set intersection [2, 3]. Sending powers of the key, so that
the other side evaluates a polynomial on hidden data, is from [2]; there it runs under homomorphic
encryption. Pushing aggregates down a join tree is the approach of Secure Yannakakis [4], which also
matches with bins, for two parties, and of LINQ [6], for three.

**Fewer powers.** With `L + 1 ≤ s · t`, the fact holder shares only `x, …, x^{s−1}` and
`x^s, x^{2s}, …, x^{(t−1)s}`. The parties compute `t` inner products of length `s`, then one of length
`t`. For `t > 1` this costs one more round and `t` more elements for each bin and register holder,
and saves input. The planner chooses `t`.

The steps below give `P0` a special part. The code takes turns: each party has that part for a third
of the rows, so all three send equally much.

**Zero test.** `P0` knows `d0 + d1`, and `P1` and `P2` know `−d2`. The value is zero exactly when these
two 61-bit numbers are equal. `P0` shares the bits of its number, and a tree of ANDs compares them:
61 bits, 60 ANDs, 6 rounds.

**A bit as a number.** For a shared bit `b = b0 ⊕ b1 ⊕ b2`, `P0` shares `c = b0 ⊕ b1` as a number, and
`b = c + b2 − 2·c·b2`. Two rounds.

**Threshold.** The total is `A + D (mod p)` with `A = d0 + d1 mod p` known to `P0` and `D = d2`
known to `P1` and `P2`. As an integer, `S = A + D < 2p`. The total is above a public `c < p`
exactly when `[S > c] ⊕ [S ≥ p] ⊕ [S > p + c]` is 1. Each of the three compares a number of `P0` with a
number of `P1` and `P2`, in 7 rounds of ANDs. All three have to use the same split `A + D`, because
another split of the same total can have another `S`. So `P0` shares the bits of `A` once.

## Groups and chains

`GROUP BY` with a public list of `G` groups needs one sum per group. Which row is in which group is
private.

- **Few groups.** The fact holder shares one value per bin and group. That is `G` inner products.
- **Many groups.** The holder knows the order that puts its rows in groups. The parties apply that
  order without seeing it, take running sums, and pick the `G` group ends in the same way.

**Hidden reordering.** The holder splits its permutation as `π = π_c ∘ π_b ∘ π_a`. It gives `π_a` to
`P0` and `P1`, `π_b` to `P1` and `P2`, and `π_c` to `P2` and `P0`. Two of them are random, from seeds.
Each pair applies its part to the shares it holds and re-randomises them [5]. One round for each part,
and two field elements per row and party over all three. Each party misses one part, so the other two
look random to it.

**One key, several rows.** If a person has rows in several groups, the weight of their bin has to reach
all of these rows. The holder orders the used bins, the parties take differences of neighbours, a
second reordering puts each difference at the first row of its key, and running sums restore the
weight on every row. The same step carries the two match weights of a chain to the rows of `S`.

## From SPARQL to a run

The dataset has one named graph for each credential of each holder. `three_party::sparql` takes a query
whose pattern joins blocks that a holder can evaluate alone:

- `GRAPH ?m { … }`, with its own graph variable. Every solution comes from one graph, so from one
  holder. The solutions of all holders together, with repeats, are the solutions on the dataset.
- `{ SELECT DISTINCT ?k WHERE { GRAPH ?m { … } } }`, or the same with a single triple pattern on the
  default graph. Two holders may have the same solution. It then has to count once, which is what the
  first kind of weight does.

One `GRAPH` block is the fact table and shares a variable with every other block. The others are
register tables. Each holder runs one SELECT query for each table on its own graphs. The module's
documentation has the full class, and it refuses everything else, with the reason.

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

**Public before the run**: the query plan, the holders, each holder's row limit for each table, the
number of bins `B` and the loads `L`, the run identifier, the list of groups, the threshold, and the limits
on values. The message sizes and the order of messages depend on these only.

## Failure

Two events make a holder stop before it sends anything: it cannot place its keys in `B` bins, or a bin
gets more than `L` register keys. Whether a holder stops depends on its private keys, so the
probability has to be negligible. Both bounds below hold for a hash function that behaves as a random
function and is **chosen after the holders have fixed their data**. The run identifier chooses it. Nobody
may be able to pick this identifier, because a seed that is picked can make a guessed set of keys fail,
and the stop then confirms the guess. So all holders and computing parties first commit to random
numbers and then reveal them, and the identifier is a hash of all of them. This happens before the
engine starts, which takes the 32 bytes as given.

- **Placement.** Keys cannot be placed exactly when some set of `q` keys has fewer than `q` bins as
  candidates (Hall). A smallest such set has exactly `q − 1` candidate bins, and each of them is a
  candidate of at least two keys of the set. The sum over `q` of the expected number of such sets bounds
  the probability from above:

  `Σ_q C(n, q) · C(B, q−1) · (4q)! · min_x (eˣ − 1 − x)^{q−1} / x^{4q} / (B(B−1)(B−2)(B−3))^q`

  For small `q` it is smaller to count only that all candidates are among the `q−1` bins, which
  gives `(C(q−1, 4) / C(B, 4))^q` in place of the last factors. The code takes the smaller one for
  each `q`.
- **Load.** The number of keys in one bin follows `Bin(n, 4/B)`. The bound is `B` times its tail.

The plan takes `B` and `L` so that each bound is at most `2^−45` for each holder and table. The test
`parameters_meet_the_bound` computes both. The code uses `1.15 · n` bins from 4,096 keys on, and what the
bound gives for fewer keys. If a register table is so much larger than the fact table that `L` would be above
2,048, the plan doubles `B` until it is not, because the time to compute a polynomial is quadratic in `L`.

With three candidates the same bound asks for `1.31 · n` bins for large tables and for much more for
small ones, and the literature uses `1.27 · n` from experiments [3]. The fourth candidate costs a
register holder longer polynomials. In total it saves traffic, and most for small tables.

**Wrong matches.** The parties compare keys by a number below `p`, which is a hash of the run identifier
and the term, and is independent of the candidates. A wrong match needs equal numbers and a shared bin.
For `n` fact rows and `m` register rows in total that has probability at most `8·n·m / (p·B)`, with `B`
the bins of one fact holder. The factor 8 is 4 candidates times 2, because the number 0 is replaced by 1.
With 2^20 rows in each table this is below 2^-36 for 4 holders and below 2^-34 for 16. It is the chance
of a wrong answer and tells nobody anything about the inputs. It covers two keys of one register holder with
the same number and a shared bin, because the weight is then only wrong for a fact row with one of them.

**Overflow.** The plan refuses a query unless the public limits show that every total is below `p`.

## Cost

Per bin of a fact holder, for `h` register holders and `t` as above. Elements are 8 bytes.

| Step | Rounds | Elements sent, all three parties |
|---|---|---|
| evaluation | 1, or 2 if `t > 1` | `3h`, or `3h(t + 1)` |
| product over register holders | `⌈log₂ h⌉` | `3(h − 1)` |
| zero test | 7 | `61/64 + 3 · 60/64` |
| bit to number | 2 | `1 + 3` |

The sum adds one round and three elements for the whole query, and the threshold about ten rounds. For
pair counting there is no product. Evaluation doubles, and the zero test and the conversion are done
`h` times. The number of rounds does not depend on the number of rows.

Input is `2 · B · (s + t − 1)` elements for a fact holder, including its values, and `2 · B · L` for
a register holder. A register holder sends its polynomials once for all fact holders that use the same
number of bins.

## Messages of a holder and the relation `Enc`

A proof that a holder's input follows from its credentials has to speak about what it sent. This section
fixes that. Words are 64-bit little-endian, and field elements are words below `p`. `H` is SHA-256. Each
domain tag is ASCII and ends with a zero byte. `D` is the digest of the plan, which covers the run
identifier.

**Seeds.** The holder draws seeds `k_0, k_1, k_2` of 32 bytes. Party `P_i` gets `k_i` and `k_{i+1}`. Seed
`k_j` is used through a ChaCha20 key `H("sparq-mpc/three-party-stream/1" ‖ D ‖ k_j)`. Draw number `d` from
it is cut in chunks of 4,096 words, and chunk `c` uses the nonce `d · 2^32 + c`, from block 0. A draw of field
elements takes the low 61 bits of each word and skips the value `p`. A draw of a permutation of `n` places
starts with `0, 1, …, n − 1`. For `i` from `n − 1` down to 1 it swaps the elements at `i` and at `r mod (i + 1)`,
where `r` is the next word, or the first one after it, that is below `m − (m mod (i + 1))` with `m = 2^64 − 1`.
It uses the nonce of chunk 0 for all its words.

**Tables.** For each register table that the holder has a part of, in the order of the plan, and then for
the fact table, it takes a salt of 4 words as the next draw of each seed and shares the columns and
reorderings below, in this order:

- for a register table, `q`, and with pair counting `c`;
- for the fact table, `low` and `high` of the first join, `low` and `high` of the second join, and so on,
  then `v`, and then the reorderings: the two or three of the first join, those of the second join, and so
  on, and the one for the ends of the groups. If the plan opens which groups have rows, the list of 0 and 1
  is the second half of the column `v`. An empty column is a message without words, and still uses up
  its draw of each seed. So does an empty range.

They are shared as follows.

- A *column* `x` is cut in three ranges at `⌊n/3⌋` and `⌊2n/3⌋`. In range `o`, the parts `o` and `o + 1`
  are the next draws of `k_o` and `k_{o+1}`, and part `o + 2` is the difference. The holder sends that
  part to the two parties that hold it.
- A *reordering* `M`, a list of different places in a list of `n` elements, is given as
  `M[j] = s_0[s_1[s_2[j]]]`. The permutations `s_0` and `s_1` are draws of `k_1` and `k_2`. The holder sends
  `s_2` to `P0` and `P2`. For the commitment, `s_2` is part 0, `s_0` part 1 and `s_1` part 2. In
  the message and in the commitment a word has two places, the first in the low half, and an unused
  half is 0.

**Commitments.** The commitment to part `j` of table `T` is
`c_j = H("sparq-mpc/three-party-commitment/1" ‖ D ‖ holder ‖ T ‖ j ‖ salt_j ‖ words)`, with the words of
part `j` of all columns and reorderings of the table in their order. Holders and tables count from 0,
and the fact table has the number of joins as `T`. The commitment to the table is `(c_0, c_1, c_2)`. The
holder sends all of them to all parties at the end. Each party checks the two that it can compute, and
the parties compare a hash of all commitments of all holders. Only then do they use a share. The salt of
a part is known to the two parties that hold it, so the third cannot test a guess against `c_j`.

**Relation.** The proof does not have to repeat what the program does. It is enough that the shared
columns, `x = x_0 + x_1 + x_2`, stand in this relation to the rows of the holder.

For a key `k` in join `J`, let `h = SHA-512("sparq-mpc/three-party-run-key/1" ‖ run ‖ J ‖ H("sparq-mpc/three-party-key/1" ‖ k))`,
with `k` as the N-Triples text of the terms, separated by a space. `id(k)` is the 128-bit number in
bytes 32 to 47 modulo `p`, or 1 if that is 0. The candidates `cand(k)` come from the first four words `w_i`:
`⌊w_i · (B − i) / 2^64⌋`, stepping over the places that are already taken, in increasing order.

*Register table* with load `L`. The number of rows is at most the limit, and with pair counting each
amount is at most its limit. For bin `b` let `S_b` be the set of keys `k` of the rows with `b ∈ cand(k)`.

- `q` has `B · L` elements, and `z^L + Σ_i q[bL + i] · z^i = z^{L − |S_b|} · ∏_{k ∈ S_b} (z − id(k))`.
- With pair counting, `c` has `B · L` elements, and for each `k ∈ S_b`, `Σ_i c[bL + i] · id(k)^i` is the sum
  of the amounts of all keys in `S_b` with the number `id(k)`. That is almost always `k` alone.

*Fact table* with `s` and `t` as above for each join. The number of rows is at most the limit, each value
is at most the largest value, and each group is in the list.

- For each join there is a map `β` that gives each key of the rows one of its candidates, and different
  keys different bins. Let `x_b` be `id(k)` if `β(k) = b`, and 0 for the other bins. The column `low` has
  `x_b^i` at `b(s−1) + i − 1` for `0 < i < s`, and `high` has `x_b^{s·i}` at `b(t−1) + i − 1` for `0 < i < t`.
- *One join and at most 32 groups.* `v` has `G · B` elements. `v[gB + β(k)]` is the sum of the values of
  the rows with key `k` and group `g`, and all other elements are 0. If the plan opens which groups have
  rows, `G · B` more elements say with 1 or 0 whether there is such a row.
- *Otherwise* let the rows be `r_0, …, r_{m−1}`, where rows with equal keys and group may be merged, and
  `N` the largest row limit. There is an order `last` of the rows, and for each join an order of the
  rows in which equal keys are neighbours, with the different keys `k_0, k_1, …` in that order.
  - The first reordering starts with `β(k_0), β(k_1), …`.
  - The second gives place `i` to the first row of `k_i`, and a place that holds zero, which are those
    from `min(B, N)` on, to every other row.
  - The third goes from the order of the join to `last`. It is left out for the first join of a query
    without groups, whose order is `last`.
  - `v` has the values in the order `last`, and 0 in all places without a row. With groups, `last` has
    the rows of group 0, one place without a row, the rows of group 1, and so on. A last reordering
    picks those `G` places. If the plan opens which groups have rows, a second list as long as `v`
    has 1 for each row and 0 elsewhere.

The proof hashes every element of all three parts. That suits small tables. For large ones a shorter
check needs a random challenge during the run, which is not designed yet.

## Closest systems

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
  random permutations as above, then sort in the open by comparison bits.
- **Input that proves itself** and **active security**: out of scope here, see
  [`mpc-malicious-security-design.md`](./mpc-malicious-security-design.md).

## References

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
