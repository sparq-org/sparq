// Fixture-only Rust source for the paper-evidence verifier self-test. NOT compiled.
// The stale prose value of FIRST_FLOOR is 77.
pub const FIRST_FLOOR: usize = 98;
pub const SECOND_FLOOR: usize = 5;
pub const RATIO: f32 = 0.5f32;
pub const DERIVED: usize = FIRST_FLOOR + 1;

mod a { pub const TWICE: usize = 1; }
mod b { pub const TWICE: usize = 2; }

pub enum Kind {
    /// One, or two, or three.
    Scan { k: u32, n: u32 },
    #[cfg(feature = "x, y")]
    Path {
        #[serde(with = "one, two")]
        d: u32,
    },
    Pair(u32, u32),
    // Retired,
    Unit, /* Gone, /* nested, */ Gone2, */
}

#[test]
fn recall_gate() {
    const N: usize = 20_000;
    // recall >= 0.80 was the old gate
    let label = "recall >= 0.70 {";
    let quote = '"';
    assert!(recall >= 0.90_f64, "{label}{quote}");
}

#[test]
fn two_gates() {
    assert!(low >= 3);
    assert!(low >= 4);
}

#[test]
fn repeated_gate() {
    assert!(boundary >= 3);
    assert!(boundary >= 3);
}

/// Not a test, although this comment says #[test].
fn helper() {
    assert!(true);
}

#[test]
#[ignore = "needs a toolchain"]
fn parked() {
    assert!(true);
}

#[test]
#[cfg(unix)]
fn hollow() {
    // assert!(false)
}

#[test]
fn named_gates() {
    assert!(other_recall >= 0.6);
}

#[test]
fn field_gate() {
    assert!(baseline.recall >= 0.4);
}

#[test]
fn slack_after() {
    assert!(recall >= 0.90 - 0.5);
}

#[test]
fn slack_before() {
    assert!(0.5 + recall >= 0.90);
}

#[test]
fn slack_method() {
    assert!(recall >= 0.90.min(tuned));
}

#[test]
fn plain_operators() {
    assert!(*recall >= 0.90 && low >= 3);
}

#[test]
fn seeds() {
    for seed in 0..50 {
        assert!(holds(seed));
    }
}

#[test]
#[cfg_attr(not(feature = "x"), ignore)]
fn parked_by_feature() {
    assert!(true);
}
