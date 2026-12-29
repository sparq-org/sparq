//! Bounded lexical frames and canonical value keys for the admitted profile.
use crate::circuit::{pow2, Circuit, ONE, W, ZERO};
use ark_ff::{Field, PrimeField};
use oxrdf::Term;
use sparq_merkle_suite::{key_class, metadata, poseidon as suite};
use sparq_zk::Fr;
use sparq_zk_query::{interp::Cell, Error};
use std::collections::BTreeMap;

pub(crate) type TermWire = [W; 8];
pub(crate) const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const TYPES: [&str; 6] = [
    "integer", "decimal", "date", "dateTime", "string", "boolean",
];

pub(crate) fn word(b: [u8; 32]) -> Fr {
    Fr::from_be_bytes_mod_order(&b)
}
pub(crate) fn checked_word(b: [u8; 32], reason: &str) -> Result<Fr, Error> {
    let value = word(b);
    if suite::field_bytes(value) != b {
        return Err(Error::Invalid(reason.into()));
    }
    Ok(value)
}
pub(crate) fn fields(x: Cell) -> [Fr; 8] {
    [
        x.bound.into(),
        x.kind.into(),
        word(x.enc),
        x.key_class.into(),
        word(x.key),
        word(x.dt),
        word(x.lang),
        x.scope.into(),
    ]
}
pub(crate) fn iri(name: &str) -> suite::TermCell {
    suite::term_cell(&oxrdf::NamedNode::new_unchecked(name).into(), 0).unwrap()
}
pub(crate) fn fixed(c: &Circuit, t: &suite::TermCell) -> TermWire {
    [
        ONE,
        Fr::from(t.kind),
        t.identity,
        t.key_class.into(),
        t.key,
        t.dt,
        t.lang,
        ZERO,
    ]
    .map(|f| c.constant(f))
}
pub(crate) fn resource(c: &Circuit, t: Option<&Term>, cap: usize) -> Result<(W, TermWire), Error> {
    let framed = match t {
        None => ZERO,
        Some(term @ Term::NamedNode(iri)) => {
            // Only the digest enters the circuit, so bound the IRI here.
            if iri.as_str().len() > cap {
                return Err(Error::Capacity("opening profile lexical bytes".into()));
            }
            suite::resource_digest(term).map_err(|e| Error::Invalid(e.to_string()))?
        }
        _ => return Err(Error::Unsupported("ACIR blank resource".into())),
    };
    let d = c.input(framed);
    let (z, o) = (c.zero(), c.one());
    Ok((c.hash(&[o, d, z]), [o, o, c.hash(&[o, d]), z, z, z, z, z]))
}

fn suffix(ty: &str) -> Vec<u8> {
    let dt = format!("{XSD}{ty}");
    let mut bytes = (dt.len() as u32).to_be_bytes().to_vec();
    bytes.extend(dt.as_bytes());
    bytes.extend([0; 4]);
    bytes
}
pub(crate) fn dt(ty: &str) -> Fr {
    suite::hash_bytes(suite::DATATYPE_DOMAIN, format!("{XSD}{ty}").as_bytes())
}

pub(crate) struct Text {
    pub bytes: Vec<W>,
    pub live: Vec<W>,
    end: Vec<W>,
    // For a factored frame: the marker sums by offset within a chunk
    // (offset r at index r - 1) and by chunk.
    offsets: Vec<W>,
    chunks: Vec<W>,
    pub len: W,
}
impl Text {
    fn new(c: &Circuit, lex: &[u8], cap: usize, factor: bool) -> Result<Self, Error> {
        if lex.len() > cap {
            return Err(Error::Capacity("ACIR lexical bytes".into()));
        }
        // The end markers are one-hot. Subtracting them in order gives
        // the unique live prefix, so shifts need no separate range checks.
        let end: Vec<_> = (0..=cap).map(|j| c.bit(j == lex.len())).collect();
        Ok(Self::checked(c, lex, end, factor))
    }

