use super::*;

const N: usize = TEXT_BYTES;
fn pack(bytes: &[Wire]) -> Wire {
    (0..N).fold(constant(0), |v, i| {
        v * Fr::from(512) + bytes.get(i).cloned().unwrap_or_else(|| constant(0))
    })
}
fn string(value: Wire, tag: Wire) -> Result<Cell> {
    let id = &value + Fr::from(TEXT_BASE) + &tag * Fr::from(1u128 << 125);
    let kind = tag.is_eq(&constant(0))?.select(&constant(STRING), &tag)?;
    Ok(Cell {
        id,
        kind,
        value,
        sure: true,
    })
}
pub(super) fn simple(bytes: &[Wire]) -> Cell {
    let value = pack(bytes);
    Cell {
        id: &value + Fr::from(TEXT_BASE),
        kind: constant(STRING),
        value,
        sure: true,
    }
}
fn unpack(x: &Wire) -> Result<Vec<Wire>> {
    let bits = x.bounded_bits(108)?;
    bits.chunks_exact(9).rev().map(Bit::le_bits_to_fp).collect()
}
fn tag(x: &Cell) -> Result<Wire> {
    x.short_language()?.select(&x.kind, &constant(0))
}
fn string_arg(x: &Cell, live: &Bit) -> Result<Bit> {
    hashed(x)?.conditional_enforce_equal(&Bit::FALSE, live)?;
    Ok(x.is(STRING)? | x.short_language()?)
}
// A string known by its digest alone.
fn hashed(x: &Cell) -> Result<Bit> {
    Ok(x.is(LONG)? | x.is(LANG_LONG)? | x.is(OTHER)?)
}

