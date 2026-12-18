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
    let rows = db.pages.get_mut(index)?;
    // Every auxiliary predicate has at most the same two rows as a
    // primary example. Never count a repeated triple twice.
    if rows.len() < page_capacity(*index, profile).min(2)
        && !rows.iter().any(|t| {
            t.cells[0].id.value() == subject.cell.id.value()
                && t.cells[2].id.value() == object.cell.id.value()
        })
    {
        rows.push(page.triple((&subject, &object)));
    }
    Some(())
}
