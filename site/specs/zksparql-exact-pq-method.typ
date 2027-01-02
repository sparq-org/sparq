

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Post-Quantum Exact Proof Method for SPARQL Query Answers")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

#let requirement(base, id) = context {
  if target() == "html" {
    let class = if base == "" { "req-ref" } else { "main-ref" }
    html.elem("a", attrs: (class: class, href: base + "#req-" + lower(id)))[#id]
  } else { text(id) }
}

#let rref = requirement.with("")
#let exact = requirement.with("../zksparql-exact-method/")
#let col = requirement.with("../zk-columnar-credentials/")
#let mreq = requirement.with("../zksparql-answers/")
#let enc = requirement.with("../zk-term-encodings/")

#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}

#let iri(s) = context {
  if target() == "html" { raw(s) } else { s.split(":").map(raw).join([#raw(":")#sym.zws]) }
}

#spec-head() <sec-pqx-title>

#intro-section("abstract", "Abstract")[
  One transparent argument proves the requested checks and the exact ASK, SELECT or CONSTRUCT answer over selected whole columnar credentials. Issuers sign registry roots with ML-DSA-44, and the argument shows that each selected credential lies under a listed root.
] <sec-pqx-abstract>

#sotd() <sec-pqx-status>


This research prototype has no external audit. All choices are PROVISIONAL. #cite("ENGINE") implements the method. Pinned source revisions define the constraint matrices, the WHIR protocol and one rounding rule (#rref("PQX-15"), #rref("PQX-21"), #rref("PQX-22")).

= Introduction <sec-pqx-intro>

This method changes the exact method #cite("ZKSPARQL-EXACT-METHOD") (EXACT) and the columnar suite #cite("ZK-COLUMNAR-CREDENTIALS") (COL). Issuers sign with ML-DSA-44 #cite("FIPS204"), the issuer key in a request carries a signed #dfn[registry] root, and commitments and holder keys are hashes.

Notation follows #exact("EXACT-4") and #cite("ZKSPARQL-ANSWERS") (Answers). In addition, `le(x)` and `word(x)` denote a field element in 32 little-endian and big-endian bytes, `le32` and `le64` little-endian unsigned integers and `u(b)` multibase `u` followed by the unpadded base64url form of the bytes b. Eight-character labels such as `REGMSG01` are the domain labels of #enc("ENC-11"). `node(a,b,c,d)=pi(a,b,c,d)[0]+a` takes the first element of the permutation `pi` of #enc("ENC-9"). `chain(w₀,…,w_{k−1})` is `node(w₀,w₁,w₂,w₃)` for the first four words, followed by `node(previous,next three words)`, with zeros filling the last node.

== Conformance <sec-pqx-conformance>

#rid("PQX-1") Issuers (I), Holders (H) and Verifiers (V) MUST meet the requirements that Appendix C assigns to them. Every requirement of EXACT and COL applies to this method and suite except as Table 1 states. The named rule takes the place of a *replaced* requirement and of the parts of an *amended* requirement that it restates. Capitalized keywords follow BCP 14 (#cite("RFC2119"), #cite("RFC8174")). Each identifier governs the text, steps and tables up to the next identifier or heading. Conformance claims MUST name the items of #exact("EXACT-1").

== Differences <sec-pqx-differences>

*Table 1. Changed requirements*

#table(columns: (27%,1fr,auto,auto),
  table.header([EXACT or COL],[Subject here],[Effect],[Rule]),
  [#exact("EXACT-2")],[Method IRI, key type],[Amended],[#rref("PQX-10")],
  [#exact("EXACT-3")],[Verification key],[Amended],[#rref("PQX-11")],
  [#exact("EXACT-4")],[Limits, preflight],[Amended],[#rref("PQX-14")],
  [#exact("EXACT-5")],[Issuer keys],[Replaced],[#rref("PQX-12")],
  [#exact("EXACT-6")],[Trust lists],[Amended],[#rref("PQX-13")],
  [#exact("EXACT-7"), last row],[Agreed k],[Replaced],[#rref("PQX-25")],
  [#exact("EXACT-8")],[Key derivation, registry sizes],[Amended],[#rref("PQX-23")],
  [#exact("EXACT-12"), Artifact row],[Shape limits],[Amended],[#rref("PQX-14")],
  [#exact("EXACT-17")],[Proof bytes],[Replaced],[#rref("PQX-22")],
  [#exact("EXACT-18")–#exact("EXACT-20")],[Constraint system, verification key],[Replaced],[#rref("PQX-15")–#rref("PQX-17"), #rref("PQX-23"), #rref("PQX-30")],
  [#exact("EXACT-21")],[Import],[Replaced],[#rref("PQX-8")],
  [#exact("EXACT-24"), #exact("EXACT-25"), #exact("EXACT-50")],[Signature, times, scopes],[Amended],[#rref("PQX-24")],
  [#exact("EXACT-26")],[Holder secret],[Replaced],[#rref("PQX-24")],
  [#exact("EXACT-54"), #exact("EXACT-55")],[Signed status, pseudonyms],[Amended],[#rref("PQX-31")],
  [#exact("EXACT-28")],[Hash commitment],[Replaced],[#rref("PQX-25")],
  [#exact("EXACT-40")–#exact("EXACT-42")],[Statement, public inputs],[Amended],[#rref("PQX-26")],
  [#exact("EXACT-43")],[Prove],[Replaced],[#rref("PQX-27")],
  [#exact("EXACT-44"), #exact("EXACT-45")],[Verify, errors],[Amended],[#rref("PQX-28"), #rref("PQX-29")],
  [#col("COL-2"), #col("COL-3"), #col("COL-5")–#col("COL-7"), #col("COL-33"), #col("COL-34")],[Registry credential],[Replaced],[#rref("PQX-2")],
  [#col("COL-4")],[Check Shapes],[Amended],[#rref("PQX-2"), #rref("PQX-8")],
  [#col("COL-13") step 2, #col("COL-39")],[Holder key],[Amended],[#rref("PQX-9")],
  [#col("COL-11"), #col("COL-12"), #col("COL-15"), #col("COL-16"), #col("COL-32"), #col("COL-50"), #col("COL-51")],[Digests, message],[Amended],[#rref("PQX-3")],
  [#col("COL-17")],[Issuer signatures],[Replaced],[#rref("PQX-4"), #rref("PQX-7")],
  [#col("COL-21")–#col("COL-24")],[Issue, Import],[Replaced],[#rref("PQX-4"), #rref("PQX-8")],
  [#col("COL-25"), #col("COL-26"), #col("COL-35")],[Registry membership, page reads],[Replaced],[#rref("PQX-24")],
  [#col("COL-53")],[Directory and view reads],[Amended],[#rref("PQX-24")],
  [#col("COL-41")–#col("COL-47")],[Holder signature, revealed suites],[Not applicable],[],
)

= Issuance suite <sec-pqx-suite>

== Registry credential <sec-pqx-credential>

#rid("PQX-2") The suite `mldsa44-registry-columns-v1` belongs to the profile `vcq:Columns`. It supports every schema of COL Table 3. I/H MUST represent a #dfn[registry credential] by these parts and no Data Integrity proof.

#table(columns: (26%,1fr),
  table.header([Part],[Value]),
  [`document`],[Canonical default-graph N-Quads of the credential, which pass Check Shapes (#col("COL-4")) without `proof`],
  [`schema`],[Schema word],
  [`method`],[Verification method IRI of at most 256 bytes],
  [`rawKey`],[1,312-byte ML-DSA-44 public key],
  [`salt`],[32 secret bytes (#col("COL-18"))],
  [`created`, `expires`],[Optional instants that satisfy #col("COL-5")],
  [`signature`],[2,420 bytes (#rref("PQX-4"))],
)

Issuer and wallet exchange these parts, registry states and paths through a local interface without a byte format in this version.

#rid("PQX-3") I/H MUST compute the signed message as follows.

+ Run Projection (COL §3.3) with #rref("PQX-9") for the holder key and this suite's identifier as `suite`. The header digest starts with `LINKHDR1` in place of `EXACTHD1`. The type, identity, graph and residual digests keep their COL prefixes. The date column (#col("COL-12")) holds `2²⁷−1` in place of zero at each position below the capacity without a date, and #col("COL-48") skips these positions.
+ Split `SHA("REGKEY01"‖frame(suite)‖frame(rawKey))` into the #dfn[key halves] `(k_hi,k_lo)`. The #dfn[key word] is `kw=P(REGKEYW1,I_hi,I_lo,k_hi,k_lo)` with the #col("COL-15") identity halves of issuer and `method`.
+ Compute `m=P(REGMSG01·2⁶⁴+schema, type_hi, type_lo, kw, time word, tree root, P(graph_hi,graph_lo), h, status digest)` with the time word and tree root below, the #col("COL-15") digests, the holder word h (#rref("PQX-9")) or 0, and the #col("COL-14") status digest. `REGMSG01` also replaces `EXACTMS5` wherever EXACT or #col("COL-32") names the message label.

*Time word.* The #dfn[narrow code] of a #col("COL-13") time code is 0 for 0, else `min(max(t,−2⁴⁸),2⁴⁸−1)+2⁴⁸+1` for its instant t in milliseconds since 1970. In narrow codes, `start` is `validFrom`, else `created`, else `2⁴⁹+1`, `end` is the least of `validUntil` and `expires−1` among those present, else `2⁴⁹+1`, and c is `created`. The time word is `start+end·2⁵¹+c·2¹⁰²`. I MUST NOT issue a credential with a narrow code of 1 or 2⁴⁹.

*Credential tree.* It is a complete 4-ary tree of nodes over 16 leaves, or 64 if more than 16 are used.

#table(columns: (16%,1fr),
  table.header([Leaf],[Value]),
  [0],[Root of page 0],
  [1],[`P(salt_hi,salt_lo,header_hi,header_lo,n)`],
  [2],[Date digest (#col("COL-12"))],
  [3],[Subject date (#col("COL-48"))],
  [i+3],[Root i≥1 of the list `root_1,…,root_10,extra` of #col("COL-16")],
  [Others],[0],
)

A page of capacity c has as root the chain of its #dfn[page words]: `⌈c/36⌉` words of kinds, word j holding `Σᵢ kinds(row 36j+i)·128ⁱ` for `i<36`, then `id(s),id(o),V(o)` of each #col("COL-10") row, followed on page 0 by its `id(p)`, then the #col("COL-49") subject and quantity keys. `kinds` is 0 for an all-zero row, else `2F(s)−1+4F(o)` for `F(o)<16` and `2F(s)+63` otherwise. A name view (#col("COL-51")) has the root `chain(data)`, a directory leaf (#col("COL-50")) lists rows as `id(s),id(o),kinds,V(o),id(p)`, and references keep #col("COL-52").

I MUST compute pages, keys and views from `document` and sign identity, kind and value of one term in each cell. Joins and NOT EXISTS compare identities, while computed terms such as `STR(?n)` follow the value of the cell.

#rid("PQX-4") I MUST sign the 64 bytes `SHA(suite)‖word(m)` with ML-DSA-44 (`ML-DSA.Sign`, hedged or deterministic, empty context string) and give all parts of the registry credential to H alone. I MUST draw a new salt if m is zero or equals a leaf of the registry.

== Registry <sec-pqx-registry>

#rid("PQX-5") A registry belongs to one `rawKey`, one `method` and one `schema`. Its tree MUST be a 4-ary tree with 10 levels above the leaves and the messages m as its first leaves in issuance order.

#table(columns: (26%,1fr),
  table.header([Value],[Rule]),
  [Leaf i],[m of credential i, nonzero and distinct, for `0≤i<size`],
  [Empty subtree],[`e₀=0` and `e_{j+1}=node(e_j,e_j,e_j,e_j)` replace missing children at level j],
  [Parent],[`node(c₀,c₁,c₂,c₃)` of its children in order],
  [Path],[Three siblings for each level j from the leaves upwards. At level j the running value is child `⌊i/4^j⌋ mod 4`, and the siblings fill the other places in order.],
  [`size`],[1 to 2²⁰],
)

A #dfn[registry state] consists of `epoch`, `size`, `root` and `signature`.

#rid("PQX-6") I MUST only append leaves. Of two states of one registry, the state with the larger `epoch` MUST contain all leaves of the other in the same positions. I MUST sign at most one state per `epoch`, with `0≤epoch<2⁵³`. For each published state I MUST make the state and the index and path of each credential, or all leaves, available to the holders. I SHOULD publish a state only after appending the credentials of many holders, and at regular times.

#rid("PQX-7") I MUST sign each state with `rawKey` by `ML-DSA.Sign` with an empty context string over this 32-byte digest.

```
SHA("REGROOT1" ‖ frame(suite) ‖ frame(method) ‖ u64(schema)
    ‖ u64(epoch) ‖ u32(size) ‖ word(root))
```

Length and `SHA(suite)` separate the messages signed under one key.

== Import <sec-pqx-import>

#rid("PQX-8") H MUST run Import before it uses a registry credential. It takes the place of Answers Obtain (#msec("sec-profile-columns")) and has as inputs the registry credential, a registry state, the index i, the path and `keyFor`.

+ Require `rawKey=keyFor(method)` with 1,312 bytes. Require `document` to pass Check Shapes (#col("COL-4")) without `proof` and to equal its own canonical form under the #col("COL-20") limits.
+ Recompute m by #rref("PQX-3") and verify `signature` over the #rref("PQX-4") bytes.
+ Verify the signature of the state (#rref("PQX-7")) under the `method`, `schema` and `rawKey` of the credential.
+ Require `i<size` and require the path to lead from m to `root`.
+ Return the quads of `document`, the instants, `whole` coverage and an issuer record with the suite identifier, `word(m)` as `signedMessage` and `signature` as `signatureValue`.

Any failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`. H MUST repeat steps 3 and 4 with the current path for each state that a request lists.

== Holder key <sec-pqx-holder>

#rid("PQX-9") I/H MUST use as holder key of this suite the #dfn[holder word] `h=P(REGHOLD1,s)` for a secret field element s.

#table(columns: (26%,1fr),
  table.header([Item],[Rule]),
  [Secret],[`s=int_le(SHA("REGHSEC1"‖seed)‖SHA("REGHSEC2"‖seed)) mod r` for 32 fresh secret random bytes `seed`. `int_le` reads the 64 bytes as a little-endian integer.],
  [Encoding],[`sec:publicKeyMultibase` holds `f`, then `8580c001` (the unsigned varint of the private-use multicodec code 0x300005), then `word(h)`, all in lowercase hexadecimal, 73 characters in total.],
  [Validity],[`0<h<r` and exact re-encoding],
)

Under this suite #col("COL-13") step 2 and #col("COL-39") admit only this encoding. Other suites refuse it. H MUST NOT derive s or `seed` from a key of another algorithm or use s in one.

= Data model <sec-pqx-data>

== Method declaration <sec-pqx-declaration>

#rid("PQX-10") The method IRI is #iri("urn:sparq:vcq:method:exact-whir:v1"). ResultKind, reuse mode and admission of `parameters.inProofHash` MUST follow #exact("EXACT-2"). The proof is a noninteractive argument over the scalar field of BN254. It MUST accept credentials of #rref("PQX-2") only and declares the key type `RegistryIssuerKey` (#mreq("VCQ-REQ-10")).

== Proof method entry <sec-pqx-entry>

#rid("PQX-11") The entry MUST carry the method IRI, the `parameters` of #exact("EXACT-3") with the profile `algebra-bn254-v16` and as `verificationKey` the 32-byte key digest of #rref("PQX-17") for the shape of the request. The method IRI distinguishes the relations. Q can need `few-rows` (#exact("EXACT-53")) under one of the two methods alone, because their artifacts differ in size.

== Issuer keys in requests <sec-pqx-keys>

#rid("PQX-12") Both parties MUST accept only `IssuerKeys` and `TrustListReference` (Answers Table 2). Under `IssuerKeys`, each requirement MUST name the profile `Columns` and one key object. The request MUST have `cryptosuite` equal to `["mldsa44-registry-columns-v1"]`.

#table(columns: (30%,1fr),
  table.header([Key member],[Value]),
  [`type`],[`RegistryIssuerKey`],
  [`id`],[`method`, an absolute IRI that differs in every row],
  [`controller`],[The issuer of the requirement, an absolute IRI of at most 256 bytes],
  [`publicKeyMultibase`],[`u(rawKey)`],
  [`registryRoot`],[`u(word(root))`],
  [`registryEpoch`, `registrySize`],[`epoch`, `size` within the ranges of #rref("PQX-5") and #rref("PQX-6")],
  [`registrySignature`],[`u(signature)` of the state],
)

Both parties MUST resolve 1–16 rows in stored order and check for each the canonical root, the ML-DSA-44 key encoding and the state signature (#rref("PQX-7")) with the entry's `columnSchema` as `schema`. V SHOULD list the most recent state that it can obtain from the issuer.

#rid("PQX-13") Under `TrustListReference`, #exact("EXACT-6") applies with #rref("PQX-12") in place of #exact("EXACT-5"), a limit of 131,072 bytes and rows of eight strings.

```
[suite, issuer, method, publicKeyMultibase, epoch, size,
 registryRoot, registrySignature]
```

`epoch` and `size` are decimal integers without leading zeros. The other values are those of #rref("PQX-12"). The schema word is `LICENCE3`.

== Limits <sec-pqx-limits>

#rid("PQX-14") Both parties MUST apply these limits.

#table(columns: (30%,1fr),
  table.header([Input],[Limit]),
  [QR],[131,072 bytes overall. Canonicalization of QR accepts 524,288 bytes each way and 320 quads. #exact("EXACT-4") otherwise applies.],
  [Constraint system (#rref("PQX-15"))],[The artifact of #exact("EXACT-18") for these matrices with ℓ inputs is at most 128 MiB: `479+queryBytes+160v+64·2^k≤2²⁷`, with queryBytes from the header of the shape and 2^k the least power of two not below n+ℓ+1.],
  [Proof (#rref("PQX-22"))],[327,680 bytes],
  [`maxPresentationBytes`],[The preflight counts a `proofValue` that encodes 327,680 bytes (436,908 characters with the prefix `u`), or 327,712 bytes (436,951 characters) with `pseudonym`, and a 32-byte commitment.],
)

= Proof system <sec-pqx-proof>

The argument is a zero-knowledge sumcheck for the rows of a compiled constraint system after Spartan #cite("SPARTAN") with one hiding WHIR #cite("WHIR") commitment to the assignment. Table 4 and Appendix A hold all values that depend on the revision of #cite("ENGINE").

== Constraint system <sec-pqx-constraints>

#rid("PQX-15") Both parties MUST compile the relation of #rref("PQX-24") for the shape of the request (#exact("EXACT-16")) into the matrices A, B and C that `pq_template` of #cite("ENGINE") defines, with n rows and v columns. Column 0 holds the constant 1, columns 1 to ℓ the public inputs `u₁,…,u_ℓ` (#rref("PQX-26")) and the others the private assignment. A row holds if `ab=c`.

== Compiled system <sec-pqx-compiled>

#rid("PQX-30") Both parties MUST rewrite the rows of #rref("PQX-15") into rows of the form

```
ab − c + d⁵ + q(e) = 0    with q(e) = e(e−1)(e−2)(e−3).
```

Matrices A to E hold the coefficients of the linear forms a to e. Initially `d=e=0`. Forms are kept with equal columns merged, zero terms dropped and columns sorted.

A #dfn[private] column is any remaining column except 0 to ℓ and those that G creates. An #dfn[entry] of a column is its nonzero coefficient in one matrix of one remaining row. Every removed row is appended in its current form to the list of #dfn[side rows]. A #dfn[boolean row] of column t≠0 has no other columns than 0 and t, `d=e=0` and `ab−c=θ(t²−t)` as polynomials for a constant θ≠0. Rows i and i+1 form a #dfn[zero test] of (m,t) for private columns m≠t if both remain with `d=e=0`, row i has `b=μm` with μ≠0, `c=t` and a nonempty a without t, and row i+1 has the same a, `b=1−t` and `c=0`.

*Pass P* merges and then drops columns. Merging w into v replaces w in later uses by v or by the column that absorbed v.

+ Count the entries and visit the rows in ascending order, applying earlier merges to row i, and to row i+1 if rows i and i+1 form a zero test where m has one entry. If they still form one, of (m,t), and the first recorded zero test with a proportional a tests a column t′≠t after the merges, merge t into t′ and remove rows i, i+1 and columns m, t. Without such a test, record this one. Continue with row i+2.
+ Otherwise, if a and b are nonempty, let c′ be the c, after the merges, of the first earlier row that reached this step with the same a and b as visited. If c′=c, remove row i. If `c′=ψv` and `c=ψw` with w private, merge w into v and remove row i and column w.
+ Apply all merges. Count the entries again and stack all columns, column 0 on top. Pop each column t. For a private t, remove t and its remaining rows if they are none, one with t only in c, a zero test i, i+1 of (m,t) where t has two entries and m one (then also m), or only boolean rows of t. For each removed row decrement its counts and push its other columns, from a to e and by column.

*Pass F* counts the entries once, at its start. For each row i in ascending order it looks for rows j and k as in Table 2. The three rows differ and belong to no earlier match. If they exist, remove row i, then row j, and replace row k by the row `a=b=e=0`, `c=z/μ`, `d=p` with p from row i and `μ=στκκ′λ²/(νω²)`.

*Table 2. Rows that pass F matches*

#table(columns: (16%,1fr),
  table.header([Row],[Form with `d=e=0`]),
  [i],[`a=p`, `b=λp`, `c=ωx`],
  [j],[`a=κx`, `b=κ′x`, `c=νy`],
  [k],[One of a and b is `σy`, the other `τp`, and `c=z`.],
  [Conditions],[p is a nonzero linear form and z any linear form. The Greek letters are nonzero constants. The private columns x and y are distinct and have no other entries.],
)

*Pass L* visits the rows in ascending order. A row #dfn[qualifies] if `d=e=0` and a or b is a constant (no column but 0). Let `l=a₀b−c` if a is the constant a₀, otherwise `l=b₀a−c` for b=b₀. Candidates are the private columns of l without a boolean row at the start of the pass and with at most 4 entries in other rows. Let t be the candidate with the fewest such entries, the lowest on a tie. If t exists, with coefficient ψ in l, remove the row and substitute `t−l/ψ` for t in all other remaining rows. Side rows do not change.

*Pass G* works on the private columns that have a boolean row at its start. The #dfn[uses] of such a column are its entries outside its boolean rows. Column s is a #dfn[partner] of column t if t has uses and s has uses at exactly the same places with twice the coefficients.

+ Visit the columns that are no partner of any column in ascending order, and then all columns in ascending order. If the visited column t is unpaired and has an unpaired partner, pair t with the lowest such partner s. Then visit the lowest unpaired partner of s in the same way, and so on.
+ Pair the columns without uses two by two in ascending order.
+ For each pair (t,s) in the order of formation create a column ε for `t+2s`. At each use of t replace the terms of t and s by ε with the coefficient of t. Remove the boolean rows of t and then those of s, each in ascending order. Append a row with `e=ε` and `a=b=c=d=0`.

*Table 3. Quantities of a system with n′ rows and v′ columns*

#table(columns: (16%,1fr),
  table.header([Symbol],[Value]),
  [`η_D`, `η_E`],[1 if pass F matched rows, 1 if pass G formed a pair, otherwise 0],
  [δ],[6 if `η_D+η_E>0`, otherwise 3],
  [f],[`3+η_D+η_E`, the number of matrices in use],
  [g],[f, plus 1 if δ=6, the number of masks],
  [`m₀`],[`max(1,⌈log₂(n′+3)⌉)`, with 4 in place of 3 if δ=6, the number of sumcheck rounds],
  [`M₁`],[`max(12,⌈log₂(v′+g+5+δm₀)⌉)`],
)

The candidates are, in this order, no pass, PF, PFG, PFL and PFLG. The #dfn[rank] of a candidate is `(M₁,δ,η_E,m₀,η_L)`, where `η_L` is 1 if pass L removed a column and otherwise 0. The #dfn[compiled system] is the first candidate with the lexicographically least rank. After passes P and F let `n_F` be the number of rows, `v_F` of columns, ℓ′ of qualifying rows and β of columns with a boolean row. PFL and PFLG are candidates only if ℓ′>0 and the rank for (`n_F−ℓ′`, `v_F−ℓ′`, `η_E=0`) or for (`n_F−ℓ′−β`, `v_F−ℓ′−⌊β/2⌋`, `η_E=1`), with `η_L=0` and negative sizes read as 0, is less than the least rank of the first three candidates.

Finally renumber the remaining rows and columns from 0 in ascending order, created columns last. The compiled system has a solution for the public inputs exactly when the system of #rref("PQX-15") has one #cite("ZKSPARQL-SECURITY").

#rid("PQX-16") Both parties MUST extend the compiled system and compute the #dfn[circuit hash].

+ Append the g mask columns `R_A`, `R_B`, `R_C`, then `R_D` if `η_D=1`, `R_E` if `η_E=1`, and W if δ=6.
+ Append the rows `(a,b,c)=(R_A,1,R_A)`, `(1,R_B,R_B)` and `(R_C,2,2R_C)` with `d=e=0`. If δ=6, append the row `a=b=0`, `c=W`, `d=R_D`, `e=R_E`, where a form without its column is zero.
+ Number the distinct coefficients from 0 in the order of their first occurrence. Read the rows of the compiled system in order, each from a to e and by column, then 1 and 2, then the side rows, each from a to c. The result is the coefficient table.
+ Compute SHA over the byte string below. `kept` lists the #rref("PQX-15") numbers of the remaining columns without the created ones. `list` of 32-bit integers is `le64(count)` followed by `le32` of each member.

```
"sparq-whir/circuit/v2" ‖ le64(v) ‖ le64(ℓ) ‖ le64(n) ‖ le64(n′) ‖ le64(v′)
‖ byte(η_D + 2η_E) ‖ le64(table length) ‖ le(table[0]) ‖ …
‖ matrix(A) ‖ … ‖ matrix(E)        (n′+g−f+3 rows, v′+g columns)
‖ matrix(a) ‖ matrix(b) ‖ matrix(c)   (side rows, v columns)
‖ list(kept) ‖ le64(number of pairs) ‖ le32(t) ‖ le32(s) of each pair
matrix = le64(rows) ‖ le64(columns) ‖ list(ptr) ‖ list(col) ‖ list(val)
```

`ptr` holds the start of each row in the list of entries followed by the number of entries, `col` the columns and `val` the coefficient numbers.

== Parameters and verification key <sec-pqx-params>

#rid("PQX-17") Both parties MUST derive the key digest from the parameters of Table 4, and refuse the shape if no permitted M exists. Any change to #rref("PQX-18")–#rref("PQX-22") requires a new `label`. A change of #rref("PQX-15"), #rref("PQX-16"), #rref("PQX-30") or the other rows of Table 4 changes the key digest and keeps the `label`.

*Table 4. Parameters of this revision*

#table(columns: (24%,1fr),
  table.header([Parameter],[Value]),
  [`label`],[ASCII string `sparq-whir/v1/gates-d5-e4/provekit-r1cs-1.2.1/`#sym.zws`provekit-whir-0.3.0`],
  [WHIR `Params`],[mode `ZeroKnowledge`, regime `Johnson`, bits 128, pow 0, hash BLAKE3, size `2^M`, rate 4, folds `[3,φ]` with φ=2 if `M₁=12` and otherwise φ=3, schedule `Adaptive(0.05)`],
  [`params`],[`le32(4)‖le64(3)‖le64(φ)‖le64(0x3fa999999999999a)‖0x02`],
  [M],[The least of `M₁,…,min(M₁+3,28)` for which `ProtocolConfig::<Identity<Fr>>::derive(Params)` of #cite("PROVEKIT-WHIR") succeeds. The result is the #dfn[WHIR configuration].],
)

Let cfg be the CBOR serialization of the WHIR configuration by #cite("PROVEKIT-WHIR") and N and Hmax the lengths of #rref("PQX-22"). The #dfn[key digest] is this SHA value, the verification key.

```
SHA("sparq-whir/key" ‖ 0x00 ‖ label ‖ circuit hash ‖ params ‖ le64(M) ‖ le64(m₀)
    ‖ le64(byte length of cfg) ‖ cfg ‖ le64(N) ‖ le64(Hmax))
```

The #dfn[protocol identifier] is SHA3-512 of a CBOR array of three items in preferred serialization (#cite("RFC8949") §4.1): `label` as a text string, the key digest as an array of 32 unsigned integers, and cfg itself as the third data item (`DomainSeparator::protocol` of #cite("PROVEKIT-WHIR")).

== Transcript <sec-pqx-transcript>

#rid("PQX-18") Both parties MUST derive every challenge from a sponge over SHA-256 with a 32-byte chaining value cv, initially zero. Let `D_x` be 63 zero bytes followed by the byte x. No run and no squeeze is empty.

#table(columns: (30%,1fr),
  table.header([Step],[Rule]),
  [Absorb],[Bytes absorbed without a squeeze between them form one run a.],
  [Squeeze after a run],[`cv←SHA(SHA(D₀‖cv‖a))`. The output is the prefix of `SHA(D₁‖cv‖u64(0))‖SHA(D₁‖cv‖u64(1))‖…`. Further squeezes continue this output.],
  [Absorb after n squeezed bytes],[`cv←SHA(D₂‖cv‖u64(n))`],
  [Prover field element],[Absorb `le(x)`. V refuses 32 bytes that encode an integer of r or more.],
  [Prover hash],[Absorb the 32 bytes.],
  [Draw a challenge],[Squeeze 64 bytes and reduce their little-endian integer modulo r.],
)

The argument starts as follows.

+ In a new sponge absorb `"irtf-cfrg-fiat-shamir/session-id"`, the protocol identifier and 32 zero bytes. Squeeze the 32-byte session identifier `sid`.
+ Let `ctx` be the ASCII bytes of the method IRI (34 bytes). Compute the instance value `I=SHA("sparq-whir/instance"‖0x00‖key digest‖le64(34)‖ctx‖le64(ℓ)‖le(u₁)‖…‖le(u_ℓ))`.
+ Continue in a new sponge that absorbs `sid‖le32(32)‖I`.

== Argument <sec-pqx-argument>

#rid("PQX-19") H MUST commit to the vector Z of `2^M` field elements, with these parts in order.

#table(columns: (30%,1fr),
  table.header([Positions],[Content]),
  [0 to v′−1],[1, `u₁,…,u_ℓ`, the other remaining columns, and t+2s for each pair],
  [v′ to v′+g−1],[Masks. If δ=6 the last is `W=R_D⁵+q(R_E)`, with 0 for an absent mask.],
  [v′+g to v′+g+δm₀],[g₀, then `g_{i,1},…,g_{i,δ}` for each i=1,…,m₀],
  [v′+g+δm₀+1 to v′+g+δm₀+4],[Salts],
  [Rest],[Zero],
)

The masks except W, the coefficients of `G(x)=g₀+Σᵢ Σₖ g_{i,k}xᵢᵏ` and the salts MUST be independent and uniform from a cryptographic random number generator and new for each proof, as MUST the randomness of the WHIR prover.

For points r and α let `eq(r,α)=∏(rᵢαᵢ+(1−rᵢ)(1−αᵢ))`. Row j corresponds to the bits of j, with the most significant bit as first coordinate.

#rid("PQX-20") V MUST run these steps and refuse the proof at the first failure. "Read" takes the next prover message, which the sponge absorbs. "Take" removes 32 bytes from the hints without absorbing them and decodes them as `le` of a field element below r.

+ Run `receive_commitment` of the WHIR configuration (#rref("PQX-21")). It reads the 32-byte root of the mask commitment, draws challenges until one is nonzero, and reads two field elements and the 32-byte root of the commitment to Z.
+ Draw `r₁,…,r_{m₀}`. Read σ. Draw ρ. Set `claim=ρσ`.
+ For i=1,…,m₀ read `h₀,h₂,h₃,…,h_δ`, set `h₁=claim−2h₀−h₂−…−h_δ`, draw `αᵢ` and set `claim=Σₖ hₖαᵢᵏ`.
+ Take γ. Read `z_A`, `z_B`, `z_C`, then `z_D` if `η_D=1` and `z_E` if `η_E=1`. Draw β and then x.
+ Run `verify` of the WHIR configuration on the commitment, the linear forms of Table 5 in order and their values.
+ Require `claim−ργ=(z_A z_B−z_C+z_D⁵+q(z_E))·eq(r,α)`, with 0 for an absent value.
+ Require that no prover message and no hint remains.

*Table 5. Linear forms on Z.* `str(t)` is `le64(byteLength(t))‖t` and `vec(…)` is `le64(count)` followed by `le` of each element. `M₀,…,M_{f−1}` are the matrices in use from A to E. P is the least power of two not below `max(2,ℓ+1)`.

#table(columns: (15%,1fr,17%,1.35fr),
  table.header([Form],[Coefficients],[Value],[Bytes for the sponge]),
  [Public],[`xⁱ` at position i for i=0,…,ℓ],[`1+Σᵢ xⁱuᵢ`],[`str("provekit/prefix-covector")` `‖le64(2^M)‖vec(1,x,…,x^ℓ)` with zeros up to P elements],
  [Rows],[Position `k<v′+g` has `Σⱼ eq(α,j)·` `Σᵢ βⁱMᵢ[j,k]`],[`z_A+βz_B+` `β²z_C+…`],[`str("sparq-whir/batched-alpha-row/v2")` `‖le64(2^M)‖circuit hash‖le64(0)` `‖le64(v′+g)` `‖vec(α₁,…,α_{m₀})` `‖vec(β)`],
  [Blinding],[1, then `αᵢ,αᵢ²,…,αᵢ^δ` for i=1,…,m₀, from position v′+g],[γ],[`str("provekit/offset-covector")` `‖le64(2^M)‖le64(v′+g)` `‖vec(1,α₁,…,α₁^δ,α₂,…)`],
)

H computes σ as the sum of G over `{0,1}^m₀`, γ as `G(α)` and `z_A` to `z_E` as `Σⱼ eq(α,j)` times row j of AZ to EZ. The round polynomials h are those of the sumcheck, first coordinate first, for `eq(r,y)·(ab−c+d⁵+q(e))(y)+ρG(y)`, where a to e are the vectors AZ to EZ, padded with zeros to `2^m₀` rows and extended multilinearly.

#rid("PQX-21") Both parties MUST implement the operations `derive`, `receive_commitment`, `verify` and the matching prover operations of `ProtocolConfig::<Identity<Fr>>` as #cite("PROVEKIT-WHIR") defines them, with the sponge of #rref("PQX-18"), Table 5 as encoding of the linear forms and BLAKE3 #cite("BLAKE3") as Merkle hash.

== Proof bytes <sec-pqx-bytes>

#rid("PQX-22") The proof MUST be the byte string below. `proof.proofValue` MUST be its multibase `u` form (#mreq("VCQ-DOC-8")), or with `pseudonym` that of `word(n)` (#rref("PQX-31")) followed by the proof.

```
u32(N) ‖ narg ‖ u32(L) ‖ hints ‖ zero bytes
```

`narg` holds the N bytes of all prover messages in order and `hints` the L bytes of all hints, γ first. V MUST require the exact N and total length `8+N+Hmax`, `L≤Hmax`, zero padding and complete consumption of both parts. If `L>Hmax`, H MUST start again with new randomness.

#table(columns: (24%,1fr),
  table.header([Length],[Value]),
  [N],[`32·(δm₀+f+R+10+Σsⱼ+Σoⱼ+F+K)`],
  [Hmax],[`32·(1+B+Σ tqc)`, with the sum over the commitments],
)

#table(columns: (24%,1fr),
  table.header([Symbol],[Value in the WHIR configuration]),
  [R],[Number of folding rounds],
  [`sⱼ`],[For the sumcheck of folding round j with e rounds and mask length `ℓ_zk`, `1+e(max(ℓ_zk,3)−1)`. The final sumcheck with e rounds counts 2e.],
  [`oⱼ`],[Out-of-domain samples of round j],
  [F, K],[Length of the final vector, length of one mask vector],
  [q, c, W, t],[Of each commitment the in-domain samples, the columns, the codeword length and the number of instances. The final commitment has t=2, the witness, the other rounds and the joint mask commitment t=1.],
  [B],[Budget of sibling hashes, defined below],
)

In a binary tree of depth `⌈log₂ W⌉`, q leaves need as sibling hashes all nodes off their paths whose parent lies on one. Let S be the sum of t times this number over the commitments, for independent uniform leaves below W, and S\* its maximum. For x in 11/8, 3/2, 13/8 and 7/4 let `p=E[x^S]/x^{S*}`. If `p≤2⁻⁴⁰`, x gives the bound `S*−i−1` for the greatest integer `i≤S*` with `xⁱp≤2⁻⁴⁰`. B is the least of S\* and these bounds. The function `merkle_hints_budget` of #cite("ENGINE") fixes the order of the IEEE 754 binary64 operations.

= Algorithms <sec-pqx-algorithms>

== Supports and EstablishKey <sec-pqx-supports>

#rid("PQX-23") Supports MUST follow #exact("EXACT-8"), with EstablishKey in place of the validation of the artifact. EstablishKey MUST derive the key digest from the request alone (#rref("PQX-15")–#rref("PQX-17"), #rref("PQX-30")), take no matrices, parameters or digest from the peer, and compare the result with `verificationKey`.

H MUST choose a lowest acceptable registry size of at least 1 and refuse, before it reads the wallet, a request in which any row has a smaller `size`. H SHOULD refuse a listed state that it cannot find among the states that the issuer published (#rref("PQX-6")).

== The proof relation <sec-pqx-relation>

#rid("PQX-24") The relation MUST be that of EXACT with these changes for every live slot. d is the dataset digest of #rref("PQX-25").

#table(columns: (24%,1fr),
  table.header([Part],[Constraint]),
  [Authorization],[Private bits summing to one choose an issuer row (#rref("PQX-26")), whose key word, `sel`, class if S>1, scope with holder binding and lists with `signedStatus` the slot uses. Duplicates are found by class and graph word.],
  [Issuer signature],[m follows by #rref("PQX-3") from the leaves read and their tree paths. From m, each of the 10 levels takes four private children that include the running value and whose node is the next one. The last is the row's `root`.],
  [Pages],[A row is used exactly when its kinds are odd, and its cells have the families that the kinds encode.],
  [Time checks],[In place of #exact("EXACT-25"), with public narrow codes t and e: `start≤t≤end` if t≠0, `c≥e` if e≠0.],
  [Holder binding],[A private s gives `P(REGHOLD1,s)=h` at the first covered occurrence of each distinct holder word h, with h≠0 in covered slots.],
  [Scopes, S=1],[In place of the rows of #exact("EXACT-50") for S=1 and signed objects, identities stay unscoped, except that a blank minted by a CONSTRUCT template adds 65·d and the k-th row, from one, of a group input that is not live takes −k·d as first grouping key.],
  [Scopes, S>1],[#exact("EXACT-50") with this d. In place of its row for signed objects, the object of a used row has a nonzero kind.],
  [Commitment],[K (#rref("PQX-25")) from the live messages and a private b.],
)

#exact("EXACT-23") uses the IRI of #rref("PQX-10").

== Signed status and pseudonyms <sec-pqx-checks>

#rid("PQX-31") #exact("EXACT-54") and #exact("EXACT-55") apply with these values.

#table(columns: (24%,1fr),
  table.header([Item],[Value]),
  [`signature` of a list],[`u(…)` of an ML-DSA-44 signature by the `rawKey` of the row (`ML-DSA.Sign`, hedged or deterministic) with the context string `sparq/registry/status/v1` over the digest below. One signature serves all registry states of the issuer.],
  [Scope],[`SHA("sparq/exact-whir/pseudonym/scope/v1"‖frame(domain)‖frame(label))`],
  [Pseudonym],[`n=P(REGPSNY1,s,split(scope),j)`. The relation MUST enforce this equation for private s and j with `0≤j<uses`, and that every live slot carries the holder word `P(REGHOLD1,s)`.],
)

```
SHA("REGSTAT1" ‖ frame(suite) ‖ frame(issuer) ‖ frame(method) ‖ u64(schema)
    ‖ word(digest) ‖ u64(l) ‖ u64(asOf) ‖ u64(expires))
```

== Commit <sec-pqx-commit>

#rid("PQX-25") Commit MUST return `k=word(K)` for the ordered messages `m₀,…,m_{n−1}` of C and a fresh uniform field element b.

```
d = P(EXACTDS1, REGMSG01)              if n = 0
d = m₀                                 if n = 1
d = node(m₀, m₁, m₂, m₃), 0 for absent  if n = 2, 3, 4
K = P(PQCOMMT1, d, b)
```

H stores `word(b)` and the order as the opening. Agreement MUST refuse repeated messages, more than four messages and credentials of other suites. Decoding MUST require the canonical 32 bytes of a field element. For an agreed k H MUST reuse the saved order and opening.

== Encode the statement <sec-pqx-statement>

#rid("PQX-26") Both parties MUST compute the context digest Ctx by #exact("EXACT-40") with this method's IRI, suite and `verificationKey`, the tuples `authᵢ` by #exact("EXACT-41") with `K_x=kw` and `K_y=root` of row i, and the binding word `b=P(PQSTMT01, words of rows 1 to 4 of EXACT-42 after the label, release words, answer bit, K)`. The public inputs `u₁,…,u_ℓ` are the inputs of #exact("EXACT-42") without row 7 and the `holderBinding` word of row 2 and are never folded into one word. Row 1 is b, row 3 holds the narrow codes (#rref("PQX-3")) of `validityTime` and `earliestCreated`, row 6 holds `kw, root, sel, class, scope` for each of the 16 rows, with rows from ρ on repeating row 0, and row 8 ends with K.

== Prove <sec-pqx-prove>

#rid("PQX-27") H MUST run these steps and release nothing before the last one succeeds.

+ Run Supports, EstablishKey (#rref("PQX-23")) and the issuer policy (#rref("PQX-12"), #rref("PQX-13")).
+ Obtain the selection by #exact("EXACT-8"). For each selected credential require a path to the root of a row with its issuer, `method`, `rawKey` and `schema` (#rref("PQX-8")).
+ Evaluate Q, compute K and the public inputs, assign the relation and check every row of #rref("PQX-15").
+ Prove by #rref("PQX-19")–#rref("PQX-22").
+ Assemble AP under Answers Table 3 with `inputCommitment=u(k)`. Run Verify on it and recheck the window and the bounds.
+ Obtain the approval of Answers Create 11 for the result.

== Method Verify <sec-pqx-verify>

#rid("PQX-28") After Answers Verify 1–12, V MUST run these steps.

+ Repeat EstablishKey and the issuer policy with every state signature.
+ Repeat compilation and the agreement check. Decode k (#rref("PQX-25")).
+ Check the result and derive the release words (#exact("EXACT-36"), #exact("EXACT-37")). Recompute the public inputs.
+ Verify the proof bytes and the argument (#rref("PQX-20"), #rref("PQX-22")).

== Errors <sec-pqx-errors>

#rid("PQX-29") Services MUST report the first failure under #exact("EXACT-45") with these additions.

#table(columns: (50%,1fr),
  table.header([Site],[Answers error]),
  [Undeclared key type, shape above #rref("PQX-14"), registry smaller than the holder's limit],[`PROOF_METHOD_NOT_ADMITTED_ERROR`],
  [Key digest],[`VERIFICATION_KEY_MISMATCH_ERROR`],
  [Key object, trust list row or state signature],[`ISSUER_POLICY_ERROR`],
  [Import, no path to a listed root],[`CREDENTIAL_NOT_ADMITTED_ERROR`],
  [Noncanonical k, proof bytes, argument],[`METHOD_PROOF_ERROR`],
)

= Security considerations <sec-pqx-security>

This section is non-normative.

No published proof covers the whole method. The method makes no claim under #mreq("VCQ-STM-1"), #mreq("VCQ-STM-2") or #mreq("VCQ-STM-4"), and all steps are *Assumed* (#mreq("VCQ-MTH-6")). ROM and QROM denote the random oracle model with classical and with quantum queries. #cite("ZKSPARQL-SECURITY"), section “Post-quantum exact method”, gives the argument.

*Table 6. Basis of the components*

#table(columns: (17%,1fr,1.2fr),
  table.header([Component],[Proved],[Assumed]),
  [ML-DSA-44],[Unforgeability in the QROM under MLWE, MSIS and SelfTargetMSIS #cite("KLS18"), #cite("DILITHIUM-PROOF")],[NIST category 2 for these problems #cite("FIPS204")],
  [Collisions],[None],[Generic search is best #cite("BHT"): about 2¹²⁷ classically and 2⁸⁴ quantum for P and node, 2¹²⁰ and 2⁸⁰ for 30-byte identities (#col("COL-9")).],
  [Commitment, holder key],[None],[P is a random function. Finding b or s costs about 2¹²⁷ Grover evaluations #cite("GROVER").],
  [Interactive argument],[Mutual correlated agreement up to the Johnson bound #cite("MCA-JOHNSON")],[The error terms that #cite("PROVEKIT-WHIR") takes from #cite("RS-GAPS"), at most 2⁻¹²⁸ per step, and round-by-round knowledge soundness of WHIR with this sumcheck and these forms],
  [Fiat–Shamir, Merkle trees],[Soundness from these premises in the ROM #cite("IOP") and the QROM #cite("QROM-ARGS")],[SHA-256 and BLAKE3 as random oracles, extraction in the QROM],
  [Zero knowledge],[None],[The masks of #rref("PQX-19") and the hiding mode of #cite("PROVEKIT-WHIR") hide the opened values, in the ROM and in the QROM. Hiding of unopened Merkle leaves is assumed, except for the commitment to Z when a salt lies outside the uniform prefix of its polynomial (#cite("ZKSPARQL-SECURITY"), “Zero knowledge”).],
)

= Privacy considerations <sec-pqx-privacy>

This section is non-normative.

*Anonymity set.* V learns that each selected credential lies under a listed root. #cite("ZKSPARQL-SECURITY"), section “Anonymity set”, lists what reduces this set.

*Path retrieval.* A request for one path shows the issuer the credential and the state. Retrieval of all leaves avoids this.

*Observations* of #mreq("VCQ-MTH-11") except R:

#table(columns: (1fr,24%),
  table.header([Observation],[Class]),
  [Types, purpose, method, domain, challenge, request digest, mode, key digest, proof length, issuer and verification method IRIs, keys, registry states, `trustListContent` under CR-SHA256],[Request-determined],
  [Fresh k, proof bytes],[Fresh, if commitment and argument hide their inputs],
  [Agreed k, choice among several entries],[Recurring],
)

With one fixed entry, fresh k and published states, presentations are unlinkable under these conditions within the anonymity set. An agreed k links them.

= Appendix A. Test vectors <sec-pqx-vectors>

This section is non-normative.

Inputs: COL A.2 with the birth date `"2009-05-23"^^xsd:date` and the added triple `<urn:driver> <https://licensing.example/vocab#ageOver18> "true"^^xsd:boolean` (n=9), the salt of 32 bytes 0x05, no proof instants, issuer `urn:authority:1` and method `urn:key:1`; the ML-DSA-44 seed of 32 bytes 0x01 (`ML-DSA.KeyGen_internal`) and deterministic signatures; the leaves 100, 101, 102 and m at epoch 1; the request, Q and synthetic values of EXACT Appendix A with `maxPresentationBytes=1048576`; b=1; the holder seed of 32 bytes 0x09, in no credential.

#block[
#set text(size: 8pt)
#table(columns: (25%,1fr),
  table.header([Value],[Expected hexadecimal encoding]),
  [SHA of `rawKey`],[`bc7f72c940225e3998067ebef1d7cd2cad938de8f70b34c515a81d9efacac204`],
  [`k_hi`, `k_lo` (16 bytes each)],[`199956222ceb24be81d97b8d4914f524` `ed99dcffab4ada1f8c2a9c33e6a27eae`],
  [Key word],[`2c6f06f0cd06f7e6c95d7145c63d4099b870d7314b03b240ffd01bc8e683321e`],
  [Leaf 0 (page 0)],[`169b215b1017d4b755123ef33b7b605df527dd74fdeab875b0b4fefe36a6e525`],
  [Leaf 1 (n=9)],[`0c0de82c5bca35484b0589e900258e929c340caaa28ecf578e537bf6b396eba4`],
  [Leaf 2 (date digest)],[`110c0903cf3fd5fddfe4a765abfa5342adc5e7a27c37488e24401dfa563effbc`],
  [Leaf 3, time word],[`20090523` (decimal), `0x10000000000009019b76daa801`],
  [Tree root],[`0ae89878aa6689457e6c3016919dd571d2469d77173be57656d6076129c5766f`],
  [Graph word],[`1ed875596517648e93a450dfebbd7d2e87d8991a160e69cb9eb31156e4b5640c`],
  [Status digest],[`06c775de418e2ba72219dd7adcb419f6f587fd0174eeddb54cc9ca1894f8e45e`],
  [m, also d],[`1c7e078daba633d32e7ae611d375f2638726581e0bd81b5efe4b0939579bdfdc`],
  [`SHA(suite)`],[`a3473c223349f5618b1132b28551fd7f09b376fde6423a28512631be146a56b0`],
  [SHA of `signature`],[`3466f248271293a90e48e931438f2c44a930a6ab5678d6c970618a7c5d3f1f10`],
  [Path, level 0],[100, 101, 102 (index 3)],
  [Path, level 1 (each)],[`18dfb8dc9b82229cff974efefc8df78b1ce96d9d844236b496785c698bc6732e`],
  [`root`],[`13afc3ee30ec5562e1f2b81bbd630f35f72e3349ebb4449aff9841d5daf793fd`],
  [#rref("PQX-7") digest],[`717aebeb4c5e62eef70995508c607d333c16edb255689525f8fa1b7c85e74aa8`],
  [SHA of the state signature],[`19a61b6c1b6f0f05c1f684c62384f3bf68bf461e1edcc6e7f6e334c3dd82efd7`],
  [K],[`1697c21cdeb3f6e6554b480115f0476e5b519fbe2e9eb67c7f8d8b0fb29cca04`],
  [Ctx],[`3a9948df92ba1e779f43484ede7a99d299823e3ad716d62d079b89838bff2d4d`],
  [auth₀ (class 1, scope 0, `sel=1`)],[`1622686d3ea4d2d1eea45f4c58b815bd11eb4d4783d8fb799be1d64762cd980a`],
  [Binding word b],[`1fbd97ff287eb684698025c78561d893bbb39ab18235e13555c5556057c9e96a`],
  [SHA of the `le` encodings of the 88 inputs `b,0,0,1,20090523,0,(kw,root,1,1,0)×16,1,K`],[`947773d26bb61a718afd60b11b298d111a769654fab581c4b3e1574c1c93ccdc`],
  [s (from the holder seed)],[`02f3365948b901d2f76c0900a86bf401531f0dfd2c0c1f1158f9330610a885e3`],
  [Holder key],[`f8580c001183d560e1b1faa9fe616d7ad16821fac2dac2c9621ffff6f6f6babba835bf0de`],
  [List SHA (5,103 bytes)],[`24d452d4c8a742745ef17d47c0e60bd58150221515a6c2e14914b07d588f6806`],
)
]

For #rref("PQX-31") the list is the revocation list of EXACT Appendix A with its digest, `asOf=1` and `expires=91`, signed deterministically by the key above. `pseudonym` is {`label`: `vote-2027-03`, `uses`: 2} at the domain of the request, with the s above.

#block[
#set text(size: 8pt)
#table(columns: (25%,1fr),
  table.header([Value],[Expected hexadecimal encoding]),
  [List digest to sign],[`694fd1de2992c8a4bafc50f97ad504e30d88e855c1e0b3a464a67345b5433deb`],
  [SHA of the list signature],[`df8bcd65b7c89bd265251d4b34584bd06c9e78476a76e3031e58ef1ab03e7771`],
  [Scope],[`8e0c5122d7b9c3c86b5adbabb81b6a94f412ee7c4f6ad7f78ef7552d89415223`],
  [n for j=0],[`09d5d4ccc80084d45aca872ae9e3bd09a814001374827f7ebaf0f545c7e84414`],
  [n for j=1],[`281e4074ae9877f09f294069cf7b9e53aa3df282d45b68bc4dcea28c1373804f`],
)
]

This shape gives these values at the revision of #cite("ENGINE").

#block[
#set text(size: 8pt)
#table(columns: (25%,1fr),
  table.header([Value],[Expected]),
  [n, v, ℓ, n′, v′],[7,077, 7,152, 88, 3,733, 3,808],
  [Compilation],[Candidate PF. Pass P removes nothing, pass F matches 1,672 times. `η_D=1`, `η_E=0`, δ=6, f=4, g=5],
  [`m₀`, M, coefficient table length],[12, 12, 1,723],
  [Circuit hash],[`bc76eba8e91a4eb96d1da7c37b58e9c61254eb931b0180669cb7636d5694de97`],
  [`params`],[`04000000030000000000000002000000000000009a9999999999a93f02`],
  [cfg (6,101 bytes), SHA of cfg],[`d23efba57c53346bd110de8d206c469b6f6a421618f86e42385ab28fc61b7d96`],
  [Key digest],[`ce60097c8347e15ad96658631e53e5b3e1b6e40d88161947b084f00e0d319f3a`],
  [Protocol identifier],[`29212f20853e1a69a857b86a599bae827a81400df0e708d36bc19b8d09702b32` `6eb698578ff2f1bdc0bd75dc51a215cafcc5ee4e0a98c4201093c54f1be97bec`],
  [q, c, W, t per commitment],[Witness (67, 8, 8192, 1), round 1 (45, 4, 8192, 1), final (45, 1, 8192, 2), masks (63, 2, 16384, 1)],
  [R, Σsⱼ, Σoⱼ, F, K, B],[2, 26, 2, 128, 847, 1,889],
  [N, Hmax, total],[34,912, 90,304, 125,224 bytes],
)
]

= Appendix B. Compatibility <sec-pqx-compatibility>

This section is non-normative.

#table(columns: (1.4fr,1fr,1.3fr,.6fr),
  table.header([Identifier],[Profile],[Policy],[Mode]),
  [`mldsa44-registry-columns-v1`],[`vcq:Columns`],[Listed keys or pinned list],[Hidden],
)

The method supports no other row of #msec("sec-profile-registry") (#mreq("VCQ-MTH-8")). The #link("../zksparql-implementation-report/")[implementation report] covers its implementation and vectors.

= Appendix C. Requirement index <sec-pqx-req-index>

This section is non-normative.

#table(columns: (46%,37%,1fr),
  table.header([Requirements],[Section],[Roles]),
  [#rref("PQX-1")],[@sec-pqx-conformance],[I, H, V],
  [#rref("PQX-2"), #rref("PQX-3")],[@sec-pqx-credential],[I, H],
  [#rref("PQX-4")],[@sec-pqx-credential],[I],
  [#rref("PQX-5")],[@sec-pqx-registry],[I, H],
  [#rref("PQX-6"), #rref("PQX-7")],[@sec-pqx-registry],[I],
  [#rref("PQX-8")],[@sec-pqx-import],[H],
  [#rref("PQX-9")],[@sec-pqx-holder],[I, H],
  [#rref("PQX-10")],[@sec-pqx-declaration],[H, V],
  [#rref("PQX-11")],[@sec-pqx-entry],[H, V],
  [#rref("PQX-12"), #rref("PQX-13")],[@sec-pqx-keys],[H, V],
  [#rref("PQX-14")],[@sec-pqx-limits],[H, V],
  [#rref("PQX-15")],[@sec-pqx-constraints],[H, V],
  [#rref("PQX-16"), #rref("PQX-30")],[@sec-pqx-compiled],[H, V],
  [#rref("PQX-17")],[@sec-pqx-params],[H, V],
  [#rref("PQX-18")],[@sec-pqx-transcript],[H, V],
  [#rref("PQX-19")],[@sec-pqx-argument],[H],
  [#rref("PQX-20")],[@sec-pqx-argument],[V],
  [#rref("PQX-21")],[@sec-pqx-argument],[H, V],
  [#rref("PQX-22")],[@sec-pqx-bytes],[H, V],
  [#rref("PQX-23")],[@sec-pqx-supports],[H, V],
  [#rref("PQX-24")],[@sec-pqx-relation],[H, V],
  [#rref("PQX-31")],[@sec-pqx-checks],[I, H, V],
  [#rref("PQX-25")],[@sec-pqx-commit],[H, V],
  [#rref("PQX-26")],[@sec-pqx-statement],[H, V],
  [#rref("PQX-27")],[@sec-pqx-prove],[H],
  [#rref("PQX-28")],[@sec-pqx-verify],[V],
  [#rref("PQX-29")],[@sec-pqx-errors],[H, V],
)

= Appendix D. Revision history <sec-pqx-revisions>

This section is non-normative.

The initial draft dates from 24 December 2026. On 28 December 2026 the method moved to version 2 of the exact method. On 29 December 2026 it took the profile `algebra-bn254-v14` with the sort keys and selections of EXACT, and then `algebra-bn254-v15` with its comparisons. Profile `algebra-bn254-v16` replaced it and admits data conditions, signed status and pseudonyms (#rref("PQX-31")).

= References <sec-pqx-refs>

== Normative references <sec-pqx-refs-normative>

#references((
  ("ZKSPARQL-ANSWERS", [The sparq project. `zksparql-answers`.]),
  ("ZKSPARQL-EXACT-METHOD", [The sparq project. #emph[Exact Proof Method for SPARQL Query Answers]. `zksparql-exact-method`.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. `zk-columnar-credentials`.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. `zk-term-encodings`.]),
  ("RFC2119", [IETF. RFC 2119. BCP 14.]),
  ("RFC8174", [IETF. RFC 8174. BCP 14.]),
  ("RFC8949", [IETF. RFC 8949, Concise Binary Object Representation (CBOR). 2020.]),
  ("FIPS204", [NIST. FIPS 204, Module-Lattice-Based Digital Signature Standard. 2024.]),
  ("BLAKE3", [J. O'Connor et al. BLAKE3, one function, fast everywhere. 2020.]),
  ("PROVEKIT-WHIR", [World Foundation. `provekit-whir` 0.3.0, revision `c6512dc0643973f8baa87e6509ef9d74013e4343` of https://github.com/worldfnd/whir. Package SHA-256 `aa307557f74f40d83a3bf638f83a1a779ba6a5384eb6d3dad4220f3509f21e80` on crates.io.]),
  ("ENGINE", [The sparq project. #link("https://github.com/sparq-org/sparq")[sparq repository], crates `sparq-zk-exact`, `sparq-merkle-suite` and `sparq-whir`, revision `1affdd309b0e1baaea96950674db22978c134197`.]),
))

== Informative references <sec-pqx-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. `zksparql-security`.]),
  ("WHIR", [G. Arnon et al. WHIR: Reed–Solomon Proximity Testing with Super-Fast Verification. EUROCRYPT 2025. https://doi.org/10.1007/978-3-031-91134-7_8.]),
  ("SPARTAN", [S. Setty. Spartan: Efficient and General-Purpose zkSNARKs Without Trusted Setup. CRYPTO 2020. https://doi.org/10.1007/978-3-030-56877-1_25.]),
  ("RS-GAPS", [E. Ben-Sasson et al. On Proximity Gaps of Reed–Solomon Codes. STOC 2026. https://doi.org/10.1145/3798129.3800827.]),
  ("MCA-JOHNSON", [S. Bordage et al. All Polynomial Generators Preserve Distance with Mutual Correlated Agreement. CCC 2026. https://doi.org/10.4230/LIPIcs.CCC.2026.24.]),
  ("IOP", [E. Ben-Sasson, A. Chiesa, N. Spooner. Interactive Oracle Proofs. TCC 2016-B. https://doi.org/10.1007/978-3-662-53644-5_2.]),
  ("KLS18", [E. Kiltz, V. Lyubashevsky, C. Schaffner. A Concrete Treatment of Fiat–Shamir Signatures in the Quantum Random-Oracle Model. EUROCRYPT 2018. https://doi.org/10.1007/978-3-319-78372-7_18.]),
  ("DILITHIUM-PROOF", [M. Barbosa et al. Fixing and Mechanizing the Security Proof of Fiat–Shamir with Aborts and Dilithium. CRYPTO 2023. https://doi.org/10.1007/978-3-031-38554-4_12.]),
  ("QROM-ARGS", [A. Chiesa, P. Manohar, N. Spooner. Succinct Arguments in the Quantum Random Oracle Model. TCC 2019. https://doi.org/10.1007/978-3-030-36033-7_1.]),
  ("BHT", [G. Brassard, P. Høyer, A. Tapp. Quantum Cryptanalysis of Hash and Claw-Free Functions. LATIN 1998. https://doi.org/10.1007/BFb0054319.]),
  ("GROVER", [L. K. Grover. A Fast Quantum Mechanical Algorithm for Database Search. STOC 1996. https://doi.org/10.1145/237814.237866.]),
))
