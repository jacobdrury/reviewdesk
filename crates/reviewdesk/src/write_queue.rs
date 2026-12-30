//! Provider writes run one at a time, in the order the reviewer made them.

use std::collections::VecDeque;

use reviewdesk_core::PullRequestId;

/// Writes waiting for the Provider. The front one is in flight.
///
/// Running them in order means a later answer from the Provider already
/// includes every earlier write, so no completion can undo another.
#[derive(Debug)]
pub struct WriteQueue<W> {
    writes: VecDeque<(PullRequestId, W)>,
}

impl<W> Default for WriteQueue<W> {
    fn default() -> Self {
        Self {
            writes: VecDeque::new(),
        }
    }
}

impl<W: Clone> WriteQueue<W> {
    /// Adds a write. Returns it when nothing is in flight, so it should start now.
    pub fn push(&mut self, id: PullRequestId, write: W) -> Option<(PullRequestId, W)> {
        self.writes.push_back((id, write));
        (self.writes.len() == 1).then(|| self.writes[0].clone())
    }

    /// Removes the write that just finished.
    pub fn finish(&mut self) -> Option<(PullRequestId, W)> {
        self.writes.pop_front()
    }

    /// The write to start after [`Self::finish`].
    pub fn next(&self) -> Option<(PullRequestId, W)> {
        self.writes.front().cloned()
    }

    pub fn for_pull_request<'a>(&'a self, id: &'a PullRequestId) -> impl Iterator<Item = &'a W> {
        self.writes
            .iter()
            .filter(move |(write_id, _)| write_id == id)
            .map(|(_, write)| write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_write_starts_and_the_rest_follow_in_order() {
        let id = PullRequestId::new("acme/widgets#1").unwrap();
        let mut queue = WriteQueue::default();
        assert_eq!(queue.push(id.clone(), 1), Some((id.clone(), 1)));
        assert_eq!(queue.push(id.clone(), 2), None);
        assert_eq!(queue.for_pull_request(&id).count(), 2);
        assert_eq!(queue.finish(), Some((id.clone(), 1)));
        assert_eq!(queue.next(), Some((id.clone(), 2)));
        assert_eq!(queue.finish(), Some((id, 2)));
        assert_eq!(queue.next(), None);
    }
}
