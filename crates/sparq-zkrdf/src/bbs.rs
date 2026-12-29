//! BLS12-381-SHA-256, draft-irtf-cfrg-bbs-signatures-15, sections 3–4.
//! The public byte interface uses the draft API identifier. The RDF profile
//! uses the same core operations under a separate identifier (section 3.8).
use crate::{Error, Result};
use bls12_381_plus::{G1Projective as Point, G2Affine, G2Projective, Scalar};
use elliptic_curve::hash2curve::{ExpandMsg, ExpandMsgXmd, Expander};
use ff::Field;
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type Xmd = ExpandMsgXmd<Sha256>;
const API: &[u8] = b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_H2G_HM2S_";
pub(crate) const RDF: &[u8] = b"BBS_BLS12381G1_XMD:SHA-256_SSWU_RO_ZKRDF_V1_";
const P1: &str = "a8ce256102840821a3e94ea9025e4662b205762f9776b3a766c872b948f1fd225e7c59698588e70d11406d161b4e28c9";

pub(crate) fn random() -> Scalar {
    loop {
        let r = Scalar::random(OsRng);
        if r != Scalar::ZERO {
            return r;
        }
    }
}

fn scalar(bytes: &[u8]) -> Result<Scalar> {
    Option::from(Scalar::from_be_bytes(
        bytes.try_into().map_err(|_| Error::InvalidProof)?,
    ))
    .filter(|v| *v != Scalar::ZERO)
    .ok_or(Error::InvalidProof)
}

fn point(bytes: &[u8]) -> Result<Point> {
    Option::from(Point::from_compressed(
        bytes.try_into().map_err(|_| Error::InvalidProof)?,
    ))
    .filter(|p| *p != Point::IDENTITY)
    .ok_or(Error::InvalidProof)
}

/// Issuer signing key. Keep this private.
pub struct SecretKey(Scalar);

impl SecretKey {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self> {
        scalar(bytes).map(Self).map_err(|_| Error::InvalidKey)
    }

    // Derive the issuer's order key once per issuance. Only this
    // profile-specific key is used to authenticate individual lines.
    pub(crate) fn statement_order(&self, header: &[u8]) -> impl Fn(&str) -> [u8; 32] {
        use hmac::{Hmac, Mac};
        let mut derive = Hmac::<Sha256>::new_from_slice(&self.0.to_be_bytes())
            .expect("HMAC accepts any key length");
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
        PublicKey((G2Projective::GENERATOR * self.0).into())
    }
}

/// A compressed, subgroup-checked BLS12-381 G2 public key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PublicKey(G2Affine);

impl PublicKey {
    pub fn from_bytes(bytes: &[u8; 96]) -> Result<Self> {
        Option::from(G2Affine::from_compressed(bytes))
            .filter(|p: &G2Affine| !bool::from(p.is_identity()))
            .map(Self)
            .ok_or(Error::InvalidKey)
    }

    pub fn to_bytes(self) -> [u8; 96] {
        self.0.to_compressed()
    }

    fn check(self, a: Point, b: Point) -> bool {
        if a == Point::IDENTITY || b == Point::IDENTITY {
            return false;
        }
        #[cfg(not(target_os = "zkvm"))]
        {
            use bls12_381_plus::pairing;
            pairing(&a.into(), &self.0) == pairing(&b.into(), &G2Projective::GENERATOR.into())
        }
        #[cfg(target_os = "zkvm")]
        {
            // Cross the backend boundary at the pairing equation only.
            use bls12_381::{pairing, G1Affine, G2Affine};
            let (Some(a), Some(b), Some(pk)) = (
                Option::from(G1Affine::from_compressed(&a.to_compressed())),
                Option::from(G1Affine::from_compressed(&b.to_compressed())),
                Option::from(G2Affine::from_compressed(&self.to_bytes())),
            ) else {
                return false;
            };
            pairing(&a, &pk) == pairing(&b, &G2Affine::generator())
        }
    }
}

pub(crate) fn message(api: &[u8], bytes: &[u8]) -> Scalar {
    Scalar::hash::<Xmd>(bytes, &[api, b"MAP_MSG_TO_SCALAR_AS_HASH_"].concat())
}

fn h2s(api: &[u8], bytes: &[u8]) -> Scalar {
    Scalar::hash::<Xmd>(bytes, &[api, b"H2S_"].concat())
}

fn size(n: usize) -> [u8; 8] {
    (n as u64).to_be_bytes()
}

fn generators(api: &[u8], count: usize) -> Vec<Point> {
    let seed_dst = [api, b"SIG_GENERATOR_SEED_"].concat();
    let dst = [api, b"SIG_GENERATOR_DST_"].concat();
    let expand = |input: &[&[u8]]| {
        let mut out = [0; 48];
        Xmd::expand_message(input, &[&seed_dst], 48)
            .unwrap()
            .fill_bytes(&mut out);
        out
    };
    let mut v = expand(&[api, b"MESSAGE_GENERATOR_SEED"]);
    (1..=count)
        .map(|i| {
            v = expand(&[&v, &size(i)]);
            Point::hash::<Xmd>(&v, &dst)
        })
        .collect()
}

pub(crate) struct Parameters {
    api: &'static [u8],
    key: PublicKey,
    domain: Scalar,
    base: Point,
    h: Vec<Point>,
}

