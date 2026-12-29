//! Narrow envelope profile for the Solid plans. Each selected consumer
//! operates on the same signed rows as the query.
use crate::{
    circuit::{pow2, Circuit, ONE, W, ZERO},
    crypto,
    scalar::Reads,
    suite::{property, property_hits, Quad},
    term::{self, TermWire},
    Public,
};
use sparq_zk::Fr;
use sparq_zk_query::{driver::BackendWitness, plan::Plan, witness::CredentialEvidence, Error};

const VC: &str = "https://www.w3.org/2018/credentials#";
const STATUS: &str = "https://www.w3.org/ns/credentials/status#";
const SECURITY: &str = "https://w3id.org/security#";
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const VALIDITY_ENDPOINTS: [(&str, bool); 2] = [
    ("https://www.w3.org/2018/credentials#validFrom", true),
    ("https://www.w3.org/2018/credentials#validUntil", false),
];

// Diagnose an unknown creation time before refusing its datatype. Validity
// falls back to creation only when the credential itself has neither endpoint.
pub(super) fn needs_creation(plan: &Plan, rows: &[oxrdf::Quad]) -> bool {
    let features = plan.envelope_features();
    if features.freshness || !features.validity {
        return features.freshness;
    }
    let root = rows.iter().find(|q| {
        q.predicate.as_str() == TYPE
            && matches!(&q.object, oxrdf::Term::NamedNode(n) if n.as_str() == crate::suite::VC_TYPE)
    });
    !rows.iter().any(|q| {
        root.is_some_and(|r| q.subject == r.subject)
            && VALIDITY_ENDPOINTS
                .iter()
                .any(|(p, _)| q.predicate.as_str() == *p)
    })
}

pub fn policy(c: &Circuit, plan: &Plan, p: &[W]) -> Result<(), Error> {
    let f = plan.envelope_features();
    if f.mask() == 0 {
        for &w in &p[2..] {
            c.fix(w, 0);
        }
        return Ok(());
    }
    // These flags come from the reconstructed public policy. Refuse the
    // whole policy even if this credential would satisfy the narrower rule.
    if f.status && c.val(p[10]) == ONE {
        return Err(Error::Unsupported("ACIR status allowMissing".into()));
    }
    if f.holder && c.val(p[3]) == ONE {
        return Err(Error::Unsupported(
            "ACIR issuer-scoped holder binding".into(),
        ));
    }
    // One common holder, all issuers. Every credential must carry a
    // status entry under a status policy. Other policy shapes are refused.
    for (i, b) in [
        (2, f.holder),
        (9, f.status),
        (13, f.validity),
        (15, f.freshness),
    ] {
        c.fix(p[i], b);
    }
    for &w in &p[3..9] {
        c.fix(w, 0);
    }
    c.fix(p[10], 0);
    if f.status {
        c.range(p[12], 3);
        c.range(c.sub(c.constant(4), p[12]), 3);
    } else {
        c.fix(p[11], 0);
        c.fix(p[12], 0);
    }
    for (i, b) in [(14, f.validity), (16, f.freshness)] {
        if b {
            c.range(p[i], 63);
        } else {
            c.fix(p[i], 0);
        }
    }
    Ok(())
}

pub fn holder(
    c: &Circuit,
    plan: &Plan,
    input: Option<&BackendWitness<'_>>,
    digest: [W; 2],
    count: W,
) -> Result<Option<W>, Error> {
    let holders = input.map_or(&[][..], |w| w.evidence.holders.as_slice());
    if !plan.envelope_features().holder {
        if !holders.is_empty() {
            return Err(Error::Invalid("disabled holder evidence".into()));
        }
        return Ok(None);
    }
    c.section.set("holder signature");
    if holders.len() > 1 {
        return Err(Error::Capacity("ACIR shared holder key".into()));
    }
    let pk = crypto::key(c, holders.first().map(|h| h.key));
    let message = c.hash(&[c.constant(0x5643515f45484f4cu64), digest[0], digest[1]]);
    crypto::verify(
        c,
        pk,
        holders.first().map(|h| h.signature),
        message,
        c.not(c.is(count, 0)),
    );
    Ok(Some(term::multikey(c, pk)))
}

pub struct Slot<'a> {
    pub c: &'a Circuit,
    pub plan: &'a Plan,
    pub reads: &'a Reads,
    pub public: &'a Public,
    pub active: W,
    pub rows: &'a [Quad],
    pub subject: TermWire,
}

