//! File reads held inside a workspace root (decisions 0103, 0136). A request's path is spelled once and refused when it
//! could leave the root, and the location it resolves to, after links and junctions are followed, must lie inside the
//! root and outside git's folders.

mod location;
mod spelling;

pub use location::{Refusal, check_location, is_within};
pub use spelling::{PathRefusal, Spelling, spell};
