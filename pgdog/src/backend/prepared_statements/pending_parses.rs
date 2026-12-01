use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

/// Names of prepared statements being prepared, in order,
/// with a fast way to check if one of them is already in line.
#[derive(Debug, Default)]
pub(super) struct PendingParses {
    queue: VecDeque<Arc<str>>,
    // The same statement can be in line more than once.
    counts: HashMap<Arc<str>, usize>,
}

impl PendingParses {
    pub(super) fn push_back(&mut self, name: &str) {
        let name: Arc<str> = name.into();
        *self.counts.entry(Arc::clone(&name)).or_default() += 1;
        self.queue.push_back(name);
    }

    pub(super) fn pop_front(&mut self) -> Option<Arc<str>> {
        let name = self.queue.pop_front()?;

        if let Some(count) = self.counts.get_mut(&name) {
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&name);
            }
        }

        Some(name)
    }

    pub(super) fn front(&self) -> Option<Arc<str>> {
        self.queue.front().cloned()
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.counts.contains_key(name)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.counts.clear();
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn test_pending_parses() {
        let mut parses = PendingParses::default();
        assert!(parses.is_empty());
        assert!(parses.pop_front().is_none());

        for name in ["one", "two", "one"] {
            parses.push_back(name);
        }
        assert_eq!(parses.front().as_deref(), Some("one"));
        assert!(!parses.contains("three"));

        // Still in line.
        assert_eq!(parses.pop_front().as_deref(), Some("one"));
        assert!(parses.contains("one"));

        assert_eq!(parses.pop_front().as_deref(), Some("two"));
        assert!(!parses.contains("two"));

        assert_eq!(parses.pop_front().as_deref(), Some("one"));
        assert!(!parses.contains("one"));
        assert!(parses.is_empty());

        parses.push_back("four");
        parses.clear();
        assert!(parses.is_empty());
        assert!(!parses.contains("four"));
        assert!(parses.front().is_none());
    }
}
