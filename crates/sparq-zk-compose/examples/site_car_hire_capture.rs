//! Proves the presentation that the website's car hire page checks in the browser:
//!
//! ```text
//! cargo run --release -p sparq-zk-compose --example site_car_hire_capture
//! ```
//!
//! It takes the credentials and the query from the page (`site/src/data/zk-car-hire.ts`),
//! proves every part with the pinned `nargo` and `bb`, and writes the proofs and the
//! verification keys to `site/public/zk/`. It writes nothing unless `verify_manifest`
//! accepts the presentation. The compiled circuit that proves the age in the browser is
//! written there too.
//!
//! There are two presentations, because the verifier can't check a hidden issuer and a
//! bound holder on the same credential:
//! 1. the whole query over both credentials, with hidden issuers and a hidden place in the
//!    status list;
//! 2. the licence once more, issued to a holder key. Only its holder proof is captured.
//!
//! Both credentials share one place in the status list, because a manifest has only one.
//! All keys and blindings are fixed values, so nothing here is secret.
//!
//! Research-grade, not externally audited (sq-qhy4).

use oxrdf::{NamedNode, NamedOrBlankNode, Term, Triple};
use sparq_zk::commit::{commit_triples, CommitmentMethod, GraphCommitment};
use sparq_zk::encode::salt_from_bytes;
use sparq_zk::field::Fr;
use sparq_zk::sig::{self, public_key_to_hex, SecretKey, SignatureScheme};
use sparq_zk_compose::build::{build_filter_int, build_join, build_scan, Pattern, Slot};
use sparq_zk_compose::capture::{CapturedCarHireManifest, CapturedSubProof};
use sparq_zk_compose::driver::{CircuitProver, ProofArtifacts};
use sparq_zk_compose::holder::{holder_pok_prover_toml, holder_pok_witness};
use sparq_zk_compose::issuer::{
    hidden_issuer_prover_toml, key_membership_witness, key_set_root, HiddenIssuerWitness,
};
use sparq_zk_compose::manifest::*;
use sparq_zk_compose::revocation::{merkle_root, merkle_witness, revoke_prover_toml};
use sparq_zk_compose::toml::prover_toml_for;
use sparq_zk_compose::verifier::{
    encode_artifacts, verify_manifest, EntailmentPolicy, HolderBindingPolicy, HolderRegistry,
    InMemorySeenNonces, KeySet, RevocationPolicy, VerifierNonce,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const CRED: &str = "https://www.w3.org/2018/credentials#";
const EX: &str = "https://example.org/vc/";
const STATUS_LIST: &str = "https://gov.uk/status/1";
const STATUS_VERSION: u64 = 1;
/// `revoke_unset_d10` and `hidden_issuer_d4`, the compiled depths.
const STATUS_DEPTH: u32 = 10;
const ISSUER_DEPTH: u32 = 4;

fn main() {
    let site = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site");
    let date = std::env::args().nth(1).expect("the date of the capture, such as 2026-12-30");
    let page = std::fs::read_to_string(site.join("src/data/zk-car-hire.ts")).expect("the page");
    let (gov_id, licence) = credentials(&template(&page, "CREDENTIAL_TURTLE"));
    let query = template(&page, "ELIGIBILITY_QUERY");

    let mut run = Run {
        prover: CircuitProver::from_crate_root(),
        work: std::env::temp_dir().join(format!("sparq_site_car_hire_{}", std::process::id())),
        proofs: Vec::new(),
        keys: BTreeMap::new(),
    };
    run.presentation(&query, &gov_id, &licence);
    run.holder(&licence);
    let _ = std::fs::remove_dir_all(&run.work);

    let manifest = CapturedCarHireManifest::new(date, run.proofs);
    write(&site.join("public/zk/car-hire-manifest.json"), &one_line_proofs(&manifest));
    let keys = serde_json::to_string_pretty(&run.keys).expect("a map of strings") + "\n";
    write(&site.join("public/zk/car-hire-keys.json"), &keys);
    let circuit = browser_circuit(&run.prover, &CircuitId::FilterInt { d: 2 });
    write(&site.join("public/zk/filter_int_d2.json"), &circuit);
}

/// A compiled circuit without the source files and the debug symbols, which `noir_js` can do
/// without.
fn browser_circuit(prover: &CircuitProver, id: &CircuitId) -> String {
    let compiled = std::fs::read(prover.compile(id).expect("compiles")).expect("a circuit");
    let mut circuit: serde_json::Value = serde_json::from_slice(&compiled).expect("JSON");
    let fields = circuit.as_object_mut().expect("an object");
    fields.retain(|name, _| ["noir_version", "hash", "abi", "bytecode"].contains(&name.as_str()));
    circuit.to_string() + "\n"
}

struct Run {
    prover: CircuitProver,
    work: PathBuf,
    proofs: Vec<CapturedSubProof>,
    /// Verification key of each circuit, as hexadecimal digits.
    keys: BTreeMap<String, String>,
}

impl Run {
    fn prove(&mut self, id: &CircuitId, toml: &str, relation: &str) -> ProofArtifacts {
        let tag = format!("site{}", self.proofs.len());
        let member = id.package().expect("a compiled circuit");
        println!("{member}: {relation}");
        let art = self.prover.prove_in(id, toml, &self.work.join(&tag), &tag).expect("proves");
        self.keys.entry(member.clone()).or_insert_with(|| {
            let key = self.prover.canonical_vk(id, &self.work.join("key")).expect("a key");
            key.iter().map(|b| format!("{b:02x}")).collect()
        });
        self.proofs.push(CapturedSubProof::from_artifacts(member, relation, &art).expect("captures"));
        art
    }

    /// The whole query, as the desk checks it.
    fn presentation(&mut self, query: &str, gov_id: &[Triple], licence: &[Triple]) {
        let nonce = Fr::from(20_261_231u64);
        let challenge = FieldHex::from_field(&nonce);
        let id_graph = commit(gov_id, 1);
        let licence_graph = commit(licence, 2);

        let holder = iri(&format!("{CRED}holder"));
        let scans = [
            (&id_graph, iri(&format!("{EX}age")), None, "the gov-ID has this row for the age"),
            (&id_graph, holder.clone(), None, "the gov-ID has this row for the holder"),
            (&licence_graph, holder, None, "the licence has this row for the holder"),
            (
                &licence_graph,
                iri(&format!("{EX}licenceValid")),
                Some(object(licence, "licenceValid")),
                "the licence says that it is valid",
            ),
        ];
        let mut sub_proofs = Vec::new();
        let mut rows = Vec::new();
        for (graph, predicate, value, relation) in scans {
            let pattern = Pattern {
                s: Slot::Var,
                p: Slot::Const(Term::NamedNode(predicate)),
                o: value.map_or(Slot::Var, Slot::Const),
            };
            let scan = build_scan(std::slice::from_ref(graph), &pattern).expect("a small graph");
            let (counts, enc) = (&scan.witness.counts, &scan.witness.enc);
            let (id, toml) =
                prover_toml_for(&scan.inputs, &challenge, counts, enc, &[], None, None).unwrap();
            let art = self.prove(&id, &toml, relation);
            let ProofInputs::Scan { rows: r, .. } = &scan.inputs else { unreachable!() };
            rows.push(r[0].clone());
            sub_proofs.push(SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&art) });
        }

        let age: u64 = lexical(&object(gov_id, "age")).parse().expect("a number");
        let (filter, digits) =
            build_filter_int(rows[0][2].clone(), age, FilterOp::Ge, 25, true).expect("two digits");
        let (id, toml) =
            prover_toml_for(&filter, &challenge, &[], &[], &digits, None, None).unwrap();
        let art = self.prove(&id, &toml, "the age in that row is at least 25");
        sub_proofs.push(SubProof { inputs: filter, proof_hex: encode_artifacts(&art) });

        let join = build_join(&id_graph, 2, &licence_graph, 2, Fr::from(3u64)).expect("one holder");
        let (id, toml) =
            prover_toml_for(&join.inputs, &challenge, &[], &[], &[], Some(&join.witness), None)
                .unwrap();
        let art = self.prove(&id, &toml, "both credentials name the same holder");
        sub_proofs.push(SubProof { inputs: join.inputs, proof_hex: encode_artifacts(&art) });

        // Four issuers that the desk trusts, in the order in which the verifier keeps them.
        let mut issuers: Vec<SecretKey> = (1..=4).map(SecretKey::from_seed).collect();
        issuers.sort_by_key(|k| public_key_to_hex(&k.public_key()));
        let public: Vec<_> = issuers.iter().map(SecretKey::public_key).collect();
        let trusted = KeySet::from_hex_keys(public.iter().map(public_key_to_hex))
            .with_hidden_issuer_depth(ISSUER_DEPTH);

        let index: u64 = lexical(&object(licence, "statusListIndex")).parse().expect("a number");
        let blinding = Fr::from(4u64);
        let place = sig::status_index_commitment(index, &blinding);
        let list = sig::status_list_id_to_field(STATUS_LIST);
        let status = sig::status_ref_commit_digest(&list, &place, STATUS_VERSION);

        let mut hidden_issuer_attestations = Vec::new();
        for (graph, issuer, relation) in [
            (&id_graph, 0, "a trusted issuer signed the gov-ID"),
            (&licence_graph, 1, "a trusted issuer signed the licence"),
        ] {
            let (c, salt) = (&graph.commitment, &graph.salt);
            let message =
                sig::presentation_message_with_status_and_scheme(c, salt, &status, &scheme());
            let signature = issuers[issuer]
                .sign_presentation_with_status_and_scheme(c, salt, &status, &scheme());
            let signature = sig::signature_from_hex(&signature).unwrap();
            let schnorr = sig::in_circuit_witness(&public[issuer], &message, &signature).unwrap();
            let siblings = key_membership_witness(&public, ISSUER_DEPTH, issuer as u64).unwrap();
            let root = key_set_root(&public, ISSUER_DEPTH).unwrap();
            let witness = HiddenIssuerWitness { schnorr, index: issuer as u64, siblings };
            let toml = hidden_issuer_prover_toml(&nonce, &message, &root, &witness);
            let id = CircuitId::HiddenIssuer { depth: ISSUER_DEPTH };
            let art = self.prove(&id, &toml, relation);
            hidden_issuer_attestations.push(HiddenIssuerAttestation {
                commitment: FieldHex::from_field(c),
                depth: ISSUER_DEPTH,
                key_set_root: FieldHex::from_field(&root),
                message: FieldHex::from_field(&message),
                salt: Some(FieldHex::from_field(salt)),
                proof_hex: encode_artifacts(&art),
            });
        }

        let snapshot = status_list();
        let root = merkle_root(&snapshot, STATUS_DEPTH).unwrap();
        let witness = merkle_witness(&snapshot, STATUS_DEPTH, index).expect("a place in the list");
        let toml = revoke_prover_toml(&nonce, &root, &place, index, &blinding, &witness);
        let id = CircuitId::RevokeUnset { depth: STATUS_DEPTH };
        let art = self.prove(&id, &toml, "the credentials are not revoked");
        let place = FieldHex::from_field(&place);

        let manifest = ProofManifest {
            revocation: Some(RevocationStatus {
                status_list: Some(STATUS_LIST.into()),
                index: None,
                version: Some(STATUS_VERSION),
                index_commitment: Some(place.clone()),
                ref_commitment: None,
            }),
            sub_proofs,
            attributions: vec![vec![0]; 4],
            pattern_scans: vec![vec![0], vec![1], vec![2], vec![3]],
            // Both scans for `cred:holder` answer patterns 1 and 2, so the verifier wants every
            // shared variable declared.
            join_obligations: vec![
                ("id".into(), 0, 1),
                ("person".into(), 1, 2),
                ("licence".into(), 2, 3),
            ],
            binding_edges: vec![BindingEdge {
                from_proof: 0,
                from_row: 0,
                from_slot: 2,
                to_proof: 4,
                filter: None,
            }],
            join_edges: vec![JoinEdge { scan_a: 1, graph_a: 0, scan_b: 2, graph_b: 0, join_proof: 5 }],
            hidden_revocation: Some(HiddenIndexRevocation {
                depth: STATUS_DEPTH,
                root: FieldHex::from_field(&root),
                index_commitment: Some(place),
                proof_hex: encode_artifacts(&art),
            }),
            hidden_issuer_attestations,
            ..empty_manifest(query, challenge)
        };
        self.verify(&manifest, &trusted, &nonce);
    }

    /// The licence, issued to a holder key, and the proof that the presenter has that key.
    fn holder(&mut self, licence: &[Triple]) {
        let nonce = Fr::from(20_261_232u64);
        let challenge = FieldHex::from_field(&nonce);
        let (issuer, holder) = (SecretKey::from_seed(1), SecretKey::from_seed(5));
        let graph = commit(licence, 6);

        let pattern = Pattern {
            s: Slot::Var,
            p: Slot::Const(Term::NamedNode(iri(&format!("{EX}licenceValid")))),
            o: Slot::Var,
        };
        let scan = build_scan(std::slice::from_ref(&graph), &pattern).expect("a small graph");
        let (counts, enc) = (&scan.witness.counts, &scan.witness.enc);
        let (id, toml) =
            prover_toml_for(&scan.inputs, &challenge, counts, enc, &[], None, None).unwrap();
        let scan_art = self.prove(&id, &toml, "");
        self.proofs.pop(); // proves nothing that the first presentation doesn't show

        let witness = holder_pok_witness(&holder).unwrap();
        let toml = holder_pok_prover_toml(&nonce, &witness);
        let art = self.prove(
            &CircuitId::HolderPok,
            &toml,
            "the presenter has the key that the licence was issued to",
        );

        let index: u64 = lexical(&object(licence, "statusListIndex")).parse().expect("a number");
        let list = sig::status_list_id_to_field(STATUS_LIST);
        let status = sig::status_ref_digest(&list, index, STATUS_VERSION);
        let digest = sig::holder_key_digest(&holder.public_key()).unwrap();
        let commitment = FieldHex::from_field(&graph.commitment);
        let manifest = ProofManifest {
            commitment_attestations: vec![CommitmentAttestation {
                commitment: commitment.clone(),
                issuer_public_key: public_key_to_hex(&issuer.public_key()),
                signature: issuer.sign_commitment_with_holder_and_scheme(
                    &graph.commitment,
                    &graph.salt,
                    &status,
                    &digest,
                    &scheme(),
                ),
                cryptosuite: SignatureScheme::Poseidon2SchnorrV1.cryptosuite_iri().into(),
                salt: Some(FieldHex::from_field(&graph.salt)),
                status: Some(AttestedStatusRef {
                    index: Some(index),
                    version: Some(STATUS_VERSION),
                    index_commitment: None,
                    ref_commitment: None,
                }),
                holder: Some(AttestedHolderBinding::from_holder_key(&holder.public_key(), false).unwrap()),
            }],
            revocation: Some(RevocationStatus {
                status_list: Some(STATUS_LIST.into()),
                index: Some(index),
                version: Some(STATUS_VERSION),
                index_commitment: None,
                ref_commitment: None,
            }),
            attributions: vec![vec![0]],
            sub_proofs: vec![SubProof { inputs: scan.inputs, proof_hex: encode_artifacts(&scan_art) }],
            holder_pok_proofs: vec![HolderPokProof { commitment, proof_hex: encode_artifacts(&art) }],
            ..empty_manifest(&format!("ASK {{ ?licence <{EX}licenceValid> ?v }}"), challenge)
        };
        let trusted = KeySet::from_hex_keys([public_key_to_hex(&issuer.public_key())]);
        self.verify(&manifest, &trusted, &nonce);
    }

    fn verify(&self, manifest: &ProofManifest, trusted: &KeySet, nonce: &Fr) {
        let policy = RevocationPolicy::accept_version(STATUS_VERSION)
            .with_snapshot(status_list())
            .with_hidden_index_depth(STATUS_DEPTH);
        verify_manifest(
            manifest,
            &self.prover,
            &self.work.join("verify"),
            trusted,
            &policy,
            &HolderRegistry::empty(),
            &HolderBindingPolicy::allow_bearer(),
            &EntailmentPolicy::simple_only(),
            &VerifierNonce::from_hex(&FieldHex::from_field(nonce).0).expect("a field element"),
            &InMemorySeenNonces::new(),
        )
        .expect("the verifier accepts the presentation");
        println!("verify_manifest accepts it");
    }
}

