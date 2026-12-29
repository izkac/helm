//! Long-running soak tests, kept out of the regular `integration` binary.
//!
//! Run only when asked: `cargo test -p quickthorn-cli --test soak`. New `soak_*.rs` files must
//! be added as `mod <name>;` below.

mod soak_copy_layer_timing;
mod soak_copy_tree;
mod soak_harness;
mod soak_nav_leak;
mod soak_remote_transfer;
mod soak_watch_storm;
mod soak_workflow;
