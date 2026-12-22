//! Limits how often someone may do something.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::session::lock;

pub struct RateLimit<K> {
    max: u32,
    window: Duration,
    /// When the current window of each key began, and how much was used of it.
    used: Mutex<HashMap<K, (Instant, u32)>>,
}

impl<K: Eq + Hash> RateLimit<K> {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            used: Mutex::default(),
        }
    }

    pub fn allows(&self, key: K) -> bool {
        self.allows_at(key, Instant::now())
    }

    fn allows_at(&self, key: K, now: Instant) -> bool {
        let mut used = lock(&self.used);
        used.retain(|_, (began, _)| now.duration_since(*began) < self.window);
        let (_, count) = used.entry(key).or_insert((now, 0));
        *count = count.saturating_add(1);
        *count <= self.max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_key_per_window() {
        let limit = RateLimit::new(2, Duration::from_secs(10));
        let start = Instant::now();
        let at = |key, seconds| limit.allows_at(key, start + Duration::from_secs(seconds));
        assert!(at("a", 0) && at("a", 9) && !at("a", 9));
        assert!(at("b", 9), "keys are independent");
        assert!(at("a", 10), "a new window");
    }
}
