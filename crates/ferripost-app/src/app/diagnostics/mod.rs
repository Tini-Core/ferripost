//! The benchmark with the user's own mailbox and the file that the user can
//! share (Settings › Help, expert mode). Only names from the code, counts and
//! times, never anything out of a mail.

mod benchmark;
mod dataset;
mod export;
mod zip;

pub(super) use benchmark::run as run_benchmark;
pub(super) use export::{Measured, archive};
