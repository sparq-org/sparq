//! Full credential slots, canonical issuer membership and graph assembly.
use crate::{
    circuit::{Circuit, ONE, W, ZERO},
    crypto, scalar,
    term::{self, TermWire},
    Public,
};
use ark_ff::PrimeField;
use oxrdf::Term;
use sha2::{Digest, Sha256};
use sparq_merkle_suite::{metadata, poseidon as suite};
use sparq_zk::Fr;
use sparq_zk_query::{
    credential::{Credential, VERIFIED_ISSUER, VERIFIED_ISSUERS},
    driver::BackendWitness,
    plan::{CommitmentHash, Plan},
    Error,
};

pub(super) const VC_TYPE: &str = "https://www.w3.org/2018/credentials#VerifiableCredential";

pub(crate) struct Quad {
    pub cells: [TermWire; 4],
    pub active: W,
    pub reserved: bool,
    pub object_enc: W,
}
pub(crate) fn same(c: &Circuit, a: TermWire, b: TermWire) -> W {
    // The identity comes last: for signed resources the other fields are
    // shared constant wires, so their reused flags and partial product are
    // shared by every row compared against the same term.
    [0, 1, 7, 2]
        .into_iter()
        .fold(c.one(), |v, i| c.mul(v, c.eq(a[i], b[i])))
}
pub(crate) fn property(
    c: &Circuit,
    rows: &[Quad],
    subject: Option<TermWire>,
    predicate: &str,
    object: Option<TermWire>,
    active: W,
) -> TermWire {
    property_hits(c, rows, subject, predicate, object, active).0
}
/// The selected cell and the per-row hit flags, at most one of them set.
pub(crate) fn property_hits(
    c: &Circuit,
    rows: &[Quad],
    subject: Option<TermWire>,
    predicate: &str,
    object: Option<TermWire>,
    active: W,
) -> (TermWire, Vec<W>) {
    let p = term::fixed(c, &term::iri(predicate));
    let mut found = Vec::new();
    let mut picks = Vec::new();
    for q in rows {
        let [s, pred, o, _] = q.cells;
        let mut hit = c.mul(q.active, same(c, p, pred));
        if let Some(w) = subject {
            hit = c.mul(hit, same(c, s, w));
        }
        if let Some(w) = object {
            hit = c.mul(hit, same(c, o, w));
        }
        found.push(hit);
        picks.push((hit, if subject.is_some() { o } else { s }));
    }
    c.constrain(c.sum(found.iter().copied()), active);
    // Each hit is a product of booleans and the hits sum to the boolean
    // `active`, so at most one is set. The sum of hit * cell is then exactly
    // the selected cell, or zero, as a chain of selects would give.
    let cell = std::array::from_fn(|i| c.sum(picks.iter().map(|&(hit, cell)| c.mul(hit, cell[i]))));
    (cell, found)
}

fn root(c: &Circuit, mut leaves: Vec<W>, active: &[W]) -> W {
    let mut out = leaves[0];
    let mut width = 1;
    while leaves.len() > 1 {
        leaves = leaves
            .chunks_exact(2)
            .map(|w| c.hash(&[c.constant(suite::NODE_DOMAIN), w[0], w[1]]))
            .collect();
        out = c.select(active[width], leaves[0], out);
        width *= 2;
    }
    out
}

fn quads(credential: Option<&Credential>) -> Result<Vec<oxrdf::Quad>, Error> {
    let Some(cred) = credential else {
        return Ok(vec![]);
    };
    oxttl::NQuadsParser::new()
        .for_slice(cred.credential.document.as_bytes())
        .map(|q| q.map_err(|e| Error::Invalid(e.to_string())))
        .collect()
}

