//! The random numbers of the generators.

/// `SplitMix64` (Steele, Lea and Flood 2014).
///
/// It is written out here because the corpora may never change by themselves: the generators
/// of the `rand` crate give other numbers on 32-bit machines, or after an update of the crate.
pub(crate) struct SplitMix64(u64);

impl SplitMix64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number from 0 to `bound - 1`.
    pub(crate) fn below(&mut self, bound: u32) -> u32 {
        // The remainder is smaller than `bound`, so it fits.
        #[allow(clippy::cast_possible_truncation)]
        let below = (self.next() % u64::from(bound)) as u32;
        below
    }

    /// A number from 0 up to, but not including, 1.
    pub(crate) fn fraction(&mut self) -> f64 {
        // 53 bits are what an `f64` holds exactly.
        #[allow(clippy::cast_precision_loss)]
        let bits = (self.next() >> 11) as f64;
        bits / 9_007_199_254_740_992.0
    }

    /// True for this share of the calls.
    pub(crate) fn chance(&mut self, probability: f32) -> bool {
        self.fraction() < f64::from(probability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of the reference implementation, <https://prng.di.unimi.it/splitmix64.c>.
    #[test]
    fn the_numbers_are_those_of_the_reference_implementation() {
        let mut rng = SplitMix64::new(1_234_567);
        let expected: [u64; 5] = [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821,
        ];
        assert_eq!(expected.map(|_| rng.next()), expected);
    }

    #[test]
    fn numbers_stay_in_their_range() {
        let mut rng = SplitMix64::new(0);
        let mut seen = [false; 3];
        for _ in 0..1_000 {
            seen[rng.below(3) as usize] = true;
            assert!((0.0..1.0).contains(&rng.fraction()));
            assert!(rng.chance(1.0) && !rng.chance(0.0));
        }
        assert_eq!(seen, [true; 3]);
        let hits = (0..10_000).filter(|_| rng.chance(0.25)).count();
        assert!((2_300..2_700).contains(&hits), "{hits} of 10,000");
    }
}
