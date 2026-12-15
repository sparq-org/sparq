use crate::{
    r1cs::*,
    statement::{Statement, BASES, DATASET, STATEMENT},
};
use ark_bn254::Fr;
use ark_ec::PrimeGroup;
use ark_ed_on_bn254::{EdwardsAffine, EdwardsProjective, Fr as Scalar};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::{ConstraintSynthesizer, Result};
use sparq_merkle_suite::columns::{CAPACITY, COLUMN, MESSAGE};

#[derive(Clone)]
pub struct Relation {
    pub statement: Statement,
    pub second: bool,
    pub salt: [Fr; 2],
    pub header: [Fr; 2],
    pub count: usize,
    pub dates: [u32; CAPACITY],
    pub nonce: EdwardsAffine,
    pub response: Scalar,
    pub blinder: Scalar,
}

impl Relation {
    pub fn template() -> Self {
        Self {
            statement: Statement::default(),
            second: false,
            salt: Default::default(),
            header: Default::default(),
            count: 0,
            dates: [0; CAPACITY],
            nonce: Default::default(),
            response: Default::default(),
            blinder: Default::default(),
        }
    }

    fn scan(&self, cs: Cs, cutoff: &Wire) -> Result<(Wire, Wire, Bit)> {
        let mut count = constant(0);
        let mut prev = Bit::TRUE;
        let mut any = Bit::FALSE;
        let mut packed = vec![constant(COLUMN)];
        let mut word = constant(0);
        for (i, &code) in self.dates.iter().enumerate() {
            let live = Bit::new_witness(cs.clone(), || Ok(i < self.count))?;
            live.conditional_enforce_equal(&Bit::FALSE, &!prev)?;
            if i == 0 {
                live.enforce_equal(&Bit::TRUE)?
            }
            count += Wire::from(live.clone());
            let (date, hit) = date(cs.clone(), code, &live, cutoff)?;
            prev = live;
            any |= hit;
            word = word * Fr::from(1u64 << 32) + date;
            if i % 7 == 6 {
                packed.push(word);
                word = constant(0);
            }
        }
        for _ in CAPACITY % 7..7 {
            word *= Fr::from(1u64 << 32)
        }
        packed.push(word);
        Ok((count, sponge(&packed), any))
    }
}

impl ConstraintSynthesizer<Fr> for Relation {
    fn generate_constraints(self, cs: Cs) -> Result<()> {
        let x = &self.statement;
        let input = Wire::new_input(cs.clone(), || Ok(x.public()))?;
        let private = |v: Fr| Wire::new_witness(cs.clone(), || Ok(v));
        let mut words = vec![constant(STATEMENT)];
        for v in x.context.into_iter().chain(x.keys.into_iter().flatten()) {
            words.push(private(v)?)
        }
        let second = Bit::new_witness(cs.clone(), || Ok(self.second))?;
        let select = |i: usize| second.select(&words[7 + i], &words[3 + i]);
        // Both tuples come from validated public policy, including their points.
        let (id1, id2) = (select(0)?, select(1)?);
        let key = Point::new(select(2)?, select(3)?);
        let cutoff = private(x.cutoff.into())?;
        let (count, column, answer) = self.scan(cs.clone(), &cutoff)?;
        let message = sponge(&[
            constant(MESSAGE),
            id1,
            id2,
            key.x.clone(),
            key.y.clone(),
            private(self.salt[0])?,
            private(self.salt[1])?,
            private(self.header[0])?,
            private(self.header[1])?,
            count,
            column,
        ]);

        // Full canonical base-field bits act on a prime-order point, so
        // multiplication itself reduces the challenge modulo the group order.
        let r = Point::new_witness(cs.clone(), || Ok(self.nonce))?;
        r.enforce_not_equal(&Point::zero())?;
        let challenge = sponge(&[
            constant(u64::from_be_bytes(*b"ZKSIG_C1")),
            r.x.clone(),
            r.y.clone(),
            key.x.clone(),
            key.y.clone(),
            message.clone(),
        ]);
        let lhs = fixed(
            EdwardsProjective::generator(),
            &scalar(cs.clone(), self.response)?,
        )?;
        lhs.enforce_equal(&(r + key.scalar_mul_le(challenge.to_bits_le()?.iter())?))?;

        let d =
            sponge(&[constant(DATASET), constant(MESSAGE), constant(1), message]).to_bits_le()?;
        let k = fixed(BASES[0], &scalar(cs, self.blinder)?)?
            + fixed(BASES[1], &d[128..])?
            + fixed(BASES[2], &d[..128])?;
        words.extend([cutoff, Wire::from(answer), k.x, k.y]);
        sponge(&words).enforce_equal(&input)
    }
}
