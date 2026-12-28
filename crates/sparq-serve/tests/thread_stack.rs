//! The writer and the scheduler's workers have more stack than std's default of 2 MiB, since
//! reading and evaluating a request recurses once per level of it. A thread without it would
//! overflow here and abort the test process.

use std::hint::black_box;
use std::sync::Arc;

use sparq_core::Graph;
use sparq_serve::{
    Generation, GenerationRing, GraphApplier, PodId, Scheduler, SchedulerConfig, Writer,
    WriterConfig,
};

const ENOUGH: usize = 4 << 20;

/// Calls itself until its frames reach 4 MiB below `top`, and returns how far they got.
#[inline(never)]
fn recurse(top: usize) -> usize {
    let frame = black_box([0u8; 4 << 10]);
    let used = top.abs_diff(frame.as_ptr() as usize);
    let deepest = if used < ENOUGH { recurse(top) } else { used };
    deepest + usize::from(black_box(&frame)[0])
}

/// The stack that `recurse` uses, measured from here.
fn use_stack() -> usize {
    let top = 0u8;
    recurse(std::ptr::from_ref(black_box(&top)) as usize)
}

#[test]
fn scheduler_workers_have_stack_to_spare() {
    let scheduler = Scheduler::new(SchedulerConfig::default());
    let work = scheduler.submit(1, use_stack);
    assert!(work.wait().expect("completed") >= ENOUGH);
}

#[test]
fn the_writer_has_stack_to_spare() {
    let ring = Arc::new(GenerationRing::new(Graph::load_str("", "turtle").unwrap()));
    let writer = Writer::spawn_with_commit_hook(
        ring,
        GraphApplier::new(),
        WriterConfig::default(),
        |_: &Generation<Graph>, _: &Generation<Graph>| {
            assert!(use_stack() >= ENOUGH);
        },
    );
    let update = "INSERT DATA { <http://ex/s> <http://ex/p> 1 }".to_owned();
    writer
        .submit(update, [PodId::from("http://ex/s")])
        .expect("committed");
}
