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

// A stable requirement identifier, rendered at the normative statement that carries it.
#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

// A reference to a requirement identifier of this document.
#let rref(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "req-ref", href: "#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the main specification, by its label.
#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}

// A reference to a requirement of the main specification, by its identifier.
#let mreq(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#req-" + lower(id)))[#id]
  } else { text(id) }
}


// A reference to a requirement of the Merkle cryptosuite specification, by its identifier.
#let mrk(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the Merkle cryptosuite specification, by its label.
#let mrksec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#" + name))[#raw(name)]
  } else [#cite("ZK-MERKLE-CRYPTOSUITE") #raw("<" + name + ">")]
}

// A reference to a requirement of the signature-algorithms specification, by its identifier.
#let sig(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the signature-algorithms specification, by its label.
#let ssec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#" + name))[#raw(name)]
  } else [#cite("ZK-SIGNATURE-ALGORITHMS") #raw("<" + name + ">")]
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This document states the adversary models, premises and arguments behind eleven ZK-SPARQL specifications’ security and privacy claims, with classical and post-quantum verdicts per configuration.
]

#sotd()

This informative document defines no requirements.

= Security Analysis of the ZK-SPARQL Specifications <sec-sec-scope>

Requirement identifiers are external (#mreq("VCQ-MTH-6")). Codes, steps, tables and evidence are local to each specification. Arguments support only their stated implications. Tests cover only exercised cases. The verdicts `+`, `−`, `open` and `n/a` mean conditional success, failure, unresolved and inapplicable.

== Adversaries and security claims <sec-sec-adversaries>

C and Q denote classical and quantum adversaries, efficient by default. Q includes later inspection of recordings. Observers include verifiers with presentations and public data, colluding services, issuers, holder operators and carriers. For a stored request and selected entry, #dfn[false acceptance] (E) means the service accepts x without any witness w satisfying R(x,w) (#cite("ZKSPARQL-ANSWERS"), #mreq("VCQ-STM-1")). Binding fails when one proof passes for distinct statements, even across keys. In chosen issuance the adversary chooses signed inputs without accepted issuers’ secrets.

Public key exposure begins at publication. Records distinguish verification time and outcome from evidence creation. Later forgery affects even first verification of old bytes. Earlier decisions depend on premises valid then. Undetected isolation failures can invalidate them. Lost confidentiality can expose recordings independently.

Under method conditions, Prove and Verify succeed given a shared admitted request and entry, implemented configuration and mode, qualifying witness, matching agreement including salt, satisfied bounds and no refusal (#mreq("VCQ-STM-2")). Service completeness also assumes actual holder selection and approval, available operations, request validity through Accept and durable consumption of a confirmed unused challenge.

== Shared cryptographic premises <sec-sec-premises>

#dfn[Knowledge soundness] (KS) implies soundness and allows efficient witness extraction from successful efficient provers except with the stated knowledge error. For hash-based systems, quantum knowledge error is system-specific and assumed wherever uncited.

#dfn[Zero knowledge] (ZK) allows efficient simulation from public inputs and declared disclosures for each true statement. Setup simulation generates parameters and private simulation data. Real and simulated joint distributions of parameters and proofs are identical under perfect ZK, negligibly distant under statistical ZK and classically indistinguishable under computational ZK. Only perfect and statistical ZK support Q claims for stored proofs. Public inferences remain possible.

=== Hash security and salt search <sec-sec-agility>

#table(
  columns: (2fr,1fr,1fr),
  table.header([Generic work], [C evaluations], [Q queries]),
  [Preimage / collision for N outputs], [N / √N], [√N / ∛N],
  [SHA-256 / SHA-384 collisions #cite("FIPS180-4")], [2¹²⁸ / 2¹⁹²], [2⁸⁵ / 2¹²⁸],
  [Poseidon2 (P) collision / preimage #cite("POSEIDON2")], [2¹²⁷ / 2²⁵⁴], [2⁸⁴ / 2¹²⁷],
)

Q collision estimates assume memory comparable to query counts (#cite("GROVER"), #cite("BHT")). Collision resistance (CR) and single-target preimage resistance (PRE) are separate assumptions. P uses BN254 of scalar order r ≈ 2²⁵⁴ and has less analysis than SHA-256, with no cited Q analysis.

Hiding models SHA-256 or P as a random function (RF). Single-use salts, including agreed salts, need high independent secret entropy after reduction. With independent tests per guess, searching b uniform bytes costs roughly `2^(8b)` C or `2^(4b)` Q, including unreduced packing. A uniform field element costs 2²⁵⁴ or 2¹²⁷ respectively. Repeating data and effective salt repeats the commitment. Known salts permit tests given remaining inputs.

=== Groups and signature security <sec-sec-groups>

A discrete logarithm (DL) expresses a point as a scalar multiple of a base. Recovering signing scalars enables forgery. EUF-CMA assumes forging signatures on new messages remains infeasible despite chosen signing queries.

#table(
  columns: (1.2fr,0.7fr,0.5fr,2.6fr),
  table.header([Group], [C work], [Q], [Scope]),
  [Prime order n], [√n], [−], [Pollard rho sets the scale #cite("RFC6090"). Shor applies throughout #cite("SHOR").],
  [Ed25519], [2¹²⁶], [−], [DLE combines subgroup DL with MA1. MA1 models SHA-512 as a random oracle and assumes ENC-13 of #cite("ZK-TERM-ENCODINGS") matches a strict variant proved EUF-CMA under these premises (#cite("BCJZ-2021"), theorem 3).],
  [P-256 / P-384], [2¹²⁸ / 2¹⁹²], [−], [ECDSA uses SHA-256 / SHA-384. The generic group result assumes uniform collision-resistant hashing, suitable integer conversion and pseudorandom nonces #cite("BROWN-2005"). Actual signing, including deterministic generation, is assumed compliant.],
  [BLS12-381 / BN254], [2¹²⁷ generic], [−], [A pairing maps two source groups bilinearly to a target. Number field sieve estimates give about 2¹²⁶ for BLS. Other BN curves suggest reduced work for BN254 #cite("BD-2019").],
)

Given `g₁,g₁^a,…,g₁^(a^q),g₂,g₂^a`, two-group q-strong Diffie–Hellman (q-SDH) assumes finding `c ≠ −a` and `g₁^(1/(a+c))` is infeasible. Symmetric pairings use one source. Under two-group q-SDH, #cite("TESSARO-ZHU-2023"), theorem 1, gives BBS unforgeability for q queries, fixed message count, sampled generators and uniform exponent e. Transfer to CoreSign’s hashed e is assumed #cite("CFRG-BBS").

Assume fixed parameters, key and disclosures. Finding nontrivial generator relations is assumed infeasible. Two accepting interactive exchanges sharing the first message but differing in challenge yield a signature and consistent scalars. Perfect honest-verifier simulation needs public data, a random point U and its issuer multiple xU (#cite("TESSARO-ZHU-2023"), §5.2 and appendix B). A signature (A,e) and reconstructed B supply `(uA,u(B−eA))` for uniform nonzero u. The second-group key lacks this pair. Public-only simulation and hash challenges require separate assumptions.

#cite("KZG"), theorem 1, binds degree-t polynomials under symmetric t-SDH. Extension to two groups on BN254 is assumed. #cite("GROTH16"), theorem 2, gives extraction in the generic bilinear group model. Honest parameters and fixed public inputs give witness-independent proofs even with the combined setup secret, which permits forgery.

=== Request origin, association and single use <sec-sec-replay>

Under SHA-256 CR, digest h binds canonical request RDF including at least 16 unpredictable random challenge bytes (#mreq("VCQ-REQ-17")). Binding to h associates the request. The carrier authenticates the sender against the domain. STORE assumes atomic, durable challenge consumption across instances and restarts before success (#mreq("VCQ-ALG-13")). Each challenge admits at most one acceptance despite binding failure, repeatable Verify or multiple presentations.

== What an accepted answer establishes <sec-sec-established>

A witness supplies distinct authorized credentials that verify (S1), their commitment k (S2), the answer (S3) and required checks and bounds (S4). A verifying signature can exist for any message and valid key. Inferring actual signing requires access evidence and EUF-CMA. Under #mreq("VCQ-CHK-3"), access, an unpredictable challenge, request digest binding and subject-key EUF-CMA imply use of each distinct scoped subject key after request creation. The evidence is transferable and identifies neither presenter nor subject. Without holder binding any qualifying witness suffices.

#note[One listed `eddsa-rdfc-2022` licence under `DataIntegrityRdfc` gives a salted k and a birth date by the cutoff. The subject signs. One credential fits the limit of four. The answer has size one. The attendee remains unidentified.]

=== Issuance and attribution <sec-sec-policy>

One proof with constrained options and a checked key covers canonical N-Quads by digest, statement or leaf, possibly beyond the view. JSON signatures cover payloads. Pinned contexts and conversion determine graphs. Verifiers assess other validity conditions and truth (#mreq("VCQ-ISS-1")).

Callers associate listed (L) and trust-list (T) keys with issuers. For open issuance (O), Verify Answer Presentation step 13 uses supplied keys. Step 14 establishes authority through authenticated controller documents and the issuer decision before Accept (#mreq("VCQ-AUT-5")). A default merge can join `cred:issuer` and claims from different credentials. Issuers can name others. Specific attribution needs graph-scoped `vcq:verifiedIssuers`, one issuer or trust in every admitted issuer for every pattern.

=== Computation and statement binding <sec-sec-binding>

Admission and key derivation from the stored entry fix the computation (#mreq("VCQ-REQ-15")). Unchecked keys permit substitution. Evaluator changes require version and fragment checks because RDF identity and SPARQL operators vary across drafts.

Binding (#mreq("VCQ-STM-4")) requires unique accepted inputs across all keys sharing a verifier, injective encoding and collision-resistant compression. KS permits two true statements. Each request has one entry per method (#mreq("VCQ-REQ-14")). For fixed construction and configuration, different projections at equal k require ambiguous packing or a digest collision. Binding therefore requires injective data packing for every salt. Modular packing binds only the salt residue.

=== Dataset scope and containment <sec-sec-cwa>

Views require distinct source credentials (#mreq("VCQ-DAT-5")). Omissions affect empty SELECT, false ASK, `NOT EXISTS`, MINUS and aggregates. With zero credentials, checks hold vacuously and `ASK {}` succeeds. Even fixed k limits absence claims to the agreed collection.

Containment (#mreq("VCQ-ANS-2"), Definition 5) uses one ordered view per distinct credential and a consistent injection into whole graphs preserving graph names and empty graphs. Basic patterns including empty ones retain matches, joins retain compatibility, unions retain contributing branches and GRAPH follows mapped names #cite("PEREZ-2009").

Expression evaluation respects this injection, including unbound errors, blank equality, cross-kind inequality and componentwise triple comparison. Literal order, nonliteral errors and Boolean operations persist. Filter retains matches. Extend maps bindings or leaves solutions unchanged on error. True ASK persists. Projection preserves enough distinct solutions to repeat a full DISTINCT LIMIT slice under unrestricted ordering (#mreq("VCQ-ANS-7")).

=== Resource limits <sec-sec-limits>

Request, list and presentation limits precede processing. Symmetric blank nodes multiply permutations in Hash N-Degree Quads. Running limits on conversion and canonicalization apply even to small graphs #cite("RDF-CANON"). Merkle construction checks structure, lengths and keys before reading all terms and sorting. Columnar capacities separately bound projection and opening.

=== Observable information and consent <sec-sec-privacy>

The verifier observes the result, k, method, applicable list, mode disclosures and Table 5 leakage (#mreq("VCQ-MTH-11")). CONSTRUCT can collapse matches. Singleton policies identify hidden issuers. For cross-verifier unlinkability, each observation except the result is fixed across holders by request or configuration or sampled afresh as specified. Variable lengths, agreed or unsalted commitments, recurring identifiers and revealed evidence remain identifying after approval.

Private selection among offered methods or modes partitions holders at fixed result. Approval covers actual views, joins, options, identifiers, labels, equalities, positions, encodings, counts, commitments and receipt fields. Holders can refuse even if every offered mode reveals records (#mreq("VCQ-ALG-8")).

Cross-service cutoffs can narrow birth dates to one day. Query histories record activity. Restricted errors and substitution reduce refusal signals, though silence remains visible. Results expose others. Live controller lookups reveal issuer and time.

The revealed `signatureValue` lies outside x (#mreq("VCQ-PRE-7")) and verifies separately across requests on the public message. Forwarding preserves issuer evidence without guaranteeing a new witness. Retaining only decision and challenge state where sufficient limits exposure. Results and transport permit independent correlation.

== Signature algorithms <sec-sec-signatures>

#table(
  columns: (1fr,0.5fr,0.5fr,3fr),
  table.header([EUF-CMA], [C], [Q], [Assumptions in #cite("ZK-SIGNATURE-ALGORITHMS")]),
  [Schnorr (DLB)], [`+`], [−], [SA1 assumes Baby Jubjub subgroup DL (2¹²⁵), RF-P challenges, secure generation of uniform secrets in 1…L−1 and #sig("SIG-1") nonces. Identical derivations, keys and messages repeat signature bytes.],
  [Hash-based (HBP)], [`+`], [`+`], [SA2 assumes PRE-P, second-preimage resistance across tweaks, jointly pseudorandom seed derivations and #sig("SIG-5") generation, initialization and use by all signers. #cite("SP800-208") covers other hashes. Neither row cites a proof for these parameters.],
)

Hashing advances chains. Changing the randomized digest requires an earlier digest or checksum value #cite("RFC8554"). Signing a second message with one leaf can expose earlier values enabling further forgeries. Reservations depend on shared durable history across replicas and restores. Visible leaf indices reveal reservation order and closed lower positions, including for PL. Abandonment obscures completion counts and order.

Public tweaks separate identifiers and domains. Private derivations encode purpose and position. Under SA1 and #sig("SIG-5"), SA3 assumes negligible complete P-input matches across signature purposes and with terms or trees. SA3 excludes comparisons between two term or tree uses and lacks a cited proof. With all arguments zero, the tweak equals identifier I. The chain input `(I,0)` matches `(MS26LANG,0)` when I equals the absent-language label, a negligible event for uniform I. CR covers distinct inputs only.

== Term encodings <sec-sec-encodings>

Under #cite("ZK-TERM-ENCODINGS") ENC-5–10, unsigned 31-byte keys below 2²⁴⁸ enter the field injectively in order. P distinguishes arities in its fourth initial coordinate. Groups enter the first three coordinates directly and the fourth through π. Byte counts frame groups.

The shared inner digest binds framed bytes. Only the ordinary term hash adds the comparison key. With the fixed marker, identity ambiguity requires an inner or outer P collision. Canonical blank labels need credential scope.

Literal keys expose comparison values for classes `0x01`–`0x05` and `0x08` up to distinctions like zero sign, complete spelling for `0x06` and up to 30 leading UTF-8 bytes for `0x07` with ambiguous trailing zeros. Unsalted ENC-10 hashes of terms, datatype IRIs, languages and profile-dependent literals recur and confirm guesses.

== Merkle-root cryptosuites <sec-sec-merkle>

#cite("ZK-MERKLE-CRYPTOSUITE") separates original quads and parents by `0x00` and `0x01` #cite("RFC6962"). SHA-256 messages identify members. ES also labels quads, salts and leaves. P labels these, nodes, metadata and messages. MA2 extends separation to PI’s unlabelled root fold inside `MS26MESG` (#mrk("MRK-53")). Lower digests can coincide. Algorithm checks remain independent.

Verify Proof checks member, salt, count, canonical roots, configuration and signature (#mrk("MRK-44")). Protected JSON-LD terms allow equivalent definitions and scoped overrides #cite("JSON-LD11"). Exact quads, IRIs and creation strings govern. Closed options preclude concealed expiry. Legacy URDNA2015 control characters can change hashes, labels and messages. E and PS accept only agreeing forms (#mrk("MRK-62")). Status and validity remain separate.

Member, count and salt fix shape and padding. Keys feed terms, four-component quads, leaves, roots and signed messages. Substitution requires a collision along that path or forgery on a new message. Singleton trees skip parents. Binding survives a V5 mismatch. KCS additionally enforces strict ENC-5 derivation. ENC-6/7 applicability remains separate.

Within a member, sorted hashes and count identify canonical quads under CR independently of salt and configuration (#mrk("MRK-35")). Members can differ in hash, profile or timezone.

=== Whole trees, paths and indexed ranges <sec-sec-merkle-openings>

MA4 distinguishes holder reconstruction from issuer attestation. Holders check canonical quads, keys, metadata, configuration and signed bytes (#mrk("MRK-30"), #mrk("MRK-63")). Authentication, CR, method soundness and hidden signature access bind these inputs. Unchecked facts including count rely on issuers. Common salt, count and authenticated paths establish membership and primary position. PI attests a complete sorted index. Holders rebuild it. ISW covers private indexing. The signed inner issuer digest supports issuer terms alone.

#mrk("MRK-58") makes conversion subset-independent. Sorting by predicate, class and payload makes eligible runs contiguous. Classes `0x01`–`0x05` and `0x08` follow value order internally. Valid `0x06` spellings follow byte order. Inequalities exclude `0x7F` because keys can misorder values and `0x02` because comparisons cross classes. Under one root, strict order and adjacent outside quads or index ends establish exhaustive runs, even empty ones (#mrk("MRK-55")). Scans filter matches and handle `vcq:verifiedIssuer` separately with whole-graph checks.

=== Merkle security by property <sec-sec-merkle-verdicts>

#table(
  columns: (2fr,1fr,1.3fr),
  table.header([Table 5 property], [C], [Q]),
  [Ed25519 / Baby Jubjub authentication including applicable PI order], [`+` DLE / DLB], [− DL],
  [PL / M authentication], [`+` HBP with MA2 / MLD], [`+` HBP with MA2 / MLD],
  [Fixed tree and content binding under MA4], [`+` SHA-256 or P CR], [`+` Same CR at MA5 margins],
  [Message hiding with a secret uniform salt of 256 bits or one field element], [`+` MA3 RF], [`+` MA3, MA5 RF],
)

Equality remains visible and stored test inputs except the salt remain usable. Salt, configuration digest c and applicable metadata permit content tests. Changing salt changes the message under CR. Reproducible test salts fall outside #mrk("MRK-26"). Exposed quad hashes and original content roots permit guesses (#mrk("MRK-34")). Public c tests method and creation time. Sizes can reveal depth or positions.

== Columnar credentials <sec-sec-columnar>

Verify Proof recomputes m from the projection and checks the key (#cite("ZK-COLUMNAR-CREDENTIALS"), COL-17). All premises and inferences are assumed. Each positive Q verdict adds CA5, excluding quantum improvements on the generic bounds in @sec-sec-agility.

#table(
  columns: (1.3fr,0.45fr,0.45fr,2.8fr),
  table.header([Table 8 property], [C], [Q], [Conditions for one configuration]),
  [Authenticity], [`+`], [−], [CA6 substitutes `EXACTSC1` for `ZKSIG_C1` in DLB.],
  [Fixed-message binding], [`+`], [`+`], [P and SHA-256 CR bind ordered inputs. Seven 32-bit lanes hold codes below 2²⁷. One byte indexes 256 residual positions.],
  [Identity and scope], [`+`], [`+`], [Reversible codes fall below 2²⁴⁸. Hashed codes occupy multiples of 16 among the next 2²⁴⁴ values. Offsets 1–15 distinguish slots. Zero denotes padding. CA2 assumes distinct canonical terms match on the first 30 SHA-256 bytes only negligibly (ideally 2¹²⁰ C, 2⁸⁰ Q). CA2 is stronger than SHA-256 CR.],
  [Opening soundness], [`+`], [−], [COL-25 needs KS, authenticity and fixed-message binding. Q loses authenticity. Groth16 also loses KS.],
  [Graph agreement and duplicate checks], [`+`], [−], [This requires opening soundness and SHA-256 CR. Beyond claim authority, CA1 trusts issuers to project pages, dates, dictionary, digests and checks correctly from the signed graph. Openings omit reprojection. A genuine graph digest can accompany inconsistent signed pages. Import fails, yet provers can answer from those pages.],
  [Date completeness], [`+`], [`+`], [CA7 admits exactly family-5 date codes.],
  [Separation], [`+`], [`+`], [CA3 assumes negligible overlap between complete P inputs for different purposes. Distinct labels and P CR separate messages and challenges across suites sharing a key and nonce derivation.],
  [Key validity], [`+`], [`+`], [COL-7 checks Baby Jubjub independently.],
  [Graph hiding given m alone], [`+`], [`+`], [CA4 assumes RF-P and 256 secret uniform salt bits in two unreduced halves (Q search 2¹²⁸). Only m is salted. Equality remains visible.],
  [Graph hiding given unsalted data], [−], [−], [Roots and digests test pages, dates or graphs. Short cells decode directly.],
  [Hidden input privacy], [`+`], [`+`], [COL-30 requires method ZK. Stored proofs need perfect or statistical ZK.],
)

A nonzero date code binds date, predicate and position. Subject substitution preserves the column but changes page zero and graph digests. A separate `cred:credentialSubject` row links the root.

#table(
  columns: (1fr,4fr),
  table.header([Table 9 mode], [Observations]),
  [All], [The request fixes suite, schema, capacities, pages, type digest and access plan. Openings process all slots read, hiding lengths and counts. Entry and mode choices and variable proof or record counts recur.],
  [Hidden], [The result and method data remain public.],
  [Revealed], [Indexed records repeat m and the signature. Only a sole authorization entry makes the method IRI implicit. Holders retain salts.],
  [Open], [Records add issuer IRI, key and controller. Both IRIs determine the identity digest.],
  [Disclosed], [Graph, salt, signature and checks expose roots, rows, codes and counts.],
)

== Circuit proof method <sec-sec-circuit>

For pinned UltraHonk, A1 of #cite("ZKSPARQL-CIRCUIT") assumes KS, completeness, input and cross-key binding across all keys sharing a verifier, disjoint procedure encodings and claimed ZK. The variant lacks published analysis. A3–A5 trust the release, toolchain and applicable catalogue. A8 assumes C1–C11 correspondence.

A2 assumes CR for H, cells, framed bytes, Merkle messages and K2P commitments. For K4 it extends SA3 and MA2 through unlabelled H, excluding shared nodes and repeated #sig("SIG-3") computations.

P takes one field per word. `VCQDIGST` frames lengths and ordered 31-byte groups. Splitting ECDSA data or coordinates into 31/31/2 bytes is reversible. SHA-256 uses a fixed prefix, salt and fixed-width words. K2P reduces 32 uniform bytes modulo r, leaving at most six preimages per residue and over 253 bits of min-entropy.

Under A2, equal k for different issuer IRIs or ordered graphs up to blank renaming requires a commitment or suite collision. Merkle message words enter k directly. For K3, SHA-256 binds configuration and document digests, P binds signed bytes and SHA-256 binds salt and words.

Under A2 and A8, D.Digest binds canonical result bytes. Multiset equality separately requires occurrence rows, unpadded counts even with zero proved columns, fixed variables, binding flags, kinds, term identities, distinct public indices and injective blank labels.

A6 trusts issuer conversion, canonical labels, purpose, exclusions and unopened Merkle configurations in both modes. K3 checks line syntax, labels and exact time spelling. Correspondence to the original method and creation fields remains assumed.

=== From circuit acceptance to a witness <sec-sec-circuit-soundness>

Success entails backend verification with the admitted key. A1 and A3–A5 yield the requested assignment except for KS error. Forward CIRC-26 gives quads and openings under A2, A6, applicable A7 and A8.

+ For S1, A6 and C4 cover conversion including CIRC-43 creation checks. C5 rejects duplicates using canonical content within each suite, including K3’s document digest. C6 checks hidden signatures or matches four verified record fields. C7 establishes L/T membership under A7. O also checks item 10’s root, slots, membership, profile, identifiers and signatures under CIRC-33 before the issuer decision in @sec-sec-policy.
+ C8 establishes S2. C9 separates graph names from credential blanks. C10 checks ASK or the multiset. CIRC-37 and Check Released Result cover computed columns and service ordering for S3. C2, C11, K3 time checks and service limits give S4.

For classical chosen issuance, `Pr[E] ≤ εKS + εCR + εcom + εiss + εH`. The terms cover extraction, adversary or extractor collisions (including BLAKE3 catalogue and K4 input coincidences), effective-salt commitment collisions, issuer forgery and requested scoped holder forgery. For n fixed L/T keys, `εiss ≤ n·εSIG`. O assumes an aggregate bound for adaptively approved keys. Known holder keys with extracted C11 or absent checks contribute zero.

=== Statement binding and access <sec-sec-circuit-binding>

Under A1, A2 and A8, a proof and key fix the accepted words. Table 8 encodes them injectively modulo hashes. Item 1 binds the request. Item 10 distinguishes issuers and methods sharing keys. A1 separates plans, keys and procedures.

Items 2 and 7 enforce the entry’s hash D via recomputation and C8. Changing D changes circuit and key even at equal plan hash. Extraction adds catalogue SHA-256 and BLAKE3 terms to the soundness error. Release, configuration and hash determine one key under BLAKE3 CR. Holders establish it independently before selection. Catalogue checks cover the full configuration.

C6 yields hidden signatures. Only K1/K2/K2P support C11 signing for each distinct scoped key. Digest halves, H and SHA-256 bind the challenge. Under DLB or direct known-key signing, @sec-sec-established applies. Otherwise extraction establishes private inputs alone.

=== Circuit completeness <sec-sec-circuit-completeness>

Completeness assumes @sec-sec-adversaries and A8 under A1, A3, A4 and applicable A2/A5. Both parties share mode, result kind and Table 1 pins. Order and Build admit exact CIRC-5 arithmetic outside refusals including float and double restrictions. Conversion excludes triple and directional terms. Every proof fits and all backend calls return.

Order encodes policy, plan, parameters, sortable hashes and applicable trust and status roots. It computes nonempty O roots. Empty O uses `(1,0)`, zero credentials and no records or paths. Faithful comparisons and bounded counts yield the reverse CIRC-26 assignment. EstablishKey or catalogue equality fixes the key for self-check and Verify.

Create step 9 fixes fresh or agreed salt. Commit and Prove share credentials, records, result and k. Resolving identical list bytes and policy preserves the verified statement through Accept.

=== Circuit verdicts and observations <sec-sec-circuit-verdicts>

#table(
  columns: (2fr,1.5fr,1.5fr),
  table.header([Authentication], [C], [Q]),
  [K1/K2/K2P issuers and eligible holders], [`+` DLB and key secrecy], [− DL defeats authentication. Withholding public keys gives no guarantee.],
  [K3 issuers], [`+` P-256], [− DL],
  [K4 issuers only], [`+` HBP and A2], [`+` HBP and A2 even with public I and T],
)

#table(
  columns: (1.3fr,1.6fr,2.1fr),
  table.header([All five], [C], [Q]),
  [Answers, access, statement and circuit identity], [`+` Applicable A1–A8, A2 CR and authentication above], [− Shor defeats BN254 KZG. Revealing signatures or changing D leaves C4/C6/C7 dependent on the backend. Migration needs quantum KS, input and cross-key binding and separate keys and encodings.],
  [Reproduction], [`+` A3/A4 and catalogue A2/A5], [`+` Same premises at A10 margins without guaranteed uniqueness],
  [Single use], [`+` STORE alone suffices. Association follows @sec-sec-circuit-binding.], [`+` STORE without assured association],
  [Commitment binding and hiding], [`+` A2 and A9 with RF-SHA-256 and 256 salt bits or K2P RF-P and reduced salt], [`+` The same assumptions apply at A10 margins, including K2P’s one-field digest. Generic search estimates lack concrete proof.],
  [Witness privacy], [`+` Privacy requires A1/A11 ZK and commitment hiding. Revealed Merkle contents also need RF-P tree salts.], [Stored proofs stay private only if hiding persists and the entire proof has at least statistical ZK. Signed-message hiding lacks a published proof.],
)

A1/A11 assume fresh independent randomness enables successive joint simulation with fixed encodings. Encoding and randomness lack cited analysis. With A2/A9, one offered hidden L/T entry and mode passes the unlinkability test in @sec-sec-privacy given fresh proofs, fresh independent secret salts and no agreement. Repeated or agreed k, discretionary selection and revealed records enable linkage.

Outputs constrain privacy of quads, salts and hidden signatures. Lists, shared keys, issuer graphs and counts reveal choices. Ordered revealed records recur. K3 allows separate unsalted document and configuration tests. Even hidden slot order affects blanks and slices.

Delegated provers see quads, canonical K3 bytes, creation data, signatures, salts and check evidence. Future scoped proofs require holder key access.

Verification compiles or caches by h, builds roots, checks cells and columns, sorts, hashes, folds and verifies once. Derivation adds setup and potentially unbounded compilation. Local limits or catalogues constrain work. Refusals signal overflow or evaluation failure.

=== Circuit evidence <sec-sec-circuit-evidence>

Table 11 assumes A3/A8 beyond tests. V8 host tests covered policy order and changes to request and policy folds before item 10 without item 7’s digest. Noir rejected changed issuer roots or quad limits for a shared K1/K3/K4 ASK prefix with zero h and k. Full C1–C3 remain assumed.

#table(
  columns: (1fr,4fr),
  table.header([Configuration], [Opening and signature evidence]),
  [K1 V10], [On a fixture without an issuer triple, hidden C4/C6–8 rejected changes to signature, point, salts, issuer index, sibling, configuration, key, quad, padding and count. Revealed checks rejected root substitution after refolding. Neutral point and subgroup rejection remain assumed. V5 rejected omitted L/T issuers. Empty words with zero salt matched the host. These results apply only to K1.],
  [K2P V12], [C8 matched host prefixes of zero through four words with repeated `0xa5` salt bytes above r. Tests rejected SHA substitution, bit changes and noncanonical modulus addition. The emitter rejected wrong hashes and salts.],
  [K3 V17], [C4/C6 rejected token, signature, key, document and configuration changes, reordered or omitted quads and excessive counts. Noir rejected line edits and disclosure substitutions.],
  [K4 V16], [Six generated queries rejected changed results with an extra holder check. Vectors covered leaves 0 and 3 and changed messages, chains, randomizers, paths, indices and identifiers. The listed hidden round trip, skipped by default, rejected a changed KeyLeaf with updated digest. Reversed membership paths exercised only shared unregistered constraints.],
)

#table(
  columns: (1fr,4fr),
  table.header([`18700d3bb`], [Admission and distinctness]),
  [C4], [K1 V10, K2 V12 and K3 (both modes) rejected root predicate or subject violations. K1 separately tested named graph rejection. K3’s missing-root test used empty input. Other root counts, default-only graphs, a sole issuer and K2P/K4 remain assumed.],
  [C5], [K1 V12, K2 and K3 (both modes) rejected duplicates despite changed salts or creation times and accepted changed content. K1/K2 issuer changes also changed content. Only hidden K2P was tested. Revealed K2P and K4 remain assumed.],
)

#cite("ZKSPARQL-LEAN") establishes exact scan, pair, unary and binary tables. Unary and binary checks require sorting networks or ordered input. `Network.sound` gives permutation alone. `Query.checked_answer` composes table checks. Lowering covers default and GRAPH patterns, joins, local filters, MINUS and independent `FILTER NOT EXISTS`. It assumes exact slots, injective codes, faithful class order including ENC-7 ties, columns, capacities and flags. Parsing, correlation, paths, slicing, general expressions and aggregation lie outside lowering. Noir and Rust correspondence rests on inspection.

#table(
  columns: (1fr,4fr),
  table.header([Constraints], [Evaluation and checks]),
  [C9–10], [K1 V11 compared operator assignments against sparq and rejected table, result and digest changes. V9 excluded slicing. V10 checked three graph types and four issuer scans with wrong graph digests. K2 V12 covered fewer answers.],
  [C9–10], [K3 V17 localized altered ASK outputs and cells to result and scan. K2P V12 tested empty-pattern ASK and a SELECT join. Answer checks rejected changed results. The failing table constraint remains unidentified. K4 tested result changes only.],
  [C11], [K1 V10 exercised four gadgets without proofs. K2 V12 rejected holder, status and combined time changes. Both used `xsd:string` instead of `sec:multibase` and one-bit status depth 32 instead of zero. Profile differences, K2 freshness, K2P, CIRC-37 and K4 creation checks remain assumed. K3 disabled checks. K4 tested the creation flag alone.],
)

No cited run establishes Table 12 completeness. K1, K2, K2P and K4 round trips signed inadmissible two-quad configurations. Generated K4 tests added checks. V17 K3 omitted the creation time zone. K3 lacks opening and completeness evidence.

== Opened scans <sec-sec-opened-scans>

#cite("ZKSPARQL-CIRCUIT-OPENED-SCANS") inherits @sec-sec-circuit for applicable configurations, including Q soundness failure. A6 adds complete sorted indexing under #mrk("MRK-58"). A8 covers revised C2–C5 and C9–C10 constraints on counts, padding, roots, issuers, tables and results.

C4 authenticates roots and the signed issuer term for C7. A6 and C4 cover conversion. C5 admits one credential per issuer for S1 distinctness.

Range scans use F20 query selectors and @sec-sec-merkle-openings with separate issuer triples. Omitted interval candidates violate bounds or raise errors. F19/F22 preserve filtered matches. C9/C10 establish exact S3 for SELECT and either ASK outcome.

Path scans authenticate subsets with unchanged issuer graphs. Monotone operators and F16’s slicing exclusion preserve true ASK on restoration.

Equal terms have equal words. F43 excludes unequal literal and constant pairs sharing words, preserving F33 comparisons for completeness.

F11/F14 charge capacity per scan and credential, paths per quad, neighbours and selectors. Whole openings process every slot.

F15 fixes data-independent plans. F40 implies distinct issuers on acceptance without a separate word. Item 10 contains revealed issuer hashes or hidden zeros. Despite F53 error substitution, side information can reveal overflow or repeated issuers.

== Shared guest and commitment encodings <sec-sec-guest>

#cite("ZKSPARQL-ZKVM") uses tags, member order, widths, lengths, counts, presence indicators and suite-specific keys. Optional mode framing differs from capacity. Sorting by unique verification method IRI binds policy row sets independently of guest order under SHA-256 CR.

Under SHA-256 CR, k binds the tagged policy (authorization, rule, mode, suite, limits and issuer rows), salt, count and ordered document and configuration digests. Canonical bytes bind issuer IRIs and graphs modulo blank renaming. Merkle messages follow @sec-sec-merkle. Signatures and JSON spelling remain free. Under EQ1–EQ6, full disclosure and the zkVM commit identical inputs independently of execution evidence.

At fixed request and entry, normal G12 results decode uniquely modulo blank labels. RDFC-1.0 sorts unordered multisets independently of labels. `t:index` preserves ordered positions. ASK and CONSTRUCT are canonical. Under zkVM SA1 or TEE A6, re-encoding preserves bytes and repeated decoding preserves results.

Together, policy digest and dataset salt permit joint count and digest tests. Hidden Merkle content also needs tree salts. Revealed messages permit configuration guesses including creation time. Full disclosure opens k, linking releases sharing it.

== zkVM proof method <sec-sec-zkvm>

Classically, #cite("ZKSPARQL-ZKVM") assumes B1, B3, SA1, applicable SA2, SA6 and SA8. B1 extracts guest inputs through Groth16 where present and the inner receipt. B3 and Verify step 6 fix the journal. Given prior bounds n on distinct accepted keys across aliases and q on total signing queries, `Pr[E] ≤ εKS + εCR + n·εSIG`. The terms cover both layers, adversary or extractor SHA-256 collisions and per-key forgery.

For listed S1, G1–10 check bounded ordered graphs, profiles and configurations. G6 verifies hidden signatures or links indexed records to service checks via EJ2 and Table 12. G8 requires one issuer per credential. Lowercase tags and canonical labels give duplicates identical document digests or salt-independent Merkle counts and hashes. G9 commits that collection and salt for S2.

Open step 13 checks supplied keys before @sec-sec-policy step 14 extends issuer trust. SA1 assumes compliant secured credentials, JSON and contexts outside the guest.

#table(
  columns: (1.2fr,3fr),
  table.header([Stage], [Profile checks]),
  [Order/G4], [Proof type, options, suite, purpose, creation or Merkle configuration],
  [Order/G2], [Key type and encoding],
  [G5/G6 or service], [Signature and message],
  [Order/G7], [URL, conversion and graph controls],
  [G1], [Lexical forms and lowercase tags],
)

Evaluate, Prove and Verify check grammar first. Without GRAPH or dataset clauses G10’s default suffices. G11–12 give exact S3. Guest bounds and Check Result give S4 without extra checks. Union attribution follows @sec-sec-policy.

Completeness adds SA3, a common approved program, implemented listed mode, identical comparisons and exact evaluation. Order tightens hidden admission. EV4 bypasses preview. G9 enforces even direct agreements. Within Tables 8–9 and outside refusals, common ordering fixes result and k. Under @sec-sec-adversaries, ProveRun supplies the expected journal’s receipt.

=== Program identity and request binding <sec-sec-zkvm-binding>

B3 binds image and journal independently of extraction. EstablishKey checks program approval. Verify recomputes policy, guest request and open nonce using the entry image. Tagged nonce inputs differ from canonical N-Quads and bind h including entry and IRI. Service ordering fixes revealed record projections.

SA6 and G6 yield hidden signatures. Revealed evidence transfers under @sec-sec-privacy. The deterministic nonce associates h independently of SA5 STORE. Delegation and forwarding preclude inferring presenter identity or post-request possession.

Both parties approve reviewed source and builds before transmission. Unchecked programs may accept unsigned inputs or publish credentials. Development mode admits placeholders. Build environments affect image identifiers. Sharing one file fixes identity. Replacement requires renewed approval and entry.

Length checks precede parsing. Capacities and EN4e/DE2 bound journal hashing. Verify checks at most one receipt. Input bounds precede execution. Evaluation and cycle limits apply per run. Repetition needs separate controls.

=== zkVM verdicts and exposure <sec-sec-zkvm-verdicts>

#table(
  columns: (1.35fr,0.55fr,0.55fr,2.65fr),
  table.header([Table 13 backend], [C], [Q], [Basis]),
  [Succinct B1], [`+` a], [`+` b], [SA6 assumes random oracles and #cite("RISC0-SECURITY") conjectures at @sec-sec-agility margins. Neither backend has a pinned recursion analysis applying #cite("QROM-ARGS").],
  [Groth16 B1], [`+` q], [− r], [SA6 needs inner B1, a correct verification circuit, honest secret setup and the BN254 premises of @sec-sec-groups. Shor defeats BN254.],
  [Succinct privacy B2], [open c], [open c], [Recursive receipts, control identifiers and outer fields lack analysis.],
  [Groth16 B2 per receipt], [`+` s], [`+` t], [SA7/SA9 assume perfect proof privacy despite soundness loss. Source inspection ties outer fields to version, image and journal #cite("RISC0-ZKVM").],
)

#table(
  columns: (2fr,1fr,1fr),
  table.header([Both backends], [C], [Q]),
  [Issuer, suites 0/1 hidden or revealed], [`+` d DLE], [− e],
  [Issuer, suite 2 hidden only], [`+` d P-256], [− e],
  [Answers in admitted modes], [`+` o B1, B3, authentication d, binding i and prior bounds n, q (@sec-sec-zkvm)], [− p Issuer authentication fails even with succinct B1.],
)

Revealed suite 0 additionally assumes SA2 for verification with a factor of eight (#cite("RFC8032") §5.1.7). Strict hidden Order can reject it. Open issuance requires a prior service key bound.

#table(
  columns: (2fr,1.2fr,1.2fr),
  table.header([Both backends], [C], [Q]),
  [Statement and commitment binding], [`+` i B3, SA1, SHA-256 CR], [`+` j Same premises at Q margins],
  [Single use], [`+` n STORE], [`+` n STORE],
  [Commitment hiding including agreements], [`+` k SA4 RF-SHA-256], [`+` l SA4 with 2¹²⁸ search],
  [Revealed content hiding, suites 0 / 1 / 2], [− f / `+` g / n/a h], [− f / `+` g / n/a h],
  [Unlinkability, succinct / Groth16], [− m / − u], [− m / − u],
)

Suite 0 exposes testable unsalted digests. Suite 1 needs SA4 RF-SHA-256 with fresh secret tree salts per credential. Succinct proof freshness, external fields and length lack guarantees. Groth16 leaves prover freshness unspecified and decimal length proof-dependent.

Even under SA9, journal results, k, records and open policy affect the claim digest, classified as recurring. Agreements and selected IRIs can repeat.

Together, B2 and SA4 protect hidden quads, signatures, counts, rows and salt subject to journal and candidate inference. Arrival and silence remain observable.

Delegated provers see graphs, configurations and salts throughout, plus signatures in hidden mode only. Results and suite 0 guesses given remaining graph data can expose others.

== TEE proof method <sec-sec-tee>

Under A9 of #cite("ZKSPARQL-TEE"), success implies correct parsing, chain, production, measurement, age, journal digest and h checks. Only fixtures J03–J05 test this, including rejection outside the grammar regardless of program response.

A1 assumes origin subject to three exceptions. A2–A5 cover argument order, production state given origin, public checks and issuance time across K6 models including SEV-ES. Operators approve every document path and measured component. Matching prefixes and SHA-256 digests bind attested and expected journals. Nitro measurements also need SHA-384 CR.

Under A6, equal request digests fix query, limits, suite, mode, agreement and nonce (@sec-sec-guest). Equal row sets suffice for G4/G6/G9. Supports 6 and Verify 2–3 apply @sec-sec-zkvm to listed hidden S1–S4. Attribution follows @sec-sec-policy.

Under A1–A6, A9 and operator trust, A11 assumes `Pr[E] ≤ εatt + εCR + m·εEUF` for origin exceptions, hash collisions and issuer forgery across m keys.

Beyond @sec-sec-adversaries, A10 assumes T1–T5 and their completeness inference. Both approve the same measurement and support exact evaluation in listed hidden mode. Order excludes some suite-valid inputs. Agreement mismatches fail Create 9 or G9. Local Evaluate and Prove share canonical inputs and procedure outside refusals. Protected transport, continuing Google audience authorization and timely execution yield a G12 candidate per attempt. Verification omits reevaluation.

T2 assumes every candidate, even a replacement, passes Prove 4 and static Verify 7–9 (N1–N4, chain, W1–W4, K8 and approval). The prover (T3, T5) and independently prepared verifier (T4, T5) each pass steps 5–6 after transit, processing and clock skew. The prover repeats temporal checks on the retained path or set. Age, expiry or key removal can invalidate evidence despite a live request. Round trips test structures only.

=== Attestation binding, possession and time <sec-sec-tee-binding>

Under A6 and SHA-256 CR, binding survives origin loss. The first byte distinguishes Nitro arrays or CBOR tag 18 from Google base64url. Each proof fixes platform, document, user data and nonce. Verify 9 binds the sole entry, measurement, parameters and policy via h. Steps 3 and 8 fix remaining fields, journal, k and result. Multiple calls or optional tagging can represent one statement.

Google accepts up to six nonces of 10–74 bytes. In service order, h and the journal digest each occupy 64 ASCII bytes within the 8–88 allowed by #cite("RFC9711") §4.1. Each nonce carries at least 64 bits of entropy under @sec-sec-replay. Swapping unequal nonces fails step 8. Retries reuse both without attempt identifiers. Association, evidence age, request lifetime and A8 STORE operate independently.

Barring origin exceptions and guesses of h, an approved call follows availability of h. The program accesses hidden signatures. Issuance leaves input receipt and evaluation undated. Transferable evidence identifies neither last possessor nor presenter.

#table(
  columns: (1.8fr,3fr),
  table.header([UTC check], [Effect]),
  [Skew], [A slow verifier consumes the 60,000 ms future allowance. A fast one shortens lifetime. Nitro uses milliseconds. Google floors to seconds, reducing age by up to 999 ms.],
  [`METHOD_PROOF_ERROR`], [With fixed trust, excessive age, expiry or invalidity at issue persist. Future dating, paths valid at issuance but not yet locally and `nbf` beyond the allowance can clear as the verifier clock advances.],
  [`PROOF_CREATION_ERROR`], [Timeout or failed attestation permits a new Create while live.],
)

=== TEE verdicts and operational trust <sec-sec-tee-verdicts>

#table(
  columns: (1.6fr,1.6fr,1.8fr),
  table.header([Strict Ed25519 (DLE) or P-256 issuers], [C], [Q]),
  [Nitro authenticity and answers], [`+` A11, P-384, trusted path and anchor], [− Shor defeats issuer and platform DL.],
  [Google authenticity and answers], [`+` A11, RS256 and authenticated retrieval], [− Shor defeats issuer DL and RSA. Active retrieval also exposes RSA or elliptic-curve certificates.],
  [Reporting, comparison and binding on both], [`+` A6 and SHA-256 CR], [`+` Same premises at Q margins independently of origin],
  [Single use], [`+` A8], [`+` A8],
  [Confidentiality], [`+` A7], [`+` A7 with persistent channel protection and only generic search estimates for recordings],
  [Unlinkability even with fresh k], [−], [−],
)

#table(
  columns: (1fr,4fr),
  table.header([Work], [Limits in Appendix A’s test scope]),
  [Common], [Length checks precede journal construction, which precedes parsing. Check Result and canonicalization counters bound SELECT encoding and CONSTRUCT decoding.],
  [Nitro], [At most nine certificates and seven intermediate candidates cover two times and one signature.],
  [Google], [One local lookup precedes one RSA verification up to 8192 bits. Discovery and key sets have separate limits.],
  [Prover], [Input limits precede at most two timed calls. The enclave program enforces all eight limits with separate accounting per image.],
)

Both parties approve measurements and result selection through published values or trusted builds. Changed PCR0 requires a new entry and request. File signature changes can escape measurement. Google manifest digests bind layers, configuration and launch policy. Execution trusts the launcher and K8 override checks. Retagging preserves measurement.

Nitro trusts a separate local root until C2 expiry without revocation lookup. Withdrawal ends offers. Succession changes platform identifier. Google rotation preserves the row. Algorithm changes or narrower memory guarantees require new rows. Q soundness needs resistant issuer and attestation signatures and anchors.

#table(
  columns: (1.1fr,3.9fr),
  table.header([Google keys], [Trust state]),
  [Installation], [Discovery and key origins rely on authenticated TLS. Missing or elapsed lifetime prevents installation.],
  [Refresh], [Failed mandatory refresh empties state (R0). Optional failure for unknown `kid` preserves expiry. Fetch time counts against set and token independently.],
  [Replacement], [Caches can omit new keys or retain removed ones. Missing `kid` gives R1. Changed material for that `kid` gives R2 even if old material persists elsewhere.],
)

=== TEE confidentiality and release <sec-sec-tee-privacy>

A7 assumes isolation including side channels, protected work and transport, secure Google settings and controlled release. Outputs constrain confidentiality of quads, signatures, counts, rows and salt. Length and nonzero checks cannot establish entropy even for agreements. A7 gives no simulation.

#table(
  columns: (1fr,4fr),
  table.header([Observer], [Recurring observations]),
  [Nitro verifier], [N3 fixes decoded fields. Encoding and PCR1/2 boundaries vary #cite("NITRO-EIF"). Roles, certificates and times remain visible. Enclave replacement changes signer certificate and enclave identifier. Instance identity and PCR4 persist until parent replacement.],
  [Google verifier], [Key identifier, settings and device data recur. Projects and accounts can link replacement virtual machines.],
  [Google service], [Audience, workload, assigned time and both nonces link retries and release. Key origins see address and time.],
)

Nitro inputs cross the parent. Local provers, plaintext endpoints and debug consoles expose data. Local sockets need access controls. Neither platform attests channel keys. Protection relies on holder-controlled endpoints, provider isolation and protected remote transfers.

The domain identifies the verifier and `aud` the token recipient. The digest h binds the entry audience. The channel authorizes senders. Any accepting audience can use the token. Approval covers every claim including later-known settings, unknown fields and duplicates. Refused tokens stay withheld under that decision.

== Disclosure proof methods <sec-sec-disclosure>

In #cite("ZKSPARQL-DISCLOSURE"), DA4 assumes correct fixed-context conversion, canonicalization, suite verification, Build, Commit, evaluation and comparison. DA5 covers cryptography. DA6 assumes conforming serialization and independent salts and BBS draws. Table 8 tests derived checks and published P-256 RDF. BBS headers have published examples. Verifier recomputation remains assumed.

The frame supplies a direct witness. After the service result limit, Verify recovers salt (step 2) and checks even nonmatching credentials (step 5). Build or selective checks establish S1 distinctness. Steps 7–8 recompute k (S2) and compare results (S3). Table 6 bounds give S4 without credential checks.

In selective disclosure (SD), each ECDSA base retains its scoped public key. DA2 assumes one base proof per issuer and graph. Distinct keys then imply distinct credentials. Randomized BBS proofs obscure base identity, so each issuer contributes at most one credential. DA1’s injective label maps combine across blank scopes. DA3 preserves whole-graph admission and issuer. View order preserves names and issuer graphs.

Full disclosure (FD) gives the unique exact answer. SD gives contained truth. Basic patterns bind all variables. Joins combine guaranteed bindings, unions intersect them, GRAPH adds its name variable and filters retain bindings. Q1 preserves filters under @sec-sec-cwa. Disclosed results depend on neither authenticity nor DA2.

Beyond @sec-sec-adversaries, DA4 completeness assumes matching contexts, reference counts and imported readings outside Q3. Derivation uses checked views and a base proof for fresh headers. Shared inputs yield identical construction and canonical evaluation. Both verifications succeed.

Under SHA-256 CR, Verify step 3 binds the frame to h and one canonical request. Disjoint proof types and the sole entry fix policy, mode, records and result kind. Entry comparison and recomputation enforce hash choice. The frame fixes k and canonical result.

Issuer inference needs listed keys, correct verification, SHA-256 and selected hash CR and EUF-CMA including scoped keys. ECDSA SD assumes destruction of scoped secrets after signing to prevent additional signatures. BBS establishes knowledge of a signature and message scalars without implying knowledge of withheld plaintext.

Even verifiers can reframe compatible FD or ECDSA views. Under Bb and @sec-sec-replay, BBS header binding to h dates generation without identifying the assembler or establishing possession of serialized base bytes.

=== Disclosure verdicts <sec-sec-disclosure-verdicts>

#table(
  columns: (2fr,1.5fr,1.5fr),
  table.header([Table 7, all eight, 1–4 credentials], [C], [Q]),
  [Direct witness A], [`+` Pr[E] = 0], [`+` Pr[E] = 0],
  [Disclosed result R], [`+` DA4], [`+` DA4],
)

A assumes DA4 and, for ECDSA SD only, DA2. Origin has separate error terms.

#table(
  columns: (1.6fr,2.3fr,1.1fr),
  table.header([Origin with either hash], [C under DA5], [Q]),
  [FD Ed25519 / P-256], [`+` Ed / Ec under @sec-sec-groups], [− DL],
  [`ecdsa-sd-2023`], [`+` Sd assumes Ec for scoped pairs and the whole suite.], [− DL],
  [`bbs-2023`], [`+` Bb assumes BLS12-381 DL, q-SDH and transfer to CoreSign and noninteractive extraction (@sec-sec-groups).], [− DL],
  [Whole SD extension I], [`+` DA1, applicable DA2, DA3, disclosed result R and either Sd or Bb], [− Origin fails. Monotonicity survives.],
)

#table(
  columns: (2fr,1fr,1fr),
  table.header([Binding or hiding], [C], [Q]),
  [Statement], [`+` B DA4 H], [`+` Bq DA4 Hq],
  [FD binding, SHA-256 / P], [`+` H / H and P], [`+` Hq / Hq and Pq],
  [SD binding, SHA-256 / P], [`+` H / P], [`+` Hq / Pq],
  [Hiding without proof, SHA-256 / P], [`+` C / Cp], [`+` Cq / Cpq],
)

#table(
  columns: (2fr,1fr,1fr),
  table.header([Property], [C], [Q]),
  [Withheld SD data], [`+` W], [`+` Wq],
  [BBS proof privacy], [`+` Z], [`+` Z even unbounded],
  [Post-request possession, FD or ECDSA / BBS], [− N / `+` G under Bb], [− N / −],
  [Single use / unlinkability], [`+` M STORE / − L], [`+` M STORE / − L],
)

H and P denote SHA-256 and Poseidon2 CR (@sec-sec-agility). The suffix q indicates Q. FD keeps two SHA-256 digests per credential under either outer hash. SD uses the selected hash for fixed-size view digests and outer hashing subject to SDK exclusions. Both bind salt and order.

DA5/DA6 assume computational RF hiding under the selected hash, including agreements. Frames disclose openings for testing. Repeated k links presentations.

=== Disclosure privacy and costs <sec-sec-disclosure-privacy>

Under DA5, W models HMAC-SHA-256 as a random function. Wq includes quantum search for 256-bit label keys. The model limits observers to presentations and public data, excluding issuers, holders and derivation operators. Labels, positions and counts support inference. Both suites lack full analysis.

Under DA5, Z assumes simulation transfers to noninteractive proofs. CoreProofGen blinds signatures and messages with fresh near-uniform scalars #cite("CFRG-BBS"). Views, maps, indices, headers, counts and options can recur. Common positions suggest shared bases but also fit reissuance. Forwarding preserves all signals and the BBS request restriction.

Approved order and JSON spelling can signal private choices at fixed statements. Local verification uses stored keys and contexts. Operators and verifiers see disclosed claims including those about others.

Presentation limits precede parsing. Table 6 limits default graphs to 256 triples and bounds canonicalization and operator outputs. Derivation, Create checks and Prove self-check precede Create’s size test.

== zkRDF proof method <sec-sec-zkrdf>

Table 3 of #cite("ZKSPARQL-ZKRDF") assumes BP1 and P1 on BLS12-381. SA1 assumes hash-derived H and generators are nonidentity points without known logarithmic relations. The scalar order r exceeds 2²⁵⁴, giving `2^66/r < 2^−188`.

For admitted collections, true ASK incurs evaluation refusal exactly when every solution meets R1 or R2. Counted matches preserve constants, equality and filters under substitution outside R2. Choose Selection exposes root type, issuer objects, predicates, constants and type objects. Global labels preserve joins. Visible bindings and hidden range keys supply bounds. Search checks prefixes.

Hidden roots and randomized proofs obscure base identity. One view per issuer guarantees distinctness regardless of issuer behaviour but excludes some answers. Without GRAPH, every listed issuer needs trust for every pattern.

SA3 assumes hand-checked conclusions for soundness steps 5–6, completeness, binding, result injectivity and correlation. These claims lack test evidence.

=== zkRDF soundness <sec-sec-zkrdf-soundness>

Two openings of the Pedersen commitment `K = BP1·m + H·s` to different messages determine H’s logarithm. Uniform nonzero s excludes one point, giving statistical distance `1/(r−1)` between distinct messages.

SA6 models SHA-256 expansion per distinct tagged scalar input as 48 independent uniform bytes reduced modulo r. Point mass is at most 2/r. For qH distinct classical inputs only, collisions have probability at most `qH²/r` and hits on either encoded range at most `qH·2^66/r`.

+ Two interactive challenges for `z=t+m·c` with common mask t recover m. Shared masks give matching responses for equal messages. The converse needs KS. Beyond @sec-sec-groups, SA1 assumes joint Fiat–Shamir extraction across positions, views and ranges under SA6 with error ε1.
+ Extraction gives signatures under positioned keys, disclosed scalars, equal messages per shared label, bit openings and both linked range openings.
+ SA2 assumes unforgeability with per-key error ε2 for derived exponents and generators. Barring forgery, issuers previously signed each list of four messages per line over 1–256 lines. Identity B forces identity A, preventing issuance. Each index identifies one triple. Canonical terms and disjoint encodings recover equality and kind outside scalar errors.
+ Weighted bit openings give the lower endpoint plus digits and upper endpoint minus digits. Disagreement with signed m incurs logarithm error εDL. The differences sum to less than 2⁶⁵, so their modular sum equals the integer interval width and m lies between encoded endpoints.
+ Consistent substitution maps the masked graph onto the union of views. Range checks and @sec-sec-cwa give contained true S3.
+ The extractor constructs the G13 witness in received order using each issued graph, extracted signature, method, masked view and range keys even if holder admission excludes a term visible elsewhere.

Verify steps 5–8 establish consistency, authorized profiles, conversion and S1 distinctness. Step 4 recomputes ordered views for S2. The singleton true result, Parse and structural bounds establish S4 without credential checks.

For classical chosen graph issuance with base forms and n ≤ 64 key records, SA7 assumes `Pr[E] ≤ ε1 + n·ε2 + εDL + qH²/r + qH·2^66/r`. The count qH includes adversary, issuer and extractor queries. The logarithm term covers adversary and extractor.

=== zkRDF completeness <sec-sec-zkrdf-completeness>

Under SA3 the first three BBS responses reconstruct both commitments. Challenge coefficients vanish by `Bbar + Abar·e − D·r1 = 0` and cancellation of visible and hidden contributions against B. Bilinearity gives the pairing equality from `Bbar=Abar·SK`.

For each bit, #cite("CDS94") combines a real branch and a branch simulated backwards whose challenges sum to c. Verification restores both initial points. Opposite mask signs cancel lower and upper commitment contributions under c.

Direct completeness requires disclosed contained mode, common datatypes, Table 2 proof size and an ordered, bounded witness outside R1/R2 with term equality. Prove 3 and Verify 5 agree on truth. Nonidentity A, B and `B−A·e` with nonzero randomizers keep derived points nonidentity. Step 9 redraws tested zeros. Create needs a feasible selection and assignment. A common map alone can allow shorter labels or keys in only one sharing view.

=== zkRDF binding and possession <sec-sec-zkrdf-binding>

Under selected CR, unique JSON binds ordered masked arrays at unsalted k. Verifiers recompute k from those arrays. The commitment k neither hides the arrays nor binds hidden terms. Parse and Verify 2 fix the singleton result under SA3.

SA4 assumes negligible cross-hash matches separately from CR at the weaker generic collision margin. Verify 3–4 require both matches across choices. Explicit `inProofHash`, even the default, affects h and hence binding digest b.

Under SA3 and SHA-256 CR, canonical trust RDF binds mechanisms, issuer links and method keys. Resolve yields one issuer, literal key and expanded profile union per method. Validate 5 and Answers Table 4 fix issuer, Multikey identifier and absolute profiles. Selected keys enter directly. The digest h covers remaining entries.

Classically, under SA3, SA4 and SA6, Verify step 11 recomputes the shared challenge. Lengths and unique JSON bind method, mode, suite, query, ordered keys, domain, bounds and h. Result, signature mode, records and result kind are fixed. Failure terms cover SHA-256 including policy (εSHA), selected hash (εIPH), scalar collisions and cross-function matches (εX).

For Q under SA3 and SA4, the proof fixes `request_digest` and `input_commitment`. Verify 2–4 check constants, b and commitments. Different inputs require a selected hash collision or cross-match. Changed policy or entry behind identical inputs requires a SHA-256 collision. The Q bound covers only event probabilities, independently of extraction.

Under SA1–SA4 and SA6 the fresh challenge through h and b dates knowledge of signatures and messages to proof creation. Helpers can receive only h or b. Assistance and forwarding preclude inferring sender identity or base possession. STORE applies independently.

=== zkRDF verdicts, privacy and lifetime <sec-sec-zkrdf-verdicts>

#table(
  columns: (1.7fr,1.8fr,1.5fr),
  table.header([Table 13, SHA-256 or Poseidon2], [C], [Q]),
  [Issuer and answer (A1, A2)], [`+` SA7], [− Shor defeats signing and Pedersen binding.],
  [Statement binding failure bound], [`+` εSHA + εIPH + qH²/r + εX], [`+` εSHA + εIPH + εX],
  [Masked array binding], [`+` Selected CR], [`+` Selected CR at Q margins],
  [Hiding or hidden-value binding], [− N], [− N],
  [Fresh knowledge / single use], [`+` P / `+` STORE], [− P / `+` STORE],
  [Withheld data / unlinkability], [`+` SA5 / −], [`+` SA5 live and stored / −],
)

Under SA6, SA5 assumes statistical simulation from the statement, §5.1 disclosures and one auxiliary pair (a,b) per signature. The simulator programs challenges. Joint proofs, pairs and random replies cover queries before, between and after retries. For live or recorded proofs, quantum superposition queries require negligible trace distance on bytes and retained registers, bounding every measurement probability gap.

A full-field mask would give a uniform response. Shared range masks, nonzero draws, retries on zero and differing branch restrictions exceed interactive simulation results. No published joint or quantum simulation covers them. Layout hides each masked triple’s line message to prevent completed-line guesses.

Under extraction, matching labels imply equality. Distinct labels remain inconclusive. Pairings link fresh points to positioned keys. Predicates, claims and unusual lengths recur even with hidden roots. Levelling applies only within issuer and type. Visibility changes equality patterns. Changed withheld rows can preserve k.

Supports checks key limits before transmission. Verification uses stored keys. Verify bounds bytes, structures and counts before decoding points, then checks roots, issuers, keys, responses, digits and prefix before pairings. Holders bound search, prefix construction and textual-order joins locally. Operators see bases. Forwardable filled rows expose third parties.

Policy associates key positions with issuers and methods. Signatures cover only message lists. Versions 1 and 2 have incompatible headers despite Table 3’s string. Prototype issuance and verification differ. Key exposure follows @sec-sec-adversaries. No registered quantum-resistant signature supplies these proofs. Hash choice affects only statement binding, commitment and fresh knowledge.

== Normative references <sec-sec-refs-normative>

#references((
("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #emph[Columnar Credentials for
    Zero-Knowledge Proofs over RDF]. Unofficial Proposal Draft, 16 December 2026. Published
    on this site as `zk-columnar-credentials`, #link("../zk-columnar-credentials/").]),
("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-merkle-cryptosuite`, #link("../zk-merkle-cryptosuite/").]),
("ZK-SIGNATURE-ALGORITHMS", [The sparq project. #emph[Poseidon2 Signature Algorithms for
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-signature-algorithms`, #link("../zk-signature-algorithms/").]),
("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-term-encodings`, #link("../zk-term-encodings/").]),
("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this site as
    `zksparql-answers`, #link("../zksparql-answers/").]),
("ZKSPARQL-CIRCUIT", [The sparq project. #emph[Circuit Proof Method for SPARQL Query
    Answers]. Proof method specification of this set. Published on this site as
    `zksparql-circuit-method`, #link("../zksparql-circuit-method/").]),
("ZKSPARQL-CIRCUIT-OPENED-SCANS", [sparq project. #link("../zksparql-circuit-opened-scans/")[Opened Scans: an Extension of the Circuit Proof Method for Indexed Merkle-Root Credentials]. Unofficial Proposal Draft, 16 December 2026.]),
("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`, #link("../zksparql-disclosure-methods/").]),
("ZKSPARQL-TEE", [sparq project.
    #link("../zksparql-tee-method/")[_Trusted Execution Proof Method for SPARQL Query Answers_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-tee-method`.]),
("ZKSPARQL-ZKRDF", [The sparq project. #emph[zkRDF Proof Method for SPARQL Query Answers].
    Proof method specification of this set. Published on this site as
    `zksparql-zkrdf-method`, #link("../zksparql-zkrdf-method/").]),
("ZKSPARQL-ZKVM", [The sparq project. #emph[zkVM Proof Method for SPARQL Query Answers].
    Proof method specification of this set. Published on this site as
    `zksparql-zkvm-method`, #link("../zksparql-zkvm-method/").]),
))

== Informative references <sec-sec-refs-informative>

#references((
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
("CDS94", [Cramer, R.; Damgård, I.; Schoenmakers, B. #emph[Proofs of partial knowledge and
    simplified design of witness hiding protocols]. CRYPTO 1994, LNCS 839, Springer.
    https://doi.org/10.1007/3-540-48658-5_19.]),
("CFRG-BBS", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G. M.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft draft-irtf-cfrg-bbs-signatures,
    work in progress. https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/.]),
("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
("GROTH16", [Groth, J. #emph[On the Size of Pairing-Based Non-interactive Arguments].
    EUROCRYPT 2016. https://eprint.iacr.org/2016/260.]),
("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1].
    W3C Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
("KZG", [Kate, A.; Zaverucha, G. M.; Goldberg, I. #emph[Constant-Size Commitments to
    Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.
    https://doi.org/10.1007/978-3-642-17373-8_11.]),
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
    #link("https://github.com/risc0/risc0/tree/v3.0.6")[_RISC Zero zkVM_].
    Release v3.0.6, as distributed in `vendor/zk-sdk` of sparq revision `93c687c`.]),
("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
("SP800-208", [Cooper, D. A.; Apon, D. C.; Dang, Q. H.; Davidson, M. S.; Dworkin, M. J.;
    Miller, C. A. #emph[Recommendation for Stateful Hash-Based Signature Schemes]. NIST
    Special Publication 800-208, October 2020. https://doi.org/10.6028/NIST.SP.800-208.]),
("TESSARO-ZHU-2023", [Tessaro, S.; Zhu, C. #emph[Revisiting BBS Signatures].
    EUROCRYPT 2023. https://doi.org/10.1007/978-3-031-30589-4_24.]),
("ZKSPARQL-LEAN", [sparq project. #link("https://github.com/sparq-org/sparq/tree/93c687c67dbbc9d5c9f6a64a86f6c8fbba986375/formal/zk-sparql-lean")[Lean 4 model of the SPARQL operator checks]. `formal/zk-sparql-lean`, commit `93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`, 13 December 2026.]),
))