/// The second argument of the substring functions.
#[derive(Clone)]
pub(in crate::plan::eval) struct Needle {
    hashed: Bit,
    string: Bit,
    valid: Bit,
    word: Wire,
    // One for each character, then zeros.
    used: Vec<Wire>,
}
impl Needle {
    // The word of an argument that is not a string, or of an unused row, may
    // not split into characters.
    pub(super) fn new(y: &Cell, live: &Bit) -> Result<Self> {
        let string = y.is(STRING)?;
        let valid = &string | y.short_language()?;
        let word = (live & &valid).select(&y.value, &constant(0))?;
        let used = unpack(&word)?
            .iter()
            .map(|b| Ok(b.is_neq(&constant(0))?.into()))
            .collect::<Result<_>>()?;
        Ok(Self {
            hashed: hashed(y)?,
            string,
            valid,
            word,
            used,
        })
    }
    // Whether the characters continue with the needle, and end with it if
    // `end`. All are digits below 512, so one comparison of the packed words
    // decides for each.
    fn at(&self, a: &[Wire], end: bool) -> Result<Bit> {
        let window: Vec<Wire> = if end {
            a.to_vec()
        } else {
            a.iter().zip(&self.used).map(|(a, on)| a * on).collect()
        };
        pack(&window).is_eq(&self.word)
    }
}
/// A query constant is the same for all rows, so split it once. The verifier
/// encodes it, which makes it a regular term whether or not a row is live.
pub(in crate::plan::eval) type Needles = std::cell::RefCell<BTreeMap<usize, Needle>>;
pub(super) fn needle(known: &Needles, i: usize, y: &Cell) -> Result<Needle> {
    if let Some(needle) = known.borrow().get(&i) {
        return Ok(needle.clone());
    }
    let needle = Needle::new(y, &Bit::TRUE)?;
    known.borrow_mut().insert(i, needle.clone());
    Ok(needle)
}
fn ascii(bytes: &[Wire], on: &Bit) -> Result<()> {
    for b in bytes {
        small_lt(b, &constant(129))?.conditional_enforce_equal(&Bit::TRUE, on)?;
    }
    Ok(())
}
fn compact(groups: &[(Bit, Wire)], on: &Bit) -> Result<Wire> {
    let mut data = vec![constant(0); N];
    let mut len = constant(0);
    for (keep, b) in groups {
        for (i, d) in data.iter_mut().enumerate() {
            *d += (&len.is_eq(&constant(i as u64))? & keep).select(b, &constant(0))?;
        }
        len += Wire::from(keep.clone());
    }
    small_lt(&len, &constant(13))?.conditional_enforce_equal(&Bit::TRUE, on)?;
    Ok(pack(&data))
}
fn datatype(x: &Cell, live: &Bit, scope: &Wire) -> Result<Cell> {
    use oxrdf::vocab::{rdf, xsd};
    x.is(OTHER)?.conditional_enforce_equal(&Bit::FALSE, live)?;
    let mut out = Cell::empty();
    for (cond, iri) in [
        (x.numeric()?, xsd::DECIMAL),
        (x.is(INT)?, xsd::INTEGER),
        (x.is(promotion::DOUBLE)?, xsd::DOUBLE),
        (x.is(DATE)?, xsd::DATE),
        (x.is(DATETIME)? | x.is(LOCAL_TIME)?, xsd::DATE_TIME),
        (x.is(DURATION)?, xsd::DAY_TIME_DURATION),
        (x.is(BOOL)?, xsd::BOOLEAN),
        (x.is(STRING)? | x.is(LONG)?, xsd::STRING),
        (x.short_language()? | x.is(LANG_LONG)?, rdf::LANG_STRING),
    ] {
        let mut name = fixed(iri.into_owned().into());
        name.id += scope;
        out = Cell::choose(&cond, &name, &out)?;
    }
    Ok(out)
}
/// Without a needle, the substring functions compare character by character,
/// see [`Database`].
pub(super) fn call(
    f: &Function,
    args: &[Cell],
    needle: Option<Needle>,
    live: &Bit,
    scope: &Wire,
) -> Result<Cell> {
    use Function::*;
    let x = &args[0];
    if matches!(f, Datatype) {
        return datatype(x, live, scope);
    }
    let lang = tag(x)?;
    if matches!(f, Lang) {
        let literal = x.bound()? & !x.is(IRI)? & !x.is(BLANK)?;
        (x.is(LANG_LONG)? | x.is(OTHER)?).conditional_enforce_equal(&Bit::FALSE, live)?;
        let value = x
            .short_language()?
            .select(&(&lang - constant(LANG_BASE)), &constant(0))?;
        return Cell::choose(&literal, &string(value, constant(0))?, &Cell::empty());
    }
    let mut ok = string_arg(x, live)?;
    let active = live & &ok;
    let value = active.select(&x.value, &constant(0))?;
    let a = unpack(&value)?;
    let result = match f {
        StrLang => {
            ok &= x.is(STRING)?;
            string(value, args[1].kind.clone())?
        }
        LangMatches => {
            let y = &args[1];
            let valid = string_arg(y, live)?;
            ok &= &valid;
            let b = unpack(&(live & &valid).select(&y.value, &constant(0))?)?;
            let mut matched = Bit::TRUE;
            let lower = |b: &Wire| -> Result<Wire> {
                Ok(
                    b + Wire::from(!small_lt(b, &constant(66))? & small_lt(b, &constant(92))?)
                        * Fr::from(32),
                )
            };
            for (i, (c, d)) in a.iter().zip(&b).enumerate() {
                let end = d.is_eq(&constant(0))?;
                let first_end = if i == 0 {
                    end.clone()
                } else {
                    &end & b[i - 1].is_neq(&constant(0))?
                };
                matched &= (&end | lower(c)?.is_eq(&lower(d)?)?)
                    & (!first_end | c.is_eq(&constant(0))? | c.is_eq(&constant(46))?);
            }
            let wildcard = y.value.is_eq(&pack(&[constant(43)]))?;
            return boolean(Truth(
                ok,
                wildcard.select(&x.value.is_neq(&constant(0))?, &matched)?,
            ));
        }
        Replace => {
            let pattern = unpack(&args[1].value)?;
            let replace = unpack(&args[2].value)?;
            let bytes = a
                .iter()
                .map(|v| v.is_eq(&pattern[0])?.select(&replace[0], v))
                .collect::<Result<Vec<_>>>()?;
            string(pack(&bytes), lang)?
        }
        EncodeForUri => {
            let mut bytes = vec![];
            for b in a {
                let present = b.is_neq(&constant(0))?;
                let within = |lo: u64, hi: u64| -> Result<Bit> {
                    Ok(!small_lt(&b, &constant(lo + 1))? & small_lt(&b, &constant(hi + 2))?)
                };
                let mut safe = within(48, 57)? | within(65, 90)? | within(97, 122)?;
                for symbol in b"-_.~" {
                    safe |= b.is_eq(&constant(u64::from(*symbol) + 1))?;
                }
                bytes.push((present.clone(), safe.select(&b, &constant(38))?));
                let escape = present & !safe;
                let raw = &b - Wire::from(b.is_neq(&constant(0))?);
                let bits = raw.bounded_bits(8)?;
                for part in [&bits[4..], &bits[..4]] {
                    let d = Bit::le_bits_to_fp(part)?;
                    let c =
                        &d + small_lt(&d, &constant(10))?.select(&constant(49), &constant(56))?;
                    bytes.push((escape.clone(), c));
                }
            }
            string(compact(&bytes, &active)?, constant(0))?
        }
        Str => {
            let iri = x.is(IRI)?;
            let raw = (live & &iri).select(&(&x.id - scope - iri_base()), &constant(0))?;
            let bits = raw.bounded_bits(240)?;
            Bit::le_bits_to_fp(&bits[..144])?.require_zero()?;
            let mut bytes = vec![];
            for chunk in bits[144..].chunks_exact(8).rev() {
                let v = Bit::le_bits_to_fp(chunk)?;
                bytes.push(&v + Wire::from(v.is_neq(&constant(0))?));
            }
            ok |= &iri;
            (x.bound()? & !x.is(BLANK)?).conditional_enforce_equal(&ok, live)?;
            string(iri.select(&pack(&bytes), &value)?, constant(0))?
        }
        StrLen | SubStr => {
            let mut position = constant(0);
            let mut keep = vec![];
            let mut selected = Bit::FALSE;
            let mut bounds = vec![];
            for arg in &args[1..] {
                ok &= arg.is(INT)?;
                bounds.push((&active & arg.is(INT)?).select(&arg.value, &constant(0))?);
            }
            for b in &a {
                let present = b.is_neq(&constant(0))?;
                let start =
                    &present & (small_lt(b, &constant(129))? | !small_lt(b, &constant(193))?);
                position += Wire::from(start.clone());
                if !bounds.is_empty() {
                    let delta = &position * Fr::from(SCALE) - &bounds[0];
                    let ge = |w: Wire| -> Result<Bit> {
                        Ok((w + Fr::from(1u128 << 127)).bounded_bits(128)?[127].clone())
                    };
                    let mut within = ge(delta.clone())?;
                    if bounds.len() > 1 {
                        within &= !ge(delta - &bounds[1])?;
                    }
                    selected = start.select(&within, &selected)?;
                    keep.push((present & &selected, b.clone()));
                }
            }
            if bounds.is_empty() {
                integer(position)?
            } else {
                string(compact(&keep, &active)?, lang)?
            }
        }
        UCase | LCase => {
            ascii(&a, &active)?;
            let (lo, hi, delta) = if matches!(f, UCase) {
                (98, 124, -32)
            } else {
                (66, 92, 32)
            };
            let mut bytes = vec![];
            for b in a {
                let change = !small_lt(&b, &constant(lo))? & small_lt(&b, &constant(hi))?;
                bytes.push(b + Wire::from(change) * Fr::from(delta));
            }
            string(pack(&bytes), lang)?
        }
        Concat => {
            let mut all = vec![];
            let mut same = Bit::TRUE;
            for arg in args {
                let valid = string_arg(arg, live)?;
                ok &= &valid;
                same &= tag(arg)?.is_eq(&lang)?;
                for b in unpack(&(live & &valid).select(&arg.value, &constant(0))?)? {
                    all.push((b.is_neq(&constant(0))?, b));
                }
            }
            string(
                compact(&all, &(live & &ok))?,
                same.select(&lang, &constant(0))?,
            )?
        }
        Contains | StrStarts | StrEnds | StrBefore | StrAfter => {
            let y = &args[1];
            let mut size = constant(0);
            let mut letters = vec![];
            if let Some(needle) = &needle {
                needle.hashed.conditional_enforce_equal(&Bit::FALSE, live)?;
                ok &= &needle.valid & (&needle.string | y.kind.is_eq(&x.kind)?);
                size += needle.used.iter().sum::<Wire>();
            } else {
                let valid = string_arg(y, live)?;
                ok &= &valid & (y.is(STRING)? | y.kind.is_eq(&x.kind)?);
                letters = unpack(&(live & &valid).select(&y.value, &constant(0))?)?;
                for b in &letters {
                    size += Wire::from(b.is_neq(&constant(0))?);
                }
            }
            let mut found = Bit::FALSE;
            let mut first = constant(0);
            for i in 0..=N {
                let mut hit = Bit::constant(!matches!(f, StrStarts) || i == 0);
                if let Some(needle) = &needle {
                    if hit == Bit::TRUE {
                        hit = needle.at(&a[i..], matches!(f, StrEnds))?;
                    }
                }
                for (j, v) in letters.iter().enumerate() {
                    let w = a.get(i + j).cloned().unwrap_or_else(|| constant(0));
                    let eq = v.is_eq(&w)?;
                    hit &= if matches!(f, StrEnds) {
                        eq
                    } else {
                        eq | v.is_eq(&constant(0))?
                    };
                }
                first += Wire::from(&hit & !&found) * Fr::from(i as u64);
                found |= hit;
            }
            if matches!(f, StrBefore | StrAfter) {
                let mut kept = vec![];
                for (i, b) in a.into_iter().enumerate() {
                    let index = constant(i as u64);
                    let retain = if matches!(f, StrBefore) {
                        small_lt(&index, &first)?
                    } else {
                        !small_lt(&index, &(&first + &size))?
                    };
                    kept.push((retain & &found & b.is_neq(&constant(0))?, b));
                }
                string(compact(&kept, &active)?, found.select(&lang, &constant(0))?)?
            } else {
                return boolean(Truth(ok, found));
            }
        }
        _ => unreachable!(),
    };
    Cell::choose(&ok, &result, &Cell::empty())
}

