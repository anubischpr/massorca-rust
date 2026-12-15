//! Rate-limit pacing for branch lookups (decision 0189): the last answer the provider gave for each branch, the pause
//! after the provider refused a lookup for its rate limit, and the kept request budget. Everything is in memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use massorca_protocol::methods::hosted_review::{
    HostedReview, HostedReviewBucket, HostedReviewBucketName, HostedReviewRateLimit,
};
use serde::Deserialize;

/// The most branches whose last answer is kept; the oldest go first.
const MAX_LAST_KNOWN: usize = 128;
/// How long a pause lasts when the budget gives no reset time.
pub(crate) const FALLBACK_PAUSE: Duration = Duration::from_secs(60);
/// The longest pause, whatever the budget says, so a wrong clock never stops lookups for long.
const MAX_PAUSE: Duration = Duration::from_secs(60 * 60);

/// Seconds since the Unix epoch on this host.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// The last answer the provider gave for a branch, whatever its head commit was then.
#[derive(Debug, Default)]
pub(crate) struct LastKnown {
    entries: HashMap<(PathBuf, String, String), (u64, Option<HostedReview>)>,
}

impl LastKnown {
    pub(crate) fn get(
        &self,
        dir: &Path,
        repo: &str,
        branch: &str,
    ) -> Option<(u64, Option<HostedReview>)> {
        self.entries
            .get(&(dir.to_path_buf(), repo.to_owned(), branch.to_owned()))
            .cloned()
    }

    pub(crate) fn put(
        &mut self,
        dir: &Path,
        repo: &str,
        branch: &str,
        answered_at: u64,
        review: Option<HostedReview>,
    ) {
        let key = (dir.to_path_buf(), repo.to_owned(), branch.to_owned());
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_LAST_KNOWN {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key, (answered_at, review));
    }

    /// Drops the answers for the repository at `dir`, after a create changed what the provider holds.
    pub(crate) fn forget(&mut self, dir: &Path) {
        self.entries.retain(|(kept, _, _), _| kept != dir);
    }

    /// Drops every last-known fallback answer, such as after switching or changing a project's account.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

/// The pause after a rate-limit refusal: no lookup asks the provider before it ends.
#[derive(Debug, Default)]
pub(crate) struct Pause {
    until: Option<(Instant, u64)>,
}

impl Pause {
    /// The Unix second the pause ends at, while it lasts.
    pub(crate) fn active(&self, now: Instant) -> Option<u64> {
        self.until
            .filter(|(until, _)| now < *until)
            .map(|(_, unix)| unix)
    }

    /// Pauses until `reset_at` (Unix seconds) when it is in the future, else for the fallback; never past the longest
    /// pause, and never shorter than a pause already running.
    pub(crate) fn start(&mut self, now: Instant, unix: u64, reset_at: Option<u64>) {
        let wait = reset_at
            .filter(|reset| *reset > unix)
            .map_or(FALLBACK_PAUSE, |reset| Duration::from_secs(reset - unix))
            .min(MAX_PAUSE);
        let next = (now + wait, unix + wait.as_secs());
        if self.until.is_none_or(|(until, _)| until < next.0) {
            self.until = Some(next);
        }
    }
}

/// The kept request budget and when it was read; a failed read is kept too, so a host that refuses the probe does not
/// run the tool on every call.
#[derive(Debug, Default)]
pub(crate) struct KeptBudget {
    kept: Option<(Instant, HostedReviewRateLimit)>,
}

impl KeptBudget {
    /// The kept budget while it is younger than `ttl` and no bucket's reset has passed (a reset makes it stale).
    pub(crate) fn fresh(
        &self,
        ttl: Duration,
        now: Instant,
        unix: u64,
    ) -> Option<HostedReviewRateLimit> {
        let (stored, budget) = self.kept.as_ref()?;
        let young = now.duration_since(*stored) < ttl;
        let before_reset = budget.buckets.iter().all(|bucket| bucket.reset_at > unix);
        (young && before_reset).then(|| budget.clone())
    }

    pub(crate) fn keep(&mut self, now: Instant, budget: HostedReviewRateLimit) {
        self.kept = Some((now, budget));
    }

    pub(crate) fn clear(&mut self) {
        self.kept = None;
    }

