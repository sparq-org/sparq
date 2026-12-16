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
    Ok(Cell { id, kind, value })
}
pub(super) fn simple(bytes: &[Wire]) -> Cell {
    let value = pack(bytes);
    Cell {
        id: &value + Fr::from(TEXT_BASE),
        kind: constant(STRING),
        value,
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
    (x.is(LONG)? | x.is(LANG_LONG)? | x.is(OTHER)?).conditional_enforce_equal(&Bit::FALSE, live)?;
    Ok(x.is(STRING)? | x.short_language()?)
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
fn datatype(x: &Cell, live: &Bit) -> Result<Cell> {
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
        out = Cell::choose(&cond, &fixed(iri.into_owned().into()), &out)?;
    }
    Ok(out)
}
pub(super) fn call(f: &Function, args: &[Cell], live: &Bit) -> Result<Cell> {
    use Function::*;
    let x = &args[0];
    if matches!(f, Datatype) {
        return datatype(x, live);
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
            let raw = (live & &iri).select(&(&x.id - iri_base()), &constant(0))?;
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
            let valid = string_arg(y, live)?;
            ok &= &valid & (y.is(STRING)? | y.kind.is_eq(&x.kind)?);
            let b = unpack(&(live & &valid).select(&y.value, &constant(0))?)?;
            let mut found = Bit::FALSE;
            let mut first = constant(0);
            let mut size = constant(0);
            for b in &b {
                size += Wire::from(b.is_neq(&constant(0))?);
            }
            for i in 0..=N {
                let mut hit = Bit::constant(!matches!(f, StrStarts) || i == 0);
                for (j, v) in b.iter().enumerate() {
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

// Sort the contributing arguments by their term keys. Separate occurrence
// presence from string length so empty strings still introduce separators.
pub(in crate::plan::eval) fn group(
    values: &[Cell],
    group: &[Bit],
    first: &[Bit],
    separator: &str,
) -> Result<Cell> {
    let mut sorted: Vec<Cell> = Vec::new();
    for ((x, member), unique) in values.iter().zip(group).zip(first) {
        let on = member & unique & x.bound()?;
        string_arg(x, &on)?.conditional_enforce_equal(&Bit::TRUE, &on)?;
        let mut next = Cell::choose(&on, x, &Cell::empty())?;
        for prior in &mut sorted {
            let swap = order::before(&next.id, &prior.id)?;
            let lower = Cell::choose(&swap, &next, prior)?;
            next = Cell::choose(&swap, prior, &next)?;
            *prior = lower;
        }
        sorted.push(next);
    }
    let mut bytes = vec![];
    let mut seen = Bit::FALSE;
    for x in sorted {
        let on = x.bound()?;
        for byte in separator.bytes() {
            bytes.push((&seen & &on, constant(u64::from(byte) + 1)));
        }
        for b in unpack(&on.select(&x.value, &constant(0))?)? {
            bytes.push((b.is_neq(&constant(0))?, b));
        }
        seen |= on;
    }
    string(compact(&bytes, &Bit::TRUE)?, constant(0))
}
