//! The rewrite into fifth-power, digit and substituted rows is an exact equivalence:
//! random circuits with each pattern (and near misses of it) accept exactly the
//! assignments the caller's rows accept, and prove and verify in rewritten form.

use std::sync::Arc;

use ark_ff::{Field, One, UniformRand, Zero};
use ark_std::rand::{rngs::StdRng, Rng, SeedableRng};
use sparq_whir::{Circuit, Error, Fr, Key, Params, Rewrite};

type Row = Vec<(Fr, usize)>;

/// A caller circuit under construction together with a satisfying assignment.
struct Builder {
    rng: StdRng,
    num_public: usize,
    z: Vec<Fr>,
    /// Columns random combinations must not use (they would break the patterns).
    reserved: Vec<bool>,
    a: Vec<Row>,
    b: Vec<Row>,
    c: Vec<Row>,
}

fn dot(row: &[(Fr, usize)], z: &[Fr]) -> Fr {
    row.iter().map(|&(k, j)| k * z[j]).sum()
}

fn satisfied(a: &[Row], b: &[Row], c: &[Row], z: &[Fr]) -> bool {
    z[0] == Fr::one() && (0..a.len()).all(|i| dot(&a[i], z) * dot(&b[i], z) == dot(&c[i], z))
}

impl Builder {
    fn new(seed: u64, num_public: usize) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut z = vec![Fr::one()];
        z.extend((0..num_public + 3).map(|_| Fr::rand(&mut rng)));
        let reserved = vec![false; z.len()];
        Self {
            rng,
            num_public,
            z,
            reserved,
            a: Vec::new(),
            b: Vec::new(),
            c: Vec::new(),
        }
    }

    fn coeff(&mut self) -> Fr {
        match self.rng.gen_range(0..3) {
            0 => Fr::one(),
            1 => -Fr::from(self.rng.gen_range(1u64..5)),
            _ => Fr::rand(&mut self.rng),
        }
    }

    fn alloc(&mut self, value: Fr) -> usize {
        self.z.push(value);
        self.reserved.push(false);
        self.z.len() - 1
    }

    fn reserve(&mut self, col: usize) -> usize {
        self.reserved[col] = true;
        col
    }

    fn free_column(&mut self) -> usize {
        loop {
            let col = self.rng.gen_range(0..self.z.len());
            if !self.reserved[col] {
                return col;
            }
        }
    }

    /// A random combination of existing columns (never empty).
    fn combo(&mut self) -> Row {
        let n = self.rng.gen_range(1..4);
        let mut row = Vec::new();
        for _ in 0..n {
            let col = self.free_column();
            let k = self.coeff();
            row.push((k, col));
        }
        row
    }

    fn row(&mut self, a: Row, b: Row, c: Row) {
        self.a.push(a);
        self.b.push(b);
        self.c.push(c);
    }

    /// A generic product row defining a fresh column.
    fn product(&mut self) -> usize {
        let (ra, rb) = (self.combo(), self.combo());
        let k = Fr::from(self.rng.gen_range(1u64..5));
        let v = dot(&ra, &self.z) * dot(&rb, &self.z) * k.inverse().unwrap();
        let out = self.alloc(v);
        self.row(ra, rb, vec![(k, out)]);
        out
    }

    /// `p·(λp) = μ·x2, (k·x2)(k'·x2) = ν·x4, (s·x4)(τp) = c3` with `c3` defining a
    /// fresh `x5`. Returns `(x2, x4, x5)`.
    fn triple(&mut self) -> (usize, usize, usize) {
        let p = self.combo();
        let pv = dot(&p, &self.z);
        let scale = |row: &Row, f: Fr| -> Row { row.iter().map(|&(k, j)| (k * f, j)).collect() };
        let [lambda, mu, k, k2, nu, s, tau] = std::array::from_fn(|_| self.coeff());
        let x2 = self.alloc(lambda * pv * pv * mu.inverse().unwrap());
        let x4v = k * k2 * self.z[x2] * self.z[x2] * nu.inverse().unwrap();
        let x4 = self.alloc(x4v);
        self.reserve(x2);
        self.reserve(x4);
        let other = self.free_column();
        let (gamma, delta) = (self.coeff(), self.coeff());
        let x5 =
            self.alloc((s * x4v * tau * pv - delta * self.z[other]) * gamma.inverse().unwrap());
        let pb = scale(&p, lambda);
        self.row(p.clone(), pb, vec![(mu, x2)]);
        self.row(vec![(k, x2)], vec![(k2, x2)], vec![(nu, x4)]);
        let c3 = vec![(gamma, x5), (delta, other)];
        if self.rng.gen_bool(0.5) {
            self.row(vec![(s, x4)], scale(&p, tau), c3);
        } else {
            self.row(scale(&p, tau), vec![(s, x4)], c3);
        }
        (x2, x4, x5)
    }

    /// A boolean column with one of several equivalent `b(b − 1) = 0` rows.
    fn boolean(&mut self) -> usize {
        let bit = Fr::from(self.rng.gen_range(0u64..2));
        let b = self.alloc(bit);
        self.reserve(b);
        let (k, k2) = (self.coeff(), self.coeff());
        match self.rng.gen_range(0..3) {
            0 => self.row(vec![(k, b)], vec![(k2, b), (-k2, 0)], vec![]),
            1 => self.row(vec![(k, b)], vec![(k2, b)], vec![(k * k2, b)]),
            _ => self.row(vec![(k, 0), (-k, b)], vec![(k2, b)], vec![]),
        }
        b
    }

    /// Use `c·(lo + ratio·hi)` in `uses` product rows.
    fn use_pair(&mut self, lo: usize, hi: usize, ratio: Fr, uses: usize) {
        for _ in 0..uses {
            let c = self.coeff();
            let mut ra = self.combo();
            ra.retain(|&(_, j)| j != lo && j != hi);
            ra.push((c, lo));
            ra.push((c * ratio, hi));
            let rb = self.combo();
            if rb.iter().any(|&(_, j)| j == lo || j == hi) {
                continue;
            }
            let v = dot(&ra, &self.z) * dot(&rb, &self.z);
            let out = self.alloc(v);
            self.row(ra, rb, vec![(Fr::one(), out)]);
        }
    }

    /// `k·L = v`: a linear row defining `v`.
    fn linear(&mut self) -> usize {
        let l = self.combo();
        let k = self.coeff();
        let v = self.alloc(k * dot(&l, &self.z));
        self.row(vec![(k, 0)], l, vec![(Fr::one(), v)]);
        v
    }

    fn circuit(&self, rewrite: Rewrite) -> Circuit {
        Circuit::from_rows_with(
            &self.a,
            &self.b,
            &self.c,
            self.z.len(),
            self.num_public,
            rewrite,
        )
        .unwrap()
    }

    fn check(&self) -> bool {
        satisfied(&self.a, &self.b, &self.c, &self.z)
    }
}

