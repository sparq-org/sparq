//! Concrete examples retain the original spellings until the issuer's
//! byte and type limits have been checked. Only public terms occur here.
use super::*;

pub(super) struct Example {
    pub term: Term,
    pub cell: Cell,
}

impl Example {
    pub fn new(term: &Term) -> Option<Self> {
        Some(Self {
            term: term.clone(),
            cell: cell(term)?,
        })
    }
}

pub(super) struct Page {
    pub index: usize,
    pub profile: u64,
    pub predicate: Cell,
}

impl Page {
    fn fits_iri(&self, term: &Term) -> bool {
        let name = PAGES[self.index].0;
        let limit = if self.profile == sparq_merkle_suite::columns::SCHEMA
            && name != NAME
            && text_limit(name).is_some()
        {
            30
        } else {
            WIDE_IRI_BYTES
        };
        matches!(term, Term::NamedNode(i) if i.as_str().len() <= limit)
    }

    pub fn subject(&self, term: &Term) -> Option<Example> {
        self.fits_iri(term).then(|| Example::new(term))?
    }

    pub fn object(&self, term: &Term) -> Option<Example> {
        let legal = if quantity(PAGES[self.index].0, self.profile) {
            matches!(term, Term::Literal(l) if quantity_key(l).is_some())
        } else {
            match term {
                Term::Literal(l) => {
                    l.value().len() <= WIDE_TEXT_BYTES
                        && l.language().is_none_or(|tag| tag.len() <= WIDE_TEXT_BYTES)
                }
                _ => self.fits_iri(term),
            }
        };
        if !legal {
            return None;
        }
        let object = Example::new(term)?;
        self.valid(&iri("urn:a"), &object.cell).then_some(object)
    }

    pub fn valid(&self, subject: &Cell, object: &Cell) -> bool {
        let words = [
            subject.id.clone(),
            subject.kind.clone(),
            self.predicate.id.clone(),
            object.id.clone(),
            object.kind.clone(),
            object.value.clone(),
        ];
        schema::row(self.profile, self.index, &words, &Bit::TRUE).is_ok()
    }

    pub fn triple(&self, (subject, object): (&Example, &Example)) -> Triple {
        Triple {
            live: Bit::TRUE,
            unique: Bit::TRUE,
            cells: [
                subject.cell.clone(),
                self.predicate.clone(),
                object.cell.clone(),
            ],
            slot: 0,
        }
    }
}

// Substitute a source binding if its spelling is available. An unbound
// variable may match a fresh term. The original EXISTS, with all its
// repeated variables, is evaluated separately against the resulting page.
fn term(
    atom: &Atom,
    row: &Row,
    db: &Database,
    params: &[Term],
    source: &[(&Example, &Example)],
    default: Term,
) -> Option<Term> {
    if let Atom::Param(i) = atom {
        return Some(params[*i].clone());
    }
    let bound = db.atom(atom, row);
    if !bound.bound().ok()?.value().ok()? {
        return Some(default);
    }
    let id = bound.id.value().ok()?;
    if let Some(i) = db.params.iter().position(|x| x.id.value() == Ok(id)) {
        return Some(params[i].clone());
    }
    source
        .iter()
        .flat_map(|&(s, o)| [s, o])
        .find(|v| v.cell.id.value() == Ok(id))
        .map(|v| v.term.clone())
}

// Minimum default-graph facts of an issued document. A fixed object
// witnesses that particular type, without identifying its subject.
type Fact = (&'static str, Option<&'static str>);
const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const ISSUER: &str = "https://www.w3.org/2018/credentials#issuer";
const BASE: [Fact; 4] = [
    (
        TYPE,
        Some("https://www.w3.org/2018/credentials#VerifiableCredential"),
    ),
    (TYPE, Some(sparq_merkle_suite::columns::LICENCE)),
    (ISSUER, None),
    (
        "https://www.w3.org/2018/credentials#credentialSubject",
        None,
    ),
];
const VALID_FROM: Fact = ("https://www.w3.org/2018/credentials#validFrom", None);
const STATUS: [Fact; 5] = [
    ("https://www.w3.org/2018/credentials#credentialStatus", None),
    (
        TYPE,
        Some("https://www.w3.org/ns/credentials/status#BitstringStatusListEntry"),
    ),
    (
        "https://www.w3.org/ns/credentials/status#statusListCredential",
        None,
    ),
    (
        "https://www.w3.org/ns/credentials/status#statusListIndex",
        None,
    ),
    (
        "https://www.w3.org/ns/credentials/status#statusPurpose",
        None,
    ),
];
const HOLDER: [Fact; 3] = [
    ("https://www.w3.org/2018/credentials#confidenceMethod", None),
    (TYPE, Some("https://w3id.org/security#Multikey")),
    ("https://w3id.org/security#publicKeyMultibase", None),
];

