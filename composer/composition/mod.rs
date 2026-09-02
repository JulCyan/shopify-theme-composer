//! Theme composition 的本地、不可变输入边界。

pub mod manifest;
pub mod materialize;
#[allow(
    dead_code,
    reason = "Task 1C2 will consume the staged pure patch evaluator"
)]
pub(crate) mod patch_evaluator;
pub(crate) mod patch_registry;
pub mod plan;
pub(crate) mod review_evidence;
pub mod tree;