const ALL: Rewrite = Rewrite::Fixed {
    triples: true,
    linear: true,
    digits: true,
};

/// `is_satisfied` agrees with the caller's rows on `z` and on many perturbations,
/// including ones that keep every committed value unchanged.
fn assert_equivalent(builder: &Builder, circuit: &Circuit, rng: &mut StdRng) {
    let (a, b, c, z) = (&builder.a, &builder.b, &builder.c, &builder.z);
    assert!(satisfied(a, b, c, z));
    assert!(circuit.is_satisfied(z));
    for j in 1..z.len() {
        let mut bad = z.clone();
        bad[j] += Fr::rand(rng);
        assert_eq!(
            circuit.is_satisfied(&bad),
            satisfied(a, b, c, &bad),
            "column {j}"
        );
        // Small shifts keep booleans near their range and hit digit near misses.
        for shift in [1u64, 2] {
            let mut bad = z.clone();
            bad[j] += Fr::from(shift);
            assert_eq!(
                circuit.is_satisfied(&bad),
                satisfied(a, b, c, &bad),
                "column {j} + {shift}"
            );
        }
    }
    // Two columns at once: (lo + 2, hi − 1) keeps lo + 2·hi.
    for lo in 1..z.len() {
        for hi in [lo + 1, lo + 2] {
            if hi < z.len() {
                let mut bad = z.clone();
                bad[lo] += Fr::from(2u64);
                bad[hi] -= Fr::one();
                assert_eq!(
                    circuit.is_satisfied(&bad),
                    satisfied(a, b, c, &bad),
                    "pair {lo} {hi}"
                );
            }
        }
    }
}

