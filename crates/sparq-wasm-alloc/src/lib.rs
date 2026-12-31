//! The global allocator of sparq's WebAssembly bundles.
//!
//! The standard allocator asks the host for as little memory as a request needs, 64 KiB at a
//! time. V8 in Node counts every growth as pressure on its own heap and answers many of them with
//! a full garbage collection, so a query with a large result spent nearly all its time there.
//! This allocator is the standard one, except that each growth takes a quarter of the present
//! memory more. Pages that nobody writes to cost no physical memory.
//!
//! A bundle uses it by linking the crate:
//!
//! ```ignore
//! #[cfg(target_arch = "wasm32")]
//! extern crate sparq_wasm_alloc;
//! ```
#![deny(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

/// Bytes of a page of WebAssembly memory.
const PAGE: usize = 64 * 1024;
const MIN_STEP: usize = 1 << 20;
const MAX_STEP: usize = 64 << 20;

/// The bytes to ask for in advance when the memory has grown to `pages`.
pub fn step(pages: usize) -> usize {
    (pages.saturating_mul(PAGE) / 4).clamp(MIN_STEP, MAX_STEP)
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
mod global {
    use core::arch::wasm32::memory_size;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    /// Pages at the last look. 0 before the first allocation.
    static PAGES: AtomicUsize = AtomicUsize::new(0);

    struct Stepped;

    #[global_allocator]
    static GLOBAL: Stepped = Stepped;

    #[inline]
    fn grown() {
        let pages = memory_size::<0>();
        if pages != PAGES.load(Relaxed) {
            reserve(pages);
        }
    }

    /// Takes the next step at once and frees it, so that the allocator serves later requests
    /// from it.
    #[cold]
    #[inline(never)]
    fn reserve(pages: usize) {
        if PAGES.load(Relaxed) != 0 {
            if let Ok(layout) = Layout::from_size_align(super::step(pages), 8) {
                // SAFETY: the size of `layout` is not zero, and the block goes back with the
                // same layout before anything else sees it. If the host refuses, the pointer is
                // null, and nothing happens.
                unsafe {
                    let block = System.alloc(layout);
                    if !block.is_null() {
                        System.dealloc(block, layout);
                    }
                }
            }
        }
        PAGES.store(memory_size::<0>(), Relaxed);
    }

    // SAFETY: every method hands its arguments unchanged to `System` and returns what `System`
    // returned, so `System` keeps the contract. `grown` only allocates and frees a block of its
    // own. `alloc_zeroed` is the default, which clears the block of `alloc`.
    unsafe impl GlobalAlloc for Stepped {
        #[inline]
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let block = System.alloc(layout);
            grown();
            block
        }

        #[inline]
        unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            let block = System.realloc(block, layout, size);
            grown();
            block
        }

        #[inline]
        unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
            System.dealloc(block, layout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_is_a_quarter_of_the_memory_within_limits() {
        assert_eq!(step(0), MIN_STEP);
        assert_eq!(step(64), MIN_STEP);
        assert_eq!(step(65), 65 * PAGE / 4);
        assert_eq!(step(4096), MAX_STEP);
        assert_eq!(step(usize::MAX), MAX_STEP);
    }

    #[test]
    fn four_gibibytes_take_few_steps() {
        let (mut pages, mut steps) = (1, 0);
        while pages < 65_536 {
            pages += step(pages) / PAGE + 1;
            steps += 1;
        }
        assert!(steps < 100, "{steps}");
    }
}