impl Slot<'_> {
    // A required property is unique, so the scalar sum selects the same
    // object encoding as the corresponding table cell.
    fn get(&self, s: TermWire, p: &str) -> (TermWire, W) {
        let c = self.c;
        // Reuse the selection flags, which are the same products of the
        // row's liveness and its subject and predicate matches.
        let (cell, hits) = property_hits(c, self.rows, Some(s), p, None, self.active);
        let encoded = c.sum(
            self.rows
                .iter()
                .zip(hits)
                .map(|(q, hit)| c.mul(hit, q.object_enc)),
        );
        (cell, encoded)
    }
    fn typed(&self, s: TermWire, ty: &str) {
        let c = self.c;
        c.constrain(s[1], self.active);
        property(
            c,
            self.rows,
            Some(s),
            TYPE,
            Some(term::fixed(c, &term::iri(ty))),
            self.active,
        );
    }
    pub fn check(
        &self,
        created: TermWire,
        holder: Option<W>,
        evidence: Option<&CredentialEvidence>,
    ) -> Result<(), Error> {
        let c = self.c;
        let p = &self.public.policy;
        let features = self.plan.envelope_features();
        if let Some(key) = holder {
            c.section.set("holder key");
            if evidence.is_some_and(|e| e.holder_slot != 0) {
                return Err(Error::Unsupported("ACIR shared holder slot".into()));
            }
            let subject = self.get(self.subject, &format!("{VC}credentialSubject")).0;
            c.constrain(subject[1], self.active);
            let node = self.get(subject, &format!("{VC}confidenceMethod")).0;
            self.typed(node, &format!("{SECURITY}Multikey"));
            let signed = self.get(node, &format!("{SECURITY}publicKeyMultibase")).1;
            c.implies(self.active, signed, key);
        }
        if features.status {
            self.status(evidence)?;
        }
        c.section.set("validity");
        let time = |t: W| c.linear(&[(pow2(176), t)], Fr::from(3) * pow2(240) + pow2(239));
        if features.validity {
            let now = time(p[14]);
            let mut endpoints = [false; 2];
            let mut valid = true;
            for ((predicate, start), present) in VALIDITY_ENDPOINTS.into_iter().zip(&mut endpoints)
            {
                let value = self.get(self.subject, predicate).0;
                self.reads.check(c, value, self.active, self.plan)?;
                c.implies(self.active, value[3], c.constant(3));
                let outside = if start {
                    c.lt(now, value[4], Circuit::KEY_BITS)
                } else {
                    c.lt(value[4], now, Circuit::KEY_BITS)
                };
                c.forbid(self.active, outside);
                if c.val(value[0]) == ONE {
                    *present = true;
                    valid &= c.val(value[3]) == Fr::from(3) && c.val(outside) == ZERO;
                }
            }
            // Classify open intervals only for admission. The circuit above
            // always requires both endpoints. Noir falls back to creation
            // when neither endpoint is signed.
            let [from, until] = endpoints;
            if !from && !until {
                valid = c.val(created[3]) == Fr::from(3) && c.val(created[4]) <= c.val(now);
            }
            if c.val(self.active) == ONE && !(from && until) && valid {
                let missing = if from { "validUntil" } else { "validFrom" };
                return Err(Error::Unsupported(format!(
                    "ACIR validity requires {missing}"
                )));
            }
        }
        if features.freshness {
            c.implies(self.active, created[3], c.constant(3));
            c.forbid(
                self.active,
                c.lt(created[4], time(p[16]), Circuit::KEY_BITS),
            );
        }
        Ok(())
    }

    fn status(&self, evidence: Option<&CredentialEvidence>) -> Result<(), Error> {
        let c = self.c;
        c.section.set("status");
        let p = &self.public.policy;
        let statuses = evidence.map_or(&[][..], |e| e.statuses.as_slice());
        if statuses.len() > 1 {
            return Err(Error::Capacity("ACIR status entries".into()));
        }
        let status = statuses.first();
        let predicate = format!("{VC}credentialStatus");
        let (root_word, siblings, path) = if let Some(s) = status {
            // The circuit independently selects the unique signed property.
            // Require the caller's selector to name that same live row.
            if !self.rows.get(s.quad_index).is_some_and(|q| {
                c.val(q.active) == ONE
                    && c.val(q.cells[0][2]) == c.val(self.subject[2])
                    && c.val(q.cells[1][2]) == term::iri(&predicate).identity
            }) {
                return Err(Error::Invalid("status evidence row".into()));
            }
            if s.depth != 32 || s.path.len() != 32 || s.bit_len != 1 || s.path_index != 0 {
                return Err(Error::Unsupported("ACIR singleton status list".into()));
            }
            if s.bit {
                return Err(Error::Invalid("status bit set".into()));
            }
            if s.accepted_siblings.len() > 4 {
                return Err(Error::Capacity("ACIR snapshot depth".into()));
            }
            let decode = |w| term::checked_word(w, "noncanonical field word");
            let decode_path = |words: &[[u8; 32]]| {
                words
                    .iter()
                    .copied()
                    .map(decode)
                    .collect::<Result<Vec<_>, _>>()
            };
            (
                decode(s.root)?,
                decode_path(&s.path)?,
                decode_path(&s.accepted_siblings)?,
            )
        } else {
            (ZERO, vec![ZERO; 32], vec![])
        };
        let entry = self.get(self.subject, &predicate).0;
        self.typed(entry, &format!("{STATUS}BitstringStatusListEntry"));
        let (list, enc) = self.get(entry, &format!("{STATUS}statusListCredential"));
        c.constrain(list[1], self.active);
        let string = |s: &str| {
            sparq_merkle_suite::poseidon::term_cell(
                &oxrdf::Literal::new_simple_literal(s).into(),
                0,
            )
            .unwrap()
            .enc
        };
        let revocation = c.constant(string("revocation"));
        let zero_index = c.constant(string("0"));
        let purpose = self.get(entry, &format!("{STATUS}statusPurpose")).1;
        let suspension = c.val(self.active) == ONE
            && c.val(purpose) != c.val(revocation)
            && c.val(purpose) == string("suspension");
        let (cell, index) = self.get(entry, &format!("{STATUS}statusListIndex"));
        // Only diagnose an alternate spelling of zero on the selected signed
        // entry. Match its full encoding, including the key, before classifying it.
        let padded = c.val(self.active) == ONE && c.val(index) != c.val(zero_index);
        if padded || suspension {
            // Preserve earlier errors, including non-unique signed properties.
            c.check()?;
        }
        c.implies(self.active, purpose, revocation);
        c.implies(self.active, index, zero_index);
        if padded {
            let literal = self.reads.literal_hint(c, cell).filter(|l| {
                sparq_merkle_suite::metadata::status_index(l) == Ok(0)
                    && string(l.value()) == c.val(index)
            });
            let Some(literal) = literal else {
                return Err(Error::Invalid("ACIR status index".into()));
            };
            // Match the backing array in the Noir status witness.
            if literal.value().len() > 20 {
                return Err(Error::Capacity("envelope lexical bytes".into()));
            }
        }
        let size = property(
            c,
            self.rows,
            Some(entry),
            &format!("{STATUS}statusSize"),
            None,
            c.zero(),
        );
        // The zero-count constraint stays in the program. Only an explicit
        // integer one is a supported size on the Noir side.
        if c.val(size[0]) == ONE {
            let one = sparq_merkle_suite::poseidon::term_cell(&oxrdf::Literal::from(1).into(), 0)
                .unwrap();
            if c.val(size[5]) == one.dt && c.val(size[4]) == one.key {
                return Err(Error::Unsupported("ACIR explicit statusSize".into()));
            }
        }
        // The profile fixes the clear bit, list length, index and actual
        // depth. No independent root or direction hints enter the proof.
        let mut root = c.constant(sparq_zk_query::envelope_policy::status_leaf(false));
        for sibling in siblings {
            root = c.hash(&[root, c.input(sibling)]);
        }
        let supplied = c.input(root_word);
        c.implies(self.active, root, supplied);
        let snapshot_root = |c: &Circuit, list, purpose, root, depth| {
            let snapshot = c.hash(&[
                c.constant(0x5643515f45534e50u64),
                list,
                purpose,
                c.one(),
                c.constant(32),
                root,
            ]);
            crypto::set_root(
                c,
                snapshot,
                depth,
                status.map_or(0, |s| u64::from(s.accepted_index)),
                &path,
            )
        };
        let accepted = snapshot_root(c, enc, revocation, root, p[12]);
        c.implies(self.active, accepted, p[11]);

        // The program always requires revocation and the exact string "0".
        // Replay the snapshot checks separately for excluded signed forms.
        if (suspension || padded)
            && status.is_some()
            && c.val(size[0]) == ZERO
            && c.val(root) == root_word
        {
            let diagnostic = Circuit::default();
            let [list, purpose, root, depth] =
                [enc, purpose, root, p[12]].map(|w| diagnostic.input(c.val(w)));
            let accepted = snapshot_root(&diagnostic, list, purpose, root, depth);
            if diagnostic.check().is_ok() && diagnostic.val(accepted) == c.val(p[11]) {
                let reason = if suspension {
                    "ACIR suspension status purpose"
                } else {
                    "ACIR padded status index"
                };
                return Err(Error::Unsupported(reason.into()));
            }
        }
        Ok(())
    }
}
