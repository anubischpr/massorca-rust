//! Recent branch lookups, kept for a short time so a panel that asks often does not ask `gh` each time. An entry is keyed by
//! the repository it asked, the branch and the branch's head commit, so a new commit or a changed remote never reads an old
//! answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_protocol::methods::hosted_review::HostedReview;

/// The most answers kept; the oldest go first.
const MAX_ENTRIES: usize = 128;

#[derive(Debug, Default)]
pub(crate) struct LookupCache {
    entries: HashMap<Key, (Instant, Option<HostedReview>)>,
}

/// Where one answer is kept: the workspace directory, the `HOST/OWNER/REPO` it asked, the branch and its head commit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Slot<'a> {
    pub(crate) dir: &'a Path,
    pub(crate) repo: &'a str,
    pub(crate) branch: &'a str,
    pub(crate) head: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    dir: PathBuf,
    repo: String,
    branch: String,
    head: String,
}

impl LookupCache {
    /// The answer kept for `slot`, when it is younger than `ttl`.
    pub(crate) fn get(
        &self,
        slot: Slot<'_>,
        ttl: Duration,
        now: Instant,
    ) -> Option<Option<HostedReview>> {
        match self.entries.get(&Key::from(slot)) {
            Some((stored, review)) if now.duration_since(*stored) < ttl => Some(review.clone()),
            _ => None,
        }
    }

    pub(crate) fn put(
        &mut self,
        slot: Slot<'_>,
        review: Option<HostedReview>,
        ttl: Duration,
        now: Instant,
    ) {
        self.entries
            .retain(|_, (stored, _)| now.duration_since(*stored) < ttl);
        while self.entries.len() >= MAX_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (stored, _))| *stored)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    self.entries.remove(&key);
                }
                None => break,
            }
        }
        self.entries.insert(Key::from(slot), (now, review));
    }

    /// Drops every answer for the repository at `dir`, after a create changed what the provider holds.
    pub(crate) fn forget(&mut self, dir: &Path) {
        self.entries.retain(|key, _| key.dir != dir);
    }

    /// Drops every cached answer, such as after switching the active CLI account.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl From<Slot<'_>> for Key {
    fn from(slot: Slot<'_>) -> Self {
        Self {
            dir: slot.dir.to_path_buf(),
            repo: slot.repo.to_owned(),
            branch: slot.branch.to_owned(),
            head: slot.head.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use massorca_protocol::methods::hosted_review::{
        HostedReview, HostedReviewChecks, HostedReviewState,
    };

    use super::{LookupCache, Slot};

    fn review() -> HostedReview {
        HostedReview {
            number: 1,
            title: "t".to_owned(),
            state: HostedReviewState::Open,
            url: "https://github.com/a/b/pull/1".to_owned(),
            checks: HostedReviewChecks::None,
        }
    }

    fn slot<'a>(dir: &'a Path, repo: &'a str, branch: &'a str, head: &'a str) -> Slot<'a> {
        Slot {
            dir,
            repo,
            branch,
            head,
        }
    }

    #[test]
    fn an_answer_is_kept_for_its_ttl_and_only_for_its_branch_and_head() {
        let mut cache = LookupCache::default();
        let dir = Path::new("/repo");
        let start = Instant::now();
        let ttl = Duration::from_secs(45);
        cache.put(
            slot(dir, "github.com/a/b", "feature", "abc"),
            Some(review()),
            ttl,
            start,
        );

        assert_eq!(
            cache.get(
                slot(dir, "github.com/a/b", "feature", "abc"),
                ttl,
                start + Duration::from_secs(10)
            ),
            Some(Some(review()))
        );
        assert_eq!(
            cache.get(slot(dir, "github.com/a/b", "feature", "def"), ttl, start),
            None
        );
        assert_eq!(
            cache.get(slot(dir, "github.com/a/b", "other", "abc"), ttl, start),
            None
        );
        assert_eq!(
            cache.get(
                slot(dir, "github.com/a/b", "feature", "abc"),
                ttl,
                start + Duration::from_secs(45)
            ),
            None
        );
    }

    #[test]
    fn an_answer_is_not_read_for_another_repository_of_the_same_directory() {
        let mut cache = LookupCache::default();
        let dir = Path::new("/repo");
        let start = Instant::now();
        let ttl = Duration::from_secs(45);
        cache.put(
            slot(dir, "github.com/a/b", "feature", "abc"),
            None,
            ttl,
            start,
        );

        assert_eq!(
            cache.get(
                slot(dir, "github.com/acme/other", "feature", "abc"),
                ttl,
                start
            ),
            None
        );
    }

    #[test]
    fn forget_drops_every_answer_of_the_repository() {
        let mut cache = LookupCache::default();
        let start = Instant::now();
        let ttl = Duration::from_secs(45);
        cache.put(
            slot(Path::new("/a"), "github.com/a/b", "feature", "abc"),
            None,
            ttl,
            start,
        );
        cache.put(
            slot(Path::new("/b"), "github.com/a/b", "feature", "abc"),
            None,
            ttl,
            start,
        );
        cache.forget(Path::new("/a"));

        assert_eq!(
            cache.get(
                slot(Path::new("/a"), "github.com/a/b", "feature", "abc"),
                ttl,
                start
            ),
            None
        );
        assert_eq!(
            cache.get(
                slot(Path::new("/b"), "github.com/a/b", "feature", "abc"),
                ttl,
                start
            ),
            Some(None)
        );
    }
}
