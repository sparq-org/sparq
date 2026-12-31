//! Post-quantum hidden-issuer member: ML-DSA-44 signed registry roots.
//!
//! The issuer computes the same salted column message as the other members,
//! under its own message domain, signs it with ML-DSA-44 for the holder, and
//! appends it as a leaf of an append-only 4-ary Poseidon2 Merkle registry. Each
//! epoch the issuer signs the registry root with the same ML-DSA-44 key. A
//! verifier checks that root signature natively; the query proof shows, in
//! zero knowledge, that the presented message is a leaf under the listed root.
//! The message and leaf position stay private, so presentations of one
//! credential do not link beyond the registry's anonymity set.
//! Research grade and externally unaudited.
use super::{
    entries_digest, frame, identity, limbs, project, schema_digest, table::Table, time_code, Error,
    Fr, Opening, ProofTimes, INVALID, LICENCE, LIMITS,
};
use crate::{mldsa, poseidon::field_bytes};
use ark_ff::PrimeField;
use ml_dsa::{
    signature::{Signer, Verifier},
    ExpandedSigningKey, KeyInit, MlDsa44,
};
use sha2::{Digest, Sha256};
use sparq_canon::canonicalize_nquads_bounded;
use sparq_zk::poseidon2::{hash, permutation};
use std::sync::LazyLock;

pub const SUITE: &str = "mldsa44-registry-columns-v1";
/// Signed column message domain of this member.
pub const MESSAGE: u64 = u64::from_be_bytes(*b"REGMSG01");
/// Field digest of the issuer identity and key words, carried in the
/// authorization tuple and in the signed message.
pub const KEYWORD: u64 = u64::from_be_bytes(*b"REGKEYW1");
/// Date column code of a row without a date. It follows every date code and
/// stays below 2^27, the range that the query proof compares.
pub const UNDATED: u32 = (1 << 27) - 1;
/// Levels of four-way nodes above the leaves.
pub const DEPTH: usize = 10;
/// Leaves per registry.
pub const CAPACITY: usize = 1 << (2 * DEPTH);
/// Term families below this code have a code of their own in [`kinds`]. Each
/// tag of short language-tagged strings has a higher one.
pub const LANGUAGE: u64 = 16;

/// Both term families of a table row in seven bits: 1 for a used row, 2 for a
/// blank subject, 4 times the object family, and 64 for a short
/// language-tagged object. The identity of such an object already determines
/// its tag, so the family is left out.
pub fn kinds(subject: Fr, object: Fr) -> Fr {
    let object = (0..LANGUAGE)
        .find(|k| Fr::from(*k) == object)
        .map_or(64, |k| 4 * k);
    if subject == Fr::from(0) {
        subject
    } else {
        subject * Fr::from(2) - Fr::from(1) + Fr::from(object)
    }
}

/// The signed words of one table row. An unused row is all zero, and a page of
/// a single predicate leaves that predicate out. The third word is [`kinds`].
pub fn row(page: usize, &[s, k, p, o, t, v]: &[Fr; 6]) -> Vec<Fr> {
    let mut words = vec![s, o, kinds(k, t), v];
    if page == 0 || page >= super::table::PAGES.len() {
        words.push(p);
    }
    words
}

/// Rows whose seven-bit [`kinds`] share one word below the field size.
pub const KINDS: usize = 36;

/// The signed words of a page: the packed [`kinds`] of all rows, then the
/// other words of each row, then its sort keys. The page's place in [`tree`]
/// tells pages apart, and its schema fixes the number of words.
pub fn page<'a>(page: usize, rows: &[[Fr; 6]], keys: impl Iterator<Item = &'a Fr>) -> Vec<Fr> {
    let packed = rows.chunks(KINDS).map(|rows| {
        rows.iter().rev().fold(Fr::from(0), |word, row| {
            word * Fr::from(1u64 << 7) + kinds(row[1], row[4])
        })
    });
    let rows = rows.iter().flat_map(|raw| {
        let mut row = row(page, raw);
        row.remove(2);
        row
    });
    packed.chain(rows).chain(keys.copied()).collect()
}

