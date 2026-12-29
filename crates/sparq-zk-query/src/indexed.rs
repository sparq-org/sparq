//! One verifier-selected access plan shared by lowering, trace evaluation,
//! witness rendering and code generation. The holder never selects the mode.
use crate::{
    capacity::OpeningProfile, credential::credential_issuer, interp::Cell, plan::*, Error,
};
use std::cmp::Ordering;

#[derive(Clone, Copy, Default)]
pub(crate) struct Interval {
    pub lower: Option<(ParameterId, bool)>,
    pub upper: Option<(ParameterId, bool)>,
}

#[derive(Clone)]
pub(crate) struct Scan {
    pub node: usize,
    pub pattern: [Slot; 3],
    pub interval: Interval,
}

#[derive(Default)]
pub(crate) struct Access {
    pub run: Option<u32>,
    pub presence: bool,
    pub scans: Vec<Scan>,
}

/// Sibling count for one credential's index trees. The tree is the minimal tree
/// for the exact signed count, so the compiled depth must cover the capacity's
/// next power of two, not its floor logarithm.
pub(crate) fn depth(capacity: u32) -> u32 {
    capacity.max(1).next_power_of_two().ilog2()
}

impl Access {
    pub fn validate(&self) -> Result<(), Error> {
        if self.run.is_some_and(|n| !(1..=64).contains(&n)) {
            return Err(Error::Capacity("opened run".into()));
        }
        if self.presence && self.scans.is_empty() {
            return Err(Error::Unsupported("presence requires positive ASK".into()));
        }
        Ok(())
    }
    pub fn encode(&self, bytes: &mut Vec<u8>) {
        let Some(run) = self.run else { return };
        bytes.extend(b"POS1");
        bytes.extend(run.to_le_bytes());
        bytes.push(self.presence.into());
        bytes.extend((self.scans.len() as u32).to_le_bytes());
        for scan in &self.scans {
            bytes.extend((scan.node as u32).to_le_bytes());
            for bound in [scan.interval.lower, scan.interval.upper] {
                bytes.push(bound.is_some().into());
                if let Some((p, inclusive)) = bound {
                    bytes.extend(p.to_le_bytes());
                    bytes.push(inclusive.into());
                }
            }
        }
    }
}

/// The admission rules of an indexed profile, checked by name before any
/// witness is rendered or any proof is attempted. A plan that opens its scans
/// by index admits one credential per issuer. A full opening under an indexed
/// profile admits two credentials only when their issuers or their content
/// values differ. Every other plan keeps the base method's rules.
pub(crate) fn check_admission(
    plan: &Plan,
    credentials: &[crate::credential::Credential],
) -> Result<(), Error> {
    crate::credential::require_one_member(
        std::iter::once(plan.opening_profile().suite())
            .chain(credentials.iter().map(|c| c.suite())),
    )?;
    if plan.opens_scans_by_index() {
        check_one_credential_per_issuer(credentials)
    } else if plan.indexed().run.is_some() {
        crate::credential::distinct_credentials(credentials)
    } else {
        Ok(())
    }
}

/// The circuit asserts this over the signed issuer digests of the occupied
/// slots of an opened plan.
fn check_one_credential_per_issuer(
    credentials: &[crate::credential::Credential],
) -> Result<(), Error> {
    let mut issuers: Vec<oxrdf::NamedNode> = vec![];
    for credential in credentials {
        let issuer = credential_issuer(&credential.quads()?)?;
        if issuers.contains(&issuer) {
            return Err(Error::Invalid("indexed issuer repeated".into()));
        }
        issuers.push(issuer);
    }
    Ok(())
}

impl Plan {
    pub(crate) fn access_for_mode(&self, mode: GenerationMode) -> Result<Access, Error> {
        let access = self.validated_access()?;
        if access.run.is_some() && mode != GenerationMode::CanonicalEnvelope {
            return Err(Error::Unsupported(
                "indexed opening requires canonical envelope".into(),
            ));
        }
        Ok(access)
    }