// Keep engine encounter order. Separate occurrence presence from string
// length so empty strings still introduce separators.
pub(in crate::plan::eval) fn group(
    values: &[Cell],
    group: &[Bit],
    first: &[Bit],
    separator: &str,
) -> Result<Cell> {
    let mut bytes = vec![];
    let mut seen = Bit::FALSE;
    let mut missing = Bit::FALSE;
    for ((x, member), unique) in values.iter().zip(group).zip(first) {
        let bound = x.bound()?;
        missing |= member & !&bound;
        let on = member & unique & bound;
        string_arg(x, &on)?.conditional_enforce_equal(&Bit::TRUE, &on)?;
        for byte in separator.bytes() {
            bytes.push((&seen & &on, constant(u64::from(byte) + 1)));
        }
        for b in unpack(&on.select(&x.value, &constant(0))?)? {
            bytes.push((b.is_neq(&constant(0))?, b));
        }
        seen |= on;
    }
    let text = string(compact(&bytes, &Bit::TRUE)?, constant(0))?;
    if values.iter().all(|x| x.sure) {
        return Ok(text);
    }
    // One member without a value leaves the group without a text.
    Cell::choose(&missing, &Cell::empty(), &text)
}

#[cfg(test)]
mod tests {
    use super::{
        super::super::join::tests::{constraint_rows, holds},
        *,
    };
    use ark_relations::gr1cs::ConstraintSystem;
    use oxrdf::Literal;

