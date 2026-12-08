//! File reads held inside a workspace root (decisions 0103, 0136). A request's path is spelled once and refused when it
//! could leave the root; the location it resolves to, after links and junctions are followed, must lie inside the root
//! and outside git's folders; and the handle that is opened is checked again, so a path swapped after the first check
//! cannot move the read elsewhere.

#[cfg(windows)]
mod handle_path;
mod location;
mod open;
mod pinned_dir;
pub mod prototypes;
mod spelling;

pub use location::{Refusal, check_location, is_within};
pub use open::{Bounded, ContainedRoot, Containment, Located, OpenedFile, is_absent, read_bounded};
pub use pinned_dir::{CappedItems, DirItem, EntryDetails, EntryKind, PinnedDir};
pub use spelling::{PathRefusal, Spelling, spell};
