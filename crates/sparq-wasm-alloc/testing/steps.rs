// The test of a bundle that uses the allocator. A bundle includes this file in its own wasm
// tests, because only there it shows whether the bundle links the crate.

use core::arch::wasm32::memory_size;
use wasm_bindgen_test::*;

/// Fifty megabytes of small blocks are 800 pages, and the standard allocator asks for each.
#[wasm_bindgen_test]
fn memory_grows_in_large_steps() {
    let (mut pages, mut steps) = (memory_size::<0>(), 0);
    let mut held = Vec::new();
    for _ in 0..200_000 {
        held.push(Box::new([1_u8; 256]));
        if memory_size::<0>() != pages {
            (pages, steps) = (memory_size::<0>(), steps + 1);
        }
    }
    assert_eq!(
        held.iter()
            .map(|block| usize::from(block[255]))
            .sum::<usize>(),
        200_000
    );
    assert!(steps < 40, "{steps}");
}