    // A short string as private words, like one that a table opens.
    fn term(cs: &Cs, s: &str) -> Cell {
        let [id, kind, value] = encode(&Literal::from(s).into()).unwrap();
        let word = |w| alloc(cs, w).unwrap();
        Cell {
            id: word(id),
            kind: word(kind),
            value: word(value),
            sure: true,
        }
    }
    fn cases() -> impl Iterator<Item = (Function, &'static str, &'static str, String)> {
        let long = "abababababab";
        let words = ["", "a", "b", "ab", "ba", "aba", "cab", "abc", "aab", long];
        let truth = |b: bool| if b { "1" } else { "0" }.to_owned();
        words.into_iter().flat_map(move |x| {
            words.into_iter().flat_map(move |y| {
                let at = x.find(y);
                [
                    (Function::Contains, x, y, truth(at.is_some())),
                    (Function::StrStarts, x, y, truth(x.starts_with(y))),
                    (Function::StrEnds, x, y, truth(x.ends_with(y))),
                    (
                        Function::StrBefore,
                        x,
                        y,
                        at.map_or("", |i| &x[..i]).to_owned(),
                    ),
                    (
                        Function::StrAfter,
                        x,
                        y,
                        at.map_or("", |i| &x[i + y.len()..]).to_owned(),
                    ),
                ]
            })
        })
    }

