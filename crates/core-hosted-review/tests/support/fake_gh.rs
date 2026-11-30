//! A stand-in `gh` for the hosted review tests; it answers from `.git/fake-gh` (see `fake_cli.rs`).

#[path = "fake_cli.rs"]
mod fake_cli;

fn main() {
    fake_cli::run("fake-gh");
}
