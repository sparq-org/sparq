// Security analysis of the ZK-SPARQL specifications (informative): premises, adversaries, and the
// arguments behind the security and privacy properties that the normative documents state.


#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Security Analysis of the ZK-SPARQL Specifications")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let requirement(slug, id) = context {
  if target() == "html" {
    let href = "../" + slug + "/#req-" + lower(id)
    html.elem("a", attrs: (class: "main-ref", href: href))[#id]
  } else { text(id) }
}

#let section(slug, name) = context {
  if target() == "html" {
    let href = "../" + slug + "/#" + name
    html.elem("a", attrs: (class: "main-ref", href: href))[#raw(name)]
  } else [#raw(name)]
}

#let mreq = requirement.with("zksparql-answers")
#let mrk = requirement.with("zk-merkle-cryptosuite")
#let sig = requirement.with("zk-signature-algorithms")
#let msec = section.with("zksparql-answers")
#let mrksec = section.with("zk-merkle-cryptosuite")
#let ssec = section.with("zk-signature-algorithms")

#spec-head()

#intro-section("abstract", "Abstract")[
  This analysis gives classical and quantum verdicts for the ZK-SPARQL specifications, with their premises, evidence and limits.
]

#sotd()

This document is informative and defines no requirements.

= Scope and conventions <sec-sec-scope>

Identifiers such as #mreq("VCQ-MTH-6") name requirements of the cited specifications. VCQ identifiers and shared notation belong to #cite("ZKSPARQL-ANSWERS") (#msec("sec-terminology")). Assumptions, steps, tables, verdict codes and tests belong to each named specification. Arguments establish only their stated implications. Tests cover only exercised cases.

In verdict tables C and Q head the classical and quantum columns. Elsewhere C is the witness collection. The symbols `+`, `−`, `open` and `n/a` mean conditional success, failure, unresolved and inapplicable.

= Adversaries and security claims <sec-sec-adversaries>

Adversaries are efficient unless specified otherwise. Observers include verifiers with presentations and public data, colluding services, issuers, holder operators and carriers. #cite("ZKSPARQL-ANSWERS") Definition 7 (#msec("sec-statement")) defines false acceptance E as the union of E#sub[ℛ] and E#sub[gen] for the output w of the extractor X that the method’s soundness premise names (#mreq("VCQ-STM-1")). The existence of some w satisfying ℛ(x,w) would bound almost nothing, because a valid signature exists for every message and a perfectly hiding commitment opens to every dataset. In each bound below the extraction term bounds failure of X. The collision, commitment and forgery terms bound E for the adversary run together with X, so the running time of X enters them. A collision in the map from credential content to signed message, root, registry state or scalar, in a trust-list or snapshot digest, or between two openings of an agreed k causes E#sub[gen] without a forgery. In chosen issuance the adversary queries the oracles of honest issuer keys.

Public key exposure starts at publication. Distinguish creation, verification and later inspection of evidence. Record verification time and outcome separately. An unnoticed isolation failure can invalidate a decision made under the premises then in force. Once forgery becomes possible, even first verification of old bytes loses its assurance of origin. Loss of hiding can expose recordings to Q regardless of the decision.

Completeness covers both #mreq("VCQ-STM-2") outcomes under their respective premises and the method-specific conditions below.

= Shared cryptographic premises <sec-sec-premises>

Premise names follow #cite("ZKSPARQL-ANSWERS") #msec("sec-premises"), including EUF-CMA, MLD for ML-DSA-44 and STORE. Knowledge soundness (KS) implies soundness. Quantum knowledge error for hash-based systems is system-specific and assumed wherever uncited.

For zero knowledge (ZK), compare real proofs with simulations produced without the witness from public inputs and declared disclosures. Setup simulation also generates parameters and private simulation data. Real and simulated joint distributions of parameters and proofs are identical under perfect ZK, negligibly distant under statistical ZK and classically indistinguishable under computational ZK. Guesses confirmed by public inputs or disclosures fall outside the guarantee.

== Hash security and salt search <sec-sec-hash>

