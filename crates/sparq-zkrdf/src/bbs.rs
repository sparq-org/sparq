//! BLS12-381-SHA-256, draft-irtf-cfrg-bbs-signatures-15, sections 3–4.
//! The public byte interface uses the draft API identifier. The RDF profile
//! uses the same core operations under a separate identifier (section 3.8).
use crate::curve::{self, scalar_bytes, text, Key, Point, Scalar, Term};
use crate::{Error, Result};
use ff::Field;
// The guest backend has methods of its own with these names.
#[cfg_attr(target_os = "zkvm", allow(unused_imports))]
use group::Group;
use rand_core::OsRng;
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, OnceLock, RwLock};
use zeroize::Zeroizing;

const API: &[u8] = b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_H2G_HM2S_";
pub(crate) const RDF: &[u8] = b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V1_";
const P1: &str = "a8ce256102840821a3e94ea9025e4662b205762f9776b3a766c872b948f1fd225e7c59698588e70d11406d161b4e28c9";

pub(crate) fn random() -> Scalar {
    loop {
        let r = Scalar::random(OsRng);
        if r != curve::ZERO {
            return r;
        }
    }
}

fn scalar(bytes: &[u8]) -> Result<Scalar> {
    curve::scalar_from_bytes(bytes.try_into().map_err(|_| Error::InvalidProof)?)
        .filter(|v| *v != curve::ZERO)
        .ok_or(Error::InvalidProof)
}

fn point(bytes: &[u8]) -> Result<Point> {
    curve::decompress(bytes.try_into().map_err(|_| Error::InvalidProof)?)
        .filter(|p| *p != Point::identity())
        .ok_or(Error::InvalidProof)
}

/// Issuer signing key. Keep this private. Dropping it overwrites the stored key.
// The scalars of the backends are copy types without a wipe, so keep the bytes.
pub struct SecretKey(Zeroizing<[u8; 32]>);

impl SecretKey {
    pub fn generate() -> Self {
        Self::new(random())
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self> {
        scalar(bytes).map(Self::new).map_err(|_| Error::InvalidKey)
    }

    fn new(scalar: Scalar) -> Self {
        Self(Zeroizing::new(scalar_bytes(&scalar)))
    }

    fn scalar(&self) -> Scalar {
        curve::scalar_from_bytes(&self.0).expect("a checked scalar")
    }

    // Derive the issuer's order key once per issuance. Only this
    // profile-specific key is used to authenticate individual lines.
    pub(crate) fn statement_order(&self, header: &[u8]) -> impl Fn(&str) -> [u8; 32] {
        use hmac::{Hmac, KeyInit, Mac};
        let mut derive =
            Hmac::<Sha256>::new_from_slice(self.0.as_slice()).expect("HMAC accepts any key length");
        derive.update(b"SPARQ_ZKRDF_LINE_ORDER_KEY_");
        derive.update(header);
        let mut mac = Hmac::<Sha256>::new_from_slice(&derive.finalize().into_bytes())
            .expect("HMAC accepts any key length");
        mac.update(b"SPARQ_ZKRDF_LINE_ORDER_");
        move |line| {
            let mut order = mac.clone();
            order.update(line.as_bytes());
            order.finalize().into_bytes().into()
        }
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey(Key::of(&self.scalar()))
    }
}

/// A compressed, subgroup-checked BLS12-381 G2 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKey(Key);

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.to_bytes()))
    }
}

impl PublicKey {
    pub fn from_bytes(bytes: &[u8; 96]) -> Result<Self> {
        Key::from_bytes(bytes).map(Self).ok_or(Error::InvalidKey)
    }

    pub fn to_bytes(self) -> [u8; 96] {
        self.0.to_bytes()
    }
}

/// Pairing equations of signatures and proofs that passed every other check.
pub struct Pairings(Vec<(PublicKey, Point, Point)>);

