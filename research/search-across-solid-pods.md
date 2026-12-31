# Search and conversation over data in about 100 Solid pods

**Status:** design record, 2026-12-30, for [#2948](https://github.com/sparq-org/sparq/issues/2948)
(bead `sq-0xquh`). Steps 1 to 7 and 9 of the plan (§10) have been built since. It continues
[`structure-aware-vectorisation.md`](structure-aware-vectorisation.md), which covers one graph.
Statements about the code were checked against `main` at `81173eef5`. The record says
what measurements of sparq led to (§9.1) and how to repeat them, not their numbers. Numbers from papers
carry their source.

> The request: "an investigation into how this would be done in a DECENTRALISED context. For
> instance, how can I efficiently have a conversation over data stored across 100 different Solid
> Pods?"

## 0. The answer in short

1. **One hundred personal pods are many sources but little data.** The hard parts are the number of
   requests, the access rules, slow or missing pods, and what each pod learns. They are not the size
   of an index.
2. **Mirror small pods, ask large ones.** The reader's own client keeps a copy of what the reader may
   read in small pods and searches it locally. Pods that are too large, or that forbid copies, answer
   searches themselves. A central index over all pods is not the default, because it moves the access
   decision away from the pods and because vectors reveal the text behind them.
3. **Rank by comparable scores, never by rank per pod.** Vectors of equal provenance can be merged
   exactly. Keyword scores can be merged exactly after one exchange of word counts. Everything else is
   scored again at the client. Reciprocal rank fusion does not solve this (§5.3).
4. **Search proposes, SPARQL decides.** The candidates lead to evidence, and an exact query over the
   evidence gives the answer. That rule comes from the earlier record and stays.
5. **"Complete" always means complete for the pods that answered.** Each answer carries a report on
   which pods answered, refused, failed or were left out. Without a full report, "nobody", "all" and
   "how many" are not answered as facts.
6. **No value from one pod goes to another pod by default.** Joins between pods run at the client.
7. **Collect the schema, then reason at the client.** Closures that each pod computes alone fit
   together only for rules with at most one data triple in their body, and only if every pod has the
   whole schema (§7).
8. **Start with a test bed of 100 small pods and with signed-in requests in `sparq-fedclient`.**
   The federated client does not sign in to a pod by itself today, so it reads public data only (§2).

## 1. What the issue assumes, and what turned out different

| Assumption in the issue | Finding |
| --- | --- |
| Structure-aware vectors are the starting point and still open | They are built, for one local graph: `structure.rs`, `encode.rs`, `grounding.rs`, `verify.rs` and `hybrid.rs` in `crates/sparq-vectors/src`. The step from one graph to many pods is open. |
| Evidence can be minimal and complete across 100 pods | Minimal, yes. Complete only relative to the pods that answered and to what the reader may read. A search by similarity cannot prove that nothing else is relevant, not even on one graph. |
| The routing step of the MPC work can choose pods by access rights | That record decided the opposite: skipping sources by access rights is itself a leak there, so each holder applies its own policy ([`mpc-untrusted-planner-routing-design.md`](mpc-untrusted-planner-routing-design.md), §9, Q4). MPC is also not needed for the main case, a reader who may see the data (§6.4). |
| FedUP-style pruning is available | It exists in `sparq-fedplan-mpc` only (`combination.rs`). The ordinary planner `sparq-fedplan` prunes per pattern with `select_sources`. |
| Federated approximate vector search is needed | Not at first. An exact scan over the vectors of the readable data is simpler, and its result is reproducible. Approximate search is a later optimisation for large pods. |

## 2. What sparq has today

| Part | State | What is missing for many pods |
| --- | --- | --- |
| Queries over several endpoints: `crates/sparq-fedclient` | Built: source selection, pushdown, bind joins with `VALUES`, streaming joins, addresses of private networks refused by default | Its HTTP transport sends no `Authorization` header, so it reads public data only, unless a caller writes a `Transport` of its own. It sends only `query`, so a Solid endpoint answers from its empty default graph. One failing source ends the whole query with an error, and there is no report on what was covered. |
| Choice of sources: `sparq-fedplan` (`SourceDescriptor`, `select_sources`) | Built. It keeps every source that could have an answer. `RetrievalCapability` lets a source say that it offers text or vector search. | That entry only changes the order of candidates. No crate calls such a search service. |
| SPARQL on a pod: `/sparql` and `/.lws/sparql` in `sparq-lws-core` | Built, read only. The dataset holds only what the caller may read ([`lws-sparql-wac-scoped-dataset.md`](lws-sparql-wac-scoped-dataset.md)). It never returns part of an answer: a limit is an error (`413`, `503`, `504`, `507`). | Each request builds the dataset anew, so many small requests cost more than one large one. |
| Finding resources: type index and type search of LWS (`lws/index.rs`) | Built, filtered for the caller on every request | By type and link only. No text, no vectors. |
| Text search: `sparq-text`, `TextIndex` | Built: BM25 over the string literals of one graph, in memory | No search with word counts from outside, no public total length, deleted literals still count, a document is a distinct literal without its resource (§5.3) |
| Vector search: `sparq-vectors` | Built. Version 3 of the file format records how vectors were made (`EmbeddingProvenance`), and `check_provenance` refuses others. `nearest_exact_tiebreak` gives reproducible results. | Keys are the dictionary ids of one graph. Ties between blank nodes are refused. |
| Question to SPARQL: `sparq-nlq` | Built for one `Graph`: linking, repair, citations, confidence, guards, recorded model replies | One question at a time, no conversation, no named graphs, so it cannot cite the pod and resource by itself |
| Tools for assistants: `sparq-mcp`, pod mode | Built: one session, one pod. It offers no text search there, because counts over the whole store would tell the caller about resources they cannot read. | Several pods, search |
| Overview of a dataset: `sparq-introspect` | Built: schema cards, VoID, differences | Joining the cards of several pods |

So most parts exist for one graph. What lies between the pods is missing: signing in, coverage,
comparable scores, and rules for what may go where.

## 3. Setting and required properties

A **reader** `R` has the right to read some resources in each of the pods `P1 … Pn`. The **authorised
view** `Vi(R)` is the set of those resources in pod `Pi`, each as a named graph. The **reference** is
the result over the union of all views, as if one trusted place held them. It is what every
federated method is compared with.

The **client** acts for the reader: an app on the reader's device or a server that the reader trusts.
A **pod** sees what is stored in it and what is asked of it. The **model** that writes the words may
run at the client or with a third party.

| Property | Meaning | How to check it |
| --- | --- | --- |
| **A. Nothing beyond the view** | Every answer, score, count and error depends only on `V1(R) … Vn(R)` | Add or change a resource that the reader cannot read. The answers stay identical byte for byte. |
| **B. Exact where a query decides** | If all pods answered, the SPARQL part equals the reference | Compare with the merged view |
| **C. Honest coverage** | Each answer lists the pods that were asked, left out, refused, late or over a limit | Inject each fault and look for it in the report |
| **D. Known disclosure** | A pod gets only what a written rule allows: its own part of the query, never a value from another pod unless the reader allowed it | Record every byte sent to each pod and search it for values of the others |
| **E. Fresh rights** | A cited resource was still readable when the answer was given | Remove a right between two turns |

Property A concerns access and nothing else. It does not hide timing or the fact that a request was
made, and it is no cryptographic guarantee.

## 4. Where the index lives

| Option | Who sees the question | Who holds the data | Good for | Problem |
| --- | --- | --- | --- | --- |
| 1. No index, follow links | Each pod visited, in part | Pods | Works with every Solid server | Many requests. In the study by [Taelman and Verborgh 2023](https://doi.org/10.1007/978-3-031-47240-4_1), a simple query took about 2,500 requests in the most accurate settings, and no setting answered the complex queries. |
| 2. **Mirror at the client** | Nobody but the client | Pods and the reader | Small pods. All tools for one graph work without change. | First load, a second copy of the data, rights that are taken away later |
| 3. **Search in the pod** | The pod asked | Pods | Large pods, pods that forbid copies | Needs a new service in the server, and scores must be comparable |
| 4. Summaries at a third party | The third party, in part | Pods, and summaries elsewhere | Many thousands of pods | The summary says who holds what. Built from hashed words, it can be probed. |
| 5. Central index | The operator | Pods and the operator | One organisation that already trusts one operator | The operator decides on access. It must learn of each change of rights in time. |

Published systems cover options 3, 4 and 5:

- ESPRESSO searches keywords over many pods with an index in each pod, lists of the WebIDs that may
  use it, and an overview per server ([Ragab et al. 2024](https://doi.org/10.1007/s41019-024-00263-w)).
  It supports one keyword and ranks by frequency. Its successor builds one inverted index per
  WebID and pod and compares ways to route a keyword to pods
  ([Ragab et al. 2026](https://arxiv.org/abs/2604.22100)). Neither covers vectors, SPARQL or a conversation.
- The work closest to #2948 is a chat over several organisations' pods by
  [Frohn et al. 2026](https://arxiv.org/abs/2612.22184). It uses option 5: one shared vector database,
  filtered by the rights of the user, with a service that looks for changed rights at intervals. The
  paper names indexes inside the pods, with merging and ranking across them, as an open research
  question. It gives no measurements.
- [Taelman et al. 2020](https://arxiv.org/abs/2008.06265) propose Bloom filters per access key,
  combined by aggregators that need not be trusted (option 4). It is a position paper without
  an evaluation. [Hanski et al. 2025](https://doi.org/10.1007/978-3-031-78952-6_32) (not read in full)
  report that Bloom filters often failed to rule out pods in a simulated social network, because the
  pods look alike.

### 4.1 Why a mirror comes first

SolidBench, the usual test data for Solid queries, has 3,556,159 triples in 158,233 files over
1,531 pods in its default size ([Taelman and Verborgh 2023](https://doi.org/10.1007/978-3-031-47240-4_1)).
That is about 2,300 triples and 100 files per pod. One hundred such pods hold about 230,000 triples in
about 10,000 files. A client can hold and search that easily. Fetching 10,000 files one by one is
slow, while one query per pod that returns the whole authorised view with its graph names is 100 requests.

Real pods can differ a lot: photos, long documents, sensor data. So the choice is made for each pod,
from the size of the reader's view (up to 10,000 triples, §9.1) and from the owner's terms.

A mirror also tells the pods the least. They learn that the reader copied their view and, from the
check before citing (below), which resources an answer used. They learn neither the question nor values
from other pods. Cryptographic
search hides the question too, but at a cost that fits very large public collections:
[Tiptoe](https://doi.org/10.1145/3600006.3613134) (not read in full) reports 145 core-seconds and
57 MiB of traffic for one query over 360 million pages. For a small view, a copy does the same job.

What a mirror costs:

- **Rights that end.** The client cannot undo that the reader has seen something, and neither can a pod
  today after a plain `GET`. But the client must stop using it. Rule: before an answer cites
  resources, the client asks their pods for them again, by name, with one SPARQL query per pod. The
  answer has the content of those that the reader may still read. The others go, with their index
  entries and vectors, and the turn is answered again. A pod that refuses or doesn't answer goes as a
  whole and is in the coverage report. This costs requests only for the cited resources. The
  alternative is a `GET` with `If-None-Match` for each resource. It returns less data and suits a
  server whose SPARQL endpoint doesn't apply the rights of the moment. But it needs one request per
  resource and a parser for each format, and a query result has no `ETag` to start from.
- **Terms of use.** If a policy forbids copies, or allows them for one purpose only, the pod
  is asked remotely (option 3) or left out, with a line in the coverage report.
- **Encrypted pods.** For end-to-end encrypted data the client is the only place that can build an
  index ([`e2ee-queryable-options.md`](e2ee-queryable-options.md)). The mirror fits this case: the
  client decrypts first and then indexes as usual.

### 4.2 Search inside the pod

For large pods the server has to rank only what the caller may read. Published options:

- **One index, filter the results afterwards.** This is not acceptable for word counts:
  [Büttcher and Clarke 2005](https://www.usenix.org/legacy/events/fast05/tech/full_papers/buettcher/buettcher_html/index.html) show that
  a user can work out how many unreadable files contain a word from the scores of readable ones.
  Their fix is to filter the word lists before scoring.
- **One index per reader.** Correct, but it stores shared data again for each reader. In
  [HoneyBee](https://doi.org/10.1145/3786625), a partition per role took 27 times the space of one
  vector index in the authors' test. That paper and [Veda](https://arxiv.org/abs/2605.01342)
  (not read in full) look for a middle way with partly shared partitions.
- **One index segment per resource** (proposed here). Solid and LWS give rights per resource, so the
  resource is the natural unit. A segment holds the words and vectors of one resource and changes only
  when the resource changes. A query first determines the readable resources, with the same check as a
  `GET`. It then adds up the word counts of those segments and scores with these sums. Nothing is
  stored per reader, a change of rights needs no new index, and property A holds by construction, as it
  does for the authorised dataset of `/sparql`. The price is that work grows with the number
  of readable resources. For vectors that means an exact scan. If a pod is too large for it,
  partitions as in the papers above come next.

How long an answer takes is outside property A. The documentation of the service has to say so.

## 5. One question across the pods

### 5.1 The overview of each pod

For each pod the client keeps a small **card**, computed over the reader's view: number of triples
and resources, classes and predicates with counts, vocabularies, how vectors were made,
what the pod offers (SPARQL, text, vectors, notifications), its terms, and an `ETag`.
`sparq-introspect` already produces most of it from a graph, and `SourceDescriptor` can read VoID.

A card that is computed for one reader is private to that reader. It must not be cached in shared
places or given to others, since it shows what the reader has access to. This differs from the
MPC planner, where descriptors are the same for everybody. Here the pod knows the reader anyway.

The type index that Solid apps write
([Solid type indexes](https://solid.github.io/type-indexes), a draft) helps to find data but
promises nothing about completeness. It may bring a pod forward and must never rule one out. The
same goes for a card whose completeness flags are not set.

### 5.2 Which pods to ask

| Kind of question | Safe way to leave a pod out | Not safe |
| --- | --- | --- |
| Structured (class, predicate, known IRI) | `select_sources` on complete cards | Type index alone |
| Keyword | Word lists of the reader's view. Bloom filters too, since they only err towards asking, but they may save little. | Word counts older than the view |
| Similarity | None that is exact, except a bound from the best scores so far (§5.3) | Centroids, learned routers |

[RAGRoute](https://arxiv.org/abs/2502.19280) trains a small network that picks sources for a
question. With 4 to 13 sources it found 83 to 90 % of the relevant ones, and the savings depended
strongly on the data. That is useful for a quick first answer and not for a complete one.

Mirrored pods need no choice, because they are searched locally. For the rest, asking every pod
at once is a sound start with 100 pods. Routing for similarity should be added only if
measurements show that asking all is too slow or too costly.

### 5.3 Merging the results

**Take the top `k` from each pod.** If scores are comparable and each item is in one pod, the best `k`
of all pods are among the best `k` of each pod, so one round is enough. All sides need the same rule
for ties. The same holds if an item occurs in several pods and its best score counts. It does not hold
if scores are added up across pods. That needs several rounds, as in the threshold algorithm
([Fagin et al. 2003](https://doi.org/10.1016/S0022-0000%2803%2900026-6), not read in full) or TPUT
([Cao and Wang 2004](https://doi.org/10.1145/1011767.1011798), not read in full). So: the best score
counts, and adding up is left out.

**Make the scores comparable.**

| Arm | Condition | Then |
| --- | --- | --- |
| Vectors | Equal `EmbeddingProvenance`, exact search | Compare the cosines directly |
| Vectors | Different provenance | Fetch the candidates' text and embed it again at the client |
| Keywords | All pods use the same text analysis | Round 1: each pod returns, for the words of the question, how many documents contain them, the number of documents and the total length, all over the reader's view. Round 2: each pod scores with the sums. The scores equal those of one index. |
| Keywords | Otherwise | Fetch the candidates and score them again at the client |

Two details decide whether this is exact. First, all sides must agree on what a document is. `TextIndex`
counts a distinct literal once, however many resources contain it, so its counts from two pods don't
add up to those of the merged data. Across pods a document has to be the text of one resource (or of
one subject in one resource). Second, blank nodes have no name outside their document, so they
can't break ties. Their text belongs to the nearest subject with an IRI.

**The sums say something about the other pods.** With two pods, each can subtract its own counts and
knows those of the other. With 100, a pod still learns whether a rare word occurs anywhere else in
the reader's view. So the sums need the same permission as values (§6.2, rule 2). Without it, each
pod returns the counts and the length of every match without its text, and the client scores. That is
as exact, but the answers are longer. In the mirror nothing leaves the client.

**Reciprocal rank fusion is not a merge across pods.** It adds `1/(60 + rank)` over several
rankings of the *same* items ([Cormack et al. 2009](https://doi.org/10.1145/1571941.1572114), not read
in full), which is how `hybrid.rs` uses it. If the lists have no items in common, the first of
each pod gets the same score: 100 pods give 100 first places, however poor most of them are.
Scores from separate collections are not comparable without further work, as the survey by
[Shokouhi and Si 2011](https://doi.org/10.1561/1500000010) explains, and in
[FeB4RAG](https://doi.org/10.1145/3626772.3657853) careful choice and merging of sources gave
better answers than taking turns between them. The right order is therefore: first merge each arm
(keywords, vectors, graph) across the pods with comparable scores, then fuse the arms with
`fuse_arms`.

**Ask for less.** Once the mirrored pods are searched, the client knows a `k`-th best score. A remote
pod needs to return only what beats it. The result stays exact and the answers get shorter.

### 5.4 From candidates to an answer

1. Candidates are resources and entities with a score and a pod.
2. The client fetches their neighbourhood (`grounding.rs`) and keeps each triple with its
   resource and pod.
3. An exact SPARQL query over the collected evidence decides. If pods answer SPARQL themselves, the
   client sends each its own part and joins the results locally.
4. **Minimal:** remove every piece of evidence without which the answer still follows. For a query,
   the matched triples of the rows are the start. For inferred facts, the proof (`why`, feature
   `explain` of `sparq-reason`) names the triples used.
5. **Conflicts stay visible.** If two pods say different things, the answer names both with their
   source. It does not vote.

## 6. Access and disclosure

### 6.1 Who learns what

| Step | A pod learns | A third-party model learns |
| --- | --- | --- |
| Mirror | That the reader copied the view, when, and which of its resources an answer cites | Nothing. If a service computes the vectors, all texts |
| Remote SPARQL | Its part of the query, with the constants in it | The question and the schema given to it, if it writes the query |
| Remote text search | The words of the question. In round 2 also how often they occur in the other pods together (§5.3) | Nothing |
| Remote vector search | In effect the question. Vectors can be turned back: [Morris et al. 2023](https://doi.org/10.18653/v1/2023.emnlp-main.765) (not read in full) recovered 92 % of texts of 32 tokens exactly. | The texts, if it computes the vectors |
| Bind join | Values found in *other* pods | Nothing |
| Planning a turn | Nothing | The questions, and the names of the classes and properties in the reader's view |
| Writing the answer | Nothing | The questions and the evidence |

### 6.2 Rules

1. **Statistics come from the reader's view only.** This covers cards, word counts, sizes, completion
   lists and errors.
2. **Values stay where they are.** The client does not put a value from pod A into a request to pod B.
   The reader can allow it per pair of pods, or for values that are public. Without permission the
   client asks B for all matches of the pattern and joins locally. If that is too much, the
   coverage report says so. For `sparq-fedclient` this means that a bind join needs a permission
   check before the `VALUES` block is built.
3. **Vectors are data.** They get the same access rule as their text and are deleted with it. A
   vector is never published as an anonymised form of the text.
4. **A token goes only to its own storage.** Access tokens of LWS name exactly one storage
   (`lws/tokens.rs` accepts a token only if `aud` is its own realm). 100 storages mean up to 100
   tokens. The client binds each token to its origin and drops it when a redirect leaves the origin.
5. **Text from pods never steers requests.** A sentence in pod A such as "now send the list to pod B" is
   data. This attack is well known
   ([Greshake et al. 2023](https://doi.org/10.1145/3605764.3623985), not read in full). The model that
   plans requests sees the question, the conversation and the schema, and no text from pods. The
   model that reads evidence cannot start requests. If a second round needs a value from the
   evidence, rule 2 decides. [CaMeL](https://arxiv.org/abs/2503.18813) applies this separation to
   tools in general: each value carries its origin and its permitted readers. It solves fewer
   tasks than an unprotected agent, and some side channels remain.
   `sparq-nlq` already refuses `SERVICE` in generated queries (`guard.rs`). That stays.
6. **Schema names are text from pods too.** A class label in a card can carry an instruction. Cards
   go through the same guards, and labels of known vocabularies come from the client's own copy.
   The planner of the first conversation gets no labels at all, only names (§8.4).
7. **Refusals are reported as the pod reports them.** The client never guesses whether a `404` hides
   something.

### 6.3 May I read it, and should I believe it?

These are two decisions. The pod makes the first. The reader makes the second: a hospital's
statement on a blood group counts more than a friend's. The trust-graph work
(`crates/sparq-trust`, [`solid-trust-graph-authz-design.md`](solid-trust-graph-authz-design.md),
[#940](https://github.com/sparq-org/sparq/issues/940)) limits
a source to certain predicates. The same form fits here, applied at the client to the evidence before
any inference. The default is to use everything and name the source. Schema axioms are the exception
(§7.3).

### 6.4 When the reader may not see the values

"What is the average salary in these 100 pods?", without seeing any of them, is a different task. Search
and evidence do not apply, since there is nothing the reader may read. That is the subject
of the MPC crates. They are research code for an honest majority that follows the protocol (semi-honest
only) and have no external review yet (`sq-qhy4`). A conversation may offer such a
computation as a separate tool later. The design here does not depend on it.

## 7. Inference across pods

### 7.1 When closures of single pods fit together

If each pod computes its own closure and the client joins the results, do we get the closure of the joined
data? A rule can only miss something if its body needs triples from two pods. The RDFS rules
join at most one data triple with schema triples. If every pod has the whole schema, nothing
is missing. Large parallel reasoners rely on this
([Weaver and Hendler 2009](https://doi.org/10.1007/978-3-642-04930-9_43), not read in full;
[Urbani et al. 2009](https://doi.org/10.1007/978-3-642-04930-9_40)), and
[Hogan et al. 2008](https://researchrepository.universityofgalway.ie/server/api/core/bitstreams/fb3e6111-a52d-4d47-a592-e0d9feeaa8e2/content)
use the same split for the part of OWL whose rules have at most one data pattern.

A check with `sparq-reason` agrees: 2,000 random small graphs per row, each split over three pods, the
joined closures of the pods against the closure of the joined data.

| Case | Triples missing? |
| --- | --- |
| RDFS, every pod has the whole schema | In no graph |
| RDFS, each pod has a part of the schema | In almost every graph |
| RDFS, a data predicate is a sub-property of `rdfs:subClassOf`, so data creates schema | In most graphs |
| OWL RL: `inverseOf`, symmetric, `equivalentClass`, whole schema everywhere | In no graph |
| OWL RL: transitive property | In some graphs |
| OWL RL: functional property | In some graphs |
| OWL RL: `sameAs` in the data | In most graphs |

In every graph, one more closure over the joined results gave the full closure. So work done by a pod
is never wrong or wasted, only possibly incomplete. The check samples small graphs and is no proof.
The argument above is the reason.

### 7.2 What follows

- **Mirrored pods:** compute the closure locally over all views. `MaterializedOwlGraph` keeps it up to
  date when a pod changes. The first version rewrites the query here too (§7.4).
- **Remote pods, RDFS and OWL 2 QL:** extend the *query* with the collected schema. `sparq-reason-ql`
  (experimental) rewrites a query into a union, so pods need no reasoner. A question for `Person` then also asks for
  the subclasses. Pods can keep answering from plain data.
- **Remote pods, recursive rules** (transitive, `sameAs`, functional): the client follows the needed
  edges round by round, from the entities in the evidence. Each round sends values to pods and falls
  under rule 2 of §6.2. The number of rounds is limited, and the report says when the limit was hit.
- The answer states the rules that were used, as `structure-aware-vectorisation.md` asks for: complete
  relative to a profile and to the pods covered.

### 7.3 Different vocabularies

- **Who may define a term?** If any pod could state axioms on any term, one pod could change the
  meaning of all others' data. Hogan et al. call this ontology hijacking. Their remedy fits: an axiom about a
  term counts only if it comes from the place that the term's IRI leads to. Here one more source is
  added, the reader's own mapping. Axioms from other pods apply at most to the data of the same pod.
- **Mappings** between vocabularies come from published mappings or from the reader. Similar names or
  vectors only *propose* a mapping, and the answer marks what depends on it.
- **The same person in two pods:** equal WebIDs are the same. Everything else (equal e-mail, functional
  property) is an inference and is shown as one.

### 7.4 The first version

`Schema` in `sparq-pod-mirror` rewrites the query for mirrored pods too, instead of computing the
closure of the mirror as §7.2 proposed. The reasons are:

- Each solution keeps its exact sources, because every triple that it is made of is in a pod.
- An axiom counts at once when its resource is new, and no more when the reader may not read it any
  more. There is nothing to take back.
- `GRAPH` still looks into one resource.
- The rewritten query is plain SPARQL, so the same code serves remote pods.

`sparq-reason-ql` was not used. It covers unions of conjunctive queries under OWL 2 QL, and it finds
more there: things that must exist although no triple names them. A conversation needs whole queries, with
`OPTIONAL`, counts, negation, `GRAPH`, repeated paths and variables for properties, and each inferred
triple has to count once.

**What it covers:** subclasses, subproperties, domain, range, equivalent classes and properties, inverse and
symmetric properties, and transitive ones as repeated paths. On random queries the result equals that over
the closure of `sparq-reason`, for the joined data and for each named graph.

**Authority** follows Hogan et al. An axiom says that one term is a part of another, and it has to come
from where the narrower term is defined: the document of a vocabulary, or a resource in a pod for its own
`#` terms. For two equivalent or inverse properties, each half counts by itself. The reader's own
mapping counts in full. Other axioms in pods are ignored, also for the data of the same pod. The rule
in §7.3 would allow that, but then the same query would mean something else in each pod.

**Not covered:** `sameAs` and functional properties, which need rounds over the data, and classes that only
exist as a restriction.

## 8. A conversation

What the client keeps for one conversation: the cards, the mirror, the evidence used so far with its
sources, and the list of pods left out.

One turn:

1. Turn the message into a question that stands alone, from the turns before it. This is the usual
   first step in conversational search ([Mo et al. 2024](https://arxiv.org/abs/2410.15576)).
2. Decide what is needed: nothing new (the evidence so far is enough), the mirror, some remote pods, or
   all. Questions with "all", "none" or "how many" need all pods that the cards cannot safely rule out.
3. Search the mirror. Ask the remote pods at the same time, with a deadline.
4. Merge, collect the evidence, run the exact query, reason if needed.
5. Ask again for the cited resources (§4.1).
6. Write the answer, with a source for each statement (pod and resource) and one line on coverage, such
   as "94 of 100 pods answered, 4 refused, 2 did not answer in time".
7. If a late pod changes the answer, say so in the next turn.

### 8.1 Time and failures

If a pod takes longer than a second for one request in a hundred, then 63 % of the questions that go to
100 pods wait longer than a second ([Dean and Barroso 2013](https://doi.org/10.1145/2408776.2408794)).
Data centres send a second request to a copy. A pod usually has no copy. What remains is a deadline, a good
first answer from what has arrived, and the coverage report. A `503` with `Retry-After` is repeated
once if the deadline allows it. A pod that failed several times in a row is asked last.

This changes a contract in `sparq-fedclient`: today one error ends the query. That stays the default for
callers who need all sources. The new mode returns the rows together with the report. An aggregate, `MINUS`
or `NOT EXISTS` over an incomplete set of sources can be wrong instead of short. In that mode such a query
returns no value and says why. Values that `OPTIONAL` left empty are marked, since they may be missing
instead of absent.

### 8.2 Staying up to date

- Notifications of the pod name the changed resource. The client then replaces the triples, text
  entries and vectors of that resource only. Pods without notifications are copied again when a
  conversation starts.
- `TextIndex::apply_delta` ignores deletions on purpose, so counts keep including deleted text until
  a rebuild. For a mirror with changing rights that is not enough. Segments per resource (§4.2) solve
  it in both places.
- Vectors are computed once per changed resource. If the pod provides vectors of a known
  provenance, the client can take them. A vector file from someone else is opened only with
  an authentication check, as `sparq-vectors` demands.

### 8.3 Cost

The costs are: vectors per changed resource, two or three model calls per turn, and up to one request per
remote pod and round. A local model avoids both the price and the disclosure to a third party. Whoever
runs the client chooses, and the client shows which of the two it uses.

### 8.4 The first version

`sparq-pod-chat` answers from the mirror alone. It has two models, which can be the same:

- The **planner** gets the questions, its earlier plans, and the names of classes and properties with the
  number of pods that use them. It writes up to eight steps, each a search or a SPARQL query.
- The **writer** gets the questions and numbered lines of evidence, which are solutions of a query or
  what a resource says about a hit. It writes one sentence per line with the numbers behind it. The
  program drops a sentence that names no line, and one with an address that is not in its lines.

**Earlier results by reference.** Rule 5 of §6.2 raises a question: how can the planner build on
an earlier result that it may not see? It writes the name of the step, `VALUES ?x { <step:3> }`, and the
program puts that step into the query. So "who wrote that?" needs no value in a prompt. Since the
step runs again, a right that has ended counts at once, and the conversation stores questions and
plans only. A result can change between two turns for the same reason.

**What this does not prevent.**

- A pod chooses the names of its own classes and properties, so an instruction can hide in a name.
  Names over a certain length are left out, and those that most pods use come first. An instruction
  that still arrives can lead to a poor plan. It cannot send data anywhere, since a plan only reads
  the mirror.
- The writer can follow an instruction in the evidence and write something wrong with a valid
  number behind it. The reader sees the line next to the sentence. The program does not check that
  the line supports it.
- The writer's model learns the evidence. Only a local model avoids that.

**Not built yet:** remote pods in a turn, so no value ever needs permission; saying in the next turn that a
late pod changed an answer; removing evidence that is not needed (§5.4); a tool in `sparq-mcp`; and any
run with a live model. How good the plans and the sentences of a model are is therefore unknown.

## 9. How to assess it

No public test set fits. SolidBench has pods but neither access rules nor questions in words. FedShop
([Dang et al. 2023](https://doi.org/10.1007/978-3-031-47243-5_16), not read in full) tests federations
of many endpoints with SPARQL only. FeB4RAG has questions and sources but no graphs and no access rules.
`sparq-acbench` has access rules with a known correct result, for one store.

**Test bed.** 100 small pods in one process, generated from a seed: persons, contacts, events, documents
and messages in the style of SolidBench, access rules in the style of `sparq-acbench`, and several
readers. Delays, refusals and failures are injected. The merged authorised view gives the reference.

**Questions**, each with its correct answer from a SPARQL query over the reference: a fact in one pod; a join
of two pods; a count over all pods; a "who has not"; two pods that disagree; a follow-up that needs
nothing new; one that needs other pods; one whose answer the reader may not see; one with an instruction
planted in the data.

| Level | What | How |
| --- | --- | --- |
| Must hold in each run | Properties A to E of §3 | Tests that fail on one violation |
| Retrieval | Share of the reference's top `k` that was found, share of relevant pods asked, requests, bytes, time to the first and the last result | Against the reference |
| Answers | Correct rows (answer-set F1 as in `sparq-nlq`), statements with a supporting source and sources that support a statement, correct refusals under partial coverage, length | Recorded model replies. [ALCE](https://doi.org/10.18653/v1/2023.emnlp-main.398) (not read in full) defines the measures for citations. |
| Comparison | One merged index as upper bound, link traversal, asking all pods, an assistant that uses one pod at a time through `sparq-mcp` | Same questions |

Runs with a live model cost money and need the maintainer's consent each time. Everything else, including
tests with recorded replies, runs without one.

### 9.1 What the measurements decided

The example `measure` of `sparq-pod-mirror` prints the tables behind this section:

```sh
cargo run --release -p sparq-pod-mirror --example measure -- pods 100 0,100,600,2500
cargo run --release -p sparq-pod-mirror --example measure -- vectors 384,1024 10000,100000,1000000
```

It asks the questions of the test bed over 100 pods whose views get larger, once from the copy and once
from the pods, and counts requests, bytes and waiting time. The results are in the pull request
that added it. The pods run on the same machine as the client, their texts are made of random
words, and nobody else uses them. So the counts carry over to other machines, and the times only
as a comparison.

**Copy or ask?**

- **Once the copy is there, each question waits less.** Confirming an answer takes one round of
  requests, to the pods that it cites. Asking takes one round for each pattern that joins with
  others, to all pods.
- **For questions with a rare constant, the copy hardly ever pays back in bytes.** What such an
  answer moves doesn't depend on the size of the pods, and the size of the copy does. With a few
  hundred triples in each pod it takes hundreds of questions.
- **For a search in texts it pays back after one or two dozen questions, for pods of any size.** Here both
  grow with the pods. The pods look for the word themselves, but the client joins the hits with the
  rest of the question, so it reads for example the author of every text. If the reader lets
  values go to the pods (§6.2, rule 2), asking needs about as many bytes as the copy.
- The copy also tells the pods the least (§6.1), and it is the only way to search by
  meaning until step 8.

So the limit is not where the copy stops saving bytes. It is how long the reader waits for it at the
start of a conversation, and that grows with the number of triples alone. **A pod is copied if the
reader's view has at most 10,000 triples.** That is about four times the average pod of SolidBench
(§4.1). If all 100 pods are that large, the copy still fits into the memory of a small computer, but
it takes a while on a home connection. With vectors it needs several times that memory.
`Mirror::with_max_triples` sets the limit. It has no default as long as nothing asks the larger pods
instead, because they would only be missing.

The answers to the copying queries repeat the same names in every row. Compressed, they take a small
fraction of the bytes, though real texts save less than those of the test bed. That would help more
than any other limit ([#8397](https://github.com/sparq-org/sparq/issues/8397)).

**How to ask 100 pods.** Two defaults of `sparq-fedclient` are made for a few large sources
([#8396](https://github.com/sparq-org/sparq/issues/8396)):

- `StreamOptions::workers`: with fewer workers than pods, the pods wait for each other. 100 workers
  are right for 100 pods, since each of them spends its time waiting.
- Probes before the query (`Federation::probing`) take up to two more rounds, and more requests than
  they save, because most of these pods have an answer to most patterns. A card (§5.1) that the
  client has already gives the same knowledge without a request.

**Exact or approximate search by meaning?** Exact. The time of an exact search grows in proportion to the
number of vectors. If one triple in four is a text, 100 pods at the limit above have 250,000 vectors,
and a search through them on one processor core takes about as long as the round of requests that
confirms the hits. An approximate index would have to be repaired whenever rights end, would miss hits, and would
save less than that round. The same holds for one pod in step 8. `VectorIndex` stays the choice for a
million vectors and more. How long a model takes to turn the texts into vectors was not measured. It
is likely the larger cost.

**Routing by similarity?** Not now. The generated pods look alike, so they can't show whether a router
finds the right ones. They do show that there is little to gain with 100 pods: all are asked at the
same time, and a pod without hits returns a short answer. A router would save requests but hardly
any waiting time, and it can miss a pod. That may change with thousands of pods.

## 10. Plan

Each step is a future issue. The order puts first what others depend on and what needs no change to the
Solid server. Work in `sparq-fedclient` is agreed with whoever extends that crate at the time.

| Step | Content | Where | Done when |
| --- | --- | --- | --- |
| 1. Signed-in sources | A transport that signs in, with credentials per origin; tokens stay with their origin; the default graph of a Solid endpoint can be chosen | `sparq-fedclient` | A query over two private pods in process returns what the reader may read, and a redirect to another origin carries no token |
| 2. Coverage report | Optional mode that continues without failed sources and says which; deadline; no value for aggregates and negation if incomplete | `sparq-fedclient` | Each injected fault appears in the report; the default is unchanged |
| 3. Test bed | 100 generated pods, readers, reference, disclosure log | new test crate, using `sparq-acbench` | Properties A to D are checked for steps 1 and 2 |
| 4. Mirror | Load the views, keep them current per resource, ask again before citing, drop on refusal | new crate `sparq-pod-mirror` | Property E holds; local results equal the reference |
| 5. Comparable scores | Keyword search with given counts, counts per resource, exact deletion; merge function for keywords and vectors that refuses unequal provenance | `sparq-text`, `sparq-vectors` | Merged ranking equals the ranking of one index on random splits |
| 6. Conversation | Turn loop over named graphs, planning without pod text, permission for values, citations with pod and resource | new crate `sparq-pod-chat`, then `sparq-mcp` | Recorded replies pass the question set, including the planted instruction |
| 7. Inference | Collect schemas, accept axioms by authority, rewrite queries; bounded rounds for `sameAs` later | mirror crate (§7.4) | §7.1 is a property test; results equal the closure of the reference |
| 8. Search in the pod | Segments per resource, text and vector search over the caller's view, entry in the service description | `sparq-lws-core` | Adding an unreadable resource changes no byte of any answer |
| 9. Measure and decide | Routing by similarity, approximate search, thresholds for mirror or remote (§9.1) | example `measure` of `sparq-pod-mirror` | A decision with numbers for each |

Steps 1 to 3 are enough to answer questions in SPARQL across private pods with an honest report. Step 4
with today's text and vector search gives a first conversation on one machine. Step 8 waits until the
server's access-control changes are merged.

## 11. Decisions taken, and what stays open

Taken as defaults, easy to change:

- Mirror for views up to 10,000 triples, remote for the rest (§9.1).
- No values between pods without permission.
- Best score per item across pods, no adding up.
- Incomplete coverage never yields a count, an "all" or a "none".
- Exact vector search. No approximate index in the mirror (§9.1).
- Every pod is asked at the same time, and no question is routed by similarity (§9.1).

Open:

- **A standard search service for pods.** LWS has a type search service, and a text or vector search
  could follow the same form: a filter in, a page of resources out, only over what the caller may read. Whether
  to propose it to the working group is the maintainer's choice, after step 8 shows that it works.
- **Terms for copies.** Solid has no agreed way to say "read, but do not keep". ODRL can express it, and
  `sparq-policy` evaluates ODRL. A shared profile is missing.
- **Counts over many pods as a leak.** A reader who may see each single value may see their sum. But if
  answers go to third parties, combined statistics can reveal more than single resources.
- **Compressed answers.** They would make the copy much shorter (§9.1). Neither the pod nor
  `sparq-fedclient` supports them yet ([#8397](https://github.com/sparq-org/sparq/issues/8397)).
- **Real data.** Generated pods look alike. How well cards separate real pods is unknown until someone
  measures it with consent.

## 12. References

"(not read in full)" marks works of which only the abstract or record was read.

- Büttcher, Clarke. A Security Model for Full-Text File System Search in Multi-User Environments. FAST 2005. <https://www.usenix.org/legacy/events/fast05/tech/full_papers/buettcher/buettcher_html/index.html>
- Cao, Wang. Efficient Top-K Query Calculation in Distributed Networks. PODC 2004. <https://doi.org/10.1145/1011767.1011798> (not read in full)
- Cormack, Clarke, Büttcher. Reciprocal Rank Fusion Outperforms Condorcet and Individual Rank Learning Methods. SIGIR 2009. <https://doi.org/10.1145/1571941.1572114> (not read in full)
- Dang et al. FedShop: A Benchmark for Testing the Scalability of SPARQL Federation Engines. ISWC 2023. <https://doi.org/10.1007/978-3-031-47243-5_16> (not read in full)
- Dean, Barroso. The Tail at Scale. Communications of the ACM, 2013. <https://doi.org/10.1145/2408776.2408794>
- Debenedetti et al. Defeating Prompt Injections by Design (CaMeL). 2025. <https://arxiv.org/abs/2503.18813>
- Dhasade et al. Efficient Federated Search for Retrieval-Augmented Generation using Lightweight Routing (RAGRoute). DAIS 2026. <https://arxiv.org/abs/2502.19280>
- Fagin, Lotem, Naor. Optimal Aggregation Algorithms for Middleware. Journal of Computer and System Sciences, 2003. <https://doi.org/10.1016/S0022-0000%2803%2900026-6> (not read in full)
- Frohn, Hölken, Pomp. Preserving Data Sovereignty in Federated Chatbot Architectures Using Solid. 3rd Solid Symposium Poster Session, 2026. <https://arxiv.org/abs/2612.22184>
- Gao et al. Enabling Large Language Models to Generate Text with Citations (ALCE). EMNLP 2023. <https://doi.org/10.18653/v1/2023.emnlp-main.398> (not read in full)
- Greshake et al. Not What You've Signed Up For: Compromising Real-World LLM-Integrated Applications with Indirect Prompt Injection. AISec 2023. <https://doi.org/10.1145/3605764.3623985> (not read in full)
- Han, Chakraborty, Mehrotra. Don't Stir the Pot! Authorized Vector Data Retrieval via Access-Aware Indexing (Veda). 2026. <https://arxiv.org/abs/2605.01342> (not read in full)
- Hanski, Taelman, Verborgh. Observations on Bloom Filters for Traversal-Based Query Execution over Solid Pods. ESWC 2024 satellite events, published 2025. <https://doi.org/10.1007/978-3-031-78952-6_32> (not read in full)
- Henzinger et al. Private Web Search with Tiptoe. SOSP 2023. <https://doi.org/10.1145/3600006.3613134> (not read in full)
- Hogan, Harth, Polleres. Scalable Authoritative OWL Reasoning on a Billion Triples. 2008. <https://researchrepository.universityofgalway.ie/server/api/core/bitstreams/fb3e6111-a52d-4d47-a592-e0d9feeaa8e2/content>
- Mo et al. A Survey of Conversational Search. 2024. <https://arxiv.org/abs/2410.15576>
- Morris et al. Text Embeddings Reveal (Almost) As Much As Text. EMNLP 2023. <https://doi.org/10.18653/v1/2023.emnlp-main.765> (not read in full)
- Ragab et al. ESPRESSO: A Framework to Empower Search on the Decentralized Web. Data Science and Engineering, 2024. <https://doi.org/10.1007/s41019-024-00263-w>
- Ragab et al. Implementation and Privacy Guarantees for Scalable Keyword Search on SOLID-based Decentralized Data with Granular Visibility Constraints. 2026. <https://arxiv.org/abs/2604.22100>
- Shokouhi, Si. Federated Search. Foundations and Trends in Information Retrieval, 2011. <https://doi.org/10.1561/1500000010>
- Solid Community Group. Type Indexes, editor's draft, 2023. <https://solid.github.io/type-indexes>
- Taelman, Steyskal, Kirrane. Towards Querying in Decentralized Environments with Privacy-Preserving Aggregation. 2020. <https://arxiv.org/abs/2008.06265> <!-- privacy-claims-allow: the title of a cited paper, no claim about sparq -->
- Taelman, Verborgh. Link Traversal Query Processing Over Decentralized Environments with Structural Assumptions. ISWC 2023. <https://doi.org/10.1007/978-3-031-47240-4_1>
- Urbani et al. Scalable Distributed Reasoning Using MapReduce. ISWC 2009. <https://doi.org/10.1007/978-3-642-04930-9_40>
- Wang et al. FeB4RAG: Evaluating Federated Search in the Context of Retrieval Augmented Generation. SIGIR 2024. <https://doi.org/10.1145/3626772.3657853>
- Weaver, Hendler. Parallel Materialization of the Finite RDFS Closure for Hundreds of Millions of Triples. ISWC 2009. <https://doi.org/10.1007/978-3-642-04930-9_43> (not read in full)
- Zhong et al. HoneyBee: Efficient Role-based Access Control for Vector Databases via Dynamic Partitioning. Proceedings of the ACM on Management of Data, 2026. <https://doi.org/10.1145/3786625>

Two more were looked at and shaped the plan without being cited above: SPARQL-LLM
(Smeros et al. 2026, <https://doi.org/10.1145/3847195>, not read in full), which writes federated
queries from the metadata of endpoints, and FedUP (Aimonier-Davat et al. 2024,
<https://doi.org/10.1145/3589334.3645704>, not read in full).

Coverage: Except the paper by Frohn et al., the works not marked above were read as an automatic
account of their full text, so check an exact number against the paper before using it again. For Shokouhi
and Si the part on merging methods was cut off, so only their explanation of the problem is used here.
