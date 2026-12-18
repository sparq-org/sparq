# Private verification note

The unchanged CLI contract test `reason_output_inside_a_store_exits_2` failed with `--no-default-features`. Both parents conditioned the reserved-output check on the CLI's `mmap` feature, although the CLI's core dependency enables the store API unconditionally. The test observed a successful write to its disposable store fixture instead of the documented refusal.

I removed that condition from the existing shared output check and its unit test. Both the contract test and `reserved_output_refusal_leaves_the_store_untouched` now pass with defaults disabled. The test used only the suite's temporary files. No user store was involved.