impl Pairings {
    /// Verify several signatures or proofs with one pairing check.
    ///
    /// The result of `run` is returned only if the equations of all signatures
    /// and proofs that it added hold. Otherwise the result is `invalid`.
    /// Nothing is verified inside `run`, so do not act on a result there.
    pub fn check<T, E>(
        invalid: E,
        run: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut pairings = Self::new();
        let result = run(&mut pairings)?;
        pairings.finish().map_err(|_| invalid)?;
        Ok(result)
    }

    pub(crate) fn new() -> Self {
        Self(vec![])
    }

    fn add(&mut self, key: PublicKey, a: Point, b: Point) -> Option<()> {
        let valid = a != Point::identity() && b != Point::identity();
        valid.then(|| self.0.push((key, a, b)))
    }

    // One weight of 128 bits for each pair after the first, which has the
    // weight one. Each weight is a hash of all pairs.
    fn weights(&self) -> Vec<Scalar> {
        if self.0.len() < 2 {
            return vec![];
        }
        let mut seed = Sha256::new_with_prefix(b"SPARQ_ZKRDF_PAIRINGS_V1_");
        seed.update(size(self.0.len()));
        for (key, ..) in &self.0 {
            seed.update(key.to_bytes());
        }
        let points: Vec<_> = self.0.iter().flat_map(|(_, a, b)| [*a, *b]).collect();
        let mut bytes = vec![];
        curve::append(&points, &mut bytes);
        seed.update(bytes);
        let weight = |i: usize| {
            let hash = seed.clone().chain_update(size(i)).finalize();
            let mut wide = [0; 48];
            wide[32..].copy_from_slice(&hash[..16]);
            curve::scalar_from_wide(&wide)
        };
        (1..self.0.len()).map(weight).collect()
    }

    // Check e(A, key) = e(B, generator) for every pair in one equation over
    // weighted sums. Nobody can choose a pair after its weight, and every
    // point is in the subgroup of prime order. So a wrong pair passes with a
    // probability of 2^-128 for each hash that its author computes.
    pub(crate) fn finish(self) -> Result<()> {
        let (first, rest) = match self.0.split_first() {
            None => return Ok(()),
            Some(split) => split,
        };
        let weights = self.weights();
        let mut keys: Vec<PublicKey> = vec![];
        for (key, ..) in &self.0 {
            if !keys.contains(key) {
                keys.push(*key);
            }
        }
        let sum = |start: Option<Point>, terms: Vec<(Point, Scalar)>| {
            let (points, scalars): (Vec<_>, Vec<_>) = terms.into_iter().unzip();
            start.unwrap_or_else(Point::identity) + curve::sum(&points, &scalars)
        };
        let weighted = || rest.iter().zip(&weights);
        let pairs: Vec<_> = keys
            .into_iter()
            .map(|key| {
                let terms = weighted().filter(|((k, ..), _)| *k == key);
                let terms = terms.map(|((_, a, _), w)| (*a, *w)).collect();
                (key.0, sum((first.0 == key).then_some(first.1), terms))
            })
            .collect();
        let b = weighted().map(|((_, _, b), w)| (*b, *w)).collect();
        let valid = curve::pairings(&pairs, &sum(Some(first.2), b));
        valid.then_some(()).ok_or(Error::InvalidSignature)
    }
}

pub(crate) fn message(api: &[u8], bytes: &[u8]) -> Scalar {
    curve::hash_to_scalar(bytes, &[api, b"MAP_MSG_TO_SCALAR_AS_HASH_"].concat())
}

fn h2s(api: &[u8], bytes: &[u8]) -> Scalar {
    curve::hash_to_scalar(bytes, &[api, b"H2S_"].concat())
}

fn size(n: usize) -> [u8; 8] {
    (n as u64).to_be_bytes()
}

// One public generator with its table for products with private scalars.
struct Generator {
    point: Point,
    bytes: [u8; 48],
    term: OnceLock<Term>,
}

