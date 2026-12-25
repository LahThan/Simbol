//! Task manager: a light sampler (only runs while the panel is open) and the
//! panel. Windows' own Task Manager is untouched.

pub mod calc;
pub mod endtask;
pub mod panel;
pub mod sampler;
pub(crate) mod sys;
