//! TODO: owned by its build-order milestone.

use crate::{Refusal, Reply};

pub fn run(_args: &[String]) -> Result<Reply, Refusal> {
    Err(Refusal::new("claim is not implemented yet"))
}