    /// The latest reset among the spent budgets a lookup uses: core, and GraphQL, which `gh pr list --json` calls.
    pub(crate) fn spent_reset(&self) -> Option<u64> {
        let (_, budget) = self.kept.as_ref()?;
        budget
            .buckets
            .iter()
            .filter(|bucket| {
                matches!(
                    bucket.name,
                    HostedReviewBucketName::Core | HostedReviewBucketName::Graphql
                ) && bucket.remaining == 0
            })
            .map(|bucket| bucket.reset_at)
            .max()
    }
}

/// `gh api rate_limit`: `resources` holds one entry per budget.
#[derive(Debug, Deserialize)]
struct RateLimitAnswer {
    resources: HashMap<String, Bucket>,
}

#[derive(Debug, Deserialize)]
struct Bucket {
    limit: u64,
    remaining: u64,
    reset: u64,
}

/// The core, search and GraphQL budgets of a `gh api rate_limit` answer, in that order; other budgets are left out.
pub(crate) fn parse_rate_limit(stdout: &str) -> Option<Vec<HostedReviewBucket>> {
    let answer: RateLimitAnswer = serde_json::from_str(stdout).ok()?;
    let buckets = [
        ("core", HostedReviewBucketName::Core),
        ("search", HostedReviewBucketName::Search),
        ("graphql", HostedReviewBucketName::Graphql),
    ]
    .into_iter()
    .filter_map(|(key, name)| {
        answer.resources.get(key).map(|bucket| HostedReviewBucket {
            name,
            limit: bucket.limit,
            remaining: bucket.remaining,
            reset_at: bucket.reset,
        })
    })
    .collect::<Vec<_>>();
    (!buckets.is_empty()).then_some(buckets)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use massorca_protocol::methods::git::remotes::Provider;
    use massorca_protocol::methods::hosted_review::{
        HostedReviewBucketName, HostedReviewBudgetState, HostedReviewRateLimit,
    };

    use super::{FALLBACK_PAUSE, KeptBudget, LastKnown, MAX_PAUSE, Pause, parse_rate_limit};

    const ANSWER: &str = r#"{"resources":{"core":{"limit":5000,"used":5000,"remaining":0,"reset":1300},"search":{"limit":30,"used":0,"remaining":30,"reset":1060},"graphql":{"limit":5000,"used":1,"remaining":4999,"reset":1300},"code_search":{"limit":10,"used":0,"remaining":10,"reset":1060}},"rate":{"limit":5000,"remaining":0,"reset":1300}}"#;

    #[test]
    fn the_core_search_and_graphql_budgets_are_read_in_order_and_others_are_left_out() {
        let buckets = parse_rate_limit(ANSWER).expect("buckets");
        let names: Vec<_> = buckets.iter().map(|bucket| bucket.name).collect();
        assert_eq!(
            names,
            [
                HostedReviewBucketName::Core,
                HostedReviewBucketName::Search,
                HostedReviewBucketName::Graphql
            ]
        );
        assert_eq!(buckets[0].remaining, 0);
        assert_eq!(buckets[0].reset_at, 1300);
        assert_eq!(parse_rate_limit("not json"), None);
        assert_eq!(parse_rate_limit(r#"{"resources":{}}"#), None);
    }

    #[test]
    fn a_pause_ends_at_the_reset_or_after_the_fallback_and_never_past_the_longest() {
        let now = Instant::now();
        let mut pause = Pause::default();
        assert_eq!(pause.active(now), None);
        pause.start(now, 1000, Some(1300));
        assert_eq!(pause.active(now), Some(1300));
        assert_eq!(pause.active(now + Duration::from_secs(301)), None);
        pause.start(now, 1000, Some(900));
        assert_eq!(
            pause.active(now),
            Some(1300),
            "a shorter pause never cuts one short"
        );
        let mut fallback = Pause::default();
        fallback.start(now, 1000, Some(900));
        assert_eq!(fallback.active(now), Some(1000 + FALLBACK_PAUSE.as_secs()));
        pause.start(now, 1000, Some(1000 + 10 * MAX_PAUSE.as_secs()));
        assert_eq!(pause.active(now), Some(1000 + MAX_PAUSE.as_secs()));
    }

    #[test]
    fn a_kept_budget_is_stale_after_its_lifetime_or_once_a_reset_has_passed() {
        let now = Instant::now();
        let mut kept = KeptBudget::default();
        kept.keep(
            now,
            HostedReviewRateLimit {
                provider: Provider::Github,
                state: HostedReviewBudgetState::Available,
                buckets: parse_rate_limit(ANSWER).expect("buckets"),
                read_at: 1000,
                paused_until: None,
                diagnostic: String::new(),
            },
        );
        let ttl = Duration::from_secs(30);
        assert!(kept.fresh(ttl, now, 1000).is_some());
        assert!(kept.fresh(ttl, now + ttl, 1000).is_none());
        assert!(kept.fresh(ttl, now, 1060).is_none());
        assert_eq!(kept.spent_reset(), Some(1300));
    }

    #[test]
    fn the_last_known_answers_are_bounded_and_forgotten_per_repository() {
        let mut last = LastKnown::default();
        for index in 0..200_u64 {
            last.put(Path::new("/a"), "r", &format!("b{index}"), index, None);
        }
        assert_eq!(last.entries.len(), super::MAX_LAST_KNOWN);
        assert!(last.get(Path::new("/a"), "r", "b0").is_none());
        assert_eq!(last.get(Path::new("/a"), "r", "b199"), Some((199, None)));
        last.forget(Path::new("/a"));
        assert!(last.get(Path::new("/a"), "r", "b199").is_none());
    }
}