impl OrderExamples {
    // At most two source rows and two proposals per auxiliary pattern.
    // If they all fit with the policy facts, the schema has room too.
    pub(super) fn capacity_sensitive(self, profile: u64, patterns: usize) -> bool {
        self.facts().count() + 2 + 2 * patterns > page_capacity(0, profile)
    }

    pub(super) fn facts(self) -> impl Iterator<Item = Fact> {
        BASE.into_iter().chain(self.policy_facts())
    }

    fn policy_facts(self) -> impl Iterator<Item = Fact> {
        self.valid_from
            .then_some(VALID_FROM)
            .into_iter()
            .chain(self.status.then_some(STATUS).into_iter().flatten())
            .chain(self.holder.then_some(HOLDER).into_iter().flatten())
    }
}

impl Database {
    // Only the public example evaluator calls this. Keep constrained
    // identities unknown unless the term kinds rule out every match.
    pub(in crate::plan::eval) fn required_match(
        &self,
        n: &Node,
        atoms: &[Atom; 3],
        row: &Row,
    ) -> Result<Option<Bit>> {
        let [s, Atom::Param(p), o] = atoms else {
            return Err(AssignmentMissing);
        };
        let Some(&predicate) = self.required_predicates.get(p) else {
            return Ok(None);
        };
        let subject = self.atom(s, row);
        let object = self.atom(o, row);
        let free_subject = subject.bound()? == Bit::FALSE;
        let free_object = object.bound()? == Bit::FALSE;
        if (!free_subject && subject.is(IRI)? == Bit::FALSE && subject.is(BLANK)? == Bit::FALSE)
            || (predicate == ISSUER && !free_object && object.is(IRI)? == Bit::FALSE)
        {
            return Ok(Some(Bit::FALSE));
        }
        // A literal subject cannot match under either policy. Beyond
        // these term checks even an unknown guard may need a schema
        // replay. A shared predicate such as rdf:type matters only for
        // an additional fixed object.
        if !BASE.iter().any(|&(p, _)| p == predicate) {
            self.policy_read.set(true);
        }
        if let Op::Filter(Test::Bound(v), _) = &n.op {
            if !atoms.iter().any(|a| a.variable() == Some(*v)) {
                self.check_binding(*v, row)?;
                if row.get(*v).bound()? == Bit::FALSE {
                    return Ok(Some(Bit::FALSE));
                }
            }
        }
        if !free_subject || s.variable() == o.variable() {
            return Err(AssignmentMissing);
        }
        if free_object {
            return Ok(Some(Bit::TRUE));
        }
        let object_id = object.id.value()?;
        let matches = |(p, fixed): Fact| {
            p == predicate && fixed.is_some_and(|name| iri(name).id.value() == Ok(object_id))
        };
        if BASE.into_iter().any(matches) {
            return Ok(Some(Bit::TRUE));
        }
        if self.examples.policy_facts().any(matches) {
            self.policy_read.set(true);
            return Ok(Some(Bit::TRUE));
        }
        Err(AssignmentMissing)
    }
}

// The source pair stays fixed for all these trials. The default
// graph sees a set of triples regardless of insertion order or slot.
// Page numbers identify the predicates. Use RDF identities for both
// endpoints so equal numeric ranks cannot merge distinct spellings.
pub(super) fn auxiliary(db: &Database, primary: Option<usize>) -> Result<Vec<(usize, Fr, Fr)>> {
    let mut facts = Vec::new();
    for (&page, triples) in &db.pages {
        if Some(page) != primary {
            for triple in triples {
                facts.push((
                    page,
                    triple.cells[0].id.value()?,
                    triple.cells[2].id.value()?,
                ));
            }
        }
    }
    facts.sort_unstable();
    Ok(facts)
}