    fn checked(c: &Circuit, lex: &[u8], end: Vec<W>, factor: bool) -> Self {
        let cap = end.len() - 1;
        let mut bytes = Vec::new();
        let mut live = Vec::new();
        let mut flag = c.one();
        for (j, &stop) in end[..cap].iter().enumerate() {
            flag = c.sub(flag, stop);
            live.push(flag);
            let b = c.input(lex.get(j).copied().unwrap_or_default());
            c.range(b, 8);
            c.zero_unless(flag, b);
            bytes.push(b);
        }
        // The running flag is now 1 minus every earlier marker. Equating it
        // with the final marker says the markers sum to exactly one, as a
        // single gate instead of a sum over all markers.
        c.constrain(flag, end[cap]);
        if !(factor && cap > 31) {
            return Self {
                bytes,
                len: c.sum(live.iter().copied()),
                live,
                end,
                offsets: vec![],
                chunks: vec![],
            };
        }
        // Marker j sits at frame position 4 + j = 31 * index + r - 1.
        let offsets: Vec<_> = (1..=31)
            .map(|r| {
                c.sum(
                    end.iter()
                        .enumerate()
                        .filter_map(|(j, &w)| ((4 + j) % 31 + 1 == r).then_some(w)),
                )
            })
            .collect();
        // The markers for a chunk are a contiguous run a..=b, and each live
        // flag is 1 minus the markers up to its position, so their sum is
        // live[a - 1] - live[b] (1 before the start, 0 after cap).
        let chunks: Vec<_> = (0..=(4 + cap) / 31)
            .map(|index| {
                let a = (31 * index).saturating_sub(4);
                let b = (31 * index + 26).min(cap);
                let mut terms = vec![(ONE, if a == 0 { c.one() } else { live[a - 1] })];
                if b < cap {
                    terms.push((-ONE, live[b]));
                }
                c.linear(&terms, ZERO)
            })
            .collect();
        // Since the markers sum to one, the sum of live flags equals
        // sum(j * end[j]). With j = 31 * index + r - 5 that is a linear
        // form over the chunk and offset sums, with far fewer terms.
        let mut terms: Vec<_> = chunks
            .iter()
            .enumerate()
            .map(|(index, &w)| (Fr::from(31 * index as u64), w))
            .collect();
        terms.extend(
            offsets
                .iter()
                .enumerate()
                .map(|(i, &w)| (Fr::from(i as u64 + 1) - Fr::from(5), w)),
        );
        Self {
            bytes,
            len: c.linear(&terms, ZERO),
            live,
            end,
            offsets,
            chunks,
        }
    }