/// Digest of a list whose length its position fixes, in the compression mode
/// of [`node`]. The first node takes four words, and every further one takes
/// the result so far and three words. Zeros fill the last node.
pub fn chain(words: &[Fr]) -> Fr {
    let word = |list: &[Fr], i: usize| list.get(i).copied().unwrap_or_default();
    let (head, rest) = words.split_at(words.len().min(4));
    rest.chunks(3).fold(
        node(std::array::from_fn(|i| word(head, i))),
        |state, block| node([state, word(block, 0), word(block, 1), word(block, 2)]),
    )
}

/// Leaf of [`tree`] with the digest of the words that no query reads.
pub const REST: usize = 1;
/// Leaf with the digest of the date column.
pub const DATES: usize = 2;
/// Leaf with the subject's birth date.
pub const SUBJECT: usize = 3;
/// Leaf with the `i`-th root of [`Table::signed_roots`].
pub fn leaf(i: usize) -> usize {
    if i == 0 {
        0
    } else {
        i + SUBJECT
    }
}

/// All leaves in order. Their number depends only on the schema.
pub fn leaves(table: &Table, schema: u64, rest: Fr, dates: Fr, subject: Fr) -> Vec<Fr> {
    let mut leaves = vec![Fr::from(0), rest, dates, subject];
    for (i, root) in table.signed_roots(schema).enumerate() {
        match leaves.get_mut(leaf(i)) {
            Some(first) => *first = root,
            None => leaves.push(root),
        }
    }
    let mut width = 1;
    while width < leaves.len() {
        width *= 4;
    }
    leaves.resize(width, Fr::from(0));
    leaves
}

/// Root of a complete 4-ary tree of [`node`]s. A proof opens the leaves that
/// a query reads, and nothing below the others.
pub fn tree(mut level: Vec<Fr>) -> Fr {
    while level.len() > 1 {
        level = above(&level);
    }
    level[0]
}

/// The next level of a complete [`tree`].
pub fn above(level: &[Fr]) -> Vec<Fr> {
    level
        .chunks_exact(4)
        .map(|p| node(p.try_into().expect("four children")))
        .collect()
}

/// Digest of the signed words that no query reads. The issuance salt is one
/// of them, so the digest hides the others and masks the whole message.
pub fn rest(salt: [Fr; 2], header: [Fr; 2], count: usize) -> Fr {
    let [s, t] = salt;
    let [d, e] = header;
    hash(&[s, t, d, e, Fr::from(count as u64)])
}

/// Number of [`instant`] codes: the milliseconds of more than 8900 years on each
/// side of 1970, and so of every date with a four-digit year.
const INSTANTS: u64 = 1 << 49;
/// Marks an absent bound in [`interval`]. It follows every instant.
pub const ABSENT: u64 = INSTANTS + 1;

/// A narrower code for the time code of a request or a credential, in the same
/// order. Zero still means absent. A requested instant beyond the range takes
/// its first or last code, which no credential has: [`issue`] refuses those.
pub fn instant(code: Fr) -> Fr {
    let first = time_code(Some(-(INSTANTS as i64) / 2));
    let last = first + Fr::from(INSTANTS - 1);
    if code == Fr::from(0) {
        code
    } else {
        code.clamp(first, last) - first + Fr::from(1)
    }
}

/// What the time checks read of the codes of `validFrom`, `validUntil`,
/// `created` and `expires`: the first and the last valid instant, and the
/// creation. A credential without any start is never valid, one without an
/// end is valid forever. An expiry is not itself a valid instant.
pub fn interval(codes: [Fr; 4]) -> [Fr; 3] {
    let [from, until, created, expires] = codes.map(instant);
    let zero = Fr::from(0);
    let absent = Fr::from(ABSENT);
    let start = [from, created].into_iter().find(|t| *t != zero);
    let ends = [(until, 0u64), (expires, 1)];
    let end = ends
        .into_iter()
        .filter(|(t, _)| *t != zero)
        .map(|(t, before)| t - Fr::from(before))
        .min();
    [start.unwrap_or(absent), end.unwrap_or(absent), created]
}