pub(super) fn propose(
    db: &mut Database,
    profile: u64,
    params: &[Term],
    source: &[(&Example, &Example)],
    row: &Row,
    Proposal {
        page: index, atoms, ..
    }: &Proposal,
) -> Option<()> {
    let [s, p, o] = atoms;
    let page = Page {
        index: *index,
        profile,
        predicate: db.atom(p, row),
    };
    let name = PAGES[*index].0;
    let iri = || Term::from(NamedNode::new_unchecked("urn:a"));
    let default = if account_iri(name, profile) {
        iri()
    } else if name == NAME {
        Literal::new_simple_literal("").into()
    } else {
        Literal::from(1).into()
    };
    let subject = page.subject(&term(s, row, db, params, source, iri())?)?;
    let object = page.object(&term(o, row, db, params, source, default)?)?;
    if !page.valid(&subject.cell, &object.cell) {
        return None;
    }
    let sid = subject.cell.id.value().ok()?;
    let oid = object.cell.id.value().ok()?;
    let rows = db.pages.get(index)?;
    if rows
        .iter()
        .any(|t| t.cells[0].id.value() == Ok(sid) && t.cells[2].id.value() == Ok(oid))
    {
        return Some(());
    }
    // The default graph merges distinct triples. Limits apply to each
    // issuing document, including any source rows in its first slot.
    let reserved = db.examples.facts().count();
    let slot = (0..db.examples.slots).find(|&i| {
        let here = |t: &&Triple| t.slot == i;
        let listed = || db.pages.range(1..).flat_map(|(_, page)| page).filter(here);
        rows.iter().filter(here).count() < page_capacity(*index, profile)
            && reserved + listed().count() < page_capacity(0, profile)
            && (profile != sparq_merkle_suite::columns::INDEXED_SCHEMA
                || listed()
                    .filter(|t| t.cells[0].id.value() == Ok(sid))
                    .count()
                    < sparq_merkle_suite::columns::directory::GROUP)
    })?;
    let mut triple = page.triple((&subject, &object));
    triple.slot = slot;
    db.pages.get_mut(index)?.push(triple);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparq_merkle_suite::{
        columns::{self, directory::GROUP, INDEXED_SCHEMA, SCHEMA, WIDE_SCHEMA},
        poseidon::keypair_from_seed,
    };

    fn add(db: &mut Database, profile: u64, page: usize, s: usize, n: i32) -> bool {
        let params = [
            Term::from(NamedNode::new(format!("urn:example:{s}")).unwrap()),
            Term::from(NamedNode::new(PAGES[page].0).unwrap()),
            Term::from(Literal::from(n)),
        ];
        db.params = params.iter().map(|t| cell(t).unwrap()).collect();
        let scan = Proposal {
            page,
            atoms: [0, 1, 2].map(Atom::Param),
            required: true,
        };
        db.pages.entry(page).or_default();
        propose(db, profile, &params, &[], &Row::unit(), &scan).is_some()
    }

    fn credential() -> String {
        format!(
            "<urn:vc> <{}> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
                 <urn:vc> <{}> <{}> .\n\
                 <urn:vc> <{}> <urn:authority> .\n\
                 <urn:vc> <{}> <urn:driver> .\n",
            BASE[0].0,
            BASE[1].0,
            columns::LICENCE,
            BASE[2].0,
            BASE[3].0
        )
    }

    fn fact(page: usize, s: usize, n: i32) -> String {
        format!(
            "<urn:example:{s}> <{}> {} .\n",
            PAGES[page].0,
            Literal::from(n)
        )
    }

    fn issues(profile: u64, document: &str) -> bool {
        columns::issue_for(
            profile,
            document,
            "urn:key",
            &keypair_from_seed(&[1; 32]),
            [1; 32],
            Default::default(),
        )
        .is_ok()
    }

    #[test]
    fn listed_rows_leave_room_for_the_required_facts() {
        let mut db = Database::default();
        let mut doc = credential();
        for page in [2, 3, 4, 6, 7, 8, 9] {
            for s in 0..page_capacity(page, SCHEMA) {
                if doc.lines().count() == columns::CAPACITY {
                    break;
                }
                assert!(add(&mut db, SCHEMA, page, s, 1));
                doc.push_str(&fact(page, s, 1));
            }
        }
        assert_eq!(doc.lines().count(), columns::CAPACITY);
        assert!(issues(SCHEMA, &doc));
        assert!(add(&mut db, SCHEMA, 6, 1, 1));
        assert!(!add(&mut db, SCHEMA, 10, 0, 1));
        doc.push_str(&fact(10, 0, 1));
        assert!(!issues(SCHEMA, &doc));
        db.pages.get_mut(&6).unwrap().clear();
        assert!(add(&mut db, SCHEMA, 10, 0, 1));
    }

    #[test]
    fn issuer_matches_distinguish_nonmatches_from_unknown_identities() {
        let program = Program::compile(
            &format!("ASK {{ ?d <{ISSUER}> ?v }}"),
            1,
            1,
            SCHEMA,
            &mut Default::default(),
        )
        .unwrap();
        let Op::Project(scan) = &program.root.op else {
            panic!("expected projection");
        };
        let (page, atoms) = lookup(scan).unwrap();
        assert_eq!(page, 0);
        let [_, Atom::Param(p), Atom::Var(v)] = atoms else {
            panic!("expected issuer lookup");
        };
        let mut db = Database::default();
        db.required_predicates.insert(*p, ISSUER);
        let mut row = Row::unit();
        assert_eq!(
            db.required_match(scan, atoms, &row).unwrap(),
            Some(Bit::TRUE)
        );
        row.cells
            .insert(*v, cell(&Literal::from(1).into()).unwrap());
        assert_eq!(
            db.required_match(scan, atoms, &row).unwrap(),
            Some(Bit::FALSE)
        );
        row.cells.insert(*v, iri("urn:authority"));
        assert!(matches!(
            db.required_match(scan, atoms, &row),
            Err(AssignmentMissing)
        ));
    }

    #[test]
    fn impossible_subjects_and_unknown_guards_have_different_policy_costs() {
        let program = Program::compile(
            &format!("ASK {{ ?d <{}> ?v }}", VALID_FROM.0),
            1,
            1,
            SCHEMA,
            &mut Default::default(),
        )
        .unwrap();
        let Op::Project(scan) = &program.root.op else {
            panic!("expected projection");
        };
        let (_, atoms) = lookup(scan).unwrap();
        let [Atom::Var(s), Atom::Param(p), _] = atoms else {
            panic!("expected start time lookup");
        };
        let mut db = Database::default();
        db.required_predicates.insert(*p, VALID_FROM.0);
        let mut literal = Row::unit();
        literal
            .cells
            .insert(*s, cell(&Literal::from(1).into()).unwrap());
        assert_eq!(
            db.required_match(scan, atoms, &literal).unwrap(),
            Some(Bit::FALSE)
        );
        assert!(!db.policy_read.get());

        // A computed outer binding can remain unknown to the example
        // evaluator. An empty schema page would skip the guard entirely.
        let guard = scan.schema.iter().max().unwrap() + 1;
        let mut guarded = scan.clone();
        guarded.op = Op::Filter(Test::Bound(guard), scan.clone());
        db.unknown = Some([guard].into_iter().collect());
        assert!(matches!(
            db.required_match(&guarded, atoms, &Row::unit()),
            Err(AssignmentMissing)
        ));
        assert!(db.policy_read.get());
    }

    #[test]
    fn document_and_page_limits_restart_at_each_slot() {
        for (status, holder, valid_from, reserved) in [
            (false, false, false, 4),
            (false, true, false, 7),
            (true, false, false, 9),
            (true, true, false, 12),
            (false, false, true, 5),
            (true, true, true, 13),
        ] {
            let mut db = Database {
                examples: OrderExamples {
                    slots: 1,
                    valid_from,
                    status,
                    holder,
                },
                ..Database::default()
            };
            let last = (columns::CAPACITY - reserved - 2) / 2;
            assert!(!db.examples.capacity_sensitive(SCHEMA, last));
            assert!(db.examples.capacity_sensitive(SCHEMA, last + 1));
            let mut left = columns::CAPACITY - reserved;
            for page in [2, 3, 4, 6, 7, 8, 9] {
                for s in 0..left.min(page_capacity(page, SCHEMA)) {
                    assert!(add(&mut db, SCHEMA, page, s, 1));
                    left -= 1;
                }
            }
            assert_eq!(left, 0);
            assert!(!add(&mut db, SCHEMA, 10, 0, 1));
            db.examples.slots = 2;
            assert!(add(&mut db, SCHEMA, 10, 0, 1));
            assert_eq!(db.pages[&10][0].slot, 1);
            assert!(add(&mut db, SCHEMA, 10, 0, 1));
            assert_eq!(db.pages[&10].len(), 1);
        }

        let mut db = Database::default();
        db.examples.slots = 2;
        let cap = page_capacity(6, columns::NUMERIC_SCHEMA);
        for s in 0..2 * cap {
            assert!(add(&mut db, columns::NUMERIC_SCHEMA, 6, s, 1));
            assert_eq!(db.pages[&6][s].slot, s / cap);
        }
        assert!(!add(&mut db, columns::NUMERIC_SCHEMA, 6, 2 * cap, 1));
    }

    #[test]
    fn indexed_subjects_include_source_and_auxiliary_triples() {
        for last in [4, 7] {
            let mut db = Database::default();
            let mut doc = credential();
            assert!(add(&mut db, INDEXED_SCHEMA, 6, 0, 1));
            doc.push_str(&fact(6, 0, 1));
            for n in 1..GROUP as i32 {
                assert!(add(&mut db, INDEXED_SCHEMA, 4, 0, n));
                doc.push_str(&fact(4, 0, n));
            }
            assert!(issues(INDEXED_SCHEMA, &doc));
            assert!(add(&mut db, INDEXED_SCHEMA, 4, 0, 1));
            assert_eq!(db.pages[&4].len(), GROUP - 1);
            assert!(!add(&mut db, INDEXED_SCHEMA, last, 0, 99));
            assert!(add(&mut db, INDEXED_SCHEMA, last, 1, 99));
            doc.push_str(&fact(last, 0, 99));
            assert!(!issues(INDEXED_SCHEMA, &doc));
            assert!(issues(WIDE_SCHEMA, &doc));
            assert!(add(&mut db, WIDE_SCHEMA, last, 0, 99));
        }
    }
}
