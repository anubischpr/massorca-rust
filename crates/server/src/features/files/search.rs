//! The walk behind `file.search` (decision 0185): breadth first from the root, each folder reached by locating its
//! spelled path and opening it with `ContainedRoot::open_dir`, then listed from that pinned handle. A folder that fails
//! the checks is skipped with its contents; links are matched by name and never descended into.

use std::collections::VecDeque;

use massorca_core_files::{ContainedRoot, PinnedDir, Spelling, spell};
use massorca_protocol::methods::files::{FileKind, FileMatch, FileSearch};

use super::kind_of;

/// Folders neither searched nor returned, by name without ASCII case.
const SKIPPED_FOLDERS: [&str; 9] = [
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    ".cache",
];

/// A query lowered for matching without case; `None` when it is blank.
pub(super) struct Query(String);

impl Query {
    pub(super) fn new(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| Self(trimmed.to_lowercase()))
    }

    /// 0 for a name equal to the query, 1 starting with it, 2 holding it, 3 a path holding it; `None` otherwise.
    fn rank(&self, path: &str) -> Option<u8> {
        let lower = path.to_lowercase();
        let name = lower.rsplit('/').next().unwrap_or(&lower);
        let query = self.0.as_str();
        if name == query {
            Some(0)
        } else if name.starts_with(query) {
            Some(1)
        } else if name.contains(query) {
            Some(2)
        } else if lower.contains(query) {
            Some(3)
        } else {
            None
        }
    }
}

/// How far one walk goes: entries read, and folder levels below the root.
#[derive(Debug, Clone, Copy)]
pub(super) struct Budget {
    pub(super) entries: usize,
    pub(super) depth: usize,
}

impl Budget {
    pub(super) const DEFAULT: Self = Self {
        entries: 20_000,
        depth: 32,
    };
}

struct Ranked {
    rank: u8,
    found: FileMatch,
}

struct Walk<'a> {
    query: &'a Query,
    budget: Budget,
    visited: usize,
    /// The entry budget ran out: the walk stops.
    exhausted: bool,
    /// A budget left something unread.
    cut: bool,
    ranked: Vec<Ranked>,
}

/// Searches below `top`, the root `root` already opened and checked.
pub(super) fn run(
    root: &ContainedRoot,
    top: PinnedDir,
    query: &Query,
    limit: usize,
    budget: Budget,
) -> FileSearch {
    let mut walk = Walk {
        query,
        budget,
        visited: 0,
        exhausted: false,
        cut: false,
        ranked: Vec::new(),
    };
    let mut queue = VecDeque::new();
    walk.list(&top, "", 0, &mut queue);
    drop(top);
    while let Some((path, depth)) = queue.pop_front() {
        if walk.exhausted {
            break;
        }
        let Some(pinned) = open_contained(root, &path) else {
            continue;
        };
        walk.keep(path.clone(), false, FileKind::Dir);
        if depth >= walk.budget.depth {
            walk.cut = true;
            continue;
        }
        walk.list(&pinned, &path, depth, &mut queue);
    }
    walk.finish(limit)
}

/// The folder at `spelled`, opened only if it passes the containment and git-directory checks before and after the
/// open (decision 0136), so a link or junction swapped in since it was listed cannot lead the walk outside.
fn open_contained(root: &ContainedRoot, spelled: &str) -> Option<PinnedDir> {
    let located = root.locate(spelled).ok()??;
    root.open_dir(&[], &located).ok()
}

