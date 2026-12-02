//! Markdown in an agent's prose: the common subset, parsed into blocks and spans (`parse`, `inline`) and drawn in the
//! chat type scale and palette (`render`).

mod inline;
mod parse;
mod render;
#[cfg(test)]
mod tests;

pub(super) use render::render_markdown;