    // A frame is kind || len32 || bytes || suffix. Use the unique lexical
    // end to position constant metadata. The last chunk is right-aligned.
    fn frame(&self, c: &Circuit, kind: W, suffixes: &[(W, Vec<u8>)]) -> W {
        let mut prefix = vec![kind, c.zero(), c.zero(), c.zero(), self.len];
        prefix.extend(&self.bytes);
        let cap = prefix.len() + suffixes.iter().map(|(_, s)| s.len()).max().unwrap_or(0);
        let chunks = cap.div_ceil(31);
        prefix.resize(chunks * 31, c.zero());
        let mut packed: Vec<_> = prefix.chunks_exact(31).map(|a| c.pack(a, 8)).collect();
        let mut length_terms = vec![(ONE, self.len)];
        // For long objects, factor the unique end position into its
        // chunk and offset. Compute suffix coefficients once per offset,
        // then translate whole chunks. The two one-hot vectors come from
        // the same prefix, so their product selects exactly the old end.
        let factored = suffixes.len() > 1 && self.bytes.len() > 31;
        assert!(!factored || !self.offsets.is_empty());
        let offsets = if factored {
            (1..=31)
                .zip(self.offsets.iter().copied())
                .collect::<Vec<_>>()
        } else {
            self.end
                .iter()
                .enumerate()
                .map(|(j, &w)| (5 + j, w))
                .collect()
        };
        let mut ends = vec![vec![]; chunks];
        let mut shifts = vec![vec![]; chunks];
        let mut portions = vec![vec![]; chunks];
        let inverses: Vec<_> = (0..31).map(|j| pow2(8 * j).inverse().unwrap()).collect();
        let single = suffixes.len() == 1;
        // A single suffix is unconditional. Otherwise a flag is factored out
        // of each group: flag * sum(q * end) equals sum(q * flag * end) as a
        // field identity, so one product carries the per-offset terms.
        let gate = |flag: W, terms: &[(Fr, W)]| {
            if single {
                terms.to_vec()
            } else if terms.is_empty() {
                vec![]
            } else {
                vec![(ONE, c.mul(flag, c.linear(terms, ZERO)))]
            }
        };
        // Bytes placed at each candidate start. Placement is linear in the
        // bytes, so placing parts that add up to a tail places the tail.
        let place = |flag: W, bytes: &[u8], portions: &mut Vec<Vec<(Fr, W)>>| {
            if bytes.is_empty() {
                return;
            }
            let mut portion = vec![vec![]; chunks];
            for &(start, end) in &offsets {
                let len = start + bytes.len();
                for (k, p) in portion
                    .iter_mut()
                    .enumerate()
                    .take((len - 1) / 31 + 1)
                    .skip(start / 31)
                {
                    let mut buf = [0; 31];
                    let lo = start.max(31 * k);
                    let hi = len.min(31 * (k + 1));
                    buf[lo - 31 * k..hi - 31 * k].copy_from_slice(&bytes[lo - start..hi - start]);
                    let q = Fr::from_be_bytes_mod_order(&buf);
                    if q != ZERO {
                        p.push((q, end));
                    }
                }
            }
            for (k, terms) in portion.iter().enumerate() {
                portions[k].extend(gate(flag, terms));
            }
        };
        // Markers and shifts depend on a suffix only through its length, so
        // suffixes of equal length share them under the sum of their flags,
        // which is one exactly when one of those suffixes is selected.
        let mut lengths = BTreeMap::<usize, Vec<(Fr, W)>>::new();
        for (flag, tail) in suffixes {
            length_terms.push((Fr::from(tail.len() as u32), *flag));
            lengths.entry(tail.len()).or_default().push((ONE, *flag));
        }
        for (&size, flags) in &lengths {
            let flag = c.linear(flags, ZERO);
            let mut marker = vec![vec![]; chunks];
            let mut shift = vec![vec![]; chunks];
            for &(start, end) in &offsets {
                let len = start + size;
                let last = (len - 1) / 31;
                marker[last].push((ONE, end));
                let q = inverses[31 * (last + 1) - len] - ONE;
                if q != ZERO {
                    shift[last].push((q, end));
                }
            }
            // The marker groups partition the offsets, whose markers sum to
            // one by the check in `checked`. So with several suffixes the
            // last group's product is flag minus the other groups' products.
            let groups: Vec<_> = (0..chunks).filter(|&k| !marker[k].is_empty()).collect();
            let mut rest = vec![(ONE, flag)];
            for (i, &k) in groups.iter().enumerate() {
                if !single && i + 1 == groups.len() {
                    ends[k].push(c.linear(&rest, ZERO));
                } else {
                    let w = gate(flag, &marker[k]);
                    rest.extend(w.iter().map(|&(_, w)| (-ONE, w)));
                    ends[k].extend(w.into_iter().map(|(_, w)| w));
                }
            }
            for k in 0..chunks {
                shifts[k].extend(gate(flag, &shift[k]));
            }
        }
        // Bytes shared by every nonempty suffix are placed once under the
        // sum of their flags. Each suffix then adds only its differing bytes.
        let nonempty: Vec<_> = suffixes.iter().filter(|(_, t)| !t.is_empty()).collect();
        let shortest = nonempty.iter().map(|(_, t)| t.len()).min().unwrap_or(0);
        let common: Vec<u8> = (0..shortest)
            .map(|i| {
                let b = nonempty[0].1[i];
                if nonempty.iter().all(|(_, t)| t[i] == b) {
                    b
                } else {
                    0
                }
            })
            .collect();
        let shared = !single && nonempty.len() > 1;
        if shared {
            let flag = c.linear(
                &nonempty.iter().map(|&&(f, _)| (ONE, f)).collect::<Vec<_>>(),
                ZERO,
            );
            place(flag, &common, &mut portions);
        }
        for (flag, tail) in &nonempty {
            let mut own = tail.clone();
            if shared {
                for (b, &x) in own.iter_mut().zip(&common) {
                    *b -= x;
                }
            }
            place(*flag, &own, &mut portions);
        }
        if factored {
            // Suffix words, shifts and final chunk markers use the same
            // chunk flags, derived from the already checked end position.
            let flags = &self.chunks;
            let translate = |coefficients: &[Vec<(Fr, W)>]| {
                let mut shifted = vec![vec![]; chunks];
                let tails: Vec<_> = coefficients
                    .iter()
                    .enumerate()
                    .filter(|(_, terms)| !terms.is_empty())
                    .map(|(k, terms)| (k, c.linear(terms, ZERO)))
                    .collect();
                for (index, &flag) in flags.iter().enumerate() {
                    for &(k, tail) in &tails {
                        if let Some(slot) = shifted.get_mut(index + k) {
                            slot.push((ONE, c.mul(flag, tail)));
                        }
                    }
                }
                shifted
            };
            portions = translate(&portions);
            shifts = translate(&shifts);
            let markers = ends
                .iter()
                .map(|group| group.iter().map(|&w| (ONE, w)).collect())
                .collect::<Vec<_>>();
            ends = translate(&markers)
                .into_iter()
                .map(|group| group.into_iter().map(|(_, w)| w).collect())
                .collect();
        }
        let mut used = Vec::new();
        let mut active = c.one();
        for (j, w) in packed.iter_mut().enumerate() {
            used.push(active);
            active = c.sub(active, c.sum(ends[j].iter().copied()));
            *w = c.mul(
                c.add(*w, c.linear(&portions[j], ZERO)),
                c.linear(&shifts[j], ONE),
            );
        }
        let mut words = vec![
            c.constant(suite::TERM_DOMAIN),
            c.linear(&length_terms, Fr::from(5)),
        ];
        words.extend(packed);
        c.sponge(
            &words,
            c.add(c.constant(2), c.sum(used.iter().copied())),
            &used.into_iter().skip(1).step_by(3).collect::<Vec<_>>(),
        )
    }
}

