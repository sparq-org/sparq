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

// The issuer requires both types, an issuer and a credential subject.
// Their root can be distinct from every subject on the listed pages.
pub(super) const REQUIRED: [&str; 4] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    "https://www.w3.org/2018/credentials#issuer",
    "https://www.w3.org/2018/credentials#credentialSubject",
];

pub(super) fn propose(
    db: &mut Database,
    profile: u64,
    params: &[Term],
    source: &[(&Example, &Example)],
    row: &Row,
    (index, atoms): &(usize, [Atom; 3]),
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
    // The source and all auxiliary pages share one document. An indexed
    // subject group also spans predicates. Never charge duplicate triples.
    let listed = || db.pages.range(1..).map(|(_, rows)| rows);
    if rows.len() >= page_capacity(*index, profile)
        || REQUIRED.len() + listed().map(Vec::len).sum::<usize>() >= page_capacity(0, profile)
        || (profile == sparq_merkle_suite::columns::INDEXED_SCHEMA
            && listed()
                .flatten()
                .filter(|t| t.cells[0].id.value() == Ok(sid))
                .count()
                >= sparq_merkle_suite::columns::directory::GROUP)
    {
        return None;
    }
    db.pages
        .get_mut(index)?
        .push(page.triple((&subject, &object)));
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
        let scan = (page, [0, 1, 2].map(Atom::Param));
        db.pages.entry(page).or_default();
        propose(db, profile, &params, &[], &Row::unit(), &scan).is_some()
    }

    fn credential() -> String {
        format!(
            "<urn:vc> <{}> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
                 <urn:vc> <{}> <{}> .\n\
                 <urn:vc> <{}> <urn:authority> .\n\
                 <urn:vc> <{}> <urn:driver> .\n",
            REQUIRED[0],
            REQUIRED[1],
            columns::LICENCE,
            REQUIRED[2],
            REQUIRED[3]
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
