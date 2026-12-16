//! Final expressions on a complete TEXTMAP1 name scan. Only a single
//! physical scan with a one-to-one mapping to projected rows is eligible.
//! Merge duplicate triples using the original RDF identities before mapping.
use super::*;
use ark_bn254::Fr;
use oxrdf::{vocab::xsd, Literal};
use sparq_merkle_suite::columns::{
    text::{self, View},
    WIDE_TEXT_BYTES as MAX,
};
use sparq_zk::poseidon2::hash;

pub(super) const RESULT: u64 = u64::from_be_bytes(*b"TXTRES01");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Transform {
    Unary(View),
    Starts(String),
    Ends(String),
    Contains(String),
    Language(String),
    FoldAscii(u8),
    Before(String),
    After(String),
    Prefix(usize),
    Replace(u8, u8),
}

fn plain(e: &E) -> Option<&str> {
    match e {
        E::Literal(l) if l.datatype() == xsd::STRING && l.value().len() <= MAX => Some(l.value()),
        _ => None,
    }
}

fn integer(e: &E) -> Option<usize> {
    match e {
        E::Literal(l) if l.datatype() == xsd::INTEGER => {
            l.value().parse::<i64>().ok()?.try_into().ok()
        }
        _ => None,
    }
}

// Recognize only languages whose membership reduces exactly to a literal
// byte test. The single-letter fold excludes the two ASCII letters with
// non-ASCII simple-fold equivalents (long s and the Kelvin sign).
fn regex(pattern: &str, flags: &str) -> Option<Transform> {
    use Transform::*;
    if flags == "q" {
        return Some(Contains(pattern.into()));
    }
    if flags == "i" {
        let [b] = pattern.strip_suffix('+').unwrap_or(pattern).as_bytes() else {
            return None;
        };
        let b = b.to_ascii_lowercase();
        return (b.is_ascii_lowercase() && !matches!(b, b's' | b'k')).then_some(FoldAscii(b));
    }
    if !flags.is_empty() {
        return None;
    }
    let pattern_body = pattern
        .strip_prefix('^')
        .or_else(|| pattern.strip_suffix('$'))
        .unwrap_or(pattern);
    if pattern_body.contains([
        '\\', '^', '$', '.', '|', '?', '*', '+', '(', ')', '[', ']', '{', '}',
    ]) {
        return None;
    }
    Some(if pattern.starts_with('^') {
        Starts(pattern_body.into())
    } else if pattern.ends_with('$') {
        Ends(pattern_body.into())
    } else {
        Contains(pattern_body.into())
    })
}

pub(super) fn lower(pattern: &mut G, base: bool) -> Option<Transform> {
    use Transform::*;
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
    if variables.as_slice() != std::slice::from_ref(variable) {
        return None;
    }
    let G::Bgp { patterns } = inner.as_ref() else {
        return None;
    };
    let [triple] = patterns.as_slice() else {
        return None;
    };
    let (T::Variable(subject), N::NamedNode(predicate), T::Variable(object)) =
        (&triple.subject, &triple.predicate, &triple.object)
    else {
        return None;
    };
    if predicate.as_str() != table::NAME || subject == object {
        return None;
    }
    let E::FunctionCall(f, args) = expression else {
        return None;
    };
    let [E::Variable(v), rest @ ..] = args.as_slice() else {
        return None;
    };
    if v != object {
        return None;
    }
    let op = match (f, rest) {
        (Function::UCase, []) => Unary(View::Upper),
        (Function::LCase, []) => Unary(View::Lower),
        (Function::StrLen, []) => Unary(View::Length),
        (Function::Iri, []) if !base => Unary(View::Iri),
        (Function::Custom(dt), []) => Unary(match dt.as_ref() {
            xsd::INTEGER => View::Integer,
            xsd::BOOLEAN => View::Boolean,
            xsd::DECIMAL => View::Decimal,
            xsd::FLOAT => View::Float,
            xsd::DOUBLE => View::Double,
            xsd::DATE_TIME => View::DateTime,
            _ => return None,
        }),
        (Function::StrStarts, [s]) => Starts(plain(s)?.into()),
        (Function::StrEnds, [s]) => Ends(plain(s)?.into()),
        (Function::Contains, [s]) => Contains(plain(s)?.into()),
        (Function::LangMatches, [s]) => Language(plain(s)?.to_ascii_lowercase()),
        (Function::StrBefore, [s]) => Before(plain(s)?.into()),
        (Function::StrAfter, [s]) => After(plain(s)?.into()),
        (Function::SubStr, [start, n]) if integer(start)? == 1 => Prefix(integer(n)?.min(MAX)),
        (Function::Regex, [s]) => regex(plain(s)?, "")?,
        (Function::Regex, [s, flags]) => regex(plain(s)?, plain(flags)?)?,
        (Function::Replace, [pattern, replacement]) => {
            let ([a], [b]) = (plain(pattern)?.as_bytes(), plain(replacement)?.as_bytes()) else {
                return None;
            };
            if !a.is_ascii_alphanumeric() || *b == b'$' {
                return None;
            }
            Replace(*a, *b)
        }
        _ => return None,
    };
    *expression = E::Variable(object.clone());
    Some(op)
}