#[cfg(test)]
pub(crate) fn text(c: &Circuit, lex: &[u8], cap: usize) -> Text {
    Text::new(c, lex, cap, true).unwrap()
}

pub(crate) fn method(c: &Circuit, method: Option<&Term>, cap: usize) -> Result<W, Error> {
    let s = match method {
        Some(Term::NamedNode(n)) => n.as_str(),
        None => "",
        _ => return Err(Error::Invalid("verification method".into())),
    };
    let text = Text::new(c, s.as_bytes(), cap, false)?;
    let frame = text.frame(c, c.one(), &[(c.one(), vec![])]);
    Ok(c.hash(&[c.one(), frame, c.zero()]))
}

pub(crate) fn multikey(c: &Circuit, pk: [W; 2]) -> W {
    // Each lexical byte is an affine form: a constant, or a hex digit read
    // from a fixed table. Packing expands those forms in the packing gate
    // itself, which is the same linear identity as packing byte wires.
    type Byte = (Vec<(Fr, W)>, Fr);
    let mut lexical: Vec<Byte> = b"f8180c001"
        .iter()
        .map(|&x| (vec![], Fr::from(x)))
        .collect();
    let hex = c.constant_rom(&b"0123456789abcdef".map(Fr::from));
    for coord in pk {
        for limb in c.split(coord) {
            // Each nibble is proven below sixteen by the unpacking, so the
            // read selects exactly the table entry for it.
            for n in c.unpack(limb, 32, 4) {
                lexical.push((vec![(ONE, c.read(&hex, n))], ZERO));
            }
        }
    }
    let pack = |bytes: &[Byte]| {
        let mut terms = vec![];
        let mut bias = ZERO;
        for (i, (t, b)) in bytes.iter().rev().enumerate() {
            let q = pow2(8 * i as u32);
            terms.extend(t.iter().map(|&(r, w)| (q * r, w)));
            bias += q * b;
        }
        c.linear(&terms, bias)
    };
    let mut frame: Vec<Byte> = [3, 0, 0, 0, metadata::MULTIKEY_LENGTH as u8]
        .iter()
        .map(|&x| (vec![], Fr::from(x)))
        .collect();
    frame.extend(lexical.iter().cloned());
    frame.extend(suffix("string").into_iter().map(|v| (vec![], Fr::from(v))));
    let mut words = vec![
        c.constant(suite::TERM_DOMAIN),
        c.constant(frame.len() as u32),
    ];
    words.extend(frame.chunks(31).map(pack));
    let key = c.linear(&[(ONE, pack(&lexical[..30]))], Fr::from(7) * pow2(240));
    c.hash(&[c.constant(3), c.hash(&words), key])
}

