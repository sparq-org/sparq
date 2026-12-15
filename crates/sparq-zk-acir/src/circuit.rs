//! Width-four constraints. Only shape constants may enter the constant pool.
//! Witness hints affect values alone, never emitted coefficients or wiring.
use crate::format::Pack;
use ark_ff::{AdditiveGroup, BigInteger, Field, PrimeField};
use sparq_zk::{poseidon2, Fr};
use sparq_zk_query::Error;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct W(pub u32);
pub(crate) const ONE: Fr = Fr::ONE;
pub(crate) const ZERO: Fr = Fr::ZERO;
pub(crate) fn pow2(n: u32) -> Fr {
    Fr::from(2).pow([n as u64])
}

type Folded = (Option<(Fr, W, W)>, Vec<(Fr, W)>, Fr);

#[derive(Default)]
pub(crate) struct Circuit {
    values: RefCell<Vec<Fr>>,
    constants: RefCell<HashMap<Fr, W>>,
    // The value of each pooled constant wire. This depends on shape only.
    fixed: RefCell<HashMap<W, Fr>>,
    private: RefCell<Vec<W>>,
    #[cfg(test)]
    pub perturb_input: Cell<Option<usize>>,
    public: Cell<u32>,
    ops: RefCell<Pack>,
    count: Cell<usize>,
    blocks: Cell<u32>,
    pub sections: RefCell<Vec<(&'static str, usize)>>,
    pub stats: RefCell<BTreeMap<&'static str, usize>>,
    pub section: Cell<&'static str>,
    failed: Cell<Option<&'static str>>,
    limbs: RefCell<HashMap<W, [W; 2]>>,
    // Proven integer widths: a RANGE or boolean constraint on the wire, a
    // constant, or a pack of digits that were themselves proven.
    widths: RefCell<HashMap<W, u32>>,
    bounded: RefCell<HashSet<(usize, W)>>,
    // Products and equality flags already emitted, keyed by their operand
    // wires. Each output is a function of its operands in every satisfying
    // assignment, so a repeated request may reuse the first output.
    products: RefCell<HashMap<(W, W), W>>,
    equalities: RefCell<HashMap<(W, W), W>>,
    tables: RefCell<HashMap<Vec<Fr>, Rom>>,
}
impl Circuit {
    pub fn val(&self, x: W) -> Fr {
        self.values.borrow()[x.0 as usize]
    }
    pub fn word(&self, x: W) -> u128 {
        let a = self.val(x).into_bigint().0;
        (a[0] as u128) | ((a[1] as u128) << 64)
    }
    pub fn check(&self) -> Result<(), Error> {
        if let Some(section) = self.failed.get() {
            return Err(Error::Invalid(format!("ACIR constraint in {section}")));
        }
        Ok(())
    }
    fn require(&self, ok: bool) {
        if !ok && self.failed.get().is_none() {
            self.failed.set(Some(self.section.get()));
        }
    }
    pub fn bytecode(&self) -> Pack {
        Pack::program(
            self.count.get(),
            &self.ops.borrow(),
            self.public.get(),
            &self.private.borrow(),
        )
    }
    pub fn witness(&self) -> Pack {
        Pack::witness(&self.values.borrow())
    }