/// Distance of the three [`interval`] codes in their word.
pub const TIME_BITS: u32 = 51;

/// The signed word of an [`interval`].
pub fn time_word([start, end, created]: [Fr; 3]) -> Fr {
    let step = Fr::from(1u64 << TIME_BITS);
    (created * step + end) * step + start
}

/// The word that identifies a graph among those of one issuer.
pub fn graph_word(digest: [Fr; 2]) -> Fr {
    hash(&digest)
}

/// The first three words of every signed message, all public.
pub fn head(schema: u64) -> [Fr; 3] {
    let [hi, lo] = schema_digest(LICENCE);
    let domain = Fr::from(u128::from(MESSAGE) << 64 | u128::from(schema));
    [domain, hi, lo]
}

/// The signed message: [`head`], the issuer's key word, the validity times,
/// the root of the [`tree`], the graph, the holder value and the status
/// entries. The words of a holder value after the first are always zero.
pub fn message(o: &Opening, method: &str, key: &Key, salt: &[u8; 32]) -> Result<Fr, Error> {
    let times = o.times.map(time_code);
    if times
        .iter()
        .any(|t| [1, INSTANTS].contains(&instant(*t).into_bigint().0[0]))
    {
        return Err(INVALID);
    }
    let rest = rest(limbs(salt), o.header, o.count);
    let subject = Fr::from(o.subject_date);
    let mut words = head(o.schema).to_vec();
    words.extend([
        key.word(identity(&o.issuer, method)?),
        time_word(interval(times)),
        tree(leaves(&o.table, o.schema, rest, o.date_digest(), subject)),
        graph_word(o.graph_digest),
        o.holder.map_or(Fr::from(0), |k| k.0.x),
        entries_digest(&o.entries),
    ]);
    Ok(hash(&words))
}

/// Holder commitment domain.
pub const HOLDER: u64 = u64::from_be_bytes(*b"REGHOLD1");

/// A post-quantum holder secret. It is generated on its own and must never
/// be derived from, or reused as, a discrete-log key: a classic holder key
/// published as a curve point would give a quantum adversary this secret.
#[derive(Clone)]
pub struct HolderSecret(Fr);

impl HolderSecret {
    /// Derive the secret from 32 bytes of fresh randomness.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let mut h = Sha256::new_with_prefix(b"REGHSEC1");
        h.update(seed);
        let wide: [u8; 32] = h.finalize().into();
        let mut h = Sha256::new_with_prefix(b"REGHSEC2");
        h.update(seed);
        let mut bytes = wide.to_vec();
        bytes.extend_from_slice(&h.finalize());
        Self(Fr::from_le_bytes_mod_order(&bytes))
    }
    /// The secret as a field element, for the proof witness only.
    pub fn value(&self) -> Fr {
        self.0
    }
}

impl Drop for HolderSecret {
    fn drop(&mut self) {
        self.0 = Fr::from(0);
    }
}

/// Holder value placed in the credential's confidence method: the Multikey
/// coordinates are (P2(HOLDER, secret), 0). It is a hash commitment, not a
/// curve point; this member proves knowledge of its opening inside the proof.
pub fn holder_key(key: &HolderSecret) -> sparq_zk::sig::PublicKey {
    let mut value = sparq_zk::sig::PublicKey(Default::default());
    value.0.x = hash(&[HOLDER.into(), key.0]);
    value.0.y = Fr::from(0);
    value
}

/// Private-use multicodec of a Poseidon2 holder commitment Multikey.
pub const HOLDER_CODEC: u32 = 0x300005;
/// Unsigned varint encoding of [`HOLDER_CODEC`].
pub const HOLDER_PREFIX: [u8; 4] = [0x85, 0x80, 0xc0, 0x01];