fn empty_manifest(query: &str, challenge: FieldHex) -> ProofManifest {
    ProofManifest {
        r#type: "urn:sparq:zk:ProofManifest".into(),
        query: query.into(),
        issuers: vec![],
        key_set: vec![],
        commitment_attestations: vec![],
        attributions: vec![],
        pattern_scans: vec![],
        join_obligations: vec![],
        entailment_regime: EntailmentRegime::Simple,
        derivation_steps: vec![],
        binding: BindingMode::Challenge { challenge },
        revocation: None,
        status_snapshots: vec![],
        sub_proofs: vec![],
        binding_edges: vec![],
        join_edges: vec![],
        hidden_revocation: None,
        fully_hidden_revocation: None,
        hidden_issuer_attestations: vec![],
        holder_pok_proofs: vec![],
        holder_set_proofs: vec![],
    }
}

/// The text of `export const <name> = `…`;` in the page's data file.
fn template(page: &str, name: &str) -> String {
    let start = format!("export const {name} = `");
    let (_, rest) = page.split_once(&start).expect("the page has this text");
    rest.split_once('`').expect("the end of the text").0.to_string()
}

/// The triples of the gov-ID and of the licence.
fn credentials(turtle: &str) -> (Vec<Triple>, Vec<Triple>) {
    // The SPARQL parser reads this Turtle once the prefixes are written its way.
    let (prefixes, data): (Vec<&str>, Vec<&str>) =
        turtle.lines().partition(|line| line.starts_with("@prefix"));
    let prefixes = prefixes.join("\n").replace("@prefix", "PREFIX").replace("> .", ">");
    let update = format!("{prefixes}\nINSERT DATA {{\n{}\n}}", data.join("\n"));
    let update = spargebra::SparqlParser::new().parse_update(&update).expect("plain Turtle");
    let [spargebra::GraphUpdateOperation::InsertData { data }] = &update.operations[..] else {
        panic!("one block of triples");
    };
    let (gov_id, licence): (Vec<_>, Vec<_>) = data
        .iter()
        .map(|q| Triple::new(q.subject.clone(), q.predicate.clone(), q.object.clone()))
        .partition(|t| t.subject == NamedOrBlankNode::NamedNode(iri(&format!("{EX}govId"))));
    (gov_id, licence)
}

