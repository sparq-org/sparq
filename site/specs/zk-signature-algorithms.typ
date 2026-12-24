#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Poseidon2 Signature Algorithms for Verifiable Credentials")
#metadata((name:"ZK-SIGNATURE-ALGORITHMS",slug:"zk-signature-algorithms"))
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let req(id)="req-"+lower(id)
#let rid(id)=context {
  let tag=[\[#id\]]
  if target()=="html" {
    html.elem("span",attrs:(class:"req-id",id:req(id)),tag)
  } else {text(size:8pt,weight:"bold",fill:rgb("#555"),tag)}
}

#let ref-to(doc,id,section:false)=context {
  if target()=="html" {
    let (kind,base)=if doc=="" {("req-ref","#")} else {("main-ref","../"+lower(doc)+"/#")}
    let anchor=if section {id} else {req(id)}
    html.elem("a",attrs:(class:kind,href:base+anchor),if section {raw(id)} else {text(id)})
  } else if section {[#cite(doc) #raw("<"+id+">")]} else {text(id)}
}

#let rref=ref-to.with("")
#let mreq=ref-to.with("ZKSPARQL-ANSWERS")
#let msec=mreq.with(section:true)
#let mrk=ref-to.with("ZK-MERKLE-CRYPTOSUITE")
#let mrksec=mrk.with(section:true)
#let enc=ref-to.with("ZK-TERM-ENCODINGS")
#let esec=enc.with(section:true)

#let informative=[This section is non-normative.]

#spec-head()

#intro-section("abstract", "Abstract")[
  Poseidon2 over the BN254 scalar field supplies Schnorr challenges on Baby
  Jubjub and every hash in a stateful Leighton-Micali construction.
  This specification defines keys, public-key and signature encodings,
  unforgeability premises and the hash-based signer's state.
]

#sotd()

Both algorithms are research prototypes without external security audits.
This draft depends on #cite("ZK-TERM-ENCODINGS") (ENC),
#cite("ZK-MERKLE-CRYPTOSUITE") (Merkle) and #cite("ZKSPARQL-ANSWERS") (Main).
Transferred requirements retain their Merkle identifiers as aliases
(#link(<sec-sig-req-index>)[Appendix B], #link(<sec-sig-revisions>)[Appendix C]).

= Introduction <sec-sig-intro>

#informative

Merkle defines member selection. Its cryptosuites `schnorr-poseidon2-merkle-2026` and
`schnorr-poseidon2-merkle-pos-2026` use Schnorr signatures.
Each #dfn[stateful hash-based signature] in `lms-poseidon2-merkle-2026` uses a
hash function and a fresh #dfn[one-time key] at a reserved tree position.
The signer tracks the next usable position.

== Terminology <sec-sig-terminology>

#table(columns:2,
  table.header([*Source*],[*Terms and conventions*]),
  [ENC #esec("sec-enc-terminology"), #esec("sec-enc-poseidon"), #esec("sec-enc-ed25519")],[Field of order $r$, #dfn[field element] (an integer from 0 to $r-1$ with arithmetic modulo $r$), Poseidon2 field hash $P$, #dfn[domain label], #dfn[order of a point], `0x`, big-endian, little-endian],
  [Merkle #mrksec("sec-mrk-terminology"), #mrksec("sec-mrk-conformance"), #mrksec("sec-mrk-vm")],[#dfn[member], #dfn[opening], #dfn[issuing processor], #dfn[verifying processor], #dfn[Multikey encoding]],
  [Main #msec("sec-terminology")],[#dfn[issuer] and #dfn[cryptosuite] (adopted), #dfn[quad], #dfn[proof method], #dfn[signature mode], #dfn[verifier service]],
  [Main #msec("sec-adversaries"), #msec("sec-premises")],[Classical and quantum adversaries, `DL-BJJ`, `RF-P2`, `PRE-P2`, `CR-P2` and existential unforgeability under chosen-message attack (EUF-CMA)],
  [#cite("CID")],[#dfn[Multikey], #dfn[multibase]],
)

The leaves of a binary #dfn[signature tree] authenticate one-time public keys.
A point generates the #dfn[subgroup] of all its multiples.

#table(columns:2,
  table.header([*Mode* (#msec("sec-modes"))],[*Who checks issuer signatures?*]),
  [Hidden],[The method proof],
  [Revealed],[The verifier service on records, or the method’s `Verify` on the signatures in the method proof (#mreq("VCQ-MOD-2"))],
)

Circuit configurations `K1`, `K2` and `K2P` support hidden or revealed
Schnorr signatures. With open issuers they allow only revealed mode.
`K4` supports hash-based signatures only in hidden mode with listed keys
(#cite("ZKSPARQL-CIRCUIT") Tables 3 and 5).

Byte positions start at zero. The #rref("SIG-2") decoder accepts only
64-byte inputs and the #rref("SIG-4") decoder only 4,900-byte inputs.
Both refuse at the first failed “Require”.
#mrk("MRK-49") maps refusal to `false`.

== Conformance <sec-sig-conformance>

This document, including §§1.1–1.2 and Appendix B, is normative except for
the abstract, status, diagrams, examples, notes and sections marked non-normative.
BCP 14 (#cite("RFC2119"), #cite("RFC8174")) applies only to uppercase MUST and MUST NOT.

A bracketed `SIG-<n>` starts each requirement.
Products conform by meeting their class's duties under each applicable
#link(<sec-sig-req-index>)[Appendix B] requirement for their algorithms and operations.

#table(columns:(1fr,3fr),
  table.header([*Class*],[*Product and duties*]),
  [D (#dfn[conforming encoding])],[Public-key or signature bytes match #rref("SIG-2"), #rref("SIG-4") or #rref("SIG-6").],
  [S (#dfn[signer])],[Signer software checks its own keys and follows @sec-sig-algorithms when generating keys, signing or both.],
  [V (#dfn[verifier])],[Software or a computation decodes and checks keys and signatures.],
)

Issuing processors using either algorithm are signers. #mrk("MRK-64") limits
hash-based issuance to keys generated under #rref("SIG-5").

V includes verifying processors, openings checking keys or signatures and
revealed-mode verifier services. Revealed-mode openings take the signed
message as public input (#mrk("MRK-50")).

= Algorithms <sec-sig-algorithms>

== Schnorr signature over Baby Jubjub <sec-sig-schnorr>

Scaling the ERC-2494 $x$ coordinate (#cite("BABYJUBJUB")) by $sqrt(168700)$
gives the form used here, $x^2+y^2=1+d x^2 y^2$ over the #esec("sec-enc-poseidon") field.

#table(columns:2,
  table.header([*Symbol*],[*Decimal value*]),
  [$d$],[`9706598848417545097372247223557719406784115219466060233080913168975159366771`],
  [$G_x$],[`19698561148652590122159747500897617769866003486955115824547446575314762165298`],
  [$G_y$],[`19298250018296453272277890825869354524455968081175474282777126169995084727839`],
  [$L$],[`2736030358979909402780800718157159386076813972158567259200215660948447373041`],
)

Points add in field arithmetic with $w=d x_1 x_2 y_1 y_2$.
$ (x_1,y_1)+(x_2,y_2)=((x_1 y_2+y_1 x_2)/(1+w),(y_1 y_2-x_1 x_2)/(1-w)) $

#dfn[Scalar multiplication] $k Q$ sums $k$ copies of a curve point $Q$.
The empty sum is the neutral point $(0,1)$.
The curve has $8L$ points. $G=(G_x,G_y)$ generates the subgroup of prime order $L$.
A curve point $Q$ belongs to this subgroup exactly when $L Q=(0,1)$.
In this subgroup, $k Q$ depends only on $k mod L$.

A #dfn[pseudorandom function] (PRF) gives deterministic outputs that appear
random without the key.

#rid("SIG-1") The private key is an integer $0<a<L$. The public key is $A=a G$.
To sign a field element $m$, S MUST choose an integer #dfn[nonce] $0<k<L$.
S MUST draw $k$ uniformly from $1,...,L-1$ afresh with a
cryptographically secure generator or derive it from $m$ using a PRF keyed by $a$. // privacy-claims-allow: a requirement on the random source, not a privacy or soundness claim
The citing specification fixes the registered domain label $lambda$ for the #dfn[challenge]
$e$ (ENC Table 4). Merkle members use `ZKSIG_C1`.
S MUST keep $k$ secret and return $(R,s)$.
$ R&=k G \
  e&=P(lambda,R_x,R_y,A_x,A_y,m) mod L \
  s&=(k+e a) mod L $
V MUST recompute $e$ and accept exactly when $A$ passes #rref("SIG-6"),
$R$ is a nonneutral curve point in the order-$L$ subgroup,
$0≤s<L$ and $s G=R+e A$.

#rid("SIG-2") A Schnorr signature (D) MUST consist of $R_y$ followed by $s$,
each in 32 bytes, little-endian, with the high bit of byte 31 set exactly
when $R_x>r-R_x$. S MUST produce this encoding.
V MUST decode in order and refuse on failure (@sec-sig-terminology).
Read integers little-endian.

+ Save the high bit of byte 31 as $b$ and clear it. Read bytes 0–31 as $y$. Require $y<r$.
+ Compute $u=(1-y^2)/(1-d y^2)$ in the field. Require that $u$ has a square root.
  Choose the root $x≤r-x$.
+ If $b=1$, replace $x$ with $r-x$. Set $R=(x,y)$.
+ Read bytes 32–63 as $s$. Require $s<L$.

== Stateful hash-based signature over Poseidon2 <sec-sig-hbs>

This Leighton-Micali construction uses $P$ throughout.
It conforms to neither #cite("RFC8554") nor #cite("SP800-208") because both prescribe other hashes.

The private key (the #dfn[seed]) is a field element. The public key $(I,T)$ pairs an
unsigned 128-bit #dfn[key identifier] $I$ with the root $T$ of a height-20
signature tree. The root is node 1. Node $u$ has value $v[u]$.
Its children, if any, are $2u$ and $2u+1$.
The #dfn[leaf index] $0≤q<2^20$ denotes node $2^20+q$.

Each one-time key consists of 132 secret #dfn[chain starts] $x_0,...,x_131$.
Hash steps $j=0,1,2$ take $x_i$ to the chain end $z_i$.
In the signature $(q,C,y_0,...,y_131,p_0,...,p_19)$, the #dfn[randomiser] $C$
is a field element and $y_i$ discloses one value from chain $i$.
The path lists sibling values $p_l$ from the leaf level ($p_0$)
through the level below the root ($p_19$).

#let tweak="tweak"
Every tree and verification hash starts with a #dfn[tweak].
This field element packs $I$, a 32-bit position $w$, a 16-bit chain index $i$,
an 8-bit step $j$ and a #dfn[domain byte] $delta$, all unsigned.
$ tweak(w,i,j,delta)=I+2^128 (w+2^32 (i+2^16 (j+2^8 delta))) $

#table(columns:3,
  table.header([*Purpose*],[$delta$],[*Computation*]),
  [Step $j$ on chain $i$ from $z$],[`0x00`],[$P(tweak(q,i,j,delta),z)$],
  [One-time public key],[`0x80`],[$K_q=P(tweak(q,0,0,delta),z_0,...,z_131)$],
  [Randomised digest of field element $m$],[`0x81`],[$Q=P(tweak(q,0,0,delta),C,m)$],
  [Leaf $u=2^20+q$],[`0x82`],[$v[u]=P(tweak(u,0,0,delta),K_q)$],
  [Parent (left child first)],[`0x83`],[$v[u]=P(tweak(u,0,0,delta),v[2u],v[2u+1])$],
)

Of the 132 base-four #dfn[digits] $a_0,...,a_131$, the first 127 encode
the integer representative $Q'$ of $Q$. The last five encode the #dfn[checksum] $c$.
$ a_k&=floor(Q'/4^k) mod 4 && quad (0≤k<127) \
  c&=sum_(k=0)^126 (3-a_k) \
  a_(127+t)&=floor(c/4^t) mod 4 && quad (0≤t<5) $

#rid("SIG-3") Given $(I,T)$, a message $m$ and a signature decoded under #rref("SIG-4"),
V MUST accept exactly when these steps yield $h=T$.

+ Compute $Q$ (row `0x81`) and its 132 digits.
+ For each $i=0,...,131$, set $z_i=y_i$. For increasing $j$ with $a_i≤j≤2$,
  replace $z_i$ with its step hash (row `0x00`).
+ Compute the candidate key $K$ from the chain ends (row `0x80`).
+ Set $u=2^20+q$ and $h$ to the leaf hash of $K$ at $u$.
+ For $l=0,...,19$ in order, set $h$ to the parent hash at $floor(u/2)$
  of $(h,p_l)$ for even $u$ or $(p_l,h)$ for odd $u$. Then set $u=floor(u/2)$.

#rid("SIG-4") The signature bytes (D) MUST consist of $q$ in 4 bytes, then the
field elements $C,y_0,...,y_131,p_0,...,p_19$ in 32 bytes each, all big-endian.
S MUST produce this encoding. V MUST decode it (@sec-sig-terminology)
and refuse unless $q<2^20$ and each 32-byte integer is below $r$.

#rid("SIG-5") For each key it generates, S MUST sample $I$ uniformly over unsigned
128-bit integers and the seed uniformly over all field elements.
Every signer MUST keep the seed secret and derive each value below with a PRF keyed by the seed.
PRF inputs MUST differ by purpose and position and allow recovery of both.

#table(columns:2,
  table.header([*Purpose*],[*Position data in the input*]),
  [Chain start $x_i$],[$I$, leaf index $q$, chain index $i$],
  [Randomiser $C$],[$I$, leaf index $q$, message $m$],
  [Pseudorandom subtree root],[$I$, node number],
)

All remaining rules in @sec-sig-hbs belong to #rref("SIG-5").

*Key generation and state*

- For each one-time key at leaf $q$, compute the chain ends $z_i$, then $K_q$, the leaf
  and successive parents through $T=v[1]$.
- Represent a subtree lacking one-time keys by its pseudorandom root alone.
  No signature uses its leaves.
- During generation S can store chain starts and ends, one-time public keys,
  nodes and subtree roots.
- All signers with the same key MUST share one durable, rollback-protected record
  (#cite("SP800-208")) of its next usable leaf index.
  The generator MUST set the index to zero exactly once at generation.
- A signer receiving a key from its generator (a #dfn[provisioned key]) MUST
  sign with it only if generation followed #rref("SIG-5") and the generator's
  record has remained intact and shared since generation. The signer MUST continue
  that record without reinitialising it.
- S MUST NOT restore an earlier record alone or with the private key.

#block(sticky:true)[*Signing*]

Let $n$ be the record value S read when this signing operation began.
S MUST end the operation without a signature if any of these conditions holds.

- The record is missing or differs from $n$ at reservation.
- S cannot read or write the record with certainty.
- No leaf $q≥n$ has a one-time key.

+ S MUST choose a leaf $q≥n$ with a one-time key.
  S MUST NOT sign with any leaf below $n$ or skipped by this operation.
+ In one atomic operation, S MUST compare the record with $n$ and,
  only on equality, durably set it to $q+1$ to reserve $q$.
  Until reservation succeeds, S MUST NOT derive $C$ for $q$, select
  chain values to disclose or assemble the signature.
  S MUST NOT use the reservation for another operation or a second signature.
  If this operation ends unsigned, $q$ stays unused.
+ Derive $C$, then compute $Q$ and its digits.
+ Derive each $y_i$ by hashing $x_i$ through steps $0≤j<a_i$ in order.
+ Assemble the signature with leaf $q$'s path.

A refusal leaves other operations' reservations valid.
#mrk("MRK-48") maps refusal to its proof-generation error.

== Keys <sec-sig-keys>

#cite("CID") §2.4 permits the header `f` alongside `u` and `z` (#cite("MULTIBASE")).
Prefixes encode private-use #cite("MULTICODEC") codes as variable-length integers.

#rid("SIG-6") The Multikey encoding (D) MUST match the algorithm's row in @tab-keys.
S MUST use this encoding. S and V MUST apply the algorithm's #dfn[key validity rule]
and refuse keys that fail it or use any other encoding.

#figure(table(columns:4,
  table.header([*Algorithm*],[*Code*],[*Prefix*],[*Following values (32 bytes each, unsigned big-endian)*]),
  [Schnorr],[`0x300001`],[`0x81 0x80 0xc0 0x01`],[Coordinates $x,y$ of $A$],
  [Hash-based],[`0x300002`],[`0x82 0x80 0xc0 0x01`],[$I,T$],
),caption:[The 137-character encoding is `f` followed by all bytes (prefix, then values) in lower-case base16.]) <tab-keys>

- A Schnorr key is valid exactly when $x,y<r$ as unsigned integers and $(x,y)$ is a nonneutral
  curve point in the prime-order subgroup (@sec-sig-schnorr).
- A hash-based key is valid exactly when $I<2^128$ and $T<r$.

= Security Considerations <sec-sig-security>

#informative

Cryptosuites and proof methods state their guarantees against Main's adversaries
(#mrksec("sec-mrk-pq")).

== Premises <sec-sig-premises>

#dfn[Second-preimage resistance] means that given an input, finding another
with the same output is infeasible.

SA1–SA3 are _assumed_ under #mreq("VCQ-MTH-6"), without cited proofs
(#cite("ZKSPARQL-SECURITY")).

*DLB (SA1)* assumes EUF-CMA security for Schnorr (#rref("SIG-1"))
against classical adversaries only, under three conditions.

- `DL-BJJ` holds for the subgroup and `RF-P2` for the challenge under $lambda$.
- The signer chooses nonces as #rref("SIG-1") requires.
- A cryptographically secure generator draws $a$ uniformly from $1,...,L-1$ and the signer keeps it secret. // privacy-claims-allow: a requirement on the random source, not a privacy or soundness claim

*HBP (SA2)* assumes EUF-CMA security for hash-based signatures (#rref("SIG-3"))
against classical and quantum adversaries under three conditions.

- `PRE-P2` holds and $P$ resists second preimages under distinct tweaks.
- The derivations under the secret seed are jointly pseudorandom against both adversaries.
- The generator followed #rref("SIG-5") for the key and record initialisation.
  Every signer using that key meets #rref("SIG-5").

Under HBP, forgery for another digest at the same leaf requires a chain value
infeasible to recover from the first signature (#cite("ZKSPARQL-SECURITY")).
Losing #rref("SIG-5") reservation history during backup or replication risks leaf reuse and forgery
(#cite("ZKSPARQL-SECURITY")).

For Schnorr keys drawn as in SA1's third condition and hash-based keys generated
under #rref("SIG-5"), *SA3* assumes negligible probability of identical complete
inputs to $P$ across distinct purposes.
`CR-P2` concerns distinct inputs only (#cite("ZKSPARQL-SECURITY")).

SA3 compares challenges under all registered Schnorr labels and tweaked signature
hashes with one another. It compares each with ENC term hashes, term identities
and labelled hashes (#enc("ENC-10"), Table 4) and Merkle hashes including
#mrk("MRK-53")'s unlabelled `P(root_0,root_1,iota)`.
Shared constructions (#enc("ENC-11")) count once, including the `MS26TERM`
digest of #enc("ENC-10") and #mrk("MRK-53").

== Separation of hash inputs <sec-sig-sec-domains>

Tweaks separate public hashes and #rref("SIG-5") inputs separate private
derivations (#cite("ZKSPARQL-SECURITY")). Tweak domain bytes lie outside
ENC's registry of eight-byte labels (#esec("sec-enc-labels")).
Documents adding uses of $P$ specify their separation.

== Maturity <sec-sig-sec-maturity>

#note[Both signers run natively in sparq. Source review covered Schnorr
operations that depend on the private key. Schnorr timing remains unmeasured.
The hash-based signer's review coverage, timing and #rref("SIG-5")
conformance remain unverified.]

= Privacy Considerations <sec-sig-privacy>

#informative

Visible leaf indices under one hash-based key reveal reservation order and
show that lower positions are closed. They reveal neither how many signatures
finished nor in what order (#cite("ZKSPARQL-SECURITY")).

Reusing a Schnorr key, message, challenge label and nonce derivation
function produces identical, linkable signature bytes (#cite("ZKSPARQL-SECURITY")).

#set heading(numbering:none)

= Appendix A. Test vectors <sec-sig-vectors>

#informative

This document supplies no vectors. #cite("ZKSPARQL-IMPL") indexes repository tests.
#cite("ZKSPARQL-CIRCUIT") Tables 5 and 11 list the `K4` implementation since
`9e28048d8` and test V16 with #rref("SIG-3") fixtures.
#link("https://w3id.org/sparq/vcq/vectors/index.json")[`index.json`] records each set's status.

#table(columns:3,
  table.header([*Planned Merkle case* #cite("ZKSPARQL-IMPL")],[*Operation*],[*Requirements*]),
  [2],[Refuse secured documents with invalid keys.],[#rref("SIG-6")],
  [4],[Accept and refuse Schnorr encodings. Test verification with the neutral point and a point outside the subgroup.],[#rref("SIG-1"), #rref("SIG-2")],
  [7],[Check hash-based signatures, digits, paths, refusals and signer state.],[#rref("SIG-3"), #rref("SIG-4"), #rref("SIG-5")],
)

ENC A.1 (#esec("sec-enc-vec-poseidon")) gives the zero-state permutation and
default-graph marker hash. Merkle A.3 (#mrksec("sec-mrk-vec-poseidon"))
gives the signed message for one quad with a decimal value.

= Appendix B. Requirement index <sec-sig-req-index>

Merkle transferred rows 1–5 in full. Only two rules moved from
#mrk("MRK-3"), which remains in force.

#figure(table(columns:4,
  table.header([*ID*],[*Alias*],[*Section*],[*Classes*]),
  [#rref("SIG-1")],[#mrk("MRK-23")],[@sec-sig-schnorr],[S, V],
  [#rref("SIG-2")],[#mrk("MRK-40")],[@sec-sig-schnorr],[D, S, V],
  [#rref("SIG-3")],[#mrk("MRK-59")],[@sec-sig-hbs],[V],
  [#rref("SIG-4")],[#mrk("MRK-60")],[@sec-sig-hbs],[D, S, V],
  [#rref("SIG-5")],[#mrk("MRK-61")],[@sec-sig-hbs],[S],
  [#rref("SIG-6")],[#mrk("MRK-3"), Baby Jubjub and hash-based rules],[@sec-sig-keys],[D, S, V],
),caption:[Binding assignments (@sec-sig-conformance)]) <tab-assignments>

= Appendix C. Revision history <sec-sig-revisions>

#informative

*First version and review, 16 December 2026*

Both algorithms, their Multikey rows (Merkle Table 3, now @tab-keys), validity rules, premises,
separation and maturity moved from Merkle. The state rules now cite #cite("SP800-208").

#table(columns:2,
  table.header([*Subject*],[*Review decision*]),
  [Assumptions],[Specify key, state and adversary conditions for DLB (SA1) and HBP (SA2).],
  [Challenges],[Parameterise #rref("SIG-1") and extend SA3 to all registered Schnorr labels.],
  [SA3],[Distinguish shared purposes and collisions.],
  [Coverage],[Clarify S, #mrk("MRK-64") and #mrk("MRK-53").],
  [#rref("SIG-5")],[Cover all signers, provisioning and refusal.],
  [Roles],[Split duties by role and bind D to @tab-keys.],
  [Decoding],[Fix conventions and lengths.],
  [Privacy],[Document reservation order and deterministic signature linkability.],
)

= References <sec-sig-refs>

== Normative references <sec-sig-refs-normative>

#references((
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-merkle-cryptosuite`, #link("../zk-merkle-cryptosuite/").]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-term-encodings`, #link("../zk-term-encodings/").]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 14 December 2026. Published on this site as
    `zksparql-answers`, #link("../zksparql-answers/").]),
))

== Informative references <sec-sig-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. `zksparql-security`.]),
  ("BABYJUBJUB", [WhiteHat, B.; Bellés, M.; Baylina, J. #emph[Baby Jubjub Elliptic Curve].
    ERC-2494, 2020. https://eips.ethereum.org/EIPS/eip-2494.]),
  ("MULTIBASE", [Multiformats contributors. #emph[Multibase]. Multibase table.
    https://github.com/multiformats/multibase#multibase-table.]),
  ("MULTICODEC", [Multiformats contributors. #emph[Multicodec]. Private-use area.
    https://github.com/multiformats/multicodec#private-use-area.]),
  ("RFC8554", [McGrew, D.; Curcio, M.; Fluhrer, S. #emph[Leighton-Micali Hash-Based
    Signatures]. RFC 8554, IRTF, April 2019. https://www.rfc-editor.org/rfc/rfc8554.]),
  ("SP800-208", [Cooper, D. A.; Apon, D. C.; Dang, Q. H.; Davidson, M. S.; Dworkin, M. J.;
    Miller, C. A. #emph[Recommendation for Stateful Hash-Based Signature Schemes]. NIST
    Special Publication 800-208, October 2020. https://doi.org/10.6028/NIST.SP.800-208.]),
  ("ZKSPARQL-CIRCUIT", [The sparq project. #emph[Circuit Proof Method for SPARQL Query
    Answers]. Proof method specification of this set. Published on this site as
    `zksparql-circuit-method`, #link("../zksparql-circuit-method/").]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 16 December 2026. Published on this
    site as `zksparql-implementation-report`,
    #link("../zksparql-implementation-report/").]),
))
