//! Markdown in an agent's prose: the common subset, parsed into blocks and spans (`parse`, `inline`) and drawn in the chat type
//! scale and palette (`render`). Each prose row keeps its parsed blocks between frames (`prose_cache`).

#[cfg(test)]
mod inline;
#[cfg(test)]
mod parse;
#[cfg(test)]
mod prose_cache;
#[cfg(test)]
mod render;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use prose_cache::{note_parse, parses_on_this_thread};
