//! `massorca` as an agent run calls it, end to end (decision 0191): a run's commands carry its own identity, and what it
//! creates stays inside its project. Every test runs the real CLI and service on a temporary home with the fake agent, and
//! reads a run's session and token from the run's own terminal screen, as the run would see them. Nothing reaches a vendor
//! CLI, a login or the network. Each module names the cases of the scope it proves.

mod harness;

#[path = "run_scope_live/support.rs"]
mod support;

#[path = "run_scope_live/agents.rs"]
mod agents;

#[path = "run_scope_live/teams.rs"]
mod teams;

#[path = "run_scope_live/automations.rs"]
mod automations;

#[path = "run_scope_live/orchestration.rs"]
mod orchestration;

#[path = "run_scope_live/mentions.rs"]
mod mentions;
