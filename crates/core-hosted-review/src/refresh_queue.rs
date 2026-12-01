//! The background refresh queue of branch reviews (decision 0200): which workspace is refreshed next, and when. Active
//! (visible) workspaces go first. Background refreshes are at most 20 in any five minutes and at least 10 seconds
//! apart; refreshes asked for now are at most 3 in any 30 seconds. Everything is in memory.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The most workspaces waiting; an inactive one is dropped for a newcomer, the oldest first.
pub const MAX_WAITING: usize = 64;
/// Background refreshes allowed in [`BACKGROUND_WINDOW`].
pub const BACKGROUND_PER_WINDOW: usize = 20;
pub const BACKGROUND_WINDOW: Duration = Duration::from_secs(5 * 60);
/// The shortest time between two background refreshes.
pub const BACKGROUND_GAP: Duration = Duration::from_secs(10);
/// Refreshes asked for now allowed in [`BURST_WINDOW`].
pub const BURST_PER_WINDOW: usize = 3;
pub const BURST_WINDOW: Duration = Duration::from_secs(30);

/// The waiting workspaces, each with what its refresh needs (`T`), and the recent refresh times.
#[derive(Debug)]
pub struct RefreshQueue<T> {
    waiting: VecDeque<Waiting<T>>,
    background: VecDeque<Instant>,
    bursts: VecDeque<Instant>,
}

#[derive(Debug)]
struct Waiting<T> {
    key: String,
    active: bool,
    item: T,
}

impl<T> Default for RefreshQueue<T> {
    fn default() -> Self {
        Self {
            waiting: VecDeque::new(),
            background: VecDeque::new(),
            bursts: VecDeque::new(),
        }
    }
}

impl<T> RefreshQueue<T> {
    /// Queues `key` with `item`. A key already waiting keeps its place with the new item, and moves up when it turns
    /// active. Active keys wait ahead of inactive ones. When the queue is full an inactive key is dropped, the oldest
    /// first; with none to drop, the newcomer is refused and `false` is returned.
    pub fn enqueue(&mut self, key: &str, active: bool, item: T) -> bool {
        if let Some(index) = self.waiting.iter().position(|entry| entry.key == key) {
            let turns_active = active && !self.waiting[index].active;
            if !turns_active {
                self.waiting[index].item = item;
                return true;
            }
            self.waiting.remove(index);
            self.insert(Waiting {
                key: key.to_owned(),
                active: true,
                item,
            });
            return true;
        }
        if self.waiting.len() >= MAX_WAITING {
            let Some(index) = self.waiting.iter().position(|entry| !entry.active) else {
                return false;
            };
            self.waiting.remove(index);
        }
        self.insert(Waiting {
            key: key.to_owned(),
            active,
            item,
        });
        true
    }

    /// Puts an active entry after the other active ones and an inactive one last.
    fn insert(&mut self, entry: Waiting<T>) {
        if entry.active {
            let at = self
                .waiting
                .iter()
                .position(|waiting| !waiting.active)
                .unwrap_or(self.waiting.len());
            self.waiting.insert(at, entry);
        } else {
            self.waiting.push_back(entry);
        }
    }

    /// How many workspaces wait.
    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    /// The next workspace to refresh in the background, when the pacing allows one now; the refresh is counted.
    pub fn next_due(&mut self, now: Instant) -> Option<(String, T)> {
        if self.waiting.is_empty() {
            return None;
        }
        forget_older(&mut self.background, now, BACKGROUND_WINDOW);
        let spaced = self
            .background
            .back()
            .is_none_or(|last| now.duration_since(*last) >= BACKGROUND_GAP);
        if !spaced || self.background.len() >= BACKGROUND_PER_WINDOW {
            return None;
        }
        let entry = self.waiting.pop_front()?;
        self.background.push_back(now);
        Some((entry.key, entry.item))
    }