impl Generator {
    fn term(&self) -> &Term {
        self.term.get_or_init(|| Term::new(self.point))
    }
}

// The generators of an interface form one sequence for every message count.
// Keep the longest prefix in use and the state that continues it.
#[derive(Clone)]
struct Sequence {
    state: [u8; 48],
    known: Vec<Arc<Generator>>,
}

fn generators(api: &'static [u8], count: usize) -> Vec<Arc<Generator>> {
    static KNOWN: LazyLock<RwLock<HashMap<&[u8], Sequence>>> = LazyLock::new(Default::default);
    let prefix = |sequence: &Sequence| sequence.known.get(..count).map(<[_]>::to_vec);
    let found = {
        let known = KNOWN.read().unwrap_or_else(|e| e.into_inner());
        let found = known.get(api);
        if let Some(found) = found.and_then(prefix) {
            return found;
        }
        found.cloned()
    };
    let seed_dst = [api, b"SIG_GENERATOR_SEED_"].concat();
    let dst = [api, b"SIG_GENERATOR_DST_"].concat();
    let expand = |input: &[&[u8]]| {
        let mut out = [0; 48];
        curve::expand_message(input, &seed_dst, &mut out);
        out
    };
    let mut sequence = found.unwrap_or_else(|| Sequence {
        state: expand(&[api, b"MESSAGE_GENERATOR_SEED"]),
        known: Vec::new(),
    });
    for i in sequence.known.len() + 1..=count {
        sequence.state = expand(&[&sequence.state, &size(i)]);
        let known = curve::message_generator(i - 1).filter(|_| api == API);
        let point = known.unwrap_or_else(|| curve::hash_to_curve(&sequence.state, &dst));
        sequence.known.push(Arc::new(Generator {
            point,
            bytes: curve::compress(&point),
            term: OnceLock::new(),
        }));
    }
    let result = sequence.known.clone();
    // Another thread may have extended the sequence further.
    let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
    if known.get(api).is_none_or(|s| s.known.len() < count) {
        known.insert(api, sequence);
    }
    result
}

static BASE: LazyLock<Point> = LazyLock::new(|| {
    let bytes: Vec<_> = hex::decode(P1).expect("hexadecimal constant");
    point(&bytes).expect("point in the interface definition")
});

pub(crate) struct Parameters {
    api: &'static [u8],
    key: PublicKey,
    domain: Scalar,
    // The generator of the domain, then one for each message.
    h: Vec<Arc<Generator>>,
}

#[derive(Clone)]
pub(crate) struct Signature(Point, Scalar);

impl Parameters {
    pub(crate) fn new(api: &'static [u8], key: PublicKey, header: &[u8], n: usize) -> Self {
        let h = generators(api, n + 1);
        let mut input = key.to_bytes().to_vec();
        input.extend(size(n));
        for generator in &h {
            input.extend(generator.bytes);
        }
        input.extend(api);
        input.extend(size(header.len()));
        input.extend(header);
        let domain = h2s(api, &input);
        Self {
            api,
            key,
            domain,
            h,
        }
    }

    fn b(&self, messages: &[Scalar]) -> Point {
        let scalars = std::iter::once(&self.domain).chain(messages);
        *BASE + curve::sum_secret(self.h.iter().map(|h| h.term()).zip(scalars))
    }

    pub(crate) fn sign(&self, key: &SecretKey, messages: &[Scalar]) -> Result<Signature> {
        // The whole capacity, so that growth leaves no copy of the key behind.
        let mut input = Zeroizing::new(Vec::with_capacity(32 * (messages.len() + 2)));
        input.extend(key.0.as_slice());
        for m in messages {
            input.extend(scalar_bytes(m));
        }
        input.extend(scalar_bytes(&self.domain));
        let e = h2s(self.api, &input);
        let inverse =
            Option::<Scalar>::from((key.scalar() + e).invert()).ok_or(Error::InvalidSignature)?;
        let a = self.b(messages) * inverse;
        if e == curve::ZERO || a == Point::identity() {
            return Err(Error::InvalidSignature);
        }
        Ok(Signature(a, e))
    }