    fn wire(&self, x: Fr) -> W {
        let mut v = self.values.borrow_mut();
        let w = W(v.len() as u32);
        v.push(x);
        w
    }
    pub fn public(&self, x: Fr) -> W {
        let w = self.wire(x);
        assert_eq!(w.0, self.public.get());
        self.public.set(w.0 + 1);
        w
    }
    pub fn input(&self, x: impl Into<Fr>) -> W {
        let x = x.into();
        // Test an isolated hint equation while deriving all later hints
        // from the changed value, just as a prover could.
        #[cfg(test)]
        let x = if self.perturb_input.get() == Some(self.private.borrow().len()) {
            x + ONE
        } else {
            x
        };
        let w = self.wire(x);
        self.private.borrow_mut().push(w);
        w
    }
    pub fn constant(&self, x: impl Into<Fr>) -> W {
        let x = x.into();
        *self.constants.borrow_mut().entry(x).or_insert_with(|| {
            let w = self.wire(x);
            self.assert_zero(None, &[(ONE, w)], -x);
            self.fixed.borrow_mut().insert(w, x);
            self.widths
                .borrow_mut()
                .insert(w, x.into_bigint().num_bits());
            w
        })
    }
    /// The value of `w` if it is a pooled constant wire.
    fn known(&self, w: W) -> Option<Fr> {
        self.fixed.borrow().get(&w).copied()
    }
    /// The width already proven for `w`, if any.
    fn width(&self, w: W) -> Option<u32> {
        self.widths.borrow().get(&w).copied()
    }
    fn prove_width(&self, w: W, n: u32) {
        let mut widths = self.widths.borrow_mut();
        let known = widths.entry(w).or_insert(n);
        *known = (*known).min(n);
    }
    pub fn zero(&self) -> W {
        self.constant(ZERO)
    }
    pub fn one(&self) -> W {
        self.constant(ONE)
    }
    fn opcode(&self, name: &'static str) -> std::cell::RefMut<'_, Pack> {
        *self.stats.borrow_mut().entry(name).or_default() += 1;
        self.count.set(self.count.get() + 1);
        let mut ranges = self.sections.borrow_mut();
        match ranges.last_mut() {
            Some((name, n)) if *name == self.section.get() => *n = self.count.get(),
            _ => ranges.push((self.section.get(), self.count.get())),
        }
        let mut p = self.ops.borrow_mut();
        if !matches!(name, "AssertZero" | "MemoryInit" | "MemoryOp") {
            p.tag("BlackBoxFuncCall");
        }
        p.tag(name);
        p
    }
    /// Pooled constant wires are fixed by their own gates, so their values
    /// may stand in for them: the polynomial is the same on every satisfying
    /// assignment, with fewer wires. The result depends on shape alone.
    fn fold(&self, product: Option<(Fr, W, W)>, linear: &[(Fr, W)], bias: Fr) -> Folded {
        let mut bias = bias;
        let mut terms = Vec::with_capacity(linear.len() + 1);
        let product = match product {
            Some((q, a, b)) => match (self.known(a), self.known(b)) {
                (Some(x), Some(y)) => {
                    bias += q * x * y;
                    None
                }
                (Some(x), None) => {
                    terms.push((q * x, b));
                    None
                }
                (None, Some(y)) => {
                    terms.push((q * y, a));
                    None
                }
                (None, None) => Some((q, a, b)),
            },
            None => None,
        };
        for &(q, w) in linear {
            match self.known(w) {
                Some(k) => bias += q * k,
                None => terms.push((q, w)),
            }
        }
        // bb expects a single coefficient per wire.
        terms.sort_unstable_by_key(|(_, x)| x.0);
        terms.dedup_by(|(q, w), (r, v)| {
            if w != v {
                return false;
            }
            *r += *q;
            true
        });
        terms.retain(|&(q, _)| q != ZERO);
        (product, terms, bias)
    }
    pub fn assert_zero(&self, product: Option<(Fr, W, W)>, linear: &[(Fr, W)], bias: Fr) {
        let (product, terms, bias) = self.fold(product, linear, bias);
        if product.is_none() && terms.is_empty() && bias == ZERO {
            return;
        }
        let mut p = self.opcode("AssertZero");
        let mut v = bias;
        p.array(3);
        p.array(usize::from(product.is_some()));
        if let Some((q, a, b)) = product {
            v += q * self.val(a) * self.val(b);
            p.array(3);
            p.field(q);
            p.uint(a.0);
            p.uint(b.0);
        }
        p.array(terms.len());
        for &(q, w) in terms.iter() {
            v += q * self.val(w);
            p.array(2);
            p.field(q);
            p.uint(w.0);
        }
        p.field(bias);
        self.require(v == ZERO);
    }
    pub fn range(&self, w: W, n: u32) {
        assert!((1..=253).contains(&n));
        self.require(self.val(w).into_bigint().num_bits() <= n);
        // A constraint already proving w < 2^m with m <= n implies this one.
        if self.width(w).is_some_and(|m| m <= n) {
            return;
        }
        self.prove_width(w, n);
        let mut p = self.opcode("RANGE");
        p.array(2);
        p.input(w);
        p.uint(n);
    }
    pub fn constrain(&self, a: W, b: W) {
        if a != b {
            self.assert_zero(None, &[(ONE, a), (-ONE, b)], ZERO);
        }
    }
    pub fn fix(&self, a: W, x: impl Into<Fr>) {
        self.assert_zero(None, &[(ONE, a)], -x.into());
    }
    pub fn implies(&self, flag: W, a: W, b: W) {
        if a == b {
            return;
        }
        // With a constant side k, flag * (a - k) is flag * a - k * flag:
        // the same polynomial without a wire for the difference.
        match (self.known(a), self.known(b)) {
            (_, Some(k)) => self.assert_zero(Some((ONE, flag, a)), &[(-k, flag)], ZERO),
            (Some(k), _) => self.assert_zero(Some((ONE, flag, b)), &[(-k, flag)], ZERO),
            _ => self.assert_zero(Some((ONE, flag, self.sub(a, b))), &[], ZERO),
        }
    }
    pub fn forbid(&self, a: W, b: W) {
        self.assert_zero(Some((ONE, a, b)), &[], ZERO);
    }
    /// (1 - flag) * w = 0, the same polynomial as forbidding w unless flag.
    pub fn zero_unless(&self, flag: W, w: W) {
        self.assert_zero(Some((ONE, flag, w)), &[(-ONE, w)], ZERO);
    }
    pub fn bit(&self, x: bool) -> W {
        let w = self.input(x);
        self.assert_zero(Some((ONE, w, w)), &[(-ONE, w)], ZERO);
        self.prove_width(w, 1);
        w
    }
    pub fn linear(&self, terms: &[(Fr, W)], bias: Fr) -> W {
        let (_, terms, bias) = self.fold(None, terms, bias);
        let terms = &terms[..];
        if terms.is_empty() {
            return self.constant(bias);
        }
        if terms.len() == 1 && terms[0].0 == ONE && bias == ZERO {
            return terms[0].1;
        }
        // One expression lets bb carry partial sums on the shifted wire.
        // Every coefficient still belongs to the original field identity.
        let out = self.wire(terms.iter().fold(bias, |v, &(q, w)| v + q * self.val(w)));
        let mut equation = Vec::with_capacity(terms.len() + 1);
        equation.extend_from_slice(terms);
        equation.push((-ONE, out));
        self.assert_zero(None, &equation, bias);
        out
    }
    pub fn sum(&self, ws: impl IntoIterator<Item = W>) -> W {
        self.linear(&ws.into_iter().map(|x| (ONE, x)).collect::<Vec<_>>(), ZERO)
    }
    pub fn add(&self, x: W, y: W) -> W {
        self.linear(&[(ONE, x), (ONE, y)], ZERO)
    }
    pub fn sub(&self, x: W, y: W) -> W {
        self.linear(&[(ONE, x), (-ONE, y)], ZERO)
    }
    pub fn not(&self, x: W) -> W {
        self.linear(&[(-ONE, x)], ONE)
    }
    pub fn mul(&self, x: W, y: W) -> W {
        // A constant one or zero factor fixes the product without a gate.
        for (a, b) in [(x, y), (y, x)] {
            match self.known(a) {
                Some(k) if k == ONE => return b,
                Some(k) if k == ZERO => return a,
                _ => {}
            }
        }
        let key = (x.min(y), x.max(y));
        if let Some(&out) = self.products.borrow().get(&key) {
            return out;
        }
        let out = self.wire(self.val(x) * self.val(y));
        self.assert_zero(Some((ONE, x, y)), &[(-ONE, out)], ZERO);
        self.products.borrow_mut().insert(key, out);
        out
    }
    /// `q * x * y + terms + bias` as one gate, instead of a product gate
    /// followed by a linear gate. With at most two further wires besides
    /// `x` and `y` it fits a single width-four row.
    pub fn product(&self, q: Fr, x: W, y: W, terms: &[(Fr, W)], bias: Fr) -> W {
        let value = terms
            .iter()
            .fold(q * self.val(x) * self.val(y) + bias, |v, &(r, w)| {
                v + r * self.val(w)
            });
        let out = self.wire(value);
        let mut equation = terms.to_vec();
        equation.push((-ONE, out));
        self.assert_zero(Some((q, x, y)), &equation, bias);
        out
    }
    /// x * (1 - y) as one gate, without a wire for 1 - y.
    pub fn and_not(&self, x: W, y: W) -> W {
        self.product(-ONE, x, y, &[(ONE, x)], ZERO)
    }
    pub fn or(&self, x: W, y: W) -> W {
        let out = self.wire(self.val(x) + self.val(y) - self.val(x) * self.val(y));
        self.assert_zero(Some((-ONE, x, y)), &[(ONE, x), (ONE, y), (-ONE, out)], ZERO);
        out
    }
    pub fn select(&self, flag: W, t: W, f: W) -> W {
        if t == f {
            return t;
        }
        let out = self.wire(self.val(f) + self.val(flag) * (self.val(t) - self.val(f)));
        // f + flag * (t - f), expanded when either branch is a constant k
        // so the difference needs no wire of its own.
        match (self.known(t), self.known(f)) {
            (_, Some(k)) => self.assert_zero(Some((ONE, flag, t)), &[(-k, flag), (-ONE, out)], k),
            (Some(k), _) => self.assert_zero(
                Some((-ONE, flag, f)),
                &[(k, flag), (ONE, f), (-ONE, out)],
                ZERO,
            ),
            _ => {
                let d = self.sub(t, f);
                self.assert_zero(Some((ONE, flag, d)), &[(ONE, f), (-ONE, out)], ZERO);
            }
        }
        out
    }
    pub fn eq(&self, x: W, y: W) -> W {
        if x == y {
            return self.one();
        }
        let key = (x.min(y), x.max(y));
        if let Some(&z) = self.equalities.borrow().get(&key) {
            return z;
        }
        let z = self.equality(x, y);
        self.equalities.borrow_mut().insert(key, z);
        z
    }
    fn equality(&self, x: W, y: W) -> W {
        let v = self.val(x) - self.val(y);
        // Against a constant k, d = x - k is substituted into both gates:
        // (x - k) * inv + z = 1 and (x - k) * z = 0 are the same polynomials.
        let (x, k) = match (self.known(x), self.known(y)) {
            (_, Some(k)) => (x, k),
            (Some(k), _) => (y, k),
            _ => {
                let d = self.sub(x, y);
                let z = self.wire(Fr::from(v == ZERO));
                let inv = self.input(v.inverse().unwrap_or(ZERO));
                self.assert_zero(Some((ONE, d, inv)), &[(ONE, z)], -ONE);
                self.forbid(d, z);
                return z;
            }
        };
        let v = self.val(x) - k;
        let z = self.wire(Fr::from(v == ZERO));
        let inv = self.input(v.inverse().unwrap_or(ZERO));
        self.assert_zero(Some((ONE, x, inv)), &[(-k, inv), (ONE, z)], -ONE);
        self.assert_zero(Some((ONE, x, z)), &[(-k, z)], ZERO);
        z
    }
    pub fn is(&self, x: W, n: u32) -> W {
        self.eq(x, self.constant(n))
    }
    /// The width for comparing scalar keys, which lie below 2^248. `lt` is
    /// exact for any width that bounds both operands while 2^(n + 1) stays
    /// below the field order, so every width from 248 to 252 orders keys
    /// alike. bb splits wide range checks into fourteen-bit limbs plus a
    /// remainder limb; at 252 there is no remainder, so the comparison needs
    /// no range table of its own, with the same number of limbs as at 248.
    pub const KEY_BITS: u32 = 252;
    /// Both operands are already n-bit integers. A single borrow bit
    /// makes the difference fit in n bits, without field wraparound.
    pub fn lt(&self, x: W, y: W, n: u32) -> W {
        assert!(n <= 252);
        let b = self.bit(self.val(x) < self.val(y));
        self.range(self.linear(&[(ONE, x), (-ONE, y), (pow2(n), b)], ZERO), n);
        b
    }
    pub fn split(&self, x: W) -> [W; 2] {
        if let Some(pair) = self.limbs.borrow().get(&x) {
            return *pair;
        }
        let bytes = sparq_merkle_suite::poseidon::field_bytes(self.val(x));
        let [hi, lo] =
            [&bytes[..16], &bytes[16..]].map(|s| self.input(Fr::from_be_bytes_mod_order(s)));
        self.range(hi, 126);
        self.range(lo, 128);
        self.assert_zero(None, &[(pow2(128), hi), (ONE, lo), (-ONE, x)], ZERO);
        let p = Fr::MODULUS.to_bytes_be();
        let ph = self.constant(Fr::from_be_bytes_mod_order(&p[..16]));
        let pl = self.constant(Fr::from_be_bytes_mod_order(&p[16..]));
        let borrow = self.not(self.lt(lo, pl, 128));
        self.range(
            self.linear(&[(ONE, ph), (-ONE, hi), (-ONE, borrow)], ZERO),
            126,
        );
        self.limbs.borrow_mut().insert(x, [hi, lo]);
        [hi, lo]
    }
    pub fn field_lt(&self, x: W, y: W) -> W {
        let [a, b] = self.split(x);
        let [c, d] = self.split(y);
        self.select(self.eq(a, c), self.lt(b, d, 128), self.lt(a, c, 126))
    }
    pub fn unpack(&self, x: W, n: usize, bits: u32) -> Vec<W> {
        assert!(bits * n as u32 <= 253 && bits <= 8);
        let v = self.val(x).into_bigint();
        let ws: Vec<_> = (0..n)
            .rev()
            .map(|i| {
                let digit = (0..bits).fold(0u32, |d, j| {
                    d + ((v.get_bit(i * bits as usize + j as usize) as u32) << j)
                });
                if bits == 1 {
                    self.bit(digit == 1)
                } else {
                    let w = self.input(digit);
                    self.range(w, bits);
                    w
                }
            })
            .collect();
        self.constrain(self.pack(&ws, bits), x);
        ws
    }
    pub fn pack(&self, ws: &[W], bits: u32) -> W {
        let mut power = ONE;
        let step = pow2(bits);
        let out = self.linear(
            &ws.iter()
                .rev()
                .map(|&w| {
                    let q = power;
                    power *= step;
                    (q, w)
                })
                .collect::<Vec<_>>(),
            ZERO,
        );
        // Digits below 2^bits give an integer below 2^(bits * len) without
        // wraparound, since the result is narrower than the field.
        let total = bits * ws.len() as u32;
        if total < 253 && ws.iter().all(|&w| self.width(w).is_some_and(|m| m <= bits)) {
            self.prove_width(out, total);
        }
        out
    }
    fn permute(&self, state: [W; 4]) -> [W; 4] {
        let result = poseidon2::permutation(&state.map(|w| self.val(w))).map(|v| self.wire(v));
        let mut p = self.opcode("Poseidon2Permutation");
        p.array(2);
        p.inputs(&state);
        p.outputs(&result);
        result
    }
    pub fn hash(&self, words: &[W]) -> W {
        self.sponge(words, self.constant(words.len() as u32), &[])
    }
    /// Optional flags select each additional rate block of a zero-padded input.
    pub fn sponge(&self, words: &[W], len: W, more: &[W]) -> W {
        let mut state = [
            self.zero(),
            self.zero(),
            self.zero(),
            self.linear(&[(pow2(64), len)], ZERO),
        ];
        if words.is_empty() {
            return self.permute(state)[0];
        }
        for (i, block) in words.chunks(3).enumerate() {
            let mut next = state;
            for (j, &x) in block.iter().enumerate() {
                next[j] = if i == 0 { x } else { self.add(state[j], x) };
            }
            next = self.permute(next);
            if i > 0 && !more.is_empty() {
                next[0] = self.select(more[i - 1], next[0], state[0]);
            }
            state = next;
        }
        state[0]
    }
    pub fn sha(&self, msg: [W; 16], state: [W; 8]) -> [W; 8] {
        let mut v = state.map(|w| self.word(w) as u32);
        let mut block = [0u8; 64];
        for (bytes, w) in block.chunks_exact_mut(4).zip(msg) {
            bytes.copy_from_slice(&(self.word(w) as u32).to_be_bytes());
        }
        sha2::compress256(&mut v, &[block.into()]);
        let out = v.map(|x| self.wire(x.into()));
        let mut p = self.opcode("Sha256Compression");
        p.array(3);
        p.inputs(&msg);
        p.inputs(&state);
        p.outputs(&out);
        out
    }
}

// ROM is column-major, so a routed occurrence uses the same constrained
// index across all fields. The native evaluator reads the identical block.
#[derive(Clone)]
pub(crate) struct Rom {
    id: u32,
    words: Vec<W>,
}
impl Circuit {
    pub fn rom(&self, words: Vec<W>) -> Rom {
        assert!(!words.is_empty(), "a ROM must have at least one entry");
        let id = self.blocks.get();
        self.blocks.set(id + 1);
        let mut p = self.opcode("MemoryInit");
        p.array(3);
        p.uint(id);
        p.outputs(&words);
        p.text("Memory");
        Rom { id, words }
    }
    /// One shared ROM per table of constants. Its entries are pooled
    /// constant wires, so every reader sees the same fixed values.
    pub fn constant_rom(&self, values: &[Fr]) -> Rom {
        if let Some(rom) = self.tables.borrow().get(values) {
            return rom.clone();
        }
        let rom = self.rom(values.iter().map(|&v| self.constant(v)).collect());
        self.tables
            .borrow_mut()
            .insert(values.to_vec(), rom.clone());
        rom
    }
    pub fn read(&self, rom: &Rom, index: W) -> W {
        let len = rom.words.len();
        // An index whose proven width fits the ROM, or one already bounded for
        // a ROM of this length, needs no further check.
        let fits = self
            .width(index)
            .is_some_and(|m| m < usize::BITS && 1 << m <= len);
        if fits || !self.bounded.borrow_mut().insert((len, index)) {
            self.require(self.word(index) < len as u128);
        } else if len == 1 {
            self.fix(index, ZERO);
        } else {
            let last = len - 1;
            let bits = last.ilog2() + 1;
            self.range(index, bits);
            if !len.is_power_of_two() {
                // Both terms fit in a machine word, so their sum cannot wrap in Fr.
                let remaining = self.linear(&[(-ONE, index)], Fr::from(last as u64));
                self.range(remaining, bits);
            }
        }
        let selected = rom.words.get(self.word(index) as usize);
        let result = self.wire(selected.map_or(ZERO, |&w| self.val(w)));
        let mut p = self.opcode("MemoryOp");
        p.array(2);
        p.uint(rom.id);
        p.array(3);
        for w in [None, Some(index), Some(result)] {
            p.array(3);
            p.array(0);
            p.array(usize::from(w.is_some()));
            if let Some(w) = w {
                p.array(2);
                p.field(ONE);
                p.uint(w.0);
            }
            p.field(ZERO);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires pinned bb and local CRS"]
    fn bb_rejects_a_wrong_witness_for_each_opcode_family() {
        use crate::{Backend, Program};
        use std::{fs, process::Command};

        // Expose each result so the verifier checks the claim even when bb
        // computes intermediate values itself.
        let c = Circuit::default();
        let public = std::array::from_fn::<_, 7, _>(|_| c.public(ZERO));
        let selected = c.select(c.input(1), c.input(12), c.input(7));
        let wide = c.pack(&(0..31).map(|i| c.input(i)).collect::<Vec<_>>(), 8);
        let byte = c.input(255);
        c.range(byte, 8);
        let permutation = c.permute([1, 2, 3, 4].map(|x| c.input(x)));
        let compression = c.sha([c.input(0); 16], [c.input(1); 8]);
        let rom = c.rom(vec![c.input(11), c.input(13)]);
        let read = c.read(&rom, c.input(1));
        let folded = c.eq(c.input(6), c.constant(6));
        let cases = [
            ("AssertZero", selected),
            ("AssertZero folded constant", folded),
            ("AssertZero shifted sum", wide),
            ("RANGE", byte),
            ("Poseidon2Permutation", permutation[0]),
            ("Sha256Compression", compression[0]),
            ("MemoryInit/MemoryOp", read),
        ];
        for ((_, wire), claim) in cases.into_iter().zip(public) {
            c.values.borrow_mut()[claim.0 as usize] = c.val(wire);
            c.constrain(wire, claim);
        }
        c.check().unwrap();
        let values = c.values.borrow().clone();
        let mut program = Program::from_circuit(c, false).unwrap();
        let backend = Backend("/tmp/sparq_noir_query_crs".into());
        let key = tempfile::tempdir().unwrap();
        backend.run(&program, key.path()).unwrap();

        let mut prove = |witness: &[Fr]| {
            let dir = tempfile::tempdir().unwrap();
            program.witness = Some(Pack::witness(witness).gzip());
            backend.run(&program, dir.path()).unwrap();
            let expected =
                public.map(|w| sparq_merkle_suite::poseidon::field_bytes(witness[w.0 as usize]));
            assert_eq!(
                fs::read(dir.path().join("public_inputs")).unwrap(),
                expected.concat()
            );
            Command::new("bb")
                .current_dir(dir.path())
                .args(["verify", "-p", "proof", "-i", "public_inputs", "-k"])
                .arg(key.path().join("vk"))
                .args(["-t", "noir-recursive", "--crs_path"])
                .arg(&backend.0)
                .output()
                .unwrap()
        };
        let honest = prove(&values);
        assert!(honest.status.success(), "{honest:?}");
        for ((name, wire), claim) in cases.into_iter().zip(public) {
            // Preserve the equality to the public claim. Only the operation
            // under test should reject this witness.
            let mut bad = values.clone();
            bad[wire.0 as usize] += ONE;
            bad[claim.0 as usize] += ONE;
            let out = prove(&bad);
            assert!(
                out.status.code() == Some(1)
                    && String::from_utf8_lossy(&out.stderr).contains("Proof verification failed"),
                "{name}: {out:?}"
            );
        }
    }

    #[test]
    fn constant_operands_fold_without_changing_the_relation() {
        for x in [5u32, 6] {
            for swap in [false, true] {
                let c = Circuit::default();
                let k = c.constant(5);
                let w = c.input(x);
                let before = c.stats.borrow()["AssertZero"];
                let z = if swap { c.eq(k, w) } else { c.eq(w, k) };
                assert_eq!(c.stats.borrow()["AssertZero"] - before, 2);
                assert_eq!(c.val(z), Fr::from(x == 5));
                c.check().unwrap();
            }
        }
        // The inverse hint is the second input. A wrong one is rejected.
        let c = Circuit::default();
        c.perturb_input.set(Some(1));
        c.eq(c.input(6), c.constant(5));
        assert!(c.check().is_err());
        for flag in [0u32, 1] {
            let pick = |t: u32, f: u32| Fr::from(if flag == 1 { t } else { f });
            let c = Circuit::default();
            let f = c.input(flag);
            let t = c.input(12);
            let seven = c.constant(7);
            assert_eq!(c.val(c.select(f, t, seven)), pick(12, 7));
            assert_eq!(c.val(c.select(f, seven, t)), pick(7, 12));
            assert_eq!(c.val(c.and_not(t, f)), pick(0, 12));
            assert_eq!(
                c.val(c.product(Fr::from(2), f, t, &[(ONE, t)], ONE)),
                pick(37, 13)
            );
            c.implies(f, t, c.constant(12));
            c.check().unwrap();
            c.implies(f, seven, t);
            assert_eq!(c.check().is_ok(), flag == 0);
        }
        let c = Circuit::default();
        let x = c.input(3);
        assert_eq!(c.mul(c.one(), x), x);
        assert_eq!(c.mul(x, c.zero()), c.zero());
    }

    #[test]
    fn empty_sponge_matches_the_suite() {
        let c = Circuit::default();
        assert_eq!(c.val(c.hash(&[])), poseidon2::hash(&[]));
        c.check().unwrap();
    }

    #[test]
    fn wide_linear_combines_repeated_terms_before_emission() {
        let c = Circuit::default();
        let mut words: Vec<_> = (1..=31).map(|i| c.input(i)).collect();
        words.extend([words[0], words[0], words[3]]);
        let sum = c.sum(words);
        assert_eq!(c.val(sum), Fr::from(502));
        c.check().unwrap();
        assert_eq!(c.stats.borrow()["AssertZero"], 1);
    }

    #[test]
    fn arithmetic_fails_for_an_incorrect_product() {
        let c = Circuit::default();
        let x = c.input(3);
        let y = c.input(4);
        c.assert_zero(Some((ONE, x, y)), &[(ONE, x), (-ONE, x)], -Fr::from(12));
        c.check().unwrap();
        c.assert_zero(Some((ONE, x, y)), &[], -Fr::from(13));
        assert!(c.check().is_err());
    }

    #[test]
    fn range_order_and_canonical_limbs_cover_the_field_boundary() {
        let c = Circuit::default();
        let x = c.input(-ONE);
        let y = c.input(pow2(128));
        c.fix(c.field_lt(y, x), 1);
        c.fix(c.field_lt(x, x), 0);
        c.check().unwrap();
        c.range(y, 128);
        assert!(c.check().is_err());
    }

    #[test]
    #[should_panic(expected = "a ROM must have at least one entry")]
    fn empty_rom_is_rejected_at_construction() {
        Circuit::default().rom(Vec::new());
    }

    #[test]
    fn read_emits_exact_index_bounds_independent_of_the_witness() {
        for (len, ranges, identities) in [(1u32, 0, 1), (2, 1, 0), (3, 2, 1), (5, 2, 1)] {
            let read = |index: Fr| {
                let c = Circuit::default();
                let rom = c.rom((0..len).map(|i| c.input(11 + i)).collect());
                let value = c.read(&rom, c.input(index));
                (c, value)
            };
            let (first, value) = read(ZERO);
            first.check().unwrap();
            assert_eq!(first.val(value), Fr::from(11));
            let program = first.bytecode().0;
            let (last, value) = read(Fr::from(len - 1));
            last.check().unwrap();
            assert_eq!(last.val(value), Fr::from(10 + len));
            assert_eq!(last.bytecode().0, program);
            for index in [Fr::from(len), -ONE, pow2(usize::BITS) + ONE] {
                let (bad, _) = read(index);
                assert!(bad.check().is_err(), "len={len}, index={index}");
                assert_eq!(bad.bytecode().0, program);
            }
            // Only read emits arithmetic or range checks in this fixture.
            let ops = first.stats.borrow();
            assert_eq!(ops.get("RANGE").copied().unwrap_or(0), ranges);
            assert_eq!(ops.get("AssertZero").copied().unwrap_or(0), identities);
            assert_eq!(ops["MemoryOp"], 1);
        }
    }
}