#table(
  columns: (2fr,1fr,1fr),
  table.header([Generic work], [C evaluations], [Q queries]),
  [Preimage / collision for N outputs], [N / √N], [√N / ∛N],
  [CR-SHA256 / CR-SHA384 #cite("FIPS180-4")], [2¹²⁸ / 2¹⁹²], [2⁸⁵ / 2¹²⁸],
  [CR-P2 / PRE-P2 #cite("POSEIDON2")], [2¹²⁷ / 2¹²⁷ (2²⁵⁴ generic for at most three inputs)], [2⁸⁴ / 2¹²⁷],
)

Quantum collision estimates assume memory comparable to query counts (#cite("GROVER"), #cite("BHT")). Poseidon2 (P) works over the BN254 scalar field of order r ≈ 2²⁵⁴. It has less analysis than SHA-256 and no cited quantum cryptanalysis. With rate 3 and one capacity element, a meet-in-the-middle search on the capacity finds a preimage of more than three inputs in about 2¹²⁷ permutation calls. Poseidon2 parameters target 128-bit security, so P costs above 2¹²⁸ are generic estimates without design support.

Under RF-SHA256 or RF-P2, even agreed salts need high secret entropy after reduction. With independent tests per guess, searching b uniform bytes costs roughly `2^(8b)` classical evaluations or `2^(4b)` quantum queries, including unreduced packing. A uniform field element costs 2²⁵⁴ or 2¹²⁷ respectively. Repeating data and effective salt repeats the commitment. Known salts permit tests given the remaining inputs.

== Groups and signature security <sec-sec-groups>

The discrete logarithm (DL) of a point is the scalar that multiplies a known base to give that point. Recovering a signing scalar enables forgery. Shor’s algorithm applies to every group below #cite("SHOR").

#table(
  columns: (1.2fr,0.7fr,0.5fr,2.6fr),
  table.header([Group or premise], [C work, generic unless stated], [Q], [Scope]),
  [Prime order n], [√n], [−], [Pollard rho costs about √n group operations #cite("RFC6090").],
  [DL-Ed25519], [2¹²⁶], [−], [#cite("ZK-MERKLE-CRYPTOSUITE") defines DLE (#mrksec("sec-mrk-pq")) and MA1 (#mrksec("sec-mrk-assumptions")). #cite("BCJZ-2021") proves EUF-CMA for the analysed verification variants and SUF-CMA for strict verification.],
  [DL-P256 / DL-P384], [2¹²⁸ / 2¹⁹²], [−], [ECDSA uses SHA-256 / SHA-384. The generic group proof assumes uniform collision-resistant hashing, the specified conversion of a point to the signature integer and pseudorandom nonces #cite("BROWN-2005"). Actual signing, including deterministic nonce generation, is assumed compliant.],
  [DL-BLS12 / DL-BN254], [≈2¹²⁶ / ≈2¹⁰⁰ best known attack], [−], [A pairing maps two source groups bilinearly to a target group. Generic attacks on the source groups cost about 2¹²⁷. Number field sieve variants in the target group cost about 2¹²⁶ for BLS12-381 #cite("CFRG-PFC") and about 2¹⁰⁰ for BN254 #cite("BD-2019"), which bounds every classical verdict resting on DL-BN254.],
)

Given `g₁,g₁^a,…,g₁^(a^q),g₂,g₂^a`, two-group q-strong Diffie–Hellman (q-SDH) assumes finding `c ≠ −a` and `g₁^(1/(a+c))` is infeasible. Symmetric pairings use one source. Under two-group q-SDH, #cite("TESSARO-ZHU-2023") gives BBS unforgeability for q queries, fixed message count, sampled generators and uniform exponent e. Transfer to CoreSign’s hashed e is assumed #cite("CFRG-BBS").

For the interactive BBS proof of knowledge #cite("TESSARO-ZHU-2023"), fix the parameters, key, disclosed positions and values. Assume finding a nontrivial generator relation is infeasible. Two accepting exchanges with the same first message and different challenges then yield a valid signature and consistent message scalars. Honest-verifier simulation is perfect given the public data, a random point U and its issuer multiple xU. A signature (A,e) and reconstructed B supply `(uA,u(B−eA))` for uniform nonzero u. The G2 public key alone gives no such pair. Public-only simulation and hash challenges require separate assumptions.

#cite("KZG") binds degree-t polynomials under symmetric t-SDH. Extension to two groups on BN254 is assumed. #cite("GROTH16") gives extraction in the generic bilinear group model. Honest parameters and fixed public inputs give witness-independent proofs even with the combined setup secret, which permits forgery.

== Request origin, association and single use <sec-sec-single-use>

Under CR-SHA256, a proof bound to h identifies the canonical request RDF, including at least 16 unpredictable random challenge bytes (#mreq("VCQ-REQ-17")). The carrier authenticates the sender against the domain. Under STORE, #mreq("VCQ-ALG-13") permits at most one acceptance per challenge despite repeated verification, multiple presentations or binding failure.

= What an accepted answer establishes <sec-sec-acceptance>

#cite("ZKSPARQL-ANSWERS") Definition 6 specifies S1–S4. Signing is inferred only through the bound on E#sub[gen], which rests on extraction, collision resistance and EUF-CMA. With an unpredictable challenge and request digest binding, these establish post-request use of each scoped subject key (#mreq("VCQ-CHK-3")). Evidence transfers to others. Without holder binding any qualifying witness suffices.

#note[In the over-18 example (#msec("sec-ex-over18")), S1 covers one listed `eddsa-rdfc-2022` licence under `DataIntegrityRdfc`. S2 checks its salted commitment k. S3 establishes a birth date on or before the cutoff. S4 covers result size one, one credential within the limit of four and the subject’s signature. Acceptance does not identify the attendee as the subject.]

== Issuance and attribution <sec-sec-attribution>

One proof with constrained options and a checked key covers canonical N-Quads by digest, statement or leaf, possibly beyond the view. JSON signatures cover payloads. Pinned contexts and conversion determine graphs. Verifiers assess other validity conditions and truth (#mreq("VCQ-ISS-1")).

Callers associate listed (L) and trust-list (T) keys with issuers. For open issuance (O), Verify Answer Presentation step 13 uses supplied keys. Step 14 establishes authority through authenticated controller documents and the issuer decision before Accept (#mreq("VCQ-AUT-5")). A default merge can join `cred:issuer` and claims from different credentials. Issuers can name others. #dfn[Row attribution] holds when the issuer of each hidden credential that contributes to a result row is the issuer that the row names. No method states it, so applications that need it require it themselves. Under the default-graph merges of the zkVM, TEE, zkRDF and disclosure methods it needs graph-scoped `vcq:verifiedIssuers` where the method supports it or one listed issuer. Otherwise the application trusts every admitted issuer for every pattern.

== Computation and statement binding <sec-sec-binding>

Admission and key derivation from the stored entry fix the computation (#mreq("VCQ-REQ-15")). Unchecked keys permit substitution. Evaluator changes require version and fragment checks because RDF identity and SPARQL operators vary across drafts.

Binding (#mreq("VCQ-STM-4")) requires one input sequence per proof across verifier keys, injective encoding and collision-resistant compression. KS alone cannot establish binding because one proof can pass for two true statements. A request has at most one entry per method (#mreq("VCQ-REQ-14")). At fixed configuration, different projections at equal k require ambiguous packing or a digest collision. Modular packing binds only the salt residue.

== Dataset scope and containment <sec-sec-containment>

Views require distinct source credentials (#mreq("VCQ-DAT-5")). Omissions affect empty SELECT, false ASK, `NOT EXISTS`, MINUS and aggregates. With zero credentials, checks hold vacuously and `ASK {}` succeeds. Even fixed k limits absence claims to the agreed collection.

*Proof of the monotonicity lemma* (#cite("ZKSPARQL-ANSWERS"), #msec("sec-answers")). Let D′ contain the view dataset V under σ. Induct on a Definition 5 pattern P. Basic patterns, including empty ones, retain their matches under σ. σ preserves join compatibility. Its injectivity preserves blank-node inequality and the distinctness of projected solutions. Each contributing union branch persists, and GRAPH follows mapped names #cite("PEREZ-2009").

Expression evaluation commutes with σ (#mreq("VCQ-ANS-7")). Constants stay fixed and variables map to their images or remain unbound. Blank equality, cross-kind inequality and componentwise triple comparisons persist, as do literal order, nonliteral ordering errors and Boolean operations. Filter retains matches. Extend maps the binding or leaves the solution unchanged on error. Thus every solution maps to a solution. True ASK persists, and projection preserves ℓ distinct images. Unrestricted ordering permits the same full `SELECT DISTINCT` slice with `LIMIT` ℓ (#mreq("VCQ-ANS-2")).

== Resource limits <sec-sec-resources>

Symmetric blank nodes multiply Hash N-Degree Quads permutations even in small graphs, so conversion and canonicalization need running limits #cite("RDF-CANON").

== Observable information and consent <sec-sec-privacy>

The verifier observes the result, k, method, applicable list, signature evidence (#cite("ZKSPARQL-ANSWERS") Table 5) and the claims specified by the method. CONSTRUCT can collapse matches. Singleton policies identify hidden issuers. #mreq("VCQ-MTH-11") defines request-determined, fresh and recurring observations and the unlinkability test. Variable lengths, agreed or unsalted commitments, identifiers and revealed evidence can identify holders even after approval.

Private method or mode selection partitions holders at fixed result. Approval covers actual views, joins, options, identifiers, labels, equalities, positions, encodings, counts, commitments and receipt fields. Holders can refuse any method or mode (#mreq("VCQ-ALG-8")).

Cross-service cutoffs can narrow birth dates to one day. Query histories record activity. Restricted errors and substitution reduce refusal signals, though silence remains visible. Results can expose claims about other people. Live controller lookups reveal the issuer and time to the document host and possibly the issuer.

The revealed `signatureValue` lies outside x (#mreq("VCQ-PRE-7")) and verifies separately across requests. Forwarding preserves issuer evidence without guaranteeing a new witness. Where sufficient, retaining only the decision and challenge state limits exposure. Results and transport permit independent correlation.

= Signature algorithms <sec-sec-signatures>

#cite("ZK-SIGNATURE-ALGORITHMS") defines DLB, HBP and DPI in #ssec("sec-sig-premises"). Neither signature scheme has a cited proof for these parameters.

#table(
  columns: (1fr,0.5fr,0.5fr,3fr),
  table.header([EUF-CMA], [C], [Q], [Consequences]),
  [Schnorr under DLB], [`+`], [−], [Generic recovery under DL-BJJ costs about 2¹²⁵ group operations. Identical derivations, keys and messages repeat signature bytes.],
  [Hash-based under HBP], [`+`], [`+`], [#cite("RFC8554") and #cite("SP800-208") cover other hashes.],
)

Anyone can hash a revealed chain value forward. Signing a different randomized digest requires an earlier value in a digest or checksum chain. The first signature does not reveal that value (#cite("RFC8554"), §§4.4, 9.3). Reusing a leaf can expose such values and enable further forgeries. Reservations depend on shared durable history across replicas and restores. Visible indices reveal reservation order and closed lower positions. Abandoned reservations obscure how many signatures were completed and in what order.

Public tweaks separate identifiers and domains. Private derivations encode purpose and position. DPI concerns complete P inputs across signature purposes and against term or tree uses. With all arguments zero, the tweak equals identifier I. The chain input `(I,0)` matches `(MS26LANG,0)` when I equals the absent-language label, a negligible event for uniform I. CR-P2 covers distinct inputs only.

= Term encodings <sec-sec-encodings>

Under #cite("ZK-TERM-ENCODINGS") ENC-5–10, unsigned 31-byte keys below 2²⁴⁸ enter the field injectively in order. P distinguishes arities in its fourth initial coordinate. Groups enter the first three coordinates directly and the fourth through π. Byte counts frame groups.

The shared inner digest binds framed bytes. Only the ordinary term hash adds the comparison key. With a fixed marker, ambiguous identities require an inner or outer P collision. Blank labels need credential scope.

A public literal’s key reveals the comparison value for classes `0x01`–`0x05` and `0x08`, except distinctions the value ignores, such as the sign of zero. For `0x06` it reveals the whole lexical form. For `0x07` it reveals at most the first 30 UTF-8 bytes without distinguishing trailing zeros from padding. Unsalted ENC-10 hashes of terms, datatype IRIs, languages and profile-dependent literals recur and confirm guesses.

= Merkle-root cryptosuites <sec-sec-merkle>

In #cite("ZK-MERKLE-CRYPTOSUITE") Table 2, the original SHA-256 member (Ed25519 E) prefixes quads and parents with `0x00` and `0x01` #cite("RFC6962"). Salted Ed25519 (ES) labels quads, salts and leaves. The Poseidon2 members (Schnorr PS, indexed Schnorr PI, hash-based PL and ML-DSA-44 ML) also label nodes, metadata and messages. MA2 covers PI’s unlabelled root fold inside `MS26MESG` (#mrk("MRK-53")). Member identifiers separate messages under one hash even when lower digests coincide. Verification checks the algorithm independently.

Verify Proof checks the member, salt, count, canonical roots, configuration and signature (#mrk("MRK-44")). Protected JSON-LD terms allow equivalent definitions and scoped overrides #cite("JSON-LD11"). Verification compares exact quads, IRIs and creation strings. Closed options preclude concealed expiry. Legacy URDNA2015 control characters can change hashes, labels and messages. E, PS, PL and ML accept only agreeing forms (#mrk("MRK-62")). Status and validity remain separate.

The member, count and salt fix shape and padding. Keys feed terms, quads, leaves, roots and signed messages. Substitution requires a collision or forgery. Singleton trees skip parents. Strict key checking (KCS) adds ENC-5 enforcement to method soundness. ENC-6/7 applicability remains separate.

Within a member, sorted hashes and count identify canonical quads under CR-SHA256 or CR-P2 independently of salt and configuration (#mrk("MRK-35")). Members can differ in hash, profile or timezone.

== Whole trees, paths and indexed ranges <sec-sec-merkle-openings>

MA4 distinguishes holder reconstruction from issuer attestation. Holders check canonical quads, keys, metadata, configuration and signed bytes (#mrk("MRK-30"), #mrk("MRK-63")). Authentication, collision resistance, method soundness and hidden signature access bind these inputs. Verifiers rely on issuers for unchecked facts such as count. Common salt, count and authenticated paths establish membership and primary position. Holders rebuild PI’s complete sorted index. For private indexing, ISW trusts the issuer for order and identical quad sets. The signed inner issuer digest suffices for issuer terms without an issuer quad or paths.

#mrk("MRK-58") makes conversion subset-independent. Sorting by predicate, class and payload makes eligible runs contiguous. Classes `0x01`–`0x05` and `0x08` follow value order internally. Valid `0x06` spellings follow byte order. Inequalities exclude `0x7F` because keys can misorder values and `0x02` because comparisons cross classes. Under one root, strict order and adjacent outside quads or index ends establish exhaustive runs, even empty ones (#mrk("MRK-55")). Scans filter matches and handle `vcq:verifiedIssuer` separately with whole-graph checks.

== Merkle security by property <sec-sec-merkle-verdicts>

#table(
  columns: (2fr,1fr,1.3fr),
  table.header([#cite("ZK-MERKLE-CRYPTOSUITE") Table 5 property], [C], [Q]),
  [Ed25519 / Baby Jubjub authentication including PI order under ISW], [`+` DLE / DLB], [− DL-Ed25519 / DL-BJJ],
  [PL / ML authentication], [`+` HBP with MA2 / MLD with CR-P2 for the key digest], [`+` Same premises],
  [Fixed tree and content binding under MA4], [`+` CR-SHA256 or CR-P2], [`+` Same premises at MA5 margins],
  [Message hiding with a secret uniform salt of 256 bits or one field element], [`+` MA3 under RF-SHA256 or RF-P2], [`+` MA3 at MA5 margins],
)

Equal messages remain observable. The salt, configuration digest and applicable metadata permit content tests on recordings. Changing salt changes the message under collision resistance. Reproducible test salts fall outside #mrk("MRK-26"). Exposed quad hashes and original content roots permit guesses (#mrk("MRK-34")). The public configuration digest c confirms guesses of the verification method and creation time. Sizes can reveal depth or positions.

= Columnar credentials <sec-sec-columnar>

This section covers suite `schnorr-poseidon2-columns-v3`. For Schnorr, Verify Proof recomputes the signed message m from the projection and checks the key (#cite("ZK-COLUMNAR-CREDENTIALS"), COL-17). All premises and inferences are assumed. Each positive Q verdict for Schnorr adds CA5, excluding quantum improvements on the generic bounds in @sec-sec-hash.

#table(
  columns: (1.3fr,0.45fr,0.45fr,2.8fr),
  table.header([Table 8 property, Schnorr suite], [C], [Q], [Conditions]),
  [Authenticity], [`+`], [−], [CA6 applies DLB with issuer nonce and challenge labels `EXACTSN1` and `EXACTSC1`. For COL-41 it uses `EXACTHN1` and `EXACTHC1`. Each distinct scoped key signs the `EXACTHL1` hash of the request digest halves.],
  [Fixed-message binding], [`+`], [`+`], [CR-P2 and CR-SHA256 bind ordered inputs. Seven 32-bit lanes hold codes below 2²⁷. One byte indexes 256 residual positions.],
  [Identity and scope], [`+`], [`+`], [Reversible codes fall below 2²⁴⁸ in disjoint ranges. Numeric codes occupy 2²³⁶ to 2²³⁶+2¹²⁹, above every tagged string and below every IRI. Hashed codes occupy multiples of 16 among the next 2²⁴⁴ values. Offsets 1–15 distinguish slots. Zero denotes padding. CA2 assumes collision resistance for the first 30 SHA-256 bytes under `EXACTTM1`, `TXTTERM1` and `IRIPART1` (ideally 2¹²⁰ C, 2⁸⁰ Q), stronger than CR-SHA256.],
  [Opening soundness], [`+`], [−], [COL-25 needs KS, authenticity and fixed-message binding. Q loses authenticity. Groth16 also loses KS.],
  [Additional columns], [`+`], [−], [Comparison keys, directories, name views, reference columns and the subject date (COL-48–53) are issuer assertions under CA1. CR-P2 binds each root. Directory intervals partition 0 to 2²⁴⁹, so one opened leaf shows the complete group of a constant subject, or of a constant predicate outside pages 1–10, or its absence. CA2 binds the term and suffix digests of COL-51 and COL-52.],
  [Status entries], [`+`], [−], [The number, list, index, purpose and one-bit size of the entries are issuer assertions under CA1 (COL-13, COL-14, COL-37). The status digest binds the entries read.],
  [Graph agreement and duplicate checks], [`+`], [−], [These require opening soundness, CR-SHA256 and honest issuer projection (CA1).],
  [Date completeness], [`+`], [`+`], [CA7 admits exactly family-5 date codes.],
  [Separation], [`+`], [`+`], [CA3 assumes negligible overlap between complete P inputs across purposes, including both challenges. With P modelled as a random oracle (RF-P2), the distinct labels make the challenge functions of suites sharing a key behave as independent oracles.],
  [Key validity], [`+`], [`+`], [COL-7 checks Baby Jubjub keys independently of authentication.],
  [Graph hiding given m alone], [`+`], [`+`], [CA4 assumes RF-P2 and 256 secret uniform salt bits in two unreduced halves (Q search 2¹²⁸). Only m is salted. Equality remains visible.],
  [Graph hiding given unsalted data], [−], [−], [Roots and digests test pages, dates, names or graphs. Short cells and comparison keys decode directly.],
  [Hidden input privacy], [`+`], [`+`], [COL-30 requires method ZK. Stored proofs need statistical ZK or ZK under quantum-resistant assumptions.],
)

A nonzero date code binds date, predicate and position, and page zero binds its subject. A nonzero subject date binds the only birth date of the only credential subject. Zero carries no statement about the dates in the credential.

#table(
  columns: (1fr,4fr),
  table.header([Table 9, Schnorr suite], [Observations]),
  [All], [The request fixes the suite, schema, capacities, pages, type digest and access plan. Reading all slots hides lengths and counts. Entry and mode choices and variable proof or record counts recur.],
  [Hidden], [The result and method data remain public.],
  [Revealed, records], [Indexed records repeat m and the signature. The verification method IRI recurs unless the request has one authorization entry. Holders retain salts.],
  [Revealed, open issuers], [Records add the issuer IRI, key and controller. The issuer and verification method IRIs determine the identity digest.],
  [Revealed, whole credentials], [Graph, salt, signature and checks expose roots, rows, codes and counts.],
)

The provisional revealed suites (COL-42–47) use `LINKHDR1` and `LINKMSG2`. The halves of the `LINKKEY1` SHA-256 digest of the framed suite and key replace Baby Jubjub coordinates. Each request needs explicit consent. Even fresh proofs expose stable digests and signatures.

#table(
  columns: (2.6fr,1fr,1fr),
  table.header([Revealed suite property], [C], [Q]),
  [`ed25519-columns-link-v3` issuer authenticity], [`+` DLE], [−],
  [`mldsa44-columns-link-v3` issuer authenticity], [`+` MLD], [`+` MLD],
  [Unlinkability of either suite], [−], [−],
)

Only the ML-DSA-44 issuer signature has post-quantum assurance in these suites.

= Exact proof method <sec-sec-exact>

#cite("ZKSPARQL-EXACT-METHOD") covers hidden Schnorr credentials under listed keys or a pinned list. The method makes no claim under #mreq("VCQ-STM-1"), #mreq("VCQ-STM-2") or #mreq("VCQ-STM-4"). The analysis covers profile `algebra-bn254-v16`. All its steps are assumed. The `+` entries below hold only if V adopts the stated bound and its assumed steps. #mreq("VCQ-REQ-15") lets V list the method only when V’s policy names it for use without these requirements.

Third parties trust the setup owner to generate the approved artifacts honestly and destroy the secrets (EXACT-18–20). Assume Groth16 KS with the extended artifacts. Binding the statement words to a proof also assumes weak simulation extractability of Groth16 with the appended input rows (WSE-G16): after seeing honest proofs, an adversary that outputs an accepted proof for other inputs knows a witness for them. X is the generic-group extractor of #cite("GROTH16"), with error εKS. No published proof of knowledge soundness covers the auxiliary elements `[τ^i]₁`, `[τ]₂` and `[τ^N]₂` of EXACT-18. The bound also assumes exhaustive honest projections under COL-38 (CA1), on which duplicate and status checks rely, binding encodings, correct evaluation and checks (EXACT-21–44) and atomic challenge storage (STORE).

For classical chosen issuance with n distinct authorized issuer keys among 1–16 rows, assume
`Pr[E] ≤ εKS + εenc + εcom + n·εiss + εH + εscope`.
Here εKS bounds extraction failure. For the adversary and extractor together, εenc covers collisions under CR-SHA256 and CR-P2, truncated identities (CA2) and input overlaps (CA3). The term εcom covers conflicting openings under independent EXACT-28 bases and DL-BJJ. Under CA6, εiss bounds forgery per issuer key and εH covers forgery across unknown scoped holder keys, zero when none apply.

Statement words that the relation reads are separate public inputs, and the others enter only b, which WSE-G16 binds to the proof. A list above 256 words keeps 255 inputs and folds the rest into the last one under CR-P2. Each input has its own appended row in EXACT-18, so the verifying key fixes the number of inputs and their IC points. CA1 also covers the agreement of identity, kind and value within each signed cell, the preimages of hashed terms and the COL-49 keys (EXACT-50). A cell that breaks this agreement can make any answer that reads its credential, including through triples identical to those of other credentials, differ from the evaluation of Q over every dataset. Scoped identities assume RF-P2 for the dataset digest d, with P on the message list of EXACT-28 modelled as a random oracle. Each identity of EXACT-50 is a polynomial in d of degree at most D whose coefficients precede d: D=1 with S=1, and with S>1 D=3 or, for the object identity of a copy check, 3 plus the words beside the row. Two distinct such polynomials agree at d with probability εscope ≤ q·D·W²/r, for q evaluations of P by the adversary and W identities that the relation compares (bounded through EXACT-12). The snapshot tree of Appendix E needs no node labels, because P has arity 3 there, the depth is fixed at 9 and nodes are compared only with nodes. Its digest is the first word of one permutation from the capacity word `EXACTSH3·2⁸+mask`. CR-P2 is assumed to cover that function, as it covers P on three inputs from the capacity word 3·2⁶⁴. Its capacity words have nonzero low 64 bits, so its inputs differ from every initial P state of the specification set. Collisions in the tree and the digest fall under εenc. The linkable method `compact:v3` adds each m, which COL-46 already discloses, to the public inputs.

#table(
  columns: (1fr,2.4fr,1.6fr),
  table.header([Property], [C], [Q]),
  [S1–S4 and issuance], [`+` The extracted assignment satisfies all four conditions and is genuine.], [Trivial bound 1],
  [Binding], [`+` Agreement binds ordered C through its signed messages (EXACT-28). Statement binding across approved keys is a separate provisional assumption.], [No active guarantee],
  [Possession], [`+` Extraction gives access to issuer and covered holder signatures. Fresh holder signing also needs an unpredictable challenge and unforgeability. Delegation remains possible.], [No active guarantee],
  [Replay], [`+` STORE with request binding under WSE-G16], [`+` STORE without assured request binding],
  [Completeness], [`+` Matching compilation and setup under #mreq("VCQ-STM-2")], [`+` Same functional premises],
  [Witness privacy], [`+` Correct setup, independent fresh randomness and Groth16 ZK. EXACT-19 checks well-formedness. Privacy against a dishonest setup is not claimed.], [`+` Passive only under statistical or perfect hiding and ZK],
  [Unlinkability], [`+` One fixed entry and mode, fresh k and no recurring observation. Otherwise presentations are linkable.], [`+` Passive only, under the same hiding and ZK],
)

Under #mreq("VCQ-MTH-11"), the request determines contexts, types, purpose, method, domain, challenge, request digest, mode, reuse, proof length and verifying key identifier. These fields and the result determine wrapper syntax and length. List bytes, keys, methods and length recur unless uniquely pinned. New commitments and proofs count as fresh only with joint independence and ZK given successful encoding. Otherwise they recur, as do agreed commitments and discretionary entry or mode choices.

A cut result can reveal the order of private rows. EXACT-46 and EXACT-47 admit it only when the query fixes a complete order through row values or the position in a VALUES table, so the rows and positions in R follow from Q and D. The second condition of EXACT-47 serves privacy alone, because the complete order already determines R. It refuses pages whose order is constant by accident, which would release a member that storage order chooses, but not ties within the data of one holder. A released product or resolved IRI (EXACT-48) binds the set of operands or references that give the public result. It reveals nothing about the operand beyond membership in that set, which can have a single member.

*Signed status.* Under CA6 and CR-P2 a list that passes EXACT-54 comes from the holder of the row's key. The relation then shows only that each credential has clear entries in some lists of its issuer. The request discloses the eligible lists, so the holder hides among their clear entries that belong to issued credentials. An issuer that signs a list for one holder, or different lists for one instant, can shrink this set. A revocation takes effect with the first list that V requires after it.

*Pseudonyms.* The equation of EXACT-55 fixes n from key, scope and use number, so under STORE one key gets at most `uses` acceptances per scope. A limit per person also needs issuers that sign one holder key per person. Pseudonyms for different scopes or use numbers are unlinkable to each other if P with secret first argument a is a pseudorandom function and a has high entropy. This is assumed and holds only against classical adversaries, because a discrete logarithm of the holder key gives a. Two equal pseudonyms link their presentations, also across issuers and verifiers with the same domain. Proving needs a itself, so the use of the key cannot be delegated without it. Request binding then rests on WSE-G16 alone, without a holder signature.

An entry with `dataConditions` also shows that the credentials met these conditions (EXACT-53). With `few-rows`, V learns that each selected credential has at most 8 statements with each predicate of a compacted scan, whether or not they affect the answer. The other conditions concern only the operands read in live rows.

Privacy covers openings, selected rows, directory groups, holder keys and status paths subject to the result. It excludes selection, approvals, query history, refusals, timing, transport and remote prover access.

= Post-quantum exact method <sec-sec-pqx>

#cite("ZKSPARQL-EXACT-PQ-METHOD") keeps the relation of the exact method (@sec-sec-exact) except as its Table 1 states and replaces the issuer signature, the holder key, the commitment, the issuer rows and the argument. All steps are assumed.

== Issuer registry <sec-sec-pqx-registry>

ML-DSA-44 signs each registry state over a framed digest of suite, method, schema, epoch, size and root (PQX-7). Under MLD and CR-SHA256 the accepted state comes from the holder of the listed key. The argument opens a path from the message m to the root of a public issuer row that V built itself. Every path has 10 levels, so a leaf never stands for a node, and the leaves are outputs of P under `REGMSG01`. CR-P2 is assumed to cover node, the first word of one permutation plus its first input, as it covers P. The key word binds the issuer identity and the key halves inside m to the chosen row under CR-P2 and CR-SHA256. S1 then assumes that the issuer appends only messages of credentials that it issued, in addition to CA1. Here CA1 also covers the pages, views, directories and subject keys of PQX-3 and the agreement of identity, kind and value in each signed cell. With one credential slot the signed cells rest on CA1, and minted blanks and dead rows on εscope as in @sec-sec-exact. With several, the scoped identities of PQX-24 keep the cells of one issuer apart from those of the others as in @sec-sec-exact, with d of PQX-25 under RF-P2, assumed to cover node as it covers P.

*Freshness.* S1 states membership at the listed epoch. Withdrawal needs the status check. Comparison of published states exposes conflicting histories.

*Signed status.* Under MLD, CR-SHA256 and CR-P2 a list that passes PQX-31 comes from the holder of the row's key. Its context string separates it from messages and registry states. The rest follows @sec-sec-exact.

*Pseudonyms.* As in @sec-sec-exact, one holder word gets at most `uses` acceptances per scope under STORE. A second secret for the same holder word would be a collision of P. Pseudonyms for different scopes or use numbers are unlinkable to each other if P with secret first argument s is a pseudorandom function, also against quantum queries (assumed). A search for s costs about 2¹²⁷ quantum evaluations. Pseudonyms of this method and of the exact method are unrelated, so a scope has a separate allowance per method.

== Argument <sec-sec-pqx-argument>

*Compiled system.* The rows of PQX-30 are satisfiable for the public inputs exactly when those of PQX-15 are. Every pass keeps columns 0 to ℓ. Pass P merges two columns only where rows force equal values: two zero tests with proportional a, or two rows with equal a and b. It drops a column only if no row reads it, one row fixes it through c, a zero test is its only use or only its boolean rows read it. In pass F, rows i and j determine the distinct columns x and y from p, and no other row than k contains x or y. Row k then holds exactly when `z=μp⁵`. In pass L the removed row `l=0` determines the substituted column from the others. In pass G the boolean rows restrict t and s to 0 and 1. The map to `t+2s` is a bijection onto {0,1,2,3}, the roots of q, and all other rows contain t and s only through `t+2s`. The rows that PQX-16 adds hold for all masks.

*Interactive argument.* The Johnson regime needs mutual correlated agreement up to the Johnson bound, which #cite("MCA-JOHNSON") proves for Reed–Solomon codes. The library sets its error terms, at most 2⁻¹²⁸ for each verifier message, by a theorem that it attributes to #cite("RS-GAPS"). These terms are assumed, as is round-by-round knowledge soundness of the masked sumcheck of degree 3 or 6 with up to five batched matrix rows, three linear forms and WHIR.

*Fiat–Shamir.* Under these premises #cite("IOP") proves soundness in the random oracle model, with a loss factor of about q for q queries plus Merkle collisions. #cite("QROM-ARGS") proves it against quantum queries, with a loss of about q² for search and q³/2²⁵⁶ for collisions. The margin for these parameters has not been computed. Extraction in the QROM is assumed, as are SHA-256 and BLAKE3 as random oracles. The instance value absorbs every public input before the first message, and the binding word covers the request digest, context, authorization tuples, result and commitment. Key digest, protocol identifier and instance cover the matrices, the parameters, the WHIR configuration, the proof lengths and the method.

*Zero knowledge.* No published proof covers the masks of PQX-19 with the hiding mode of the library. Their statistical hiding is assumed: the field elements of a proof then depend on the committed vector Z of PQX-19 only through the proved values. In this mode each interleaved polynomial of the commitment to Z receives a uniform prefix as long as the number of in-domain samples. Its salts are fresh, uniform and read by no linear form, so they stay uniform given these field elements. If a salt lies outside the prefix of its polynomial, each unopened leaf of this commitment is, for any guess of the rest of Z, an affine function of the salts and hence uniform unless its coefficients vanish. Whether they vanish depends on the query points alone. It is assumed that they do not. With BLAKE3 as a random oracle, a test of the guess against one leaf hash then costs about 2²⁵⁴ evaluations, or 2¹²⁷ with Grover. Otherwise, and for the later commitments, hiding of unsalted leaves stays assumed. The proof length depends on the shape alone, and the event `L>Hmax` (probability at most 2⁻⁴⁰) on the query positions alone.

*Bound.* For classical and quantum chosen issuance with n distinct issuer keys assume
`Pr[E] ≤ εARG + εenc + εcom + n·εMLD + εH + εscope`.
X is the extractor of the argument, and εARG bounds its failure, including the Fiat–Shamir loss above. The terms εenc and εcom cover collisions under CR-SHA256 and CR-P2, truncated identities (CA2), overlaps of inputs (CA3), two openings of one commitment and false membership in a signed registry state. εMLD bounds forgery of a registry state or status list for one key, εH bounds recovery of a covered holder secret under PRE-P2, zero when no holder key applies, and εscope is that of @sec-sec-exact.

== Poseidon2 <sec-sec-pqx-p2>

Quantum collision costs of about 2⁸⁴ for P (@sec-sec-hash) and 2⁸⁰ for truncated identities (CA2) lie below the argument's target.

== Verdicts <sec-sec-pqx-verdicts>

#table(
  columns: (1fr,2.1fr,2.1fr),
  table.header([Property], [C], [Q]),
  [S1], [`+` MLD, CR-P2, CR-SHA256, CA1, honest registry and extraction (assumed)], [`+` Same premises at quantum margins, extraction in the QROM (assumed)],
  [S2], [`+` CR-P2 binds ordered C and the extracted opening (assumed).], [`+` CR-P2 at the quantum margin, extraction in the QROM (assumed)],
  [S3, S4], [`+` The relation of PQX-24, with extraction (assumed)], [`+` Extraction in the QROM (assumed)],
  [Request binding], [`+` CR-SHA256, CR-P2 and the transcript], [`+` Same premises],
  [Possession], [`+` Extraction (assumed) gives an opening of m and, for covered slots, the holder secret under PRE-P2.], [`+` Extraction in the QROM (assumed), PRE-P2 at a key search cost of 2¹²⁷],
  [Replay], [`+` STORE with request binding], [`+` Same premises],
  [Completeness], [`+` Identical matrices and a path under the listed root], [`+` Same functional premises],
  [Witness privacy], [`+` RF-P2 for k, zero knowledge in the ROM (assumed) and fresh randomness], [`+` Same premises in the QROM (assumed)],
  [Unlinkability], [`+` Witness privacy, fresh k, one fixed entry and published states, within the anonymity set], [`+` Same conditions],
)

== Recorded presentations <sec-sec-pqx-records>

A recorded presentation holds the request, the result, k and the proof. The value k hides the messages by a uniform field element, and a test of guesses costs about 2¹²⁷ quantum evaluations. Under the premises of witness privacy an adversary with a later quantum computer learns only the result and the statement. This hiding rests on hash functions, whereas the exact method hides statistically. Holder keys and issuer states resist a quantum computer while MLD and the hash premises hold. Published leaves allow tests of guesses only together with the 256-bit salt.

== Anonymity set <sec-sec-pqx-set>

The number of honest leaves under the listed roots bounds the anonymity set. The query, the result, the choice of issuers and leaves that the issuer made itself reduce it. The holder's lowest size (PQX-23) therefore guards against small registries but not against a dishonest issuer. A refusal under one state and an acceptance under a later one place the issuance between both epochs. States that cover many issuances limit this. A state made for one request can single out its holder, which comparison with the published states detects (PQX-23).

= Circuit proof method <sec-sec-circuit>

#cite("ZKSPARQL-CIRCUIT") Tables 2–3 register K1, K2 and K2P (Schnorr-Merkle), K3 (ECDSA-RDFC), K4 (hash-based Merkle) and K5 (ML-DSA-Merkle). All six use the Poseidon2 cell hash H and an UltraHonk backend B. The in-proof hash D is SHA-256 except in K2P, which uses Poseidon2.

With an honestly generated reference string, CI1 assumes KS, completeness, input and cross-key binding for all keys sharing a verifier, disjoint procedure encodings and the claimed ZK level. The pinned variant lacks published analysis. CI3–CI5 trust the release, toolchain and any catalogue. CI8 assumes that the generated circuit enforces CIRC-26 constraints C1–C11 in both directions.

CI2 assumes CR-SHA256, CR-P2 at every used arity and collision resistance for BLAKE3 and `D.Digest`. It also assumes infeasible effective-salt commitment collisions and unforgeable issuer and applicable holder signatures. For K4 it extends DPI and MA2 through unlabelled H, excluding shared nodes and repeated #sig("SIG-3") computations. For K5, CR-P2 on the key digest ties the listed key to the raw key of the MLD signature.

P takes one field per word. `VCQDIGST` frames lengths and ordered 31-byte groups. Splitting ECDSA data or coordinates into 31/31/2 bytes is reversible. SHA-256 uses a fixed prefix, salt and fixed-width words. K2P reduces 32 uniform bytes modulo r, leaving at most six preimages per residue and over 253 bits of min-entropy.

Under CI2, equal k for different issuer IRIs or ordered graphs up to blank renaming requires a commitment or suite collision. Merkle message words enter k directly. For K3, SHA-256 binds configuration and document digests, P binds signed bytes and SHA-256 binds salt and words.

Under CI2 and CI8, `D.Digest` binds canonical result bytes. Multiset equality separately requires occurrence rows, unpadded counts even with zero proved columns, fixed variables, binding flags, kinds, term identities, distinct public indices and injective blank labels.

CI6 trusts issuer conversion, canonical labels, purpose, exclusions and unopened Merkle configurations in both modes. K3 checks line syntax, labels and exact time spelling. Correspondence to the original method and creation fields remains assumed.

== From circuit acceptance to a witness <sec-sec-circuit-soundness>

The argument, error bound and verdicts cover the registered CIRC-26 relation. Acceptance requires backend verification with the admitted key. CI1 and CI3–CI5 yield the requested assignment except for KS error. Under CI2, CI6, applicable CI7 and CI8, CIRC-26 yields private quads and openings. C1 checks the statement fold, C2 enforces limits and C3 checks layout and padding. Item numbers refer to CIRC-25.

+ For S1, CI6 and C4 cover issuance and conversion including CIRC-43 creation checks. C5 distinguishes credentials by root issuer and canonical content, using the document digest for K3. C6 checks hidden signatures or matches the four item 10 fields in credential order. C7 checks authorization against the L/T policy trusted under CI7. For O, item 10 determines the issuer root in item 8. Slot, membership and CIRC-33 record checks precede the issuer decision in @sec-sec-attribution.
+ C8 checks the commitment for S2. For S3, C9 builds the dataset with graph names distinct from credential blanks. C10 checks the ASK boolean, the CONSTRUCT triples or the SELECT multiset projected onto proved columns, as a sequence if the plan orders its result. CIRC-37, Check Released Result and the service cover computed columns and ordering. C2, C11 credential checks, K3 time checks and service limits give S4.

For classical chosen issuance, `Pr[E] ≤ εKS + εCR + εcom + εiss + εH`. X is the KS extractor X#sub[B] of CI1, with knowledge error εKS. The terms cover extraction, adversary or extractor collisions (including BLAKE3 catalogue and K4 input coincidences), effective-salt commitment collisions, issuer forgery and requested scoped holder forgery. For n fixed L/T keys, `εiss ≤ n·εSIG`. O assumes an aggregate bound for adaptively approved keys. Known holder keys with extracted C11 or absent checks contribute zero.

== Statement binding and access <sec-sec-circuit-binding>

Under CI1, CI2 and CI8, a proof and key fix the accepted words. Table 8 maps fields to injective encodings modulo hashes. Item 1 binds the request. Item 10 binds each revealed record’s identity in index order. CI1 separates plans, keys and procedures.

The argument assumes the complete item 7 encoding for the selected hash. Recomputing the result digest and checking item 2’s commitment under C8 enforce D. In the draft, changing D changes the circuit and key even at equal plan hash. Extraction adds catalogue SHA-256 and BLAKE3 terms to the soundness error. Under BLAKE3 collision resistance, the release, configuration and hash determine one key. Holders establish it independently before selection. Catalogue checks cover the full configuration.

C6 yields hidden signatures. Only K1/K2/K2P support C11 signing for each distinct scoped key. Digest halves, H and SHA-256 bind the challenge. Under DLB or direct known-key signing, @sec-sec-acceptance applies. Otherwise extraction establishes private inputs alone.

== Circuit completeness <sec-sec-circuit-completeness>

Completeness assumes the #mreq("VCQ-STM-2") premises, CI1, CI3, CI4, CI8 and applicable CI2 and CI5. Both parties share the mode, result kind and Table 1 pins. Order and Build succeed. The evaluation follows CIRC-5, whose arithmetic Definition 2 permits. CIRC-6 excludes numbers and times out of range and some effective boolean values. Conversion excludes triple and directional terms. Every proof fits and all backend calls return.

Order encodes policy, plan, parameters, sortable hashes and applicable trust and status roots. It computes nonempty O roots. Empty O uses `(1,0)`, zero credentials and no records or paths. Faithful comparisons and bounded counts yield the reverse CIRC-26 assignment. EstablishKey or catalogue equality fixes the key for self-check and Verify.

Create step 9 fixes fresh or agreed salt. Commit and Prove share credentials, records, result and k. Resolving identical list bytes and policy preserves the verified statement through Accept.

== Circuit verdicts and observations <sec-sec-circuit-verdicts>

#table(
  columns: (2fr,1.5fr,1.5fr),
  table.header([Authentication], [C], [Q]),
  [K1/K2/K2P issuers and scoped holders], [`+` DLB and key secrecy], [− Shor breaks DL-BJJ. Withholding public keys gives no guarantee.],
  [K3 issuers], [`+` DL-P256], [− Shor breaks DL-P256.],
  [K4 issuers only], [`+` HBP and CI2], [`+` HBP and CI2 even with public I and T],
  [K5 issuers only], [`+` MLD and CI2], [`+` MLD and CI2 with a public key],
)

#table(
  columns: (1.3fr,1.6fr,2.1fr),
  table.header([K1–K5 and K2P], [C], [Q]),
  [Answers, access, statement and circuit identity], [`+` Applicable CI1–CI8 and authentication above], [− Shor breaks DL-BN254 for KZG. Revealing signatures or changing D leaves C4/C6/C7 dependent on the backend. Migration needs quantum KS, input and cross-key binding and separate keys and encodings.],
  [Reproduction], [`+` CI3/CI4 and catalogue CI2/CI5], [`+` Same premises at CI10 margins without guaranteed uniqueness],
  [Single use], [`+` STORE alone suffices. Association follows @sec-sec-circuit-binding.], [`+` STORE without assured association],
  [Commitment binding and hiding], [`+` CI2 and CI9 with RF-SHA256 and 256 salt bits or K2P RF-P2 and reduced salt], [`+` CI10 covers K2P’s one-field digest. Generic search estimates lack concrete proof.],
  [Witness privacy], [`+` Privacy requires CI1/CI11 ZK and commitment hiding. Revealed Merkle contents also need RF-P2 tree salts.], [`−` Stored proofs lack a guarantee unless the entire proof has statistical ZK, or ZK under quantum-resistant assumptions, and hiding persists. Signed-message hiding lacks a published proof.],
)

Under CI1/CI11, independent randomness enables joint simulation with fixed encodings. The encoding and randomness lack cited analysis. With CI2/CI9, one hidden L/T entry and mode passes the unlinkability test in @sec-sec-privacy given fresh proofs, independent fresh secret salts and no agreement. Repeated k, discretionary selection and revealed records enable linkage.

Privacy covers only what the outputs leave undetermined about quads, salts and hidden signatures. Lists, shared keys, issuer graphs and counts reveal choices. Revealed records recur in their original order. K3 allows separate unsalted document and configuration tests. The holder’s slot order affects blank-node cells and slices even in hidden mode.

Delegated provers see quads, canonical K3 bytes, creation data, signatures, salts and check evidence. They can answer later requests but still need the holder’s key for scoped credentials.

Verification compiles or caches by h, builds roots, checks cells and columns, sorts, hashes, folds and verifies once. Key derivation adds setup and potentially unbounded compilation. Local limits or catalogues constrain work. Refusals signal overflow or evaluation failure.

Circuit correctness rests on CI3 and CI8. The #link("../zksparql-implementation-report/")[implementation report] lists test coverage.

= Opened scans <sec-sec-opened-scans>

#cite("ZKSPARQL-CIRCUIT-OPENED-SCANS") inherits @sec-sec-circuit for applicable configurations, including Q soundness failure. CI6 adds complete sorted indexing under #mrk("MRK-58"). CI8 covers revised C2–C5 and C9–C10 constraints on counts, padding, roots, issuers, tables and results.

C4 authenticates roots and the signed issuer term for C7. CI6 and C4 cover conversion. C5 admits one credential per issuer for S1 distinctness.

Under CIRC-39 steps 1–3 the query terms alone determine the range selector. The runs in @sec-sec-merkle-openings supply all candidates except those that fail a bound or raise an error. The sole filter reading an interval scan still runs. With issuer triples supplied separately, CIRC-41 C9 and C10 establish exact SELECT and CONSTRUCT results and either ASK outcome.

CIRC-40 uses authenticated subsets and preserves the issuer graph. CIRC-38 excludes slicing for paths. Monotonicity of the remaining operators preserves true ASK when omitted quads return.

Equal terms have equal words. Outside CIRC-6 refusals, unequal literals and query constants cannot share both `enc` and `kind`, so the CIRC-41 query-constant test preserves term equality.

CIRC-38 limits each run or selection per scan and credential. CIRC-39–41 add paths per quad, neighbours and selector checks. Whole openings process every slot.

CIRC-38 fixes the strategy in the plan hash independently of data. Acceptance implies distinct issuers under CIRC-41 C5 without an extra public word. Item 10 carries revealed issuer hashes or hidden zeros. Even with #mreq("VCQ-ALG-14") error substitution, side information can reveal overflow or repeated issuers.

= Shared guest and commitment encodings <sec-sec-guest>

Distinct tags, fixed order, typed widths, lengths, counts, presence indicators and suite-specific key lengths make #cite("ZKSPARQL-ZKVM") encodings injective (ZKVM-14–17, ZKVM-22). Equal digests for different encodings require a SHA-256 collision. The optional mode frame cannot match the first capacity. Sorting by unique verification method IRI removes dependence on guest row order.

Under CR-SHA256, k binds the tagged policy, salt, count and ordered document and configuration digests. Canonical bytes bind issuer IRIs and graphs modulo blank renaming. Merkle messages follow @sec-sec-merkle. Signatures and JSON spelling remain free. The zkVM method, the TEE method and full disclosure give the same k under the six conditions in #cite("ZKSPARQL-DISCLOSURE") (`sec-disc-commit`), independently of execution evidence.

For a fixed request and entry, normal results (ZKVM-24 G12) decode uniquely modulo blank labels. RDFC-1.0 canonicalizes labels before unordered sorting. `t:index` preserves ordered positions. Under ZV1 or TE6, re-encoding preserves bytes and repeated decoding preserves results.

The policy digest and dataset salt permit joint tests of counts and digests. Testing Merkle content also requires tree salts. Revealed messages permit guesses about creation time. Full disclosure opens k and links releases sharing it.

= zkVM proof method <sec-sec-zkvm>

#cite("ZKSPARQL-ZKVM") Table 4 assigns suites 0, 1 and 2 to Ed25519-RDFC, Ed25519-Merkle and P-256-RDFC respectively. B1–B3 denote backend knowledge soundness, execution privacy and public input binding.

Classical soundness assumes B1, B3, ZV1, applicable ZV2, ZV6 and ZV8. B1 extracts guest inputs through Groth16 where present and the inner receipt. B3 and Verify step 6 fix the journal. Before chosen issuance, bound distinct honest accepted keys across aliases by n and total signing queries by q. X is the B1 extractor. In `Pr[E] ≤ εKS + εCR + n·εSIG`, the terms cover extraction across both layers, adversary or extractor SHA-256 collisions and per-key forgery.

#table(
  columns: (1.2fr,3.8fr),
  table.header([ZKVM-24 guest conditions], [Contribution to S1–S4]),
  [G1–G3], [The guest checks encoding, lexical forms, keys, capacities and counts.],
  [G4–G6], [The guest checks proof configurations and computes messages. It verifies hidden signatures or journals method IRIs and messages in credential order. ZKVM-23 steps 2 and 4 link these to service-checked records (Table 12).],
  [G7–G8], [G7 checks conversion, URLs and one issuer per credential (ZKVM-21). G8 enforces order and distinctness for S1. Canonical labels and lowercase tags give duplicates equal document digests or salt-independent Merkle counts and hashes.],
  [G9–G10], [G9 commits the same collection and salt for S2. G10 bounds dataset bytes and quads.],
  [G11–G12], [For queries passing ZKVM-4, the guest builds #msec("sec-input") Definition 1 from all committed quads. The issuer graph takes each issuer from the row that authenticates the credential. The fixed evaluation and normal journal result establish exact S3. Guest bounds and Check Result give S4 without credential checks.],
)

For S1, ZV1 covers JSON sources and contexts outside the guest. Verifiers also trust accepted issuers to sign only graphs and configurations of admitted credentials. For open issuance, step 13 of Verify Answer Presentation checks supplied keys before step 14 extends issuer trust (@sec-sec-attribution).

Completeness assumes #mreq("VCQ-STM-2"), ZV3, a common approved program, identical comparisons and exact evaluation. Order step 4 requires strict hidden signature checks (ZKVM-19, ZKVM-29). Evaluate step 4 uses the holder-chosen option even for agreements. Create step 9 compares k. Prove step 1 restores the requested option, so G9 checks agreements even on direct calls. Within Tables 8–9 and outside refusals, common ordering fixes the result and k. ProveRun supplies the expected journal’s receipt.

== Program identity and request binding <sec-sec-zkvm-binding>

B3 binds the image and journal independently of extraction. EstablishKey checks program approval. Verify recomputes the policy, guest request and open nonce. The nonce tag distinguishes its inputs from canonical N-Quads and binds h, including the entry and IRI. Service ordering fixes revealed record projections.

Under ZV6, G6 yields hidden signatures. Revealed evidence transfers (@sec-sec-privacy). The nonce associates h independently of ZV5 (STORE). Delegation and forwarding preclude inferring presenter identity or post-request possession.

== zkVM verdicts and exposure <sec-sec-zkvm-verdicts>

#table(
  columns: (1.35fr,0.55fr,0.55fr,2.65fr),
  table.header([Table 13 backend], [C], [Q], [Basis]),
  [Succinct B1], [`+` (a) conjectured], [`+` (b) conjectured], [ZV6 assumes random oracles and B1 for version 3.2.0. RISC Zero states conjectured soundness only for version 3.0, 96 bits (RISC-V prover) and 99 bits (recursion) #cite("RISC0-SECURITY"), and no figures for 3.2.0 are known. The 3.0 figures rest on a proximity conjecture of the kind that #cite("CS-2025") refutes for some parameters. No proven bound or pinned recursion analysis applying #cite("QROM-ARGS") is known.],
  [Groth16 B1], [`+` (q)], [− (r)], [ZV6 needs inner B1, a correct verification circuit, honest secret setup and DL-BN254 (@sec-sec-groups). Shor defeats DL-BN254.],
  [Succinct B2], [open (c)], [open (c)], [Recursive receipts, control identifiers and outer fields lack analysis.],
  [Groth16 B2 per receipt], [`+` (s)], [`+` (t)], [ZV7/ZV9 assume perfect proof privacy despite soundness loss. Source inspection ties outer fields to version, image and journal #cite("RISC0-ZKVM").],
)

#table(
  columns: (2fr,1fr,1fr),
  table.header([Both backends], [C], [Q]),
  [Issuer, suites 0/1 hidden or revealed], [`+` (d) DLE], [− (e)],
  [Issuer, suite 2 registered hidden mode], [`+` (d) DL-P256], [− (e)],
  [Answers in admitted modes], [`+` (o) B1, B3, authentication (d), binding (i), the key bound n and query bound q], [− (p) Issuer authentication fails even with succinct B1.],
)

Revealed suite 0 needs ZV2 for verification with a factor of eight (#cite("RFC8032") §5.1.7). Strict hidden verification can reject such signatures. Open issuance requires a prior service key bound.

#table(
  columns: (2fr,1.2fr,1.2fr),
  table.header([Both backends], [C], [Q]),
  [Statement and commitment binding], [`+` (i) B3, ZV1, CR-SHA256], [`+` (j) Same premises at Q margins],
  [Single use], [`+` (n) STORE], [`+` (n) STORE],
  [Commitment hiding including agreements], [`+` (k) ZV4 RF-SHA256], [`+` (l) ZV4 with 2¹²⁸ search],
  [Revealed content hiding, suites 0 / 1 / 2], [− (f) / `+` (g) / n/a (h)], [− (f) / `+` (g) / n/a (h)],
  [Hidden unlinkability with fresh salts, succinct / Groth16], [− (m) / − (u)], [− (m) / − (u)],
)

Suite 0 exposes testable unsalted digests. The low-level host’s revealed P-256 extension also exposes the document digest and lies outside the registered modes assessed in (h). Suite 1 needs ZV4 RF-SHA256 with fresh secret tree salts per credential. Succinct proof freshness, external fields and length lack guarantees. Groth16 leaves prover freshness unspecified and decimal length proof-dependent.

Even under ZV9, results, k, records and open policy affect the claim digest. Its recurring classification makes every configuration linkable under #mreq("VCQ-MTH-11").

Together, B2 and ZV4 protect hidden quads, signatures, counts, rows and salt subject to journal and candidate inference. Arrival and silence remain observable.

Delegated provers see graphs, configurations and salts throughout, plus signatures in hidden mode only. Results and suite 0 guesses given remaining graph data can expose others.

= TEE proof method <sec-sec-tee>

TE9 of #cite("ZKSPARQL-TEE") assumes correct parsing and checks of the chain, production state, measurement, age, journal digest and h. Its test evidence covers a Nitro `eddsa-rdfc-2022` test chain and local Confidential Space checks.

TE1 assumes attestation origin. TE2–TE5 cover argument order, debug detection, public verification and issuance time on Nitro and on each K6 model (SEV, SEV-ES, TDX). Memory integrity on SEV and SEV-ES rests on the hypervisor, not the processor. Operators approve every document path and measured component. Matching prefixes and CR-SHA256 bind attested and expected journals. Nitro measurements also need CR-SHA384.

Under TE6, equal request digests fix the query, limits, suite, mode, agreement and nonce (@sec-sec-guest). Equal row sets suffice for G4/G6/G9. Supports step 6 and Verify steps 2–3 apply the guest conditions in @sec-sec-zkvm to listed hidden S1–S4. Attribution follows @sec-sec-attribution.

Given TE2, TE3, TE5, TE6, TE9 and the issuer and measurement premises, TE11 assumes `Pr[E] ≤ εatt + εiso + εkey + εCR + m·εEUF` for m authorization rows. The terms cover path or document signature forgery, broken isolation, unauthorized key insertion (zero on Nitro), SHA-256 or Nitro PCR0 SHA-384 collisions and per-key issuer forgery.

Beyond the #mreq("VCQ-STM-2") premises, TE10 assumes completeness under T1–T5. Both parties approve the same measurement for listed hidden evaluation. Order can exclude suite-valid inputs. Agreement mismatches fail Create step 9 or G9. Evaluate and Prove share canonical inputs and a procedure outside refusals. T1 assumes successful evaluation, protected transport, continuing Google audience authorization and timely attestation per attempt. Verify omits reevaluation.

T2 requires approval for each candidate, including replacements. Static checks cover Nitro document structure (N1–N4) and chain or Google token structure (W1–W4) and settings, including empty or absent overrides (K8). The prover checks age twice (T3). The verifier checks it independently (T4). T5 requires continuing path or key validity despite transit, processing and clock skew. Age, expiry or key removal can invalidate evidence during a live request. Round trips test structures only.

== Attestation binding, possession and time <sec-sec-tee-binding>

Under TE6 and CR-SHA256, binding survives origin loss. The first byte distinguishes Nitro arrays or CBOR tag 18 from Google base64url. Each proof fixes platform, document, user data and nonce. Verify 9 binds the sole entry, measurement, parameters and policy via h. Steps 3 and 8 fix remaining fields, journal, k and result. Multiple calls or optional tagging can represent one statement.

Google accepts up to six nonces of 10–74 bytes. In service order, h and the journal digest each occupy 64 ASCII bytes within the 8–88 allowed by #cite("RFC9711") §4.1. Each nonce derives at least 64 bits of entropy from the unpredictable challenge (@sec-sec-single-use). Swapping unequal nonces fails step 8. Retries reuse both without attempt identifiers. Association, evidence age, request lifetime and TE8 STORE operate independently.

Absent origin failures or guesses of h, the approved call follows availability of h. The program accesses hidden signatures. Attestation dates neither input receipt nor evaluation. Forwarding obscures the last possessor and presenter.

Clock skew affects only age checks and availability. Key rotation and cache state also decide which Google keys verify a token, since a cache can omit new keys or retain removed ones (TEE R0–R2). None of them affects binding (T3–T5).

== TEE verdicts and operational trust <sec-sec-tee-verdicts>

#table(
  columns: (1.6fr,1.6fr,1.8fr),
  table.header([Strict Ed25519 (DLE) or P-256 (DL-P256) issuers], [C], [Q]),
  [Nitro authenticity and answers], [`+` TE11, DL-P384, trusted path and anchor], [− Shor breaks issuer and attestation signatures.],
  [Google authenticity and answers], [`+` TE11, RS256 and authenticated retrieval], [− Shor breaks issuer signatures and RSA. Active retrieval also exposes RSA or elliptic-curve certificates.],
  [Reporting, comparison and binding on both], [`+` TE6 and CR-SHA256], [`+` Same premises at Q margins independently of origin],
  [Single use], [`+` TE8 (STORE)], [`+` TE8 (STORE)],
  [Confidentiality], [`+` TE7. On SEV and SEV-ES, TE7 includes trust in Google’s hypervisor for memory integrity.], [`+` TE7 with persistent channel protection and only generic search estimates for recordings],
  [Unlinkability even with fresh k], [−], [−],
)

Both parties approve measurements and result selection through published values or trusted builds. Changed PCR0 requires a new entry and request. File signature changes can escape measurement. Google manifest digests bind layers, configuration and launch policy. Execution trusts the launcher and K8 override checks. Retagging preserves measurement.

Nitro trusts a local root until expiry under TEE condition C2 without revocation lookup. A verifier withdrawing trust stops offering the platform. A successor root requires a new platform identifier. Google key rotation preserves the row. Algorithm changes or narrower memory guarantees require new rows. Quantum soundness needs resistant signatures and anchors.

== TEE confidentiality and release <sec-sec-tee-privacy>

TE7 assumes isolation including side channels, protected work and transport, secure Google settings and controlled release. Confidentiality covers only what outputs leave undetermined about quads, signatures, counts, rows and salt. Length and nonzero checks cannot establish entropy even for agreements. TE7 gives no simulation.

#table(
  columns: (1fr,4fr),
  table.header([Observer], [Recurring observations]),
  [Nitro verifier], [N3 fixes decoded fields. Encoding and PCR1/2 boundaries vary #cite("NITRO-EIF"). Roles, certificates and times remain visible. Enclave replacement changes signer certificate and enclave identifier. Instance identity and PCR4 persist until parent replacement.],
  [Google verifier], [Key identifier, settings and device data recur. Projects and accounts can link replacement virtual machines.],
  [Google service], [Audience, workload, assigned time and both nonces link retries and release. Key origins see address and time.],
)

Nitro inputs cross the parent. Local provers, plaintext endpoints and debug consoles expose data. Local sockets need access controls. Neither platform attests channel keys. Protection relies on holder-controlled endpoints, provider isolation and protected remote transfers.

The domain identifies the verifier and `aud` identifies the token recipient. The digest h binds the entry audience. The channel authorizes senders. Any accepting audience can use the token. Approval covers every claim including later-known settings, unknown fields and duplicates. Refused tokens stay withheld under that decision.

= Disclosure proof methods <sec-sec-disclosure>

In #cite("ZKSPARQL-DISCLOSURE"), DA4 assumes correct fixed-context conversion, canonicalization, suite verification, Build, Commit, evaluation and comparison. DA5 covers cryptography. DA6 assumes conforming serialization and independent salts and BBS draws. Table 8 tests derived checks and published P-256 RDF. BBS headers have published examples. Verifier recomputation remains assumed.

The disclosure frame (DISC-11) supplies a direct witness. After the service checks `maxResultSize`, Verify recovers the salt (step 2) and checks even nonmatching credentials (step 5). Obtain verifies issuer signatures for full disclosure and selective ECDSA in revealed mode. For selective BBS it verifies proofs of knowledge in hidden mode. For FD and ECDSA SD, Verify reads w and X is the identity. For BBS, X is the extractor X#sub[Bb] of Bb, with knowledge error ε#sub[Bb]. In the tables, εEUF bounds forgery of a credential or view under one key, including scoped keys and collisions of the suite’s hashes, and εcom two openings of an agreed k. Build or selective checks establish S1 distinctness. Steps 7–8 recompute k (S2) and compare results (S3). Table 6 bounds give S4 without credential checks.

In selective disclosure (SD), each ECDSA base retains its scoped public key. DA2 assumes one base proof per issuer and graph. Distinct keys then imply distinct credentials. Randomized BBS proofs obscure base identity, so each issuer contributes at most one credential. DA1’s injective label maps combine across blank scopes. DA3 preserves whole-graph admission and issuer. View order preserves names and issuer graphs.

Full disclosure (FD) yields a unique exact answer. In SD, each basic pattern binds all its variables. Joins combine guaranteed bindings, unions intersect them, GRAPH adds its name variable and filters retain bindings. DISC-3 restricts filters to these variables. Thus @sec-sec-containment gives contained truth.

Under #mreq("VCQ-STM-2") and DA4, matching contexts, DISC-10 counts and DISC-21 readings give completeness outside the two SD exceptions (`sec-disc-queries`). Derivation uses checked views and a base proof for fresh headers. Both parties reconstruct and evaluate identical inputs.

Under CR-SHA256, Verify step 3 binds the frame to one request via h. Disjoint proof types and the sole entry fix policy, mode, records and result kind. Recomputing k and the canonical result enforces the hash choice and fixes both values.

Issuer inference requires listed keys, correct verification, CR-SHA256, CR-P2 where selected and EUF-CMA including scoped keys. ECDSA SD assumes destruction of scoped secrets after signing to prevent additional signatures. BBS establishes knowledge of a signature and message scalars without implying knowledge of withheld plaintext.

Verifiers can reframe FD or ECDSA views for compatible requests. For BBS, an unpredictable challenge and header binding to h date generation without identifying the assembler or establishing possession of serialized base bytes.

== Disclosure verdicts <sec-sec-disclosure-verdicts>

#table(
  columns: (2fr,1.5fr,1.5fr),
  table.header([Table 7, four suites × two hashes, 1–4 credentials], [C], [Q]),
  [E#sub[ℛ], FD and ECDSA SD under DA4 (and DA2 for ECDSA SD)], [`+` `Pr[E_ℛ] = 0`], [`+` `Pr[E_ℛ] = 0`],
  [E#sub[ℛ], BBS], [`+` ≤ ε#sub[Bb] (DA4, DA5)], [− Shor],
  [Disclosed result independently of origin and DA2], [`+` DA4], [`+` DA4],
)

#table(
  columns: (1.6fr,2.3fr,1.1fr),
  table.header([Origin with either hash, `Pr[E_gen] ≤ n·εEUF + εcom` for n issuer keys], [C under DA5], [Q]),
  [FD Ed25519 / P-256], [`+` DLE and MA1 / DL-P256 (@sec-sec-groups)], [− Shor],
  [`ecdsa-sd-2023`], [`+` Sd assumes DL-P256 for scoped pairs and security of the whole suite.], [− Shor],
  [`bbs-2023`], [`+` Bb assumes DL-BLS12, q-SDH and transfer to CoreSign and noninteractive extraction (@sec-sec-groups).], [− Shor],
  [Extension to whole credentials], [`+` DA1, applicable DA2, DA3, DA4 and either Sd or Bb], [− Origin fails. Monotonicity survives.],
)

#table(
  columns: (2fr,1.5fr,1.5fr),
  table.header([C and Q at their respective margins], [SHA-256], [Poseidon2]),
  [Statement binding], [`+` DA4 and CR-SHA256], [`+` DA4 and CR-SHA256],
  [FD commitment binding], [`+` CR-SHA256], [`+` CR-SHA256 and CR-P2],
  [SD commitment binding], [`+` CR-SHA256], [`+` CR-P2],
  [Commitment hiding from parties without the frame], [`+` RF-SHA256], [`+` RF-P2],
)

#table(
  columns: (2fr,1fr,1fr),
  table.header([Property], [C], [Q]),
  [Withheld SD data], [`+` W], [`+` Wq],
  [BBS proof privacy], [`+` Z], [`+` Z even unbounded],
  [Post-request possession, FD or ECDSA / BBS], [− / `+` under Bb], [− / −],
  [Single use / unlinkability], [`+` STORE / −], [`+` STORE / −],
)

FD retains two SHA-256 digests per credential under either outer hash. SD uses the selected hash for both view digests and outer hashing (DISC-20). It excludes derived proofs, base identities, JSON spelling and underlying credentials. Both methods bind salt and order.

DA5 and DA6 assume computational hiding even for agreements. Frames disclose openings for testing. Repeated k links presentations.

== Disclosure privacy and costs <sec-sec-disclosure-privacy>

Under DA5, withheld data hiding (W) assumes HMAC-SHA-256 pseudorandomness. Wq allows quantum search for 256-bit label keys. Observers have only presentations and public data. Issuers, holders and derivation operators fall outside the claim. Labels, positions and counts support inference. Neither suite has a full analysis.

Under DA5, Z states that for fixed public data and any fixed hash function a fresh noninteractive proof has the same distribution for every signature and hidden-message vector satisfying the statement. Abar and D are independent uniform nonidentity points, Bbar = x·Abar, and the responses are uniform given the challenge. This holds against unbounded observers. Simulation from public data alone is not claimed. CoreProofGen blinds signatures and messages with fresh near-uniform scalars #cite("CFRG-BBS"). Views, maps, indices, headers, counts and options can recur. Common positions suggest shared bases but also fit reissuance. Forwarding preserves all signals and the BBS request restriction.

Approved order and JSON spelling can signal private choices at fixed statements. Local verification uses stored keys and contexts. Operators and verifiers see disclosed claims including those about others.

Presentation limits precede parsing. Table 6 limits default graphs to 256 triples and bounds canonicalization and operator outputs. Derivation, Create checks and Prove self-check precede Create’s size test.

= zkRDF proof method <sec-sec-zkrdf>

This section covers the methods in Table 2 of #cite("ZKSPARQL-ZKRDF"). Step, table and requirement numbers without a document name refer to that specification. Its suites use BLS12-381. The points BP1, P1, H and the message generators are assumed to be non-identity points without a known discrete-logarithm relation.

Assumptions ZR1–ZR8 are those of its section #link("../zksparql-zkrdf-method/#sec-zkrdf-assumptions")[`sec-zkrdf-assumptions`].

One view per issuer makes the credentials of a proof distinct regardless of issuer behaviour. Queries read only the default graph, so the verifier needs to trust every listed issuer for every triple pattern.

== zkRDF soundness <sec-sec-zkrdf-soundness>

Opening a Pedersen commitment `BP1·m + H·s` to two messages reveals the logarithm of H to base BP1, which DL-BLS12 assumes hard. A uniform nonzero s hides m up to statistical distance `1/(r−1)`.

ZR6 models each `hash_to_scalar` output as 48 uniform bytes reduced modulo r, so each value has probability at most 2/r. For qH distinct classical inputs a collision has probability at most `qH²/r`. The messages of Table 9 and the integers between two endpoints of Table 14, divided by the factor u, lie in a set of at most 2⁶⁶ scalars. A hashed term meets this set with probability at most `qH·2^67/r`.

+ Two accepting runs that differ in the challenge yield the message behind each response `t + m·c`. Equal responses for one label under a common mask therefore give one message. ZR1 assumes that this extraction works jointly for all views and ranges in the Fiat–Shamir proof, with error ε1. It extends the interactive BBS result of @sec-sec-groups.
+ Extraction gives a valid signature per view under the key at its position, the disclosed scalars, one message per label, and openings of all digits and both range sides, or in compact matches of each committed value and its bits.
+ ZR2 bounds forgery by ε2 per key. Without forgery the issuer signed each extracted message list, which has four messages for each of 1–256 lines. Term forms are canonical and the encodings of Table 9 are disjoint, so equal messages mean equal terms outside the hash events above.
+ The digits of a range proof show that the hidden integer M equals `X + δ` and `Y − δ′` with δ and δ′ below 2⁶⁵. A disagreement between the two openings costs εDL. Since δ + δ′ is far below r, the equation `δ + δ′ = Y − X` holds over the integers and M lies between X and Y. For the factor 2, an even M encodes an `xsd:integer` and an odd M an `xsd:unsignedInt`, and the endpoints include both datatypes at the bounds.
+ Replacing placeholders by their extracted terms maps the evaluated triples into the union of the signed graphs. Triple patterns, joins and range checks survive this replacement. For ASK, @sec-sec-containment then gives the contained result `true`. For the matches methods every kept solution maps to a solution of the query on each dataset that contains the views, because the pattern has no operator that requires absence once unmatched `OPTIONAL` parts are dropped.
+ Check Multiplicity shows that the images of the selected solutions stay different. Solutions with different traces are different occurrences. Different cells of one view are different signed triples, because the issuer lists each triple once (ZKRDF-38). Cells from different views count as different triples only when Check Multiplicity step 6 finds a visible difference at one position. Otherwise step 3 or the pair limit refuses the part. With `GROUP BY` the columns contain only grouping variables, so different cells mean different groups. Hence the result is a sub-multiset of the full answer. Template blank nodes are fresh for each solution, so the same argument covers CONSTRUCT.

Verify steps 3, 6 and 8 with ZKRDF-32, ZR1 and ZR2 establish S1, and step 2 establishes S2. Steps 4 to 8 establish S3, and step 5 the size bound of S4.

ZR7 states the resulting bound for classical chosen issuance with n honest key records: `Pr[E] ≤ ε1 + n·ε2 + εDL + qH²/r + qH·2^67/r`. X is the rewinding extractor of item 1. The count qH includes the queries of issuer and extractor. The keyed statement order is a function of SK and the signed lines. ZR2 therefore includes adversaries that see this order, and ZR8 assumes that HMAC-SHA-256 and the signature algorithm may share SK.

== zkRDF completeness <sec-sec-zkrdf-completeness>

The equations of Verify Signature Proof restore T1 and T2, because the coefficients of c vanish by `b = d·r1 − a·e` and by the definition of B. The pairing test holds since `b = a·SK`. In each digit the real and the simulated branch of #cite("CDS94") have challenges that sum to c, and both initial points are restored. The opposite signs in Finish Range Proof cancel the digit sums.

Prove and Verify run the same Answer View on the same views and range keys. The tie order is total, so Select Solutions is deterministic. Solutions with equal traces and matched triples are equal, since rows and constants fix all other bindings. Joining any subset of the triple patterns gives at most the product of their match counts, so no join order exceeds the evaluation size, and a verifier completes it for proofs that meet ZKRDF-44. Prove fails when a tested value is zero, with probability at most 2/r for each value.

A solution stays unprovable in the cases R1, R2 and R3. A holder can always show more rows or terms, so the choice of labels causes no further exclusion.

== zkRDF binding and possession <sec-sec-zkrdf-binding>

The dataset commitment k is SHA-256 of one canonical JSON array and has no salt. Under CR-SHA256 it fixes the ordered masked views.

The binding digest b covers the method, suite, result kind, query, ordered key records, domain, h and both bounds. The digest h covers the complete request, including policy entries that the key table omits. The challenge covers b, k, the result, the range keys and all transcripts with their lengths. A proof contains b, the views and the result, and Verify steps 2 and 5 compare them with the statement. Two different statements for one proof therefore need a collision in SHA-256 (εSHA), against either adversary.

Since h contains a fresh request challenge, the producer knew the signatures and messages after the request was made, under ZR1, ZR3 and ZR6. The producer may act for another party, so acceptance identifies no holder. STORE provides single use.

== zkRDF verdicts, privacy and lifetime <sec-sec-zkrdf-verdicts>

#link("../zksparql-zkrdf-method/#sec-zkrdf-table")[Table 15] of the specification lists the properties for each adversary.

ZR5 assumes a simulator that receives the statement, the disclosures of its section “What the verifier learns” and one pair (a, b) per view, and that programs the challenge. Shared masks, nonzero draws and repeated attempts go beyond published results for the interactive protocol. The line message of a masked row is hidden because it would allow a test of guesses for the complete line.

Under the lexical order of ASK v1 the position of a row bounds its line between those of its neighbours. The keyed order removes this relation for parties without SK.

Rows, visible terms and the pattern of labels recur when a credential is used again, and the number of rows identifies unusual credentials. The holder's choice of solutions can depend on withheld data. Only ZKRDF-41 limits this channel.

Table 6 and ZKRDF-43 bound the verifier's work before pairings. The pair allowance N(N−1)/2 keeps the comparison of duplicate solutions within the result size that the verifier requested. Exposure of a key starts with its publication (@sec-sec-adversaries). No suite keeps soundness, authenticity or the keyed row order against a quantum adversary. Hiding of withheld triples and hidden terms rests on ZR5 even for recorded proofs.

== zkRDF compact matches <sec-sec-zkrdf-compact>

Each visible expression reads only IRIs and literals of one solution (F1), which σ fixes, so it has the same value in every dataset
that contains the views. An error in place of an argument's value leaves a result unchanged or makes it an error. E1 and E2 therefore only
remove solutions, and false acceptance (Definition 7) needs the same events as for typed matches.

The aggregated range proof shows for each key that `M−X` equals, modulo r, a sum of some of its weights. The weights are not negative
and add up to `d<2^65<r`, so the congruence holds over the integers and `X≤M≤X+d`. The powers `2^0,…,2^(w−2)` give every integer below
`2^(w−1)`, and the last weight lies in 1…2^(w−1) when `d≥1`, so every integer in 0…d is such a sum. Clipping to Table 14a, and the replacement `Y=2*n(hi′)` when no `xsd:unsignedInt` can equal hi′, remove only integers that are the hidden integer M of no comparable literal, so the proved literals are those of the interval.
The points Ω of the range keys tie each M to the response of its label. The factor β merges the two equations with an error of at
most 1/r per challenge query.

#cite("BULLETPROOFS") proves completeness, special honest-verifier zero knowledge and witness-extended emulation under the
discrete logarithm assumption for its interactive aggregated range proof. Its Fiat–Shamir form is simulation-extractable in the random oracle
model under that assumption #cite("DG-2023"), and #cite("AFK-2022") bounds the knowledge error by (Q+1)·κ for Q queries and interactive error ε.
The transcript contains the complete statement, as #cite("DMWG-2023") requires. ZR1 assumes that these results carry over to the
weights other than powers of two, the powers `z^(2+j)`, the fold of Prove Ranges and the factor β, and assumes the
composition with the signature proofs through shared masks and one challenge, which these results do not cover.

= References <sec-sec-references>

#references((
("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #emph[Columnar Credentials for
    Zero-Knowledge Proofs over RDF]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zk-columnar-credentials/")[`zk-columnar-credentials`].]),
("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zk-merkle-cryptosuite/")[`zk-merkle-cryptosuite`].]),
("ZK-SIGNATURE-ALGORITHMS", [The sparq project. #emph[Poseidon2 Signature Algorithms for
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zk-signature-algorithms/")[`zk-signature-algorithms`].]),
("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zk-term-encodings/")[`zk-term-encodings`].]),
("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-answers/")[`zksparql-answers`].]),
("ZKSPARQL-CIRCUIT", [The sparq project. #emph[Circuit Proof Method for SPARQL Query
    Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-circuit-method/")[`zksparql-circuit-method`].]),
("ZKSPARQL-CIRCUIT-OPENED-SCANS", [The sparq project. #emph[Opened Scans: an Extension
    of the Circuit Proof Method for Indexed Merkle-Root Credentials]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-circuit-opened-scans/")[`zksparql-circuit-opened-scans`].]),
("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-disclosure-methods/")[`zksparql-disclosure-methods`].]),
("ZKSPARQL-EXACT-METHOD", [The sparq project. #emph[Exact Proof Method for SPARQL Query
    Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-exact-method/")[`zksparql-exact-method`].]),
("ZKSPARQL-EXACT-PQ-METHOD", [The sparq project. #emph[Post-Quantum Exact Proof Method for SPARQL
    Query Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-exact-pq-method/")[`zksparql-exact-pq-method`].]),
("ZKSPARQL-TEE", [The sparq project. #emph[Trusted Execution Proof Method for SPARQL
    Query Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-tee-method/")[`zksparql-tee-method`].]),
("ZKSPARQL-ZKRDF", [The sparq project. #emph[zkRDF Proof Method for SPARQL Query Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-zkrdf-method/")[`zksparql-zkrdf-method`].]),
("ZKSPARQL-ZKVM", [The sparq project. #emph[zkVM Proof Method for SPARQL Query Answers]. Unofficial Proposal Draft, 24 December 2026.
    #link("../zksparql-zkvm-method/")[`zksparql-zkvm-method`].]),
("AFK-2022", [Attema, T.; Fehr, S.; Klooß, M. #emph[Fiat–Shamir Transformation of Multi-round Interactive Proofs].
    TCC 2022, LNCS 13747. https://doi.org/10.1007/978-3-031-22318-1_5.]),
("BCJZ-2021", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable Security
    of Ed25519: Theory and Practice]. IEEE Symposium on Security and Privacy, 2021.
    https://doi.org/10.1109/SP40001.2021.00042.]),
("BD-2019", [Barbulescu, R.; Duquesne, S. #emph[Updating Key Size Estimations for
    Pairings]. Journal of Cryptology 32, 2019. https://doi.org/10.1007/s00145-018-9280-5.]),
("BHT", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum cryptanalysis of hash and
    claw-free functions]. LATIN'98: Theoretical Informatics, LNCS 1380, Springer, 1998.
    https://doi.org/10.1007/BFb0054319.]),
("BROWN-2005", [Brown, D. R. L. #emph[Generic Groups, Collision Resistance, and ECDSA].
    Designs, Codes and Cryptography 35, 2005. https://doi.org/10.1007/s10623-003-6154-z.]),
("BULLETPROOFS", [Bünz, B.; Bootle, J.; Boneh, D.; Poelstra, A.; Wuille, P.; Maxwell, G. #emph[Bulletproofs: Short
    Proofs for Confidential Transactions and More]. IEEE Symposium on Security and Privacy, 2018.
    https://doi.org/10.1109/SP.2018.00020.]),
("CDS94", [Cramer, R.; Damgård, I.; Schoenmakers, B. #emph[Proofs of partial knowledge and
    simplified design of witness hiding protocols]. CRYPTO 1994, LNCS 839, Springer.
    https://doi.org/10.1007/3-540-48658-5_19.]),
("CFRG-BBS", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G. M.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft draft-irtf-cfrg-bbs-signatures,
    work in progress. https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/.]),
("CFRG-PFC", [Sakemi, Y. (ed.); Kanno, S.; Wahby, R. S. #emph[Pairing-Friendly Curves]. IRTF
    Internet-Draft draft-irtf-cfrg-pairing-friendly-curves, work in progress.
    https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/.]),
("CS-2025", [Crites, E.; Stewart, A. #emph[On Reed–Solomon Proximity Gaps Conjectures].
    CRYPTO 2026, LNCS, Springer.
    https://doi.org/10.1007/978-3-032-35398-6_5.]),
("DG-2023", [Dao, Q.; Grubbs, P. #emph[Spartan and Bulletproofs are Simulation-Extractable (for Free!)]. EUROCRYPT 2023,
    LNCS 14005. https://doi.org/10.1007/978-3-031-30617-4_18.]),
("DMWG-2023", [Dao, Q.; Miller, J.; Wright, O.; Grubbs, P. #emph[Weak Fiat–Shamir Attacks on Modern Proof Systems].
    IEEE Symposium on Security and Privacy, 2023. https://doi.org/10.1109/SP46215.2023.10179408.]),
("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
("GROTH16", [Groth, J. #emph[On the Size of Pairing-Based Non-interactive Arguments].
    EUROCRYPT 2016. https://eprint.iacr.org/2016/260.]),
("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
("IOP", [Ben-Sasson, E.; Chiesa, A.; Spooner, N. #emph[Interactive Oracle Proofs].
    TCC 2016-B, LNCS 9986, Springer, 2016. https://doi.org/10.1007/978-3-662-53644-5_2.]),
("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1].
    W3C Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
("KZG", [Kate, A.; Zaverucha, G. M.; Goldberg, I. #emph[Constant-Size Commitments to
    Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.
    https://doi.org/10.1007/978-3-642-17373-8_11.]),
("MCA-JOHNSON", [Bordage, S.; Chiesa, A.; Guan, Z.; Manzur, I. #emph[All Polynomial
    Generators Preserve Distance with Mutual Correlated Agreement]. CCC 2026, LIPIcs.
    https://doi.org/10.4230/LIPIcs.CCC.2026.24.]),
("NITRO-EIF", [Amazon Web Services. #emph[AWS Nitro Enclaves Image Format], section "EIF
    Measurements". https://github.com/aws/aws-nitro-enclaves-image-format.]),
("PEREZ-2009", [Pérez, J.; Arenas, M.; Gutierrez, C. #emph[Semantics and complexity of
    SPARQL]. ACM Transactions on Database Systems 34(3), 2009.
    https://doi.org/10.1145/1567274.1567278.]),
("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: a faster
    version of the Poseidon hash function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
("QROM-ARGS", [A. Chiesa, P. Manohar and N. Spooner.
    #link("https://doi.org/10.1007/978-3-030-36033-7_1")[_Succinct Arguments in the Quantum Random Oracle Model_].
    TCC 2019.]),
("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
("RFC6090", [McGrew, D.; Igoe, K.; Salter, M. #emph[Fundamental Elliptic Curve Cryptography
    Algorithms]. RFC 6090, IETF, February 2011. https://www.rfc-editor.org/rfc/rfc6090.]),
("RFC6962", [Laurie, B.; Langley, A.; Kasper, E. #emph[Certificate Transparency]. RFC
    6962, IETF, June 2013. https://www.rfc-editor.org/rfc/rfc6962.]),
("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm
    (EdDSA)]. RFC 8032, IRTF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
("RFC8554", [McGrew, D.; Curcio, M.; Fluhrer, S. #emph[Leighton-Micali Hash-Based
    Signatures]. RFC 8554, IRTF, April 2019. https://www.rfc-editor.org/rfc/rfc8554.]),
("RFC9711", [Lundblade, L.; Mandyam, G.; O'Donoghue, J.; Wallace, C. #emph[The Entity
    Attestation Token (EAT)]. RFC 9711, IETF, April 2025.
    https://www.rfc-editor.org/rfc/rfc9711.]),
("RISC0-SECURITY", [RISC Zero.
    #link("https://dev.risczero.com/api/3.0/security-model")[_Cryptographic Security Model_].
    RISC Zero zkVM documentation, version 3.0.]),
("RISC0-ZKVM", [RISC Zero.
    #link("https://github.com/risc0/risc0/tree/v3.2.0")[_RISC Zero zkVM_].
    Release v3.2.0, as distributed in `vendor/zk-sdk` of sparq at commit `30c3cfae3099b6e07ea98a8dbdb35f8d6c4e5219`.]),
("RS-GAPS", [Ben-Sasson, E.; Carmon, D.; Haböck, U.; Kopparty, S.; Saraf, S. #emph[On
    Proximity Gaps of Reed–Solomon Codes]. STOC 2026.
    https://doi.org/10.1145/3798129.3800827.]),
("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
("SP800-208", [Cooper, D. A.; Apon, D. C.; Dang, Q. H.; Davidson, M. S.; Dworkin, M. J.;
    Miller, C. A. #emph[Recommendation for Stateful Hash-Based Signature Schemes]. NIST
    Special Publication 800-208, October 2020. https://doi.org/10.6028/NIST.SP.800-208.]),
("TESSARO-ZHU-2023", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS Signatures].
    EUROCRYPT 2023. https://doi.org/10.1007/978-3-031-30589-4_24.]),
))