pub(crate) struct Opening {
    pub enc: W,
    pub cell: TermWire,
    pub text: Text,
    pub types: [W; 6],
}

pub(crate) fn object(c: &Circuit, t: Option<&Term>, cap: usize) -> Result<Opening, Error> {
    let (lex, ty) = match t {
        None => ("", None),
        Some(Term::NamedNode(n)) => (n.as_str(), None),
        Some(Term::Literal(l)) => {
            let ty = l
                .datatype()
                .as_str()
                .strip_prefix(XSD)
                .and_then(|s| TYPES.iter().position(|&v| v == s))
                .ok_or_else(|| Error::Unsupported("ACIR object datatype".into()))?;
            (l.value(), Some(ty))
        }
        _ => return Err(Error::Unsupported("ACIR object kind".into())),
    };
    let text = Text::new(c, lex.as_bytes(), cap, true)?;
    let key = t
        .map(|v| suite::term_cell(v, 0))
        .transpose()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    let class = key.as_ref().map_or(0, |k| k.key_class);
    // The class is checked on every signed opening, even for identity-only scans.
    if ty.is_some() {
        match class {
            key_class::NONE => return Err(Error::Unsupported("ACIR ill-typed literal".into())),
            key_class::UNREPRESENTABLE => {
                return Err(Error::Capacity("ACIR literal key range".into()))
            }
            key_class::LOCAL_DATE_TIME => {
                return Err(Error::Unsupported("ACIR local dateTime".into()))
            }
            _ => {}
        }
    }
    let types = std::array::from_fn(|i| c.bit(ty == Some(i)));
    let literal = c.sum(types);
    c.range(literal, 1);
    let kind = c.linear(&[(Fr::from(2), literal)], ONE);
    let mut suffixes = vec![(c.not(literal), vec![])];
    suffixes.extend(TYPES.iter().zip(types).map(|(x, f)| (f, suffix(x))));
    let framed = text.frame(c, kind, &suffixes);
    let datatype = c.linear(
        &TYPES
            .iter()
            .zip(types)
            .map(|(s, w)| (dt(s), w))
            .collect::<Vec<_>>(),
        ZERO,
    );
    let lang = c.linear(
        &[(suite::hash_bytes(suite::LANGUAGE_DOMAIN, &[]), literal)],
        ZERO,
    );
    let class = c.input(class);
    let key = c.input(key.map_or(ZERO, |k| k.key));
    let payload = c.linear(&[(ONE, key), (-pow2(240), class)], ZERO);
    c.range(payload, 240);
    c.zero_unless(literal, key);
    // The direct profile admits representable, well-typed scalars.
    let string_prefix = c.is(class, 7);
    let expected = c.linear(
        &[
            (ONE, types[0]),
            (ONE, types[1]),
            (Fr::from(8), types[2]),
            (Fr::from(3), types[3]),
            (Fr::from(6), types[4]),
            (ONE, c.mul(types[4], string_prefix)),
            (Fr::from(5), types[5]),
        ],
        ZERO,
    );
    c.constrain(expected, class);
    let boolean = c.mul(
        types[5],
        c.linear(&[(pow2(232).inverse().unwrap(), payload)], ZERO),
    );
    c.range(boolean, 1);
    let temporal = c.add(types[2], types[3]);
    c.range(
        c.mul(
            temporal,
            c.linear(&[(pow2(176).inverse().unwrap(), payload)], ZERO),
        ),
        64,
    );
    let cell = [
        c.one(),
        kind,
        c.hash(&[kind, framed]),
        class,
        key,
        datatype,
        lang,
        c.zero(),
    ];
    Ok(Opening {
        enc: c.hash(&[kind, framed, key]),
        cell,
        text,
        types,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_words_stop_at_the_field_modulus() {
        use ark_ff::BigInteger;
        let last = suite::field_bytes(-ONE);
        assert_eq!(checked_word(last, "field word"), Ok(-ONE));
        let modulus = Fr::MODULUS.to_bytes_be().try_into().unwrap();
        assert_eq!(
            checked_word(modulus, "field word"),
            Err(Error::Invalid("field word".into()))
        );
    }

    #[test]
    fn end_markers_and_inactive_bytes_are_checked() {
        for (bytes, markers, valid) in [
            ([1, 0], [false, true, false], true),
            ([1, 2], [false, true, false], false),
            ([0, 0], [false; 3], false),
            ([0, 0], [true, false, true], false),
        ] {
            let c = Circuit::default();
            Text::checked(&c, &bytes, markers.map(|b| c.bit(b)).to_vec(), false);
            assert_eq!(c.check().is_ok(), valid);
        }
    }

    #[test]
    fn multikey_matches_the_signed_literal() {
        for seed in 1..4 {
            let pk = sparq_zk::sig::SecretKey::from_seed(seed).public_key();
            let text = metadata::multikey(&pk).unwrap();
            let (x, y) = pk.coords().unwrap();
            let c = Circuit::default();
            let key = multikey(&c, [c.input(x), c.input(y)]);
            let literal = Term::from(oxrdf::Literal::new_simple_literal(text));
            assert_eq!(c.val(key), suite::term_cell(&literal, 0).unwrap().enc);
            c.check().unwrap();
        }
    }

    #[test]
    fn factored_markers_give_the_length_and_stay_one_hot() {
        let cap = 70;
        for (stops, valid) in [
            (vec![0], true),
            (vec![26], true),
            (vec![27], true),
            (vec![57], true),
            (vec![70], true),
            (vec![], false),
            (vec![3, 40], false),
        ] {
            let n = stops.first().copied().unwrap_or(0);
            let c = Circuit::default();
            let markers = (0..=cap).map(|j| c.bit(stops.contains(&j))).collect();
            let text = Text::checked(&c, &vec![b'x'; n], markers, true);
            assert_eq!(c.check().is_ok(), valid, "{stops:?}");
            if valid {
                assert_eq!(c.val(text.len), Fr::from(n as u64));
            }
        }
    }

    #[test]
    fn every_admitted_datatype_frame_matches_the_suite() {
        let typed = |v: &str, ty: &str| {
            Term::from(oxrdf::Literal::new_typed_literal(
                v,
                oxrdf::NamedNode::new_unchecked(format!("{XSD}{ty}")),
            ))
        };
        for cap in [31, 32, 64, 160] {
            let mut terms = vec![
                typed("42", "integer"),
                typed("-1.50", "decimal"),
                typed("2024-02-29", "date"),
                typed("2024-02-29T12:00:00Z", "dateTime"),
                typed("true", "boolean"),
                typed("", "string"),
            ];
            for n in [1, 26, 27, 31, cap] {
                terms.push(typed(&"s".repeat(n.min(cap)), "string"));
                let iri = format!("urn:x:{}", "i".repeat(n.min(cap).saturating_sub(6)));
                terms.push(Term::from(oxrdf::NamedNode::new_unchecked(iri)));
            }
            for t in terms {
                let c = Circuit::default();
                let opening = object(&c, Some(&t), cap).unwrap();
                let expected = suite::term_cell(&t, 0).unwrap();
                assert_eq!(c.val(opening.enc), expected.enc, "{cap} {t}");
                c.check().unwrap();
            }
        }
    }

    #[test]
    fn packed_frame_matches_suite_and_rejects_the_next_byte() {
        for (cap, n) in [
            (65, 0),
            (65, 26),
            (65, 65),
            (137, 0),
            (137, 26),
            (137, 27),
            (137, 137),
            (160, 57),
            (160, 58),
            (160, 159),
            (160, 160),
        ] {
            let c = Circuit::default();
            let t = Term::from(oxrdf::Literal::new_simple_literal("x".repeat(n)));
            let opening = object(&c, Some(&t), cap).unwrap();
            let expected = suite::term_cell(&t, 0).unwrap();
            assert_eq!(c.val(opening.enc), expected.enc);
            c.check().unwrap();
        }
        assert!(matches!(
            Text::new(&Circuit::default(), b"ab", 1, true),
            Err(Error::Capacity(_))
        ));
    }
}