    fn verify(&self, sig: &Signature, messages: &[Scalar]) -> Result<Point> {
        let b = self.b(messages);
        #[cfg(test)]
        if crate::tests::FORGED.get().is_some() {
            return Ok(b);
        }
        let mut pairings = Pairings::new();
        pairings
            .add(self.key, sig.0, b - sig.0 * sig.1)
            .ok_or(Error::InvalidSignature)?;
        pairings.finish()?;
        Ok(b)
    }

    // Check a signature without other use of its messages.
    fn accepts(&self, sig: &Signature, messages: &[Scalar], pairings: &mut Pairings) -> Result<()> {
        #[cfg(target_os = "zkvm")]
        let b = self.sum(sig, messages);
        #[cfg(not(target_os = "zkvm"))]
        let b = self.b(messages) - sig.0 * sig.1;
        let added = pairings.add(self.key, sig.0, b);
        added.ok_or(Error::InvalidSignature)
    }

    // The point that pairs with the generator, as one sum in variable time.
    // Nobody can time single steps of a zkVM run, and its length depends on
    // the private input in any case.
    #[cfg(any(test, target_os = "zkvm"))]
    fn sum(&self, sig: &Signature, messages: &[Scalar]) -> Point {
        let points = self.h.iter().map(|h| h.point).chain([-sig.0]);
        let scalars = [self.domain].into_iter().chain(messages.iter().copied());
        let points: Vec<_> = points.collect();
        let scalars: Vec<_> = scalars.chain([sig.1]).collect();
        *BASE + curve::sum(&points, &scalars)
    }

    // Draft ProofChallengeCalculate input, before the presentation header.
    fn transcript(&self, disclosed: &[Option<Scalar>], points: [Point; 5]) -> Vec<u8> {
        let mut bytes = size(disclosed.iter().flatten().count()).to_vec();
        for (i, m) in disclosed.iter().enumerate() {
            if let Some(m) = m {
                bytes.extend(size(i));
                bytes.extend(scalar_bytes(m));
            }
        }
        curve::append(&points, &mut bytes);
        bytes.extend(scalar_bytes(&self.domain));
        bytes
    }

    // A mask is present exactly at hidden positions. Linked positions use
    // the same mask and MUST all be finalized with one common challenge.
    pub(crate) fn init(
        &self,
        sig: &Signature,
        messages: &[Scalar],
        masks: &[Option<Scalar>],
        [r1, r2, et, r1t, r3t]: [Scalar; 5],
    ) -> Result<(Pending, Vec<u8>)> {
        let d = self.verify(sig, messages)? * r2;
        let a = sig.0 * (r1 * r2);
        let b = d * r1 - a * sig.1;
        let t1 = a * et + d * r1t;
        let mut disclosed = vec![];
        let mut hidden = vec![];
        let mut terms = vec![];
        for ((h, m), mask) in self.h[1..].iter().zip(messages).zip(masks) {
            if let Some(t) = mask {
                terms.push((h.term(), t));
                hidden.push((*t, *m));
                disclosed.push(None);
            } else {
                disclosed.push(Some(*m));
            }
        }
        let t2 = d * r3t + curve::sum_secret(terms.into_iter());
        let input = self.transcript(&disclosed, [a, b, d, t1, t2]);
        let pending = Pending {
            a,
            b,
            d,
            e: sig.1,
            r1,
            r3: r2.invert().unwrap(),
            et,
            r1t,
            r3t,
            hidden,
        };
        Ok((pending, input))
    }