impl Transform {
    pub(super) fn view(&self) -> View {
        match self {
            Self::Unary(view) => *view,
            Self::After(_) | Self::Ends(_) => View::Tail,
            _ => View::Bytes,
        }
    }

    pub(super) fn bytes(&self) -> usize {
        match self {
            // A full mapping produces at most three scalar values per
            // source scalar, each taking up to four UTF-8 bytes.
            Self::Unary(View::Upper | View::Lower) => MAX * 12,
            Self::Unary(View::Decimal) => MAX + 2,
            _ => MAX,
        }
    }

    pub(super) fn apply(&self, source: &Term) -> Result<Option<Term>> {
        use Transform::*;
        let Term::Literal(l) = source else {
            return Err(Error::Encoding);
        };
        let s = l.value();
        if l.datatype() != xsd::STRING || s.len() > MAX {
            return Err(Error::Encoding);
        }
        let text = |s: &str| Literal::new_simple_literal(s).into();
        let boolean = |b| Literal::from(b).into();
        Ok(Some(match self {
            Unary(view) => return Ok(view.map(s)),
            Starts(p) => boolean(s.starts_with(p)),
            Ends(p) => boolean(s.ends_with(p)),
            Contains(p) => boolean(s.contains(p)),
            Language(p) => {
                let tag = s.to_ascii_lowercase();
                boolean(if p == "*" {
                    !tag.is_empty()
                } else {
                    tag == *p || tag.starts_with(&format!("{p}-"))
                })
            }
            FoldAscii(b) => boolean(s.bytes().any(|v| v.eq_ignore_ascii_case(b))),
            Before(p) => text(s.split_once(p).map_or("", |v| v.0)),
            After(p) => text(s.split_once(p).map_or("", |v| v.1)),
            Prefix(n) => text(&s.chars().take(*n).collect::<String>()),
            Replace(a, b) => text(&s.replace(char::from(*a), &char::from(*b).to_string())),
        }))
    }

    // The statement contains one identity per distinct output. The raw
    // source bytes, signed views and their roots never enter the carrier.
    pub(super) fn identity(&self, term: Option<&Term>) -> Result<Fr> {
        use Transform::*;
        if matches!(term, Some(Term::BlankNode(_) | Term::Triple(_)))
            || matches!(term, Some(Term::Literal(l)) if l.direction().is_some())
        {
            return Err(Error::Encoding);
        }
        if let Unary(_) = self {
            return Ok(text::identity(term));
        }
        let Some(Term::Literal(l)) = term else {
            return Err(Error::Encoding);
        };
        match self {
            Before(_) | After(_) | Prefix(_) | Replace(..) if l.datatype() == xsd::STRING => {
                let bytes =
                    text::pack(l.value(), self.view() == View::Tail).ok_or(Error::Encoding)?;
                let mut words = vec![Fr::from(RESULT)];
                words.extend(bytes);
                Ok(hash(&words))
            }
            Starts(_) | Ends(_) | Contains(_) | Language(_) | FoldAscii(_) => {
                if l == &Literal::from(true) {
                    Ok(Fr::from(1))
                } else if l == &Literal::from(false) {
                    Ok(Fr::from(0))
                } else {
                    Err(Error::Encoding)
                }
            }
            _ => Err(Error::Encoding),
        }
    }
}