    pub(crate) fn validated_access(&self) -> Result<Access, Error> {
        let access = self.indexed();
        if access.run.is_some() && self.issuer_suite().post_quantum() {
            return Err(Error::Invalid("credential suite mismatch".into()));
        }
        if access.run.is_some() && self.commitment_hash() != CommitmentHash::Sha256 {
            return Err(Error::Unsupported("indexed opening requires Noir".into()));
        }
        if access.run.is_some() && self.envelope_features.holder {
            return Err(Error::Unsupported("indexed holder binding".into()));
        }
        access.validate()?;
        Ok(access)
    }

    pub(crate) fn indexed(&self) -> Access {
        let OpeningProfile::Indexed { run, presence } = self.opening_profile else {
            return Access::default();
        };
        let full = Access {
            run: Some(run),
            presence,
            scans: vec![],
        };
        // A full opening needed anywhere already covers every scan in this slot.
        if self.envelope_features.mask() != 0 || (presence && self.form != ResultForm::Ask) {
            return full;
        }
        let mut scans = vec![];
        for (node, n) in self.nodes.iter().enumerate() {
            let pattern = match &n.operator {
                Operator::Closed(_) => return full,
                Operator::Slice { .. } if presence => return full,
                Operator::Scan(pattern) => pattern,
                _ => continue,
            };
            // CIRC-38: a path opening admits no constant subject beside a
            // variable predicate or object.
            if presence
                && matches!(pattern[0], Slot::Parameter(_))
                && pattern[1..].iter().any(|s| matches!(s, Slot::Variable(_)))
            {
                return full;
            }
            if !presence
                && !matches!(
                    pattern,
                    [Slot::Variable(_), Slot::Parameter(_), _]
                        | [Slot::Parameter(_), Slot::Parameter(_), Slot::Parameter(_)]
                )
            {
                return full;
            }
            let mut interval = Interval::default();
            if let Slot::Variable(object) = pattern[2] {
                let mut uses = self
                    .nodes
                    .iter()
                    .filter(|n| n.operator.inputs().contains(&(node as u32)));
                if let (
                    Some(Node {
                        operator: Operator::Filter(_, expr),
                        ..
                    }),
                    None,
                ) = (uses.next(), uses.next())
                {
                    interval = filter_interval(expr, object, &self.parameters).unwrap_or_default();
                }
            }
            scans.push(Scan {
                node,
                pattern: pattern.clone(),
                interval,
            });
        }
        Access { scans, ..full }
    }
}

// Only push a whole direct conjunction with one comparison class. The ordinary
// FILTER still checks the rows. All other expressions keep the complete prefix.
fn filter_interval(expr: &Expr, object: Var, parameters: &[Parameter]) -> Option<Interval> {
    let mut range = Interval::default();
    let mut class = None;
    let mut stack = vec![expr];
    while let Some(e) = stack.pop() {
        if let Expr::And(a, b) = e {
            stack.extend([&**a, &**b]);
            continue;
        }
        let Expr::Compare(op, a, b) = e else {
            return None;
        };
        let (Expr::Term(Slot::Variable(v)), Expr::Term(Slot::Parameter(p))) = (&**a, &**b) else {
            return None;
        };
        if *v != object {
            return None;
        }
        let Parameter::Term(oxrdf::Term::Literal(l)) = &parameters[*p as usize] else {
            return None;
        };
        let key = sparq_merkle_suite::comparison_key(l);
        use sparq_merkle_suite::key_class::{DATE, DECIMAL};
        if !matches!(key[0], DECIMAL | DATE) || class.replace(key[0]).is_some_and(|k| k != key[0]) {
            return None;
        }
        let (bound, inclusive) = match op {
            Compare::Less | Compare::LessOrEqual => (&mut range.upper, *op == Compare::LessOrEqual),
            Compare::Greater | Compare::GreaterOrEqual => {
                (&mut range.lower, *op == Compare::GreaterOrEqual)
            }
            Compare::Equal => return None,
        };
        if bound.replace((*p, inclusive)).is_some() {
            return None;
        }
    }
    Some(range)
}