    pub(crate) fn verify_init(
        &self,
        proof: &Proof,
        disclosed: &[Option<Scalar>],
        c: Scalar,
        pairings: &mut Pairings,
    ) -> Result<Vec<u8>> {
        let Proof {
            a,
            b,
            d,
            e,
            r1,
            r3,
            hidden,
        } = proof;
        if *d == Point::identity()
            || c == curve::ZERO
            || pairings.add(self.key, *a, *b).is_none()
            || [e, r1, r3]
                .into_iter()
                .chain(hidden)
                .any(|s| *s == curve::ZERO)
        {
            return Err(Error::InvalidProof);
        }
        let t1 = curve::sum(&[*b, *a, *d], &[c, *e, *r1]);
        let mut points = vec![*BASE, self.h[0].point, *d];
        let mut scalars = vec![c, self.domain * c, *r3];
        let mut responses = hidden.iter();
        for (h, value) in self.h[1..].iter().zip(disclosed) {
            points.push(h.point);
            scalars.push(match value {
                Some(m) => *m * c,
                None => *responses.next().ok_or(Error::InvalidProof)?,
            });
        }
        if responses.next().is_some() {
            return Err(Error::InvalidProof);
        }
        let t2 = curve::sum(&points, &scalars);
        Ok(self.transcript(disclosed, [*a, *b, *d, t1, t2]))
    }
}

pub(crate) struct Pending {
    a: Point,
    b: Point,
    d: Point,
    e: Scalar,
    r1: Scalar,
    r3: Scalar,
    et: Scalar,
    r1t: Scalar,
    r3t: Scalar,
    hidden: Vec<(Scalar, Scalar)>,
}

