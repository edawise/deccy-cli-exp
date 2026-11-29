//! The verbs, one module each. Each `run` is replaced by its owning milestone; dispatch and the
//! envelope in `lib.rs` never change when a body lands.

pub mod claim;
pub mod describe;
pub mod explain;
pub mod hash;
pub mod init;
pub mod link;
pub mod list;
pub mod new;
pub mod rationale;
pub mod remove;
pub mod show;
pub mod status;
pub mod validate;
