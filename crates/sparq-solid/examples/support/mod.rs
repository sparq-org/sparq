//! Timing helpers shared by the `update_bench` and `acl_write_bench` examples, each of which
//! includes this file with `#[path = "support/mod.rs"] mod support;` (examples are separate
//! binary crates).

use std::time::Instant;

/// Print the median and spread of `ms`, one line per `label`.
pub fn report(label: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    let q = |p: f64| ms[((ms.len() - 1) as f64 * p).round() as usize];
    println!(
        "{label:44} n={:5}  median {:9.4} ms  p10 {:9.4}  p90 {:9.4}",
        ms.len(),
        q(0.5),
        q(0.1),
        q(0.9)
    );
}

/// Wall-clock milliseconds `f` takes.
pub fn time(f: impl FnOnce()) -> f64 {
    let t = Instant::now();
    f();
    t.elapsed().as_secs_f64() * 1e3
}