impl Pending {
    pub(crate) fn finish(self, c: Scalar) -> Proof {
        Proof {
            a: self.a,
            b: self.b,
            d: self.d,
            e: self.et + self.e * c,
            r1: self.r1t - self.r1 * c,
            r3: self.r3t - self.r3 * c,
            hidden: self.hidden.into_iter().map(|(t, m)| t + m * c).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    #[serde(with = "text")]
    a: Point,
    #[serde(with = "text")]
    b: Point,
    #[serde(with = "text")]
    d: Point,
    #[serde(with = "text")]
    e: Scalar,
    #[serde(with = "text")]
    r1: Scalar,
    #[serde(with = "text")]
    r3: Scalar,
    #[serde(with = "text::list")]
    pub(crate) hidden: Vec<Scalar>,
}

impl Proof {
    // Only the number of hidden responses varies the encoded length.
    pub(crate) fn size_sample(hidden: usize) -> Self {
        Self {
            a: Point::generator(),
            b: Point::generator(),
            d: Point::generator(),
            e: curve::ZERO,
            r1: curve::ZERO,
            r3: curve::ZERO,
            hidden: vec![curve::ZERO; hidden],
        }
    }
}

fn map(messages: &[&[u8]]) -> Vec<Scalar> {
    messages.iter().map(|m| message(API, m)).collect()
}

fn signature(bytes: &[u8; 80]) -> Result<Signature> {
    Ok(Signature(
        point(&bytes[..48]).map_err(|_| Error::InvalidSignature)?,
        scalar(&bytes[48..]).map_err(|_| Error::InvalidSignature)?,
    ))
}

/// Sign octet-string messages in order under the supplied header.
pub fn sign(key: &SecretKey, header: &[u8], messages: &[&[u8]]) -> Result<[u8; 80]> {
    let params = Parameters::new(API, key.public_key(), header, messages.len());
    let Signature(a, e) = params.sign(key, &map(messages))?;
    let mut out = [0; 80];
    out[..48].copy_from_slice(&curve::compress(&a));
    out[48..].copy_from_slice(&scalar_bytes(&e));
    Ok(out)
}

/// Check a draft signature over the entire message list.
pub fn verify(key: PublicKey, header: &[u8], messages: &[&[u8]], sig: &[u8; 80]) -> Result<()> {
    Pairings::check(Error::InvalidSignature, |pairings| {
        verify_with(key, header, messages, sig, pairings)
    })
}

/// Like [`verify`], but leaves the pairing equation to [`Pairings::check`].
pub fn verify_with(
    key: PublicKey,
    header: &[u8],
    messages: &[&[u8]],
    sig: &[u8; 80],
    pairings: &mut Pairings,
) -> Result<()> {
    let params = Parameters::new(API, key, header, messages.len());
    params.accepts(&signature(sig)?, &map(messages), pairings)
}

fn challenge(mut bytes: Vec<u8>, ph: &[u8]) -> Scalar {
    bytes.extend(size(ph.len()));
    bytes.extend(ph);
    h2s(API, &bytes)
}

/// Generate a draft proof. Disclosed positions are zero-based and strictly increasing.
pub fn proof_gen(
    key: PublicKey,
    header: &[u8],
    ph: &[u8],
    messages: &[&[u8]],
    sig: &[u8; 80],
    disclosed: &[usize],
) -> Result<Vec<u8>> {
    proof_gen_with(key, header, ph, messages, sig, disclosed, random)
}

fn proof_gen_with(
    key: PublicKey,
    header: &[u8],
    ph: &[u8],
    messages: &[&[u8]],
    sig: &[u8; 80],
    disclosed: &[usize],
    mut draw: impl FnMut() -> Scalar,
) -> Result<Vec<u8>> {
    if disclosed.windows(2).any(|w| w[0] >= w[1])
        || disclosed.last().is_some_and(|&i| i >= messages.len())
    {
        return Err(Error::InvalidProof);
    }
    let params = Parameters::new(API, key, header, messages.len());
    let randoms = std::array::from_fn(|_| draw());
    let masks: Vec<_> = (0..messages.len())
        .map(|i| disclosed.binary_search(&i).is_err().then(&mut draw))
        .collect();
    let (pending, input) = params.init(&signature(sig)?, &map(messages), &masks, randoms)?;
    let c = challenge(input, ph);
    let proof = pending.finish(c);
    let mut out = vec![];
    curve::append(&[proof.a, proof.b, proof.d], &mut out);
    for s in [proof.e, proof.r1, proof.r3]
        .into_iter()
        .chain(proof.hidden)
        .chain([c])
    {
        out.extend(scalar_bytes(&s));
    }
    Ok(out)
}

/// Verify a draft proof. Each `None` is one undisclosed message.
pub fn proof_verify(
    key: PublicKey,
    header: &[u8],
    ph: &[u8],
    messages: &[Option<&[u8]>],
    bytes: &[u8],
) -> Result<()> {
    Pairings::check(Error::InvalidProof, |pairings| {
        proof_verify_with(key, header, ph, messages, bytes, pairings)
    })
}

/// Like [`proof_verify`], but leaves the pairing equation to
/// [`Pairings::check`].
pub fn proof_verify_with(
    key: PublicKey,
    header: &[u8],
    ph: &[u8],
    messages: &[Option<&[u8]>],
    bytes: &[u8],
    pairings: &mut Pairings,
) -> Result<()> {
    if bytes.len() != 272 + 32 * messages.iter().filter(|m| m.is_none()).count() {
        return Err(Error::InvalidProof);
    }
    let mut scalars = bytes[144..].chunks_exact(32).map(scalar);
    let c = scalars.next_back().unwrap()?;
    let proof = Proof {
        a: point(&bytes[..48])?,
        b: point(&bytes[48..96])?,
        d: point(&bytes[96..144])?,
        e: scalars.next().unwrap()?,
        r1: scalars.next().unwrap()?,
        r3: scalars.next().unwrap()?,
        hidden: scalars.collect::<Result<_>>()?,
    };
    let disclosed: Vec<_> = messages
        .iter()
        .map(|m| m.map(|m| message(API, m)))
        .collect();
    let params = Parameters::new(API, key, header, messages.len());
    let input = params.verify_init(&proof, &disclosed, c, pairings)?;
    if c != challenge(input, ph) {
        return Err(Error::InvalidProof);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