    /// Whether a refresh asked for now may skip the kept answer; it is counted when it may.
    pub fn try_burst(&mut self, now: Instant) -> bool {
        forget_older(&mut self.bursts, now, BURST_WINDOW);
        if self.bursts.len() >= BURST_PER_WINDOW {
            return false;
        }
        self.bursts.push_back(now);
        true
    }
}

fn forget_older(times: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while times
        .front()
        .is_some_and(|time| now.duration_since(*time) >= window)
    {
        times.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        BACKGROUND_GAP, BACKGROUND_PER_WINDOW, BACKGROUND_WINDOW, BURST_PER_WINDOW, BURST_WINDOW,
        MAX_WAITING, RefreshQueue,
    };

    fn keys(queue: &mut RefreshQueue<u32>, start: Instant) -> Vec<String> {
        let mut now = start;
        let mut out = Vec::new();
        while let Some((key, _)) = queue.next_due(now) {
            out.push(key);
            now += BACKGROUND_GAP;
        }
        out
    }

    #[test]
    fn active_workspaces_go_first_and_a_waiting_one_keeps_its_place_until_it_turns_active() {
        let mut queue = RefreshQueue::default();
        assert!(queue.enqueue("a", false, 1));
        assert!(queue.enqueue("b", true, 2));
        assert!(queue.enqueue("c", false, 3));
        assert!(queue.enqueue("d", true, 4));
        assert!(
            queue.enqueue("a", false, 5),
            "a waiting key is accepted again"
        );
        assert_eq!(queue.len(), 4);
        assert!(queue.enqueue("c", true, 6));
        assert_eq!(keys(&mut queue, Instant::now()), ["b", "d", "c", "a"]);
    }

    #[test]
    fn a_waiting_key_runs_with_its_newest_item() {
        let mut queue = RefreshQueue::default();
        queue.enqueue("a", false, 1);
        queue.enqueue("a", false, 2);
        assert_eq!(queue.next_due(Instant::now()), Some(("a".to_owned(), 2)));
    }

    #[test]
    fn background_refreshes_are_ten_seconds_apart_and_twenty_in_five_minutes() {
        let mut queue = RefreshQueue::default();
        for index in 0..30 {
            queue.enqueue(&format!("w{index}"), false, index);
        }
        let start = Instant::now();
        assert!(queue.next_due(start).is_some());
        assert!(
            queue.next_due(start + BACKGROUND_GAP / 2).is_none(),
            "too soon"
        );
        let mut now = start;
        for _ in 1..BACKGROUND_PER_WINDOW {
            now += BACKGROUND_GAP;
            assert!(queue.next_due(now).is_some());
        }
        now += BACKGROUND_GAP;
        assert!(queue.next_due(now).is_none(), "the window is spent");
        assert!(
            queue.next_due(start + BACKGROUND_WINDOW).is_some(),
            "the first one left the window"
        );
    }

    #[test]
    fn refreshes_asked_for_now_are_three_in_thirty_seconds() {
        let mut queue = RefreshQueue::<u32>::default();
        let start = Instant::now();
        for _ in 0..BURST_PER_WINDOW {
            assert!(queue.try_burst(start));
        }
        assert!(!queue.try_burst(start + Duration::from_secs(1)));
        assert!(queue.try_burst(start + BURST_WINDOW));
    }

    #[test]
    fn a_full_queue_drops_its_oldest_inactive_key_and_refuses_when_all_are_active() {
        let mut queue = RefreshQueue::default();
        for index in 0..MAX_WAITING {
            assert!(queue.enqueue(&format!("w{index}"), index != 0, 0));
        }
        assert!(queue.enqueue("new", true, 0), "the inactive w0 is dropped");
        assert_eq!(queue.len(), MAX_WAITING);
        assert!(
            !queue.enqueue("late", false, 0),
            "every waiting key is active"
        );
        assert!(!queue.enqueue("late", true, 0));
        assert!(
            queue.enqueue("w5", true, 1),
            "a waiting key is never refused"
        );
    }
}
