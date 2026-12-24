//! Timing and refusal helpers shared by the `measure_answers` and
//! `measure_routing` drivers.

use sparq_zk_answers::Rejection;
use std::time::Instant;

/// Prefix of every result line, for grepping a serial console.
pub const RESULT_MARKER: &str = "SPARQ-BENCH-RESULT ";

pub fn median_iqr(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (at(0.5), at(0.25), at(0.75))
}

pub fn stats(samples: Vec<f64>) -> serde_json::Value {
    let (median, q1, q3) = median_iqr(samples);
    serde_json::json!({"median": median, "q1": q1, "q3": q3})
}

/// Median and quartiles of `f` in milliseconds. Each repetition's input is
/// made by `input` and its output dropped outside the timed region.
pub fn time<I, T>(
    reps: usize,
    mut input: impl FnMut() -> I,
    mut f: impl FnMut(I) -> T,
) -> serde_json::Value {
    let mut samples = Vec::with_capacity(reps);
    for _ in 0..reps {
        let x = input();
        let start = Instant::now();
        let out = std::hint::black_box(f(std::hint::black_box(x)));
        samples.push(start.elapsed().as_secs_f64() * 1e3);
        drop(out);
    }
    stats(samples)
}

/// Whether `e` is the method declining the query or its answer, as opposed
/// to a fault in the bench data, keys or request, which must not be reported
/// as a refusal.
pub fn is_refusal(e: &Rejection) -> bool {
    use sparq_zkrdf::Error as Z;
    matches!(
        e,
        Rejection::UnsupportedQuery
            | Rejection::RequiresCompleteDataset
            | Rejection::ResultForm
            | Rejection::Capacity
            | Rejection::ZkRdf(
                Z::UnsupportedRdf
                    | Z::UnsupportedQuery
                    | Z::UnsupportedComparison
                    | Z::AbsenceDependent
                    | Z::Aggregate
                    | Z::FalseAsk
                    | Z::ResultNotProvable
                    | Z::NoSolutions
                    | Z::Capacity
            )
    )
}

pub fn arg_or_env(index: usize, var: &str) -> Option<String> {
    std::env::args()
        .nth(index)
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var(var).ok().filter(|s| !s.is_empty()))
}