/// `publicKeyMultibase` (base16, "f") of a holder commitment.
pub fn holder_multikey(key: &HolderSecret) -> String {
    let mut text = String::from("f");
    for byte in HOLDER_PREFIX
        .iter()
        .chain(&field_bytes(holder_key(key).0.x))
    {
        use std::fmt::Write;
        write!(text, "{byte:02x}").expect("string formatting");
    }
    text
}

/// Parse a canonical holder commitment Multikey into its (h, 0) value.
pub fn parse_holder(value: &str) -> Result<sparq_zk::sig::PublicKey, Error> {
    let bytes = value.strip_prefix('f').ok_or(INVALID)?;
    if bytes.len() != 72 || !bytes.is_ascii() {
        return Err(INVALID);
    }
    let raw = (0..36)
        .map(|i| u8::from_str_radix(&bytes[2 * i..2 * i + 2], 16).map_err(|_| INVALID))
        .collect::<Result<Vec<_>, _>>()?;
    if raw[..4] != HOLDER_PREFIX {
        return Err(INVALID);
    }
    let h = Fr::from_be_bytes_mod_order(&raw[4..]);
    if h == Fr::from(0) || field_bytes(h)[..] != raw[4..] {
        return Err(INVALID);
    }
    let mut out = sparq_zk::sig::PublicKey(Default::default());
    out.0.x = h;
    out.0.y = Fr::from(0);
    // Only the lowercase canonical spelling is accepted.
    let mut canonical = String::from("f");
    for byte in &raw {
        use std::fmt::Write;
        write!(canonical, "{byte:02x}").expect("string formatting");
    }
    if canonical != value {
        return Err(INVALID);
    }
    Ok(out)
}

/// ML-DSA-44 issuer verification key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key(pub Box<[u8; mldsa::KEY_BYTES]>);

/// ML-DSA-44 issuer signing key.
pub struct SigningKey(Box<mldsa::SigningKey>);

impl SigningKey {
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(Box::new(mldsa::signing_key(seed)))
    }
    pub fn public_key(&self) -> Key {
        Key(Box::new(mldsa::public_key(&self.0)))
    }
    fn sign(&self, input: &[u8]) -> Vec<u8> {
        let sig: ml_dsa::Signature<MlDsa44> = self.0.sign(input);
        sig.encode().to_vec()
    }
    /// Sign the summary of a status list, see [`Key::verify_status`].
    pub fn sign_status(&self, status: &Status<'_>) -> Vec<u8> {
        ExpandedSigningKey::<MlDsa44>::from_seed(self.0.as_seed())
            .sign_deterministic(&status.input(), STATUS_CONTEXT)
            .expect("short context")
            .encode()
            .to_vec()
    }
}

/// ML-DSA context string of status summaries. Messages and roots have the
/// empty context, so no signature of one kind is valid for another.
pub const STATUS_CONTEXT: &[u8] = b"sparq/registry/status/v1";

/// What an issuer signs about a status list with its registry key. It names no
/// registry root, so a summary stays valid when the issuer publishes a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status<'a> {
    pub issuer: &'a str,
    pub method: &'a str,
    pub schema: u64,
    /// The digest of the expanded list, which covers its URL and purpose.
    pub digest: Fr,
    pub bits: u64,
    /// Unix seconds.
    pub as_of: u64,
    /// Unix seconds, exclusive.
    pub expires: u64,
}

impl Status<'_> {
    fn input(&self) -> Vec<u8> {
        let mut h = Sha256::new_with_prefix(b"REGSTAT1");
        frame(&mut h, SUITE.as_bytes());
        frame(&mut h, self.issuer.as_bytes());
        frame(&mut h, self.method.as_bytes());
        h.update(self.schema.to_be_bytes());
        h.update(field_bytes(self.digest));
        for n in [self.bits, self.as_of, self.expires] {
            h.update(n.to_be_bytes());
        }
        h.finalize().to_vec()
    }
}