fn prove_and_verify(builder: &Builder, circuit: Circuit) -> (Key, Vec<u8>) {
    let key = Key::new(Arc::new(circuit), Params::default()).unwrap();
    let public = &builder.z[1..=builder.num_public];
    let proof = key.prove(&builder.z, b"rewrite").unwrap();
    assert_eq!(proof.len(), key.proof_bytes());
    key.verify(public, b"rewrite", &proof).unwrap();
    (key, proof)
}

#[test]
fn fifth_powers_are_equivalent() {
    for seed in 0..6 {
        let mut builder = Builder::new(seed, 1 + seed as usize % 3);
        let mut rng = StdRng::seed_from_u64(100 + seed);
        let mut triples = 0;
        for _ in 0..30 {
            match rng.gen_range(0..3) {
                0 => {
                    builder.triple();
                    triples += 1;
                }
                _ => {
                    builder.product();
                }
            }
        }
        assert!(builder.check());
        let circuit = builder.circuit(ALL);
        assert_eq!(circuit.rewritten().fifth_powers, triples, "seed {seed}");
        assert_eq!(
            circuit.rewritten().variables,
            builder.z.len() - 2 * triples - circuit.rewritten().linear
        );
        assert_equivalent(&builder, &circuit, &mut rng);
        prove_and_verify(&builder, circuit);
    }
}

#[test]
fn fifth_power_near_misses_are_left_alone() {
    let mut rng = StdRng::seed_from_u64(7);
    // x2 used elsewhere, x4 used elsewhere, x4 used in C elsewhere.
    for case in 0..3 {
        let mut builder = Builder::new(20 + case, 1);
        let (x2, x4, _) = builder.triple();
        let extra = if case == 0 { x2 } else { x4 };
        let out = builder.alloc(builder.z[extra]);
        let one = |c: usize| vec![(Fr::one(), c)];
        if case == 2 {
            builder.row(one(out), one(0), one(extra));
        } else {
            builder.row(one(extra), one(0), one(out));
        }
        builder.product();
        assert!(builder.check());
        let circuit = builder.circuit(ALL);
        assert_eq!(circuit.rewritten().fifth_powers, 0, "case {case}");
        assert_equivalent(&builder, &circuit, &mut rng);
    }
    // x2 public: make the public column the triple's x2.
    let mut builder = Builder::new(30, 1);
    let p = vec![(Fr::from(3u64), 2), (Fr::one(), 0)];
    let pv = dot(&p, &builder.z);
    builder.z[1] = pv * pv;
    let x4 = builder.alloc(builder.z[1] * builder.z[1]);
    let x5 = builder.alloc(builder.z[x4] * pv);
    builder.row(p.clone(), p.clone(), vec![(Fr::one(), 1)]);
    builder.row(
        vec![(Fr::one(), 1)],
        vec![(Fr::one(), 1)],
        vec![(Fr::one(), x4)],
    );
    builder.row(vec![(Fr::one(), x4)], p, vec![(Fr::one(), x5)]);
    assert!(builder.check());
    let circuit = builder.circuit(ALL);
    assert_eq!(circuit.rewritten().fifth_powers, 0);
    assert_equivalent(&builder, &circuit, &mut rng);
    // Not proportional: B is not a multiple of A in the first row.
    let mut builder = Builder::new(31, 1);
    let (pa, pb) = (vec![(Fr::one(), 2)], vec![(Fr::one(), 3)]);
    let x2 = builder.alloc(builder.z[2] * builder.z[3]);
    let x4 = builder.alloc(builder.z[x2] * builder.z[x2]);
    let x5 = builder.alloc(builder.z[x4] * builder.z[2]);
    builder.row(pa.clone(), pb, vec![(Fr::one(), x2)]);
    builder.row(
        vec![(Fr::one(), x2)],
        vec![(Fr::one(), x2)],
        vec![(Fr::one(), x4)],
    );
    builder.row(vec![(Fr::one(), x4)], pa, vec![(Fr::one(), x5)]);
    let circuit = builder.circuit(ALL);
    assert_eq!(circuit.rewritten().fifth_powers, 0);
    assert_equivalent(&builder, &circuit, &mut rng);
}