#[derive(Clone)]
pub(crate) struct Signature(Point, Scalar);

impl Parameters {
    pub(crate) fn new(api: &'static [u8], key: PublicKey, header: &[u8], n: usize) -> Self {
        let mut h = generators(api, n + 1);
        let mut input = key.to_bytes().to_vec();
        input.extend(size(n));
        for p in &h {
            input.extend(p.to_compressed());
        }
        input.extend(api);
        input.extend(size(header.len()));
        input.extend(header);
        let domain = h2s(api, &input);
        let base = Point::from_compressed_hex(P1).unwrap() + h.remove(0) * domain;
        Self {
            api,
            key,
            domain,
            base,
            h,
        }
    }

    fn b(&self, messages: &[Scalar]) -> Point {
        self.h
            .iter()
            .zip(messages)
            .fold(self.base, |b, (h, m)| b + h * m)
    }

    pub(crate) fn sign(&self, key: &SecretKey, messages: &[Scalar]) -> Result<Signature> {
        let mut input = key.0.to_be_bytes().to_vec();
        for m in messages {
            input.extend(m.to_be_bytes());
        }
        input.extend(self.domain.to_be_bytes());
        let e = h2s(self.api, &input);
        let inverse =
            Option::<Scalar>::from((key.0 + e).invert()).ok_or(Error::InvalidSignature)?;
        let a = self.b(messages) * inverse;
        if e == Scalar::ZERO || a == Point::IDENTITY {
            return Err(Error::InvalidSignature);
        }
        Ok(Signature(a, e))
    }

    fn verify(&self, sig: &Signature, messages: &[Scalar]) -> Result<()> {
        if !self.key.check(sig.0, self.b(messages) - sig.0 * sig.1) {
            return Err(Error::InvalidSignature);
        }
        Ok(())
    }

    // Draft ProofChallengeCalculate input, before the presentation header.
    fn transcript(&self, disclosed: &[Option<Scalar>], points: [Point; 5]) -> Vec<u8> {
        let mut bytes = size(disclosed.iter().flatten().count()).to_vec();
        for (i, m) in disclosed.iter().enumerate() {
            if let Some(m) = m {
                bytes.extend(size(i));
                bytes.extend(m.to_be_bytes());
            }
        }
        for p in points {
            bytes.extend(p.to_compressed());
        }
        bytes.extend(self.domain.to_be_bytes());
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
        self.verify(sig, messages)?;
        let d = self.b(messages) * r2;
        let a = sig.0 * (r1 * r2);
        let b = d * r1 - a * sig.1;
        let t1 = a * et + d * r1t;
        let mut t2 = d * r3t;
        let mut disclosed = vec![];
        let mut hidden = vec![];
        for ((h, m), mask) in self.h.iter().zip(messages).zip(masks) {
            if let Some(t) = mask {
                t2 += h * t;
                hidden.push((*t, *m));
                disclosed.push(None);
            } else {
                disclosed.push(Some(*m));
            }
        }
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
        if *d == Point::IDENTITY
            || c == Scalar::ZERO
            || !self.key.check(*a, *b)
            || [e, r1, r3]
                .into_iter()
                .chain(hidden)
                .any(|s| *s == Scalar::ZERO)
        {
            return Err(Error::InvalidProof);
        }
        let t1 = b * c + a * e + d * r1;
        let mut t2 = self.base * c + d * r3;
        let mut responses = hidden.iter();
        for (h, value) in self.h.iter().zip(disclosed) {
            let s = match value {
                Some(m) => *m * c,
                None => *responses.next().ok_or(Error::InvalidProof)?,
            };
            t2 += h * s;
        }
        if responses.next().is_some() {
            return Err(Error::InvalidProof);
        }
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
    a: Point,
    b: Point,
    d: Point,
    e: Scalar,
    r1: Scalar,
    r3: Scalar,
    pub(crate) hidden: Vec<Scalar>,
}

impl Proof {
    // Only the number of hidden responses varies the encoded length.
    pub(crate) fn size_sample(hidden: usize) -> Self {
        Self {
            a: Point::GENERATOR,
            b: Point::GENERATOR,
            d: Point::GENERATOR,
            e: Scalar::ZERO,
            r1: Scalar::ZERO,
            r3: Scalar::ZERO,
            hidden: vec![Scalar::ZERO; hidden],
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
    out[..48].copy_from_slice(&a.to_compressed());
    out[48..].copy_from_slice(&e.to_be_bytes());
    Ok(out)
}

/// Check a draft signature over the entire message list.
pub fn verify(key: PublicKey, header: &[u8], messages: &[&[u8]], sig: &[u8; 80]) -> Result<()> {
    Parameters::new(API, key, header, messages.len()).verify(&signature(sig)?, &map(messages))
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
    for p in [proof.a, proof.b, proof.d] {
        out.extend(p.to_compressed());
    }
    for s in [proof.e, proof.r1, proof.r3]
        .into_iter()
        .chain(proof.hidden)
        .chain([c])
    {
        out.extend(s.to_be_bytes());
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
    let input =
        Parameters::new(API, key, header, messages.len()).verify_init(&proof, &disclosed, c)?;
    if c != challenge(input, ph) {
        return Err(Error::InvalidProof);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
