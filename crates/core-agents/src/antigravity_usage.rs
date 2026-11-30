//! Antigravity's usage, read from the `agy` CLI.
//!
//! Why the CLI: agy holds its Google credential in the OS keyring and mints its own access token, so the quota endpoint
//! cannot be called from outside agy. Print mode answers `/usage` as a command, with no conversation and no quota spent
//! (verified on agy 1.2.11). Older builds send `/usage` to the model as a prompt, which is a billed turn, so the read
//! checks a version floor first and latches a version that billed a turn.

pub mod failure;
pub mod reading;
pub mod version;