impl Walk<'_> {
    /// Reads one pinned folder: files, links and others are matched now; folders are queued to be opened and checked.
    fn list(
        &mut self,
        pinned: &PinnedDir,
        parent: &str,
        depth: usize,
        queue: &mut VecDeque<(String, usize)>,
    ) {
        let Ok(items) = pinned.items() else {
            return;
        };
        for item in items {
            if self.visited >= self.budget.entries {
                self.exhausted = true;
                self.cut = true;
                return;
            }
            self.visited += 1;
            let lossy = item.name.to_str().is_none();
            let name = item.name.to_string_lossy();
            // Kept only when the name spells back to itself, so the path names this entry for `file.read`; this
            // also drops `.git` in any case.
            if spell(&name, Spelling::Portable).as_deref() != Ok(&*name) {
                continue;
            }
            let path = if parent.is_empty() {
                name.into_owned()
            } else {
                format!("{parent}/{name}")
            };
            match kind_of(pinned.describe(&item)) {
                FileKind::Dir if lossy || is_skipped(&path) => {}
                FileKind::Dir => queue.push_back((path, depth + 1)),
                kind => self.keep(path, lossy, kind),
            }
        }
    }

    fn keep(&mut self, path: String, path_lossy: bool, kind: FileKind) {
        if let Some(rank) = self.query.rank(&path) {
            self.ranked.push(Ranked {
                rank,
                found: FileMatch {
                    path,
                    path_lossy,
                    kind,
                },
            });
        }
    }

    fn finish(mut self, limit: usize) -> FileSearch {
        self.ranked.sort_by(|a, b| {
            a.rank
                .cmp(&b.rank)
                .then(a.found.path.len().cmp(&b.found.path.len()))
                .then_with(|| a.found.path.cmp(&b.found.path))
        });
        let truncated = self.cut || self.ranked.len() > limit;
        self.ranked.truncate(limit);
        FileSearch {
            matches: self.ranked.into_iter().map(|ranked| ranked.found).collect(),
            truncated,
        }
    }
}

fn is_skipped(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    SKIPPED_FOLDERS
        .iter()
        .any(|skipped| name.eq_ignore_ascii_case(skipped))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use massorca_core_files::ContainedRoot;
    use massorca_protocol::methods::files::FileSearch;

    use super::{Budget, Query, run};

    fn search(dir: &Path, query: &str, budget: Budget) -> FileSearch {
        let root = ContainedRoot::new(dir).expect("root").refusing_git_dirs();
        let located = root.locate("").expect("locate").expect("exists");
        let top = root.open_dir(&[], &located).expect("open root");
        run(&root, top, &Query::new(query).expect("query"), 100, budget)
    }

    fn paths(found: &FileSearch) -> Vec<&str> {
        found
            .matches
            .iter()
            .map(|found| found.path.as_str())
            .collect()
    }

    #[test]
    fn a_blank_query_is_none_and_ranks_go_name_then_path() {
        assert!(Query::new("  ").is_none());
        let query = Query::new(" Main ").expect("query");
        assert_eq!(query.rank("a/MAIN"), Some(0));
        assert_eq!(query.rank("a/main.rs"), Some(1));
        assert_eq!(query.rank("a/domain.rs"), Some(2));
        assert_eq!(query.rank("main/x.rs"), Some(3));
        assert_eq!(query.rank("a/b.rs"), None);
    }

    #[test]
    fn the_entry_budget_stops_the_walk_and_says_so() {
        let dir = tempfile::tempdir().expect("temp dir");
        for index in 0..10 {
            std::fs::write(dir.path().join(format!("hit{index}.txt")), "x").expect("write");
        }
        let cut = search(
            dir.path(),
            "hit",
            Budget {
                entries: 3,
                depth: 32,
            },
        );
        assert_eq!(cut.matches.len(), 3);
        assert!(cut.truncated);
        let whole = search(dir.path(), "hit", Budget::DEFAULT);
        assert_eq!(whole.matches.len(), 10);
        assert!(!whole.truncated);
    }

    #[test]
    fn the_depth_budget_keeps_deeper_entries_unread_and_says_so() {
        let dir = tempfile::tempdir().expect("temp dir");
        let deep = dir.path().join("a").join("b").join("c");
        std::fs::create_dir_all(&deep).expect("create dir");
        std::fs::write(deep.join("hit.txt"), "x").expect("write");
        std::fs::write(dir.path().join("a").join("hit.md"), "x").expect("write");

        let shallow = search(
            dir.path(),
            "hit",
            Budget {
                entries: 100,
                depth: 2,
            },
        );
        assert_eq!(paths(&shallow), ["a/hit.md"]);
        assert!(shallow.truncated);
        let whole = search(dir.path(), "hit", Budget::DEFAULT);
        assert_eq!(paths(&whole), ["a/hit.md", "a/b/c/hit.txt"]);
    }
}
