//! Markdown in an agent's prose: the common subset, parsed into blocks and spans (`parse`, `inline`) and drawn in the chat type
//! scale and palette (`render`). Each prose row keeps its parsed blocks between frames (`prose_cache`).

mod inline;
mod parse;
mod prose_cache;
mod render;
#[cfg(test)]
mod tests;

pub(super) use prose_cache::ProseCache;
#[cfg(test)]
pub(super) use prose_cache::parses_on_this_thread;
pub(super) use render::render_prose;