pub(crate) fn dataset(
    c: &Circuit,
    plan: &Plan,
    public: &Public,
    input: Option<&BackendWitness<'_>>,
    reads: &scalar::Reads,
) -> Result<Vec<Quad>, Error> {
    let creds = input.map_or(&[][..], |i| i.credentials);
    let cap = plan.capacity().credentials as usize;
    if creds.len() > plan.bounds().credentials as usize {
        return Err(Error::Capacity("credential dataset".into()));
    }
    let count = c.input(creds.len() as u32);
    c.range(count, 32);
    let bound = public.words[65];
    c.range(c.sub(bound, c.one()), 32);
    c.range(c.sub(c.constant(cap as u32), bound), 32);
    c.range(c.sub(bound, count), 32);
    let hidden = public.words[64];
    c.range(hidden, 1);
    c.constrain(public.revealed[0], c.and_not(count, hidden));
    let mut messages = Vec::new();
    let mut identities = Vec::new();
    let mut used = Vec::new();
    let mut dataset = Vec::new();
    let limits = plan.opening_profile().limits();
    let digest = [
        c.pack(&public.words[..16], 8),
        c.pack(&public.words[16..32], 8),
    ];
    let holder = crate::envelope::holder(c, plan, input, digest, count)?;
    for (i, n) in plan.credential_quad_capacities().into_iter().enumerate() {
        c.section.set("suite");
        let active = c.lt(c.constant(i as u32), count, 32);
        used.push(active);
        let cred = creds.get(i);
        let rows = quads(cred)?;
        if rows.len()
            > plan
                .credential_quad_bounds()
                .get(i)
                .copied()
                .unwrap_or_default() as usize
            || rows.len() > n as usize
        {
            return Err(Error::Capacity("credential quads".into()));
        }
        let qcount = c.input(rows.len() as u32);
        c.range(qcount, 32);
        c.range(c.sub(public.limits[i], qcount), 32);
        c.range(c.sub(c.constant(n), public.limits[i]), 32);
        c.constrain(c.not(c.is(qcount, 0)), active);
        let salt = c.input(cred.map_or(ZERO, |v| v.credential.salt));
        let graph = [
            c.one(),
            c.constant(2),
            c.hash(&[
                c.constant(metadata::GRAPH_DOMAIN),
                digest[0],
                digest[1],
                c.constant(i as u32),
            ]),
            c.zero(),
            c.zero(),
            c.zero(),
            c.zero(),
            c.constant(i as u32 + 1),
        ];
        let mut leaves = vec![];
        let mut flags = vec![];
        let mut previous = None;
        let mut content = c.hash(&[c.constant(suite::CONTENT_DOMAIN), qcount]);
        let mut quads = Vec::new();
        let assertion = term::iri(VERIFIED_ISSUER);
        for j in 0..n {
            let q = rows.get(j as usize);
            let live = c.lt(c.constant(j), qcount, 32);
            flags.push(live);
            c.section.set("term");
            let resource =
                |t: Option<Term>| term::resource(c, t.as_ref(), limits.resource as usize);
            let (s, subject) = resource(q.map(|q| q.subject.clone().into()))?;
            let (p, predicate) = resource(q.map(|q| q.predicate.clone().into()))?;
            c.forbid(live, c.eq(predicate[2], c.constant(assertion.identity)));
            let o = term::object(c, q.map(|q| &q.object), limits.object as usize)?;
            if let Some(q) = q {
                reads.record(c, o.cell, &q.object);
            }
            c.section.set("tree");
            let hash = c.hash(&[
                c.constant(suite::QUAD_DOMAIN),
                s,
                p,
                o.enc,
                c.constant(suite::default_graph().enc),
            ]);
            if let Some(prior) = previous {
                c.implies(live, c.field_lt(prior, hash), c.one());
            }
            previous = Some(hash);
            // MRK-35 uses the strictly ordered hashes before leaf salting.
            // Omit inactive rows even when two slot capacities differ.
            content = c.select(live, c.hash(&[content, hash]), content);
            let leaf_salt = c.hash(&[c.constant(suite::SALT_DOMAIN), salt, c.constant(j)]);
            leaves.push(c.mul(
                live,
                c.hash(&[c.constant(suite::LEAF_DOMAIN), hash, leaf_salt]),
            ));
            quads.push(Quad {
                cells: [subject, predicate, o.cell, graph],
                active: live,
                reserved: false,
                object_enc: o.enc,
            });
        }
        let root = root(c, leaves, &flags);
        c.section.set("metadata");
        let meta = cred.map(Credential::metadata).transpose()?;
        let method = term::method(
            c,
            meta.as_ref().and_then(|m| m.verification_method.as_ref()),
            limits.method as usize,
        )?;
        let created = meta.as_ref().and_then(|m| m.created.as_ref());
        if let Some((credential, Term::Literal(literal))) = cred.zip(created) {
            if literal.datatype() != oxrdf::vocab::xsd::DATE_TIME {
                // Check the original signature and opening limits only on this
                // refusal path. The circuit below binds absence or a dateTime.
                c.check()?;
                credential.cells_with_profile(i as u32, plan.opening_profile())?;
                if crate::envelope::needs_creation(plan, &rows) {
                    return Err(Error::Invalid("creation time unavailable".into()));
                }
                return Err(Error::Unsupported(
                    "ACIR creation requires xsd:dateTime".into(),
                ));
            }
        }
        let created = term::object(c, created, limits.created as usize)?;
        scalar::check_time(c, &created)?;
        c.fix(
            c.sub(
                created.cell[1],
                c.linear(&[(Fr::from(2), created.types[3])], ONE),
            ),
            0,
        );
        let timestamp = created.cell;
        let created = c.mul(created.types[3], created.enc);
        let pk = crypto::key(c, cred.map(|v| v.issuer));
        let key = term::multikey(c, pk);
        let metadata = c.hash(&[c.constant(metadata::METADATA_DOMAIN), created, key, method]);
        let config = cred.map_or([0; 32], |v| {
            Sha256::digest(v.credential.proof_config.as_bytes()).into()
        });
        let [a, b] = [&config[..16], &config[16..]].map(|bytes| {
            let w = c.input(Fr::from_be_bytes_mod_order(bytes));
            c.range(w, 128);
            w
        });
        let message = c.hash(&[
            c.constant(suite::MESSAGE_DOMAIN),
            c.constant(suite::suite_id()),
            salt,
            qcount,
            root,
            a,
            b,
            metadata,
        ]);
        c.section.set("signature");
        crypto::verify(
            c,
            pk,
            cred.map(|v| v.credential.signature),
            message,
            c.mul(active, hidden),
        );
        let released = c.and_not(active, hidden);
        // CIRC-26 C6: this slot's entry of each revealed block.
        let reveal = |block: usize, word: W| {
            c.constrain(c.mul(released, word), public.revealed[1 + block * cap + i])
        };
        reveal(0, message);
        reveal(1, key);
        reveal(2, method);
        messages.push(c.mul(active, message));
        c.section.set("issuer");
        let vc = term::fixed(c, &term::iri(VC_TYPE));
        let subject = property(
            c,
            &quads,
            None,
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            Some(vc),
            active,
        );
        // C4 requires at least one subject, independently of holder binding.
        // Unlike issuer, credentialSubject can have several values.
        let predicate = term::fixed(
            c,
            &term::iri("https://www.w3.org/2018/credentials#credentialSubject"),
        );
        let subjects = c.sum(quads.iter().map(|q| {
            c.mul(
                q.active,
                c.mul(same(c, q.cells[0], subject), same(c, q.cells[1], predicate)),
            )
        }));
        c.constrain(c.not(c.is(subjects, 0)), active);
        let (issuer, hits) = property_hits(
            c,
            &quads,
            Some(subject),
            "https://www.w3.org/2018/credentials#issuer",
            None,
            active,
        );
        c.constrain(issuer[1], active);
        // An IRI has no key. Recover its signed encoding from the same
        // uniquely selected object, never from a supplied issuer name.
        // The hits are the selection flags already constrained above.
        let issuer_enc = c.sum(
            quads
                .iter()
                .zip(hits)
                .map(|(q, hit)| c.mul(hit, q.object_enc)),
        );
        identities.push((issuer_enc, content));
        reveal(3, issuer_enc);
        let leaf = c.hash(&[
            c.constant(0x5643515f454b4559u64),
            issuer_enc,
            method,
            c.hash(&[c.constant(suite::suite_id()), pk[0], pk[1]]),
            c.constant(term::iri("https://w3id.org/security#assertionMethod").enc),
        ]);
        let path = cred.map_or(&[][..], |v| v.issuer_siblings.as_slice());
        if path.len() > 4 {
            return Err(Error::Capacity("ACIR issuer path".into()));
        }
        let authorized = crypto::set_root(
            c,
            leaf,
            public.policy[1],
            cred.map_or(0, |v| v.issuer_index),
            path,
        );
        c.implies(active, authorized, public.policy[0]);
        if plan.envelope_features().mask() != 0 {
            crate::envelope::Slot {
                c,
                plan,
                reads,
                public,
                active,
                rows: &quads,
                subject,
            }
            .check(
                timestamp,
                holder,
                input.and_then(|w| w.evidence.credentials.get(i)),
            )?;
        }
        dataset.extend(quads);
        dataset.push(Quad {
            cells: [
                graph,
                term::fixed(c, &assertion),
                issuer,
                term::fixed(c, &term::iri(VERIFIED_ISSUERS)),
            ],
            active,
            reserved: true,
            object_enc: issuer_enc,
        });
    }
    c.section.set("credential distinctness");
    crypto::distinct_credentials(c, &identities, &used);
    c.section.set("commitment");
    let salt = input.map_or([0; 32], |x| x.salt);
    match plan.commitment_hash() {
        CommitmentHash::Sha256 => {
            crypto::commitment(c, &messages, &used, salt, &public.words[32..64])
        }
        CommitmentHash::Poseidon2 => {
            crypto::poseidon2_commitment(c, &messages, &used, count, salt, &public.words[32..64])
        }
    }
    Ok(dataset)
}
