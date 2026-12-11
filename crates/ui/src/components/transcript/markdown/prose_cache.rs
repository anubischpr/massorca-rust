//! The parsed blocks of each prose row, kept between frames: a row's text is parsed again only when the text changes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use gpui::SharedString;

use super::parse::{self, Block};

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    /// How many texts this thread has parsed through a cache, so a test can see whether unchanged text was parsed again.
    static PARSES: Cell<usize> = const { Cell::new(0) };
}

/// How many texts this thread has parsed through a [`ProseCache`].
#[cfg(test)]
pub(in crate::components::transcript) fn parses_on_this_thread() -> usize {
    PARSES.with(Cell::get)
}

/// Records one markdown parse on this thread for cache-hit tests.
#[cfg(test)]
pub(in crate::components::transcript) fn note_parse() {
    PARSES.with(|parses| parses.set(parses.get() + 1));
}

/// The text a row's blocks were parsed from, by its length and hash, with the blocks.
struct Parsed {
    len: usize,
    hash: u64,
    blocks: Rc<Vec<Block>>,
}

/// The parsed blocks of each prose row, held by the transcript view between frames.
#[derive(Default)]
pub(in crate::components::transcript) struct ProseCache {
    rows: RefCell<HashMap<SharedString, Parsed>>,
}

impl ProseCache {
    /// The blocks of the row `id` with text `text`. The text is parsed only when it differs from the text the row was last
    /// parsed from.
    pub(super) fn blocks(&self, id: &SharedString, text: &str) -> Rc<Vec<Block>> {
        let (len, hash) = (text.len(), hash_of(text));
        let mut rows = self.rows.borrow_mut();
        if let Some(parsed) = rows
            .get(id)
            .filter(|parsed| parsed.len == len && parsed.hash == hash)
        {
            return Rc::clone(&parsed.blocks);
        }
        #[cfg(test)]
        PARSES.with(|parses| parses.set(parses.get() + 1));
        let blocks = Rc::new(parse::blocks(text));
        rows.insert(
            id.clone(),
            Parsed {
                len,
                hash,
                blocks: Rc::clone(&blocks),
            },
        );
        blocks
    }
}

/// The hash a row's text is keyed by, beside its length.
fn hash_of(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}
