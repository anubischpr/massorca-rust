//! Markdown in an agent's prose: the common subset, parsed into spans (`inline`) and drawn in the chat type scale and
//! palette (`render`).

mod inline;
mod render;
#[cfg(test)]
mod tests;

pub(super) use render::render_markdown;