    #[test]
    fn substring_functions_agree_with_the_definition() {
        for (f, x, y, expected) in cases() {
            let real = ConstraintSystem::<Fr>::new_ref();
            for cs in [&Cs::None, &real] {
                let args = [term(cs, x), term(cs, y)];
                let needle = Needle::new(&args[1], &Bit::TRUE).unwrap();
                for needle in [Some(needle), None] {
                    let out = call(&f, &args, needle, &Bit::TRUE, &constant(0)).unwrap();
                    let value = out.value.value().unwrap();
                    if matches!(f, Function::StrBefore | Function::StrAfter) {
                        let term = Literal::from(expected.as_str()).into();
                        let [id, _, own] = encode(&term).unwrap();
                        assert_eq!([out.id.value().unwrap(), value], [id, own], "{x} {y}");
                    } else {
                        assert_eq!(value != Fr::from(0), expected == "1", "{x} {y}");
                    }
                }
            }
            assert!(real.is_satisfied().unwrap());
        }
    }

    // Name the result and change it, then change each private value alone.
    #[test]
    fn a_changed_match_is_refused() {
        for (f, x, y) in [
            (Function::Contains, "cab", "ab"),
            (Function::Contains, "cab", "ac"),
            (Function::StrStarts, "abc", "ab"),
            (Function::StrEnds, "abc", "bc"),
            (Function::StrAfter, "abcab", "b"),
        ] {
            let cs = ConstraintSystem::<Fr>::new_ref();
            let args = [term(&cs, x), term(&cs, y)];
            let given = cs.num_witness_variables();
            let needle = Needle::new(&args[1], &Bit::TRUE).unwrap();
            let out = call(&f, &args, Some(needle), &Bit::TRUE, &constant(0)).unwrap();
            let value = out.value.value().unwrap();
            let named = Wire::new_input(cs.clone(), || Ok(value)).unwrap();
            named.enforce_equal(&out.value).unwrap();
            let (rows, z, public) = constraint_rows(&cs);
            assert!(holds(&rows, &z));
            for i in (1..public).chain(public + given..z.len()) {
                let mut wrong = z.clone();
                wrong[i] += Fr::from(1);
                if holds(&rows, &wrong) {
                    // Only the inverse in a zero test of zero is free.
                    let used = rows[2].iter().flatten().any(|(_, k)| *k == i);
                    assert!(i >= public && !used, "{x} {y} {i}");
                }
            }
        }
    }
}