impl Scan {
    /// Whether this selector fixes the object or carries an interval. The
    /// circuit then reads the comparison key of every leaf of the run and of
    /// its bracketing neighbours; without it the selector fixes the predicate
    /// prefix alone and the key enters no check. Shared with the generated
    /// range call's key generic.
    pub fn reads_object_key(&self) -> bool {
        matches!(self.pattern[2], Slot::Parameter(_))
            || self.interval.lower.is_some()
            || self.interval.upper.is_some()
    }

    pub fn compare(&self, row: &[Cell; 4], params: &[Option<Cell>]) -> Ordering {
        let param = |p: u32| params[p as usize].expect("scan constant");
        let cmp = |position: usize| match self.pattern[position] {
            Slot::Parameter(p) => row[position].enc.cmp(&param(p).enc),
            Slot::Variable(_) => Ordering::Equal,
        };
        let pred = cmp(1);
        if !pred.is_eq() {
            return pred;
        }
        let obj = row[2];
        if let Slot::Parameter(p) = self.pattern[2] {
            return obj.key.cmp(&param(p).key).then(cmp(2)).then(cmp(0));
        }
        if let Some((p, _)) = self.interval.lower.or(self.interval.upper) {
            let class = obj.key_class.cmp(&param(p).key_class);
            if !class.is_eq() {
                return class;
            }
            if let Some((lo, inclusive)) = self.interval.lower {
                let key = param(lo).key;
                if obj.key < key || (!inclusive && obj.key == key) {
                    return Ordering::Less;
                }
            }
            if let Some((hi, inclusive)) = self.interval.upper {
                let key = param(hi).key;
                if obj.key > key || (!inclusive && obj.key == key) {
                    return Ordering::Greater;
                }
            }
        }
        cmp(0)
    }
}

