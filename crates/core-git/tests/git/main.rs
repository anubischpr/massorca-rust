//! Integration tests against real git repositories in temporary directories.

mod availability;
mod base;
mod branches;
mod clone;
mod commit;
mod config;
mod diff;
mod discovery;
mod file_content;
mod file_content_paths;
mod fixture;
mod index;
mod log;
mod merge;
mod rebase;
mod refs;
mod remote;
mod remote_identity;
mod repository;
mod repository_init;
mod status;
mod submodule_diff;
mod untrusted;
mod worktree_failures;
mod worktrees;
