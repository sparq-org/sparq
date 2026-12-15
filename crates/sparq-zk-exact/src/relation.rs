use crate::{
    r1cs::*,
    statement::{Statement, BASES, DATASET, STATEMENT},
};
use ark_bn254::Fr;
use ark_ec::PrimeGroup;
use ark_ed_on_bn254::{EdwardsAffine, EdwardsProjective, Fr as Scalar};
use ark_r1cs_std::prelude::*;
use ark_relations::gr1cs::{ConstraintSynthesizer, Result};
use sparq_merkle_suite::columns::{schema_digest, CAPACITY, COLUMN, LICENCE, MESSAGE, SCHEMA};

#[derive(Clone)]
pub struct Relation {
    pub statement: Statement,
    pub selected: bool,
    pub schema: u64,
    pub e: Fr,
    pub quotient: Fr,
    pub second: bool,
    pub salt: [Fr; 2],
    pub header: [Fr; 2],
    pub count: usize,
    pub dates: [u32; CAPACITY],
    pub issuer: EdwardsAffine,
    pub nonce: EdwardsAffine,
    pub response: Scalar,
    pub blinder: Scalar,
}

impl Relation {
    pub fn template() -> Self {
        Self {
            statement: Statement::default(),
            selected: false,
            schema: SCHEMA,
            e: Default::default(),
            quotient: Default::default(),
            second: false,
            salt: Default::default(),
            header: Default::default(),
            count: 0,
            dates: [0; CAPACITY],
            issuer: Default::default(),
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
        let mut dates = Vec::with_capacity(CAPACITY);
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
            dates.push(date);
        }
        for block in dates.chunks(7) {
            packed.push(pack(block)?);
        }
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
        // Exactly one live credential slot. There are no distinctness
        // comparisons with inactive slots in this template.
        let selected = Bit::new_witness(cs.clone(), || Ok(self.selected))?;
        selected.enforce_equal(&Bit::TRUE)?;
        let has_second = Bit::new_witness(cs.clone(), || Ok(x.has_second))?;
        let second = Bit::new_witness(cs.clone(), || Ok(self.second))?;
        second.conditional_enforce_equal(&Bit::FALSE, &!&has_second)?;
        let tuples = &words[3..];
        let select = |i: usize| second.select(&tuples[5 + i], &tuples[i]);
        let (id1, id2) = (select(0)?, select(1)?);
        let schema = private(self.schema.into())?;
        schema.enforce_equal(&constant(SCHEMA))?;
        schema.enforce_equal(&select(4)?)?;
        // Witness allocation checks the curve and prime subgroup. Bind the
        // resulting point back to both coordinates of the selected tuple.
        let key = Point::new_witness(cs.clone(), || Ok(self.issuer))?;
        key.enforce_not_equal(&Point::zero())?;
        key.x.enforce_equal(&select(2)?)?;
        key.y.enforce_equal(&select(3)?)?;
        let cutoff = private(x.cutoff.into())?;
        let (count, column, answer) = self.scan(cs.clone(), &cutoff)?;
        let [hi, lo] = x.schema_digest;
        let digest = [private(hi)?, private(lo)?];
        for (word, expected) in digest.iter().zip(schema_digest(LICENCE)) {
            word.enforce_equal(&Wire::Constant(expected))?;
        }
        words.extend(digest.iter().cloned());
        let [type_hi, type_lo] = digest;
        let message = sponge(&[
            constant(MESSAGE),
            schema,
            type_hi,
            type_lo,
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

        let r = Point::new_witness(cs.clone(), || Ok(self.nonce))?;
        r.enforce_not_equal(&Point::zero())?;
        let challenge = sponge(&[
            constant(sparq_zk::sig::columns::CHALLENGE),
            r.x.clone(),
            r.y.clone(),
            key.x.clone(),
            key.y.clone(),
            message.clone(),
        ]);
        let e = challenge_scalar(&challenge, &private(self.e)?, &private(self.quotient)?)?;
        let lhs = fixed(
            EdwardsProjective::generator(),
            &scalar(cs.clone(), self.response)?,
        )?;
        lhs.enforce_equal(&(r + key.scalar_mul_le(e.iter())?))?;

        let d = sponge(&[
            constant(DATASET),
            constant(MESSAGE),
            Wire::from(selected),
            message,
        ])
        .to_bits_le()?;
        let k = fixed(BASES[0], &scalar(cs, self.blinder)?)?
            + fixed(BASES[1], &d[128..])?
            + fixed(BASES[2], &d[..128])?;
        words.extend([Wire::from(has_second), cutoff, Wire::from(answer)]);
        words.extend(compressed(&k)?);
        sponge(&words).enforce_equal(&input)
    }
}
