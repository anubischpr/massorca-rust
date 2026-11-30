//! A stand-in `glab` for the provider status tests; it answers from `.git/fake-glab` (see `fake_cli.rs`).

#[path = "fake_cli.rs"]
mod fake_cli;

fn main() {
    fake_cli::run("fake-glab");
}