fn object(graph: &[Triple], name: &str) -> Term {
    let predicate = iri(&format!("{EX}{name}"));
    graph.iter().find(|t| t.predicate == predicate).expect("this property").object.clone()
}

fn lexical(term: &Term) -> String {
    let Term::Literal(literal) = term else { panic!("a literal, not {term}") };
    literal.value().to_string()
}

fn commit(graph: &[Triple], salt: u8) -> GraphCommitment {
    commit_triples(graph, salt_from_bytes(&[salt; 32])).expect("a graph that can be committed")
}

/// Nobody is revoked. The list has 1,024 places.
fn status_list() -> StatusListSnapshot {
    StatusListSnapshot {
        status_list: STATUS_LIST.into(),
        version: STATUS_VERSION,
        bits: vec![0; 1 << (STATUS_DEPTH - 3)],
    }
}

fn scheme() -> Fr {
    sig::scheme_iri_to_field(CommitmentMethod::StringCanonicalV1.scheme_iri())
}

fn iri(iri: &str) -> NamedNode {
    NamedNode::new(iri).expect("an IRI")
}

/// Indented JSON, but with the bytes of each proof on one line.
fn one_line_proofs(manifest: &CapturedCarHireManifest) -> String {
    let mut text = manifest.to_pretty_json();
    for proof in &manifest.sub_proofs {
        let bytes: Vec<String> = proof.proof.iter().map(u8::to_string).collect();
        text = text.replace(&bytes.join(",\n        "), &bytes.join(","));
    }
    text + "\n"
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).expect("write into site/public/zk");
    println!("wrote {}", path.display());
}