impl Key {
    pub fn valid(&self) -> bool {
        ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(self.0.as_slice()).is_ok()
    }
    pub fn bytes(&self) -> &[u8] {
        self.0.as_slice()
    }
    /// Two field limbs of a framed SHA-256 digest of the suite and key.
    pub fn words(&self) -> [Fr; 2] {
        let mut h = Sha256::new_with_prefix(b"REGKEY01");
        frame(&mut h, SUITE.as_bytes());
        frame(&mut h, self.bytes());
        limbs(&h.finalize().into())
    }
    /// The single tuple word that commits to [`Key::words`] and to the
    /// issuer's [`identity`].
    pub fn word(&self, [a, b]: [Fr; 2]) -> Fr {
        let [c, d] = self.words();
        hash(&[KEYWORD.into(), a, b, c, d])
    }
    fn check(&self, input: &[u8], signature: &[u8]) -> bool {
        ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(self.bytes()).is_ok_and(|v| {
            ml_dsa::Signature::<MlDsa44>::try_from(signature)
                .is_ok_and(|s| v.verify(input, &s).is_ok())
        })
    }
    pub fn verify_status(&self, status: &Status<'_>, signature: &[u8]) -> bool {
        ml_dsa::VerifyingKey::<MlDsa44>::new_from_slice(self.bytes()).is_ok_and(|v| {
            ml_dsa::Signature::<MlDsa44>::try_from(signature)
                .is_ok_and(|s| v.verify_with_context(&status.input(), STATUS_CONTEXT, &s))
        })
    }
    pub fn verify_message(&self, message: Fr, signature: &[u8]) -> bool {
        self.check(&message_input(message), signature)
    }
    pub fn verify_root(&self, root: &Root) -> bool {
        self.check(
            &root_input(&root.method, root.schema, root.epoch, root.size, root.root),
            &root.signature,
        )
    }
}

pub const SIGNATURE_BYTES: usize = mldsa::SIGNATURE_BYTES;

fn message_input(m: Fr) -> [u8; 64] {
    let mut bytes = [0; 64];
    bytes[..32].copy_from_slice(&Sha256::digest(SUITE));
    bytes[32..].copy_from_slice(&field_bytes(m));
    bytes
}

fn root_input(method: &str, schema: u64, epoch: u64, size: u32, root: Fr) -> Vec<u8> {
    let mut h = Sha256::new_with_prefix(b"REGROOT1");
    frame(&mut h, SUITE.as_bytes());
    frame(&mut h, method.as_bytes());
    h.update(schema.to_be_bytes());
    h.update(epoch.to_be_bytes());
    h.update(size.to_be_bytes());
    h.update(field_bytes(root));
    h.finalize().to_vec()
}

/// One issuer-signed registry root for a verification method and profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub method: String,
    pub schema: u64,
    pub epoch: u64,
    /// Leaves under this root, as attested by the issuer. It bounds the
    /// anonymity set; holders refuse roots below their own floor.
    pub size: u32,
    pub root: Fr,
    pub signature: Vec<u8>,
}

/// Holder material. `signature` lets the holder authenticate the message at
/// import, before the issuer publishes the next root.
#[derive(Clone)]
pub struct Credential {
    pub schema: u64,
    pub document: String,
    pub method: String,
    pub key: Key,
    pub salt: [u8; 32],
    pub times: ProofTimes,
    pub signature: Vec<u8>,
}