#[test]
fn digits_are_equivalent() {
    for seed in 0..6 {
        let mut builder = Builder::new(40 + seed, 1);
        let mut rng = StdRng::seed_from_u64(140 + seed);
        let mut pairs = 0;
        for _ in 0..12 {
            builder.product();
            let (lo, hi) = (builder.boolean(), builder.boolean());
            match rng.gen_range(0..4) {
                // A proper digit, used once or twice.
                0 | 1 => {
                    builder.use_pair(lo, hi, Fr::from(2u64), rng.gen_range(1..3));
                    pairs += 1;
                }
                // Near miss: wrong ratio.
                2 => builder.use_pair(lo, hi, Fr::from(3u64), 1),
                // Near miss: the high bit is also used alone.
                _ => {
                    builder.use_pair(lo, hi, Fr::from(2u64), 1);
                    let out = builder.alloc(builder.z[hi] * builder.z[2]);
                    builder.row(
                        vec![(Fr::one(), hi)],
                        vec![(Fr::one(), 2)],
                        vec![(Fr::one(), out)],
                    );
                }
            }
        }
        // A triple so that the digit rows share the degree-6 sumcheck with D.
        if seed % 2 == 0 {
            builder.triple();
        }
        assert!(builder.check());
        let circuit = builder.circuit(Rewrite::Fixed {
            triples: true,
            linear: false,
            digits: true,
        });
        assert!(circuit.rewritten().digits >= pairs, "seed {seed}");
        assert_equivalent(&builder, &circuit, &mut rng);
        prove_and_verify(&builder, circuit);
    }
}

#[test]
fn linear_substitution_is_equivalent() {
    for seed in 0..4 {
        let mut builder = Builder::new(60 + seed, 2);
        let mut rng = StdRng::seed_from_u64(160 + seed);
        for _ in 0..20 {
            if rng.gen_bool(0.5) {
                builder.linear();
            } else {
                builder.product();
            }
        }
        builder.triple();
        assert!(builder.check());
        let circuit = builder.circuit(ALL);
        assert!(circuit.rewritten().linear > 0, "seed {seed}");
        assert_equivalent(&builder, &circuit, &mut rng);
        prove_and_verify(&builder, circuit);
    }
}

#[test]
fn prover_refuses_wrong_eliminated_values() {
    let mut builder = Builder::new(80, 1);
    let (x2, x4, _) = builder.triple();
    builder.product();
    let (lo, hi) = (builder.boolean(), builder.boolean());
    builder.use_pair(lo, hi, Fr::from(2u64), 1);
    let v = builder.linear();
    builder.product();
    assert!(builder.check());
    let circuit = builder.circuit(ALL);
    let r = circuit.rewritten();
    assert_eq!((r.fifth_powers, r.digits), (1, 1));
    let key = Key::new(Arc::new(circuit), Params::default()).unwrap();
    key.prove(&builder.z, b"").unwrap();
    // x2 and x4 are not committed; the digit only commits lo + 2·hi; v may be
    // substituted away. Each wrong value is still refused.
    let mut cases: Vec<Vec<Fr>> = Vec::new();
    for col in [x2, x4, lo, hi, v] {
        let mut bad = builder.z.clone();
        bad[col] += Fr::one();
        cases.push(bad);
    }
    let mut same_digit = builder.z.clone();
    same_digit[lo] += Fr::from(2u64);
    same_digit[hi] -= Fr::one();
    cases.push(same_digit);
    for bad in cases {
        assert!(!satisfied(&builder.a, &builder.b, &builder.c, &bad));
        assert_eq!(key.prove(&bad, b""), Err(Error::Unsatisfied));
    }
}

