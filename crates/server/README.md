# massorca-server

## Adding a feature

1. Put the feature in `src/features/<feature>.rs` (or `src/features/<feature>/mod.rs`); its `register` registers its capabilities and methods.
2. Declare its command descriptors in `src/features/<feature>/commands.rs` as `pub(crate) fn descriptors()`, and add `pub(super) mod commands;` to the feature module.
3. Add `mod <feature>;` and one row, `(<feature>::register, <feature>::commands::descriptors)`, to `FEATURES` in `src/features/mod.rs`.
4. List the capabilities it offers, one per line, in `tests/service/expected_capabilities/<feature>.txt`.

There is no shared command table or capability list to append to. Startup refuses a command id declared twice and names it; `cargo test -p massorca-server --lib` fails when a core method has no descriptor or a descriptor runs no core method.