/// Issue a credential under an explicit profile with independent secret salt.
pub fn issue(
    schema: u64,
    input: &str,
    method: &str,
    secret: &SigningKey,
    salt: [u8; 32],
    times: ProofTimes,
) -> Result<(Credential, Fr), Error> {
    if super::capacity(schema).is_none() {
        return Err(INVALID);
    }
    let document = canonicalize_nquads_bounded(input, &LIMITS).map_err(|_| INVALID)?;
    let key = secret.public_key();
    let opening = project(&document, times, SUITE, schema)?;
    let message = message(&opening, method, &key, &salt)?;
    Ok((
        Credential {
            schema,
            document,
            method: method.into(),
            key,
            salt,
            times,
            signature: secret.sign(&message_input(message)),
        },
        message,
    ))
}

/// Reconstruct every projection and authenticate it before wallet import.
pub fn open(c: &Credential) -> Result<(Opening, Fr), Error> {
    if super::capacity(c.schema).is_none()
        || !c.key.valid()
        || canonicalize_nquads_bounded(&c.document, &LIMITS).map_err(|_| INVALID)? != c.document
    {
        return Err(INVALID);
    }
    let opening = project(&c.document, c.times, SUITE, c.schema)?;
    let message = message(&opening, &c.method, &c.key, &c.salt)?;
    if !c.key.verify_message(message, &c.signature) {
        return Err(INVALID);
    }
    Ok((opening, message))
}

/// One interior node: the first lane of the Poseidon2 permutation of the four
/// children plus the first child (the permutation's compression mode). Every
/// path has [`DEPTH`] levels, so a leaf never stands for a node.
pub fn node(children: [Fr; 4]) -> Fr {
    permutation(&children)[0] + children[0]
}

static EMPTY: LazyLock<[Fr; DEPTH + 1]> = LazyLock::new(|| {
    let mut e = [Fr::from(0); DEPTH + 1];
    for i in 0..DEPTH {
        e[i + 1] = node([e[i]; 4]);
    }
    e
});

/// Leaf position and the other three children of every node on its path, in
/// tree order, leaf level first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub index: u32,
    pub siblings: [[Fr; 3]; DEPTH],
}

/// The four children at `level` when `cur` is the child on the path to `index`.
pub fn children(index: u32, level: usize, siblings: [Fr; 3], cur: Fr) -> [Fr; 4] {
    let slot = (index >> (2 * level) & 3) as usize;
    std::array::from_fn(|i| match i.cmp(&slot) {
        std::cmp::Ordering::Less => siblings[i],
        std::cmp::Ordering::Equal => cur,
        std::cmp::Ordering::Greater => siblings[i - 1],
    })
}

impl Membership {
    pub fn root(&self, leaf: Fr) -> Fr {
        self.siblings
            .iter()
            .enumerate()
            .fold(leaf, |cur, (level, siblings)| {
                node(children(self.index, level, *siblings, cur))
            })
    }
}

/// Issuer-side append-only registry. Unused leaves are zero.
#[derive(Clone, Default)]
pub struct Registry {
    levels: Vec<Vec<Fr>>,
}