#[test]
fn rewritten_proofs_reject_tampering_and_keep_their_length() {
    let mut builder = Builder::new(90, 2);
    for _ in 0..8 {
        builder.triple();
        builder.product();
        let (lo, hi) = (builder.boolean(), builder.boolean());
        builder.use_pair(lo, hi, Fr::from(2u64), 1);
    }
    let circuit = builder.circuit(ALL);
    assert!(circuit.rewritten().fifth_powers > 0 && circuit.rewritten().digits > 0);
    let (key, proof) = prove_and_verify(&builder, circuit);
    let public = builder.z[1..=2].to_vec();
    for _ in 0..3 {
        assert_eq!(
            key.prove(&builder.z, b"rewrite").unwrap().len(),
            key.proof_bytes()
        );
    }
    let mut changed = public.clone();
    changed[1] += Fr::one();
    assert_eq!(
        key.verify(&changed, b"rewrite", &proof),
        Err(Error::Rejected)
    );
    let mut rng = StdRng::seed_from_u64(91);
    let narg_len = u32::from_be_bytes(proof[..4].try_into().unwrap()) as usize;
    let mut positions: Vec<usize> = (0..48).map(|_| rng.gen_range(4..4 + narg_len)).collect();
    positions.extend([4, 4 + narg_len - 1]);
    for pos in positions {
        let mut flipped = proof.clone();
        flipped[pos] ^= 1 << rng.gen_range(0..8);
        assert!(
            key.verify(&public, b"rewrite", &flipped).is_err(),
            "flip at {pos}"
        );
    }
    // A proof for the same rows under another rewrite does not verify.
    let plain = Key::new(
        Arc::new(builder.circuit(Rewrite::Fixed {
            triples: false,
            linear: false,
            digits: false,
        })),
        Params::default(),
    )
    .unwrap();
    assert_ne!(plain.digest(), key.digest());
    assert!(plain.verify(&public, b"rewrite", &proof).is_err());
}

#[test]
fn auto_rewrite_only_when_the_domain_shrinks() {
    // A small circuit fits the minimum domain either way: left unchanged.
    let mut builder = Builder::new(95, 1);
    for _ in 0..20 {
        builder.triple();
    }
    let circuit = builder.circuit(Rewrite::Auto);
    assert_eq!(circuit.rewritten().fifth_powers, 0);
    assert_eq!(circuit.rewritten().variables, builder.z.len());
    // Enough triples to cross the minimum domain: rewritten.
    let mut builder = Builder::new(96, 1);
    while builder.z.len() < (1 << 14) + 2000 {
        builder.triple();
    }
    let circuit = builder.circuit(Rewrite::Auto);
    assert!(circuit.rewritten().fifth_powers > 0);
    assert!(circuit.rewritten().variables < 1 << 14);
    let mut rng = StdRng::seed_from_u64(97);
    for _ in 0..20 {
        let mut bad = builder.z.clone();
        let j = rng.gen_range(1..bad.len());
        bad[j] += Fr::one();
        assert_eq!(
            circuit.is_satisfied(&bad),
            satisfied(&builder.a, &builder.b, &builder.c, &bad)
        );
    }
    prove_and_verify(&builder, circuit);
    // Linear rows alone crossing the minimum domain: substituted away.
    let mut builder = Builder::new(98, 1);
    while builder.z.len() < (1 << 14) + 2000 {
        builder.linear();
    }
    let circuit = builder.circuit(Rewrite::Auto);
    assert!(circuit.rewritten().linear > 0);
    assert_eq!(circuit.rewritten().fifth_powers, 0);
    assert!(circuit.rewritten().variables < 1 << 14);
    assert!(circuit.is_satisfied(&builder.z));
    for _ in 0..20 {
        let mut bad = builder.z.clone();
        let j = rng.gen_range(1..bad.len());
        bad[j] += Fr::one();
        assert_eq!(
            circuit.is_satisfied(&bad),
            satisfied(&builder.a, &builder.b, &builder.c, &bad)
        );
    }
    prove_and_verify(&builder, circuit);
    // Zero rows of every kind are fine.
    let empty = Circuit::from_rows(&[], &[], &[], 2, 1).unwrap();
    assert!(empty.is_satisfied(&[Fr::one(), Fr::zero()]));
}