impl Access {
    // Private positions for one scan and credential. Preserve the original
    // offset so the witness can look up the path without matching by value.
    pub fn select(
        &self,
        plan: &Plan,
        scan: &Scan,
        rows: &[[Cell; 4]],
        params: &[Option<Cell>],
    ) -> Result<Vec<usize>, Error> {
        let mut offsets = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| scan.compare(row, params).is_eq())
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if self.presence {
            offsets.retain(|&i| {
                (0..3).all(|p| {
                    (0..p).all(|q| {
                        scan.pattern[p] != scan.pattern[q] || rows[i][p].same_term(rows[i][q])
                    })
                })
            });
            // One existential witness suffices for a single pattern whose
            // only filter (if any) has already been evaluated by the interval.
            let filters = plan
                .nodes
                .iter()
                .filter(|n| matches!(n.operator, Operator::Filter(..)))
                .count();
            if self.scans.len() == 1
                && !plan
                    .nodes
                    .iter()
                    .any(|n| matches!(n.operator, Operator::Values(_)))
                && (filters == 0
                    || (filters == 1
                        && (scan.interval.lower.is_some() || scan.interval.upper.is_some())))
            {
                offsets.truncate(1);
            }
        }
        if offsets.len() > self.run.unwrap() as usize {
            return Err(Error::Capacity("opened run".into()));
        }
        Ok(offsets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interp::Word;

    fn word(n: u8) -> Word {
        let mut w = [0; 32];
        w[31] = n;
        w
    }
    fn cell(enc: u8, key_class: u8, key: u8) -> Cell {
        Cell {
            bound: true,
            kind: if key_class == 0 { 1 } else { 3 },
            enc: word(enc),
            key_class,
            key: word(key),
            ..Default::default()
        }
    }
    fn scan(pattern: [Slot; 3], interval: Interval) -> Scan {
        Scan {
            node: 0,
            pattern,
            interval,
        }
    }

    #[test]
    fn graph_sources_refuse_mixed_members_and_nonadjacent_reissuance() {
        use crate::credential::{check_graph_sources, require_one_member};
        use crate::interp::{CellSource, CredentialCells};
        use crate::request::{INDEXED_SUITE, SUITE};

        let mismatch = Error::Invalid("credential opening suite".into());
        assert_eq!(require_one_member([INDEXED_SUITE; 2]), Ok(()));
        assert_eq!(
            require_one_member([SUITE, SUITE, INDEXED_SUITE]),
            Err(mismatch.clone())
        );
        let slot = |source| CredentialCells {
            quads: vec![],
            source,
        };
        let indexed = |issuer, digest| {
            slot(CellSource::Indexed(
                oxrdf::NamedNode::new(issuer).unwrap(),
                word(digest),
            ))
        };
        let first = indexed("urn:a", 1);
        let other = indexed("urn:b", 1);
        assert_eq!(
            check_graph_sources(&[first.clone(), slot(CellSource::Poseidon)]),
            Err(mismatch)
        );
        assert_eq!(
            check_graph_sources(&[first.clone(), other.clone(), indexed("urn:a", 2)]),
            Ok(())
        );
        assert_eq!(
            check_graph_sources(&[first.clone(), other, first]),
            Err(Error::DuplicateCredential)
        );
    }

    #[test]
    fn revealed_records_must_match_the_selected_member_and_issuer_source() {
        use crate::envelope_policy::{issuer_encoding, TrustMember};
        use crate::issuer_policy::IssuerPolicy;
        use crate::statement::{RecordIdentifiers, RevealedInputs, RevealedSignature};
        use oxrdf::NamedNode;
        use sparq_merkle_suite::{indexed, metadata, poseidon::field_bytes, Fr};
        use sparq_zk::sig;

        let secret = sig::SecretKey::from_seed(19);
        let member = TrustMember {
            issuer: NamedNode::new("urn:issuer").unwrap(),
            verification_method: NamedNode::new("urn:method").unwrap(),
            key: secret.public_key(),
        };
        let message = Fr::from(9u64);
        let mut record = RevealedSignature {
            identifiers: RecordIdentifiers::merkle(
                indexed::NAME,
                member.verification_method.clone(),
            ),
            key: member.key,
            message: field_bytes(message),
            signature: sig::sign_deterministic(&secret, &message),
        };
        let verify = |profile, signature: &RevealedSignature, policy| {
            RevealedInputs::verify_for_profile(
                profile,
                std::slice::from_ref(signature),
                &policy,
                std::slice::from_ref(&member),
            )
        };
        let profile = OpeningProfile::Indexed {
            run: 1,
            presence: false,
        };
        let listed = verify(profile, &record, IssuerPolicy::Listed).unwrap();
        assert_eq!(listed.messages, [record.message]);
        assert_eq!(
            listed.keys,
            [field_bytes(metadata::key_cell(&member.key).unwrap().enc)]
        );
        assert_eq!(
            listed.methods,
            [issuer_encoding(&member.verification_method).unwrap()]
        );
        assert_eq!(listed.issuers, [issuer_encoding(&member.issuer).unwrap()]);
        let wrong_suite = Error::Invalid("revealed record suite".into());
        assert_eq!(
            verify(OpeningProfile::Solid, &record, IssuerPolicy::Listed),
            Err(wrong_suite.clone())
        );
        record.identifiers.cryptosuite = IssuerSuite::Schnorr.name().into();
        assert_eq!(
            verify(profile, &record, IssuerPolicy::Listed),
            Err(wrong_suite)
        );
        record.identifiers.cryptosuite = indexed::NAME.into();
        record.identifiers.issuer = Some(member.issuer.clone());
        assert_eq!(verify(profile, &record, IssuerPolicy::Open), Ok(listed));
        record.identifiers.issuer = Some(NamedNode::new("urn:other").unwrap());
        assert_eq!(
            verify(profile, &record, IssuerPolicy::Open),
            Err(Error::Invalid("open issuer disclosure".into()))
        );
    }

    #[test]
    fn depth_covers_the_next_power_of_two_not_its_floor() {
        assert_eq!(
            [0, 1, 2, 3, 4, 5, 8, 9].map(depth),
            [0, 0, 1, 2, 2, 3, 3, 4]
        );
    }

    #[test]
    fn validate_names_the_run_capacity_and_the_positive_ask() {
        assert!(Access::default().validate().is_ok());
        let run = |n| {
            Access {
                run: Some(n),
                presence: false,
                scans: vec![],
            }
            .validate()
        };
        assert!(matches!(run(0),Err(Error::Capacity(name)) if name=="opened run"));
        assert!(matches!(run(65), Err(Error::Capacity(_))));
        assert!(run(64).is_ok());
        let presence = Access {
            run: Some(1),
            presence: true,
            scans: vec![],
        };
        assert!(matches!(presence.validate(), Err(Error::Unsupported(_))));
    }

    #[test]
    fn the_encoding_separates_every_committed_choice() {
        let interval = Interval {
            lower: Some((3, true)),
            upper: None,
        };
        let variants = [
            Access::default(),
            Access {
                run: Some(1),
                presence: false,
                scans: vec![],
            },
            Access {
                run: Some(2),
                presence: false,
                scans: vec![],
            },
            Access {
                run: Some(1),
                presence: true,
                scans: vec![],
            },
            Access {
                run: Some(1),
                presence: false,
                scans: vec![scan(
                    [Slot::Variable(0), Slot::Parameter(1), Slot::Variable(2)],
                    Interval::default(),
                )],
            },
            Access {
                run: Some(1),
                presence: false,
                scans: vec![scan(
                    [Slot::Variable(0), Slot::Parameter(1), Slot::Variable(2)],
                    interval,
                )],
            },
        ];
        let encodings = variants.map(|a| {
            let mut bytes = vec![];
            a.encode(&mut bytes);
            bytes
        });
        for (i, a) in encodings.iter().enumerate() {
            for b in &encodings[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn a_selector_reads_the_object_key_for_an_object_or_an_interval() {
        let pattern = |object| [Slot::Variable(0), Slot::Parameter(1), object];
        let bound = |v| Interval {
            lower: Some((v, true)),
            upper: None,
        };
        let upper = |v| Interval {
            lower: None,
            upper: Some((v, false)),
        };
        // A fixed object, a lower bound and an upper bound each read the key.
        assert!(scan(pattern(Slot::Parameter(2)), Interval::default()).reads_object_key());
        assert!(scan(pattern(Slot::Variable(2)), bound(3)).reads_object_key());
        assert!(scan(pattern(Slot::Variable(2)), upper(3)).reads_object_key());
        // The predicate prefix alone does not.
        assert!(!scan(pattern(Slot::Variable(2)), Interval::default()).reads_object_key());
    }

    #[test]
    fn compare_follows_the_predicate_object_subject_index_order() {
        let params = [
            None,
            Some(cell(5, 0, 0)),
            Some(cell(9, 1, 4)),
            Some(cell(0, 1, 2)),
            Some(cell(0, 1, 6)),
        ];
        let row =
            |subject, object: Cell| [cell(subject, 0, 0), cell(5, 0, 0), object, Cell::default()];
        // A bound predicate alone: every quad with that predicate is in the run.
        let predicate_only = scan(
            [Slot::Variable(0), Slot::Parameter(1), Slot::Variable(2)],
            Interval::default(),
        );
        assert!(predicate_only
            .compare(&row(1, cell(9, 1, 4)), &params)
            .is_eq());
        assert!(predicate_only
            .compare(
                &[cell(1, 0, 0), cell(4, 0, 0), cell(9, 1, 4), Cell::default()],
                &params
            )
            .is_lt());
        assert!(predicate_only
            .compare(
                &[cell(1, 0, 0), cell(6, 0, 0), cell(9, 1, 4), Cell::default()],
                &params
            )
            .is_gt());
        // A bound object breaks equal comparison keys with the RDF identity.
        let exact = scan(
            [Slot::Variable(0), Slot::Parameter(1), Slot::Parameter(2)],
            Interval::default(),
        );
        assert!(exact.compare(&row(1, cell(9, 1, 4)), &params).is_eq());
        assert!(exact.compare(&row(1, cell(8, 1, 4)), &params).is_lt());
        assert!(exact.compare(&row(1, cell(9, 1, 3)), &params).is_lt());
        assert!(exact.compare(&row(1, cell(9, 1, 5)), &params).is_gt());
        // A closed interval on the next position, inside one comparison class.
        let closed = scan(
            [Slot::Variable(0), Slot::Parameter(1), Slot::Variable(2)],
            Interval {
                lower: Some((3, true)),
                upper: Some((4, false)),
            },
        );
        assert!(closed.compare(&row(1, cell(9, 1, 2)), &params).is_eq());
        assert!(closed.compare(&row(1, cell(9, 1, 1)), &params).is_lt());
        assert!(closed.compare(&row(1, cell(9, 1, 6)), &params).is_gt());
        assert!(closed.compare(&row(1, cell(9, 0, 0)), &params).is_lt());
        // A bound subject is the last key component, under a bound object.
        let whole = scan(
            [Slot::Parameter(1), Slot::Parameter(1), Slot::Parameter(2)],
            Interval::default(),
        );
        assert!(whole.compare(&row(5, cell(9, 1, 4)), &params).is_eq());
        assert!(whole.compare(&row(4, cell(9, 1, 4)), &params).is_lt());
        assert!(whole.compare(&row(6, cell(9, 1, 4)), &params).is_gt());
    }

    #[test]
    fn only_one_class_and_one_bound_per_side_becomes_an_interval() {
        let literal = |text: &str| {
            Parameter::Term(oxrdf::Term::Literal(oxrdf::Literal::new_typed_literal(
                text,
                oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#integer"),
            )))
        };
        let date = Parameter::Term(oxrdf::Term::Literal(oxrdf::Literal::new_typed_literal(
            "2026-01-01",
            oxrdf::NamedNode::new_unchecked("http://www.w3.org/2001/XMLSchema#date"),
        )));
        let text = Parameter::Term(oxrdf::Term::Literal(oxrdf::Literal::new_simple_literal(
            "a",
        )));
        let parameters = [literal("2"), literal("4"), date, text];
        let variable = |v| Box::new(Expr::Term(Slot::Variable(v)));
        let parameter = |p| Box::new(Expr::Term(Slot::Parameter(p)));
        let compare = |op, v, p| Expr::Compare(op, variable(v), parameter(p));
        let interval = |expr| {
            filter_interval(&expr, 0, &parameters).map(|i| (i.lower.is_some(), i.upper.is_some()))
        };
        assert_eq!(
            interval(compare(Compare::GreaterOrEqual, 0, 0)),
            Some((true, false))
        );
        assert_eq!(
            interval(Expr::And(
                Box::new(compare(Compare::GreaterOrEqual, 0, 0)),
                Box::new(compare(Compare::Less, 0, 1))
            )),
            Some((true, true))
        );
        // Another variable, another class, a repeated side, equality, or any
        // other shape keeps the whole predicate prefix instead.
        assert_eq!(interval(compare(Compare::Less, 1, 1)), None);
        assert_eq!(
            interval(Expr::And(
                Box::new(compare(Compare::GreaterOrEqual, 0, 0)),
                Box::new(compare(Compare::Less, 0, 2))
            )),
            None
        );
        assert_eq!(
            interval(Expr::And(
                Box::new(compare(Compare::Less, 0, 0)),
                Box::new(compare(Compare::Less, 0, 1))
            )),
            None
        );
        assert_eq!(interval(compare(Compare::Equal, 0, 0)), None);
        assert_eq!(interval(compare(Compare::Less, 0, 3)), None);
        assert_eq!(interval(Expr::Not(variable(0))), None);
    }
}