impl Registry {
    /// Leaves must be distinct, so that the signed size counts credentials.
    pub fn new(leaves: Vec<Fr>) -> Result<Self, Error> {
        let distinct: std::collections::HashSet<_> = leaves.iter().collect();
        if leaves.len() > CAPACITY
            || distinct.len() != leaves.len()
            || leaves.contains(&Fr::from(0))
        {
            return Err(INVALID);
        }
        let mut levels = vec![leaves];
        for level in 0..DEPTH {
            let below = &levels[level];
            let next = below
                .chunks(4)
                .map(|p| {
                    node(std::array::from_fn(|i| {
                        *p.get(i).unwrap_or(&EMPTY[level])
                    }))
                })
                .collect();
            levels.push(next);
        }
        Ok(Self { levels })
    }
    pub fn len(&self) -> usize {
        self.levels.first().map_or(0, Vec::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn root(&self) -> Fr {
        self.levels
            .last()
            .and_then(|l| l.first().copied())
            .unwrap_or(EMPTY[DEPTH])
    }
    pub fn membership(&self, leaf: Fr) -> Option<Membership> {
        let index = self.levels.first()?.iter().position(|l| *l == leaf)?;
        let siblings = std::array::from_fn(|level| {
            let at = index >> (2 * level);
            std::array::from_fn(|i| {
                let other = i + usize::from(i >= at & 3);
                *self.levels[level]
                    .get((at & !3) + other)
                    .unwrap_or(&EMPTY[level])
            })
        });
        Some(Membership {
            index: index as u32,
            siblings,
        })
    }
    /// Sign the current root for one verification method and profile.
    pub fn sign(&self, secret: &SigningKey, method: &str, schema: u64, epoch: u64) -> Root {
        let root = self.root();
        let size = self.len() as u32;
        Root {
            method: method.into(),
            schema,
            epoch,
            size,
            root,
            signature: secret.sign(&root_input(method, schema, epoch, size, root)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_paths_and_root_signatures() {
        let sk = SigningKey::from_seed([7; 32]);
        let pk = sk.public_key();
        assert!(pk.valid());
        let leaves: Vec<Fr> = (1..=23u64).map(Fr::from).collect();
        let reg = Registry::new(leaves.clone()).unwrap();
        for leaf in &leaves {
            let m = reg.membership(*leaf).unwrap();
            assert_eq!(m.root(*leaf), reg.root());
            assert_ne!(m.root(*leaf + Fr::from(1)), reg.root());
        }
        assert!(reg.membership(Fr::from(99)).is_none());
        assert!(Registry::new(vec![Fr::from(0)]).is_err());
        assert!(Registry::new(vec![Fr::from(1); 2]).is_err());
        let root = reg.sign(&sk, "urn:key:1", super::super::SCHEMA, 3);
        assert!(pk.verify_root(&root));
        let mut bad = root.clone();
        bad.epoch = 4;
        assert!(!pk.verify_root(&bad));
        let mut bad = root.clone();
        bad.size += 1;
        assert!(!pk.verify_root(&bad));
        assert_eq!(root.size, 23);
        let mut bad = root.clone();
        bad.method = "urn:key:2".into();
        assert!(!pk.verify_root(&bad));
        assert!(!SigningKey::from_seed([8; 32])
            .public_key()
            .verify_root(&root));
        assert_ne!(
            Registry::new(leaves[..4].to_vec()).unwrap().root(),
            reg.root()
        );
    }

    #[test]
    fn status_signatures_bind_every_field_and_no_other_kind() {
        let sk = SigningKey::from_seed([7; 32]);
        let pk = sk.public_key();
        let status = Status {
            issuer: "urn:issuer",
            method: "urn:key:1",
            schema: super::super::SCHEMA,
            digest: Fr::from(5),
            bits: 1 << 17,
            as_of: 10,
            expires: 20,
        };
        let signature = sk.sign_status(&status);
        assert_eq!(signature.len(), SIGNATURE_BYTES);
        assert_eq!(signature, sk.sign_status(&status));
        assert!(pk.verify_status(&status, &signature));
        let changes: [fn(&mut Status<'_>); 8] = [
            |s| s.issuer = "urn:issuer2",
            |s| s.method = "urn:key:2",
            // Frames keep the two names apart.
            |s| (s.issuer, s.method) = ("urn:issueru", "rn:key:1"),
            |s| s.schema += 1,
            |s| s.digest += Fr::from(1),
            |s| s.bits += 1,
            |s| s.as_of += 1,
            |s| s.expires += 1,
        ];
        for (i, change) in changes.iter().enumerate() {
            let mut other = status;
            change(&mut other);
            assert!(!pk.verify_status(&other, &signature), "{i}");
        }
        let other = SigningKey::from_seed([8; 32]).public_key();
        assert!(!other.verify_status(&status, &signature));
        assert!(!pk.verify_status(&status, &signature[1..]));
        // The same bytes signed as a message or a root are no summary.
        let input = status.input();
        assert!(!pk.verify_status(&status, &sk.sign(&input)));
        assert!(!pk.check(&input, &signature));
    }
}
