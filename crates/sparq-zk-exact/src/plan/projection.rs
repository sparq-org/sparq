//! A final one-column expression can release a lossless representation of
//! its input. The circuit binds the complete bag of the original term IDs.
//! Both endpoints bind the query and final typed answer in the statement.
//! No input, preimage or row position is added to the carrier.
use super::*;
use oxrdf::{vocab::xsd, Literal, NamedNode};
use sparq_core::percent;
use sparq_merkle_suite::columns::{WIDE_IRI_BYTES, WIDE_TEXT_BYTES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Projection {
    IriText,
    Escaped,
    Language(String),
    Affixes(String, String),
}

fn simple(e: &E) -> Option<&str> {
    match e {
        E::Literal(l) if l.datatype() == xsd::STRING => Some(l.value()),
        _ => None,
    }
}

// Only substitute at the outer projection. In particular a group, slice,
// optional binding or hidden sort key can never consume the replacement.
// Enforced page kinds supply a bound plain literal or a bound IRI per match.
pub(super) fn lower(pattern: &mut G, profile: u64) -> Option<Projection> {
    let G::Project { inner, variables } = pattern else {
        return None;
    };
    let G::Extend {
        inner,
        variable,
        expression,
    } = inner.as_mut()
    else {
        return None;
    };
    let [projected] = variables.as_slice() else {
        return None;
    };
    if variable != projected {
        return None;
    }
    let mut source = inner.as_ref();
    while let G::Filter { inner, .. } = source {
        source = inner;
    }
    let G::Bgp { patterns } = source else {
        return None;
    };
    let [triple] = patterns.as_slice() else {
        return None;
    };
    let N::NamedNode(predicate) = &triple.predicate else {
        return None;
    };
    let E::FunctionCall(f, args) = expression else {
        return None;
    };
    let mut vars = args.iter().filter_map(|e| match e {
        E::Variable(v) => Some(v),
        _ => None,
    });
    let v = vars.next()?.clone();
    if vars.next().is_some() {
        return None;
    }
    let object = matches!(&triple.object, T::Variable(o) if o == &v);
    let subject = matches!(&triple.subject, T::Variable(s) if s == &v);
    let predicate = predicate.as_str();
    let iri = (object && table::account_iri(predicate, profile))
        || (subject
            && (table::ground(predicate)
                || PAGES
                    .iter()
                    .position(|p| p.0 == predicate)
                    .is_some_and(|page| table::ordered_subject(page, profile))));
    let text = object && predicate == table::NAME;
    let projection = match (f, args.as_slice()) {
        (Function::Str, [_]) if iri => Some(Projection::IriText),
        _ if !text => return None,
        (Function::Str, [_]) => None,
        (Function::Custom(dt), [_]) if *dt == xsd::STRING => None,
        (Function::StrDt, [E::Variable(_), E::NamedNode(dt)]) if *dt == xsd::STRING => None,
        (Function::Lang, [_]) => {
            // Every matching name is an untagged string. Keep the scan
            // and its multiplicity, but never release the lexical input.
            *expression = E::Literal(Literal::new_simple_literal(""));
            return None;
        }
        (Function::EncodeForUri, [_]) => Some(Projection::Escaped),
        (Function::StrLang, [E::Variable(_), tag]) => {
            let tag = simple(tag)?;
            if tag.len() > WIDE_TEXT_BYTES {
                return None;
            }
            let normalized = Literal::new_language_tagged_literal("", tag).ok()?;
            Some(Projection::Language(normalized.language()?.to_owned()))
        }
        (Function::Concat, parts) if parts.len() <= 8 => {
            let (mut left, mut right) = (String::new(), String::new());
            let mut dst = &mut left;
            for part in parts {
                if matches!(part, E::Variable(_)) {
                    dst = &mut right;
                } else {
                    dst.push_str(simple(part)?);
                }
            }
            if left.len() + right.len() > WIDE_TEXT_BYTES {
                return None;
            }
            Some(Projection::Affixes(left, right))
        }
        _ => return None,
    };
    *expression = E::Variable(v);
    projection
}

impl Projection {
    pub(super) fn bytes(&self) -> usize {
        match self {
            Self::IriText => WIDE_IRI_BYTES,
            Self::Escaped => 3 * WIDE_TEXT_BYTES,
            Self::Language(_) => WIDE_TEXT_BYTES,
            Self::Affixes(a, b) => a.len() + WIDE_TEXT_BYTES + b.len(),
        }
    }

    // Frame exactly one maximal cell with the ordinary answer serializer.
    // IRIs and percent escapes contain no JSON metacharacters. For raw
    // literal bytes use a control character with a six-byte JSON escape.
    pub(super) fn largest_cell(&self) -> Result<Term> {
        if matches!(self, Self::IriText | Self::Escaped) {
            return Ok(Literal::new_simple_literal("A".repeat(self.bytes())).into());
        }
        self.apply(&Literal::new_simple_literal("\0".repeat(WIDE_TEXT_BYTES)).into())
    }

    pub(super) fn apply(&self, source: &Term) -> Result<Term> {
        let simple = |s: &str| Literal::new_simple_literal(s).into();
        if let (Self::IriText, Term::NamedNode(iri)) = (self, source) {
            if iri.as_str().len() <= WIDE_IRI_BYTES {
                return Ok(simple(iri.as_str()));
            }
        }
        let Term::Literal(l) = source else {
            return Err(Error::Encoding);
        };
        let s = l.value();
        if l.datatype() != xsd::STRING || s.len() > WIDE_TEXT_BYTES {
            return Err(Error::Encoding);
        }
        Ok(match self {
            Self::IriText => return Err(Error::Encoding),
            Self::Escaped => simple(&percent::encode(s)),
            Self::Language(tag) => Literal::new_language_tagged_literal(s, tag.as_str())
                .map_err(|_| Error::Encoding)?
                .into(),
            Self::Affixes(a, b) => simple(&format!("{a}{s}{b}")),
        })
    }

    // Reconstruct only from the answer. Check the entire forward image,
    // including the datatype, normalized tag and canonical escape spelling.
    pub(super) fn recover(&self, output: &Term) -> Result<Term> {
        let Term::Literal(l) = output else {
            return Err(Error::Encoding);
        };
        let s = l.value();
        if s.len() > self.bytes() {
            return Err(Error::Encoding);
        }
        let input = match self {
            Self::IriText => NamedNode::new(s).map_err(|_| Error::Encoding)?.into(),
            Self::Escaped => Literal::new_simple_literal(percent::decode(s, false)).into(),
            Self::Language(_) => Literal::new_simple_literal(s).into(),
            Self::Affixes(a, b) => Literal::new_simple_literal(
                s.strip_prefix(a)
                    .and_then(|s| s.strip_suffix(b))
                    .ok_or(Error::Encoding)?,
            )
            .into(),
        };
        if self.apply(&input)? != *output {
            return Err(Error::Encoding);
        }
        Ok(input)
    }
}
