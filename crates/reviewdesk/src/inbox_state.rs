//! Inbox rows as the reviewer sees them: stored threads plus this session's
//! Done and read marks, which the Provider learns about later.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use reviewdesk_core::{NotificationThread, NotificationThreadId};

#[derive(Debug, Default)]
pub struct InboxState {
    rows: Arc<[NotificationThread]>,
    /// Opened this session. The store drops read threads, so their rows are kept here.
    read: HashSet<NotificationThreadId>,
    /// Marked Done this session, kept so Undo and a failed write can restore the row.
    done: HashMap<NotificationThreadId, DoneThread>,
}

#[derive(Debug)]
struct DoneThread {
    thread: NotificationThread,
    /// The Provider write has started, so Undo no longer applies.
    committed: bool,
}

impl InboxState {
    pub fn rows(&self) -> &Arc<[NotificationThread]> {
        &self.rows
    }

    pub fn find(&self, id: &NotificationThreadId) -> Option<&NotificationThread> {
        self.rows.iter().find(|thread| thread.id == *id)
    }

    /// Replaces the rows with what the store holds now.
    pub fn load(&mut self, stored: Vec<NotificationThread>) {
        let mut rows = Vec::with_capacity(stored.len());
        for mut thread in stored {
            if let Some(done) = self.done.get(&thread.id) {
                // New activity brings a Done thread back.
                if thread.updated_at <= done.thread.updated_at {
                    continue;
                }
                self.done.remove(&thread.id);
            }
            if self.read.contains(&thread.id) {
                let seen = self.find(&thread.id).map(|row| row.updated_at);
                if seen.is_some_and(|seen| thread.updated_at > seen) {
                    self.read.remove(&thread.id);
                } else {
                    thread.unread = false;
                }
            }
            rows.push(thread);
        }
        let kept: Vec<_> = self
            .rows
            .iter()
            .filter(|row| self.read.contains(&row.id) && !self.done.contains_key(&row.id))
            .filter(|row| !rows.iter().any(|thread| thread.id == row.id))
            .cloned()
            .collect();
        rows.extend(kept);
        self.set_rows(rows);
    }

    /// Dims the row. It stays listed until Done so the reviewer keeps their place.
    pub fn mark_read(&mut self, id: &NotificationThreadId) {
        self.read.insert(id.clone());
        let mut rows = self.rows.to_vec();
        for row in rows.iter_mut().filter(|row| row.id == *id) {
            row.unread = false;
        }
        self.rows = rows.into();
    }

    /// Hides the row. Returns false when it is not listed.
    pub fn mark_done(&mut self, id: &NotificationThreadId) -> bool {
        let Some(thread) = self.find(id).cloned() else {
            return false;
        };
        self.rows = self
            .rows
            .iter()
            .filter(|row| row.id != *id)
            .cloned()
            .collect();
        self.done.insert(
            id.clone(),
            DoneThread {
                thread,
                committed: false,
            },
        );
        true
    }

    /// Restores the row unless the Provider write has started.
    pub fn undo_done(&mut self, id: &NotificationThreadId) {
        if self.done.get(id).is_some_and(|done| !done.committed) {
            self.restore(id);
        }
    }

    /// Whether the Provider write should start. True at most once per Done.
    pub fn commit_done(&mut self, id: &NotificationThreadId) -> bool {
        match self.done.get_mut(id) {
            Some(done) if !done.committed => {
                done.committed = true;
                true
            }
            _ => false,
        }
    }

    /// Puts a Done row back, after Undo or a failed write.
    pub fn restore(&mut self, id: &NotificationThreadId) {
        let Some(done) = self.done.remove(id) else {
            return;
        };
        let mut rows = self.rows.to_vec();
        rows.push(done.thread);
        self.set_rows(rows);
    }

    pub fn uncommitted(&self) -> Vec<NotificationThreadId> {
        self.done
            .iter()
            .filter(|(_, done)| !done.committed)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn set_rows(&mut self, mut rows: Vec<NotificationThread>) {
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        self.rows = rows.into();
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone as _, Utc};
    use reviewdesk_core::{NotificationReason, PullRequestId};

    use super::*;

    fn id(raw: &str) -> NotificationThreadId {
        NotificationThreadId::new(raw).unwrap()
    }

    fn thread(raw: &str, minutes: i64) -> NotificationThread {
        NotificationThread {
            id: id(raw),
            pull_request_id: PullRequestId::new(format!("acme/widgets#{raw}")).unwrap(),
            title: raw.into(),
            repo_label: "acme/widgets".into(),
            reason: NotificationReason::Mention,
            unread: true,
            updated_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
                + Duration::minutes(minutes),
        }
    }

    fn listed(inbox: &InboxState) -> Vec<&str> {
        inbox.rows().iter().map(|row| row.id.as_str()).collect()
    }

    #[test]
    fn read_rows_stay_listed_after_the_store_drops_them() {
        let mut inbox = InboxState::default();
        inbox.load(vec![thread("1", 2), thread("2", 1)]);
        inbox.mark_read(&id("1"));
        inbox.load(vec![thread("2", 1)]);
        assert_eq!(listed(&inbox), ["1", "2"]);
        assert!(!inbox.rows()[0].unread);
    }

    #[test]
    fn done_hides_the_row_until_undo_or_new_activity() {
        let mut inbox = InboxState::default();
        inbox.load(vec![thread("1", 2), thread("2", 1)]);
        assert!(inbox.mark_done(&id("1")));
        inbox.load(vec![thread("1", 2), thread("2", 1)]);
        assert_eq!(listed(&inbox), ["2"]);

        inbox.undo_done(&id("1"));
        assert_eq!(listed(&inbox), ["1", "2"]);

        inbox.mark_done(&id("1"));
        inbox.load(vec![thread("1", 9), thread("2", 1)]);
        assert_eq!(listed(&inbox), ["1", "2"]);
    }

    #[test]
    fn done_commits_once_and_a_committed_done_cannot_be_undone() {
        let mut inbox = InboxState::default();
        inbox.load(vec![thread("1", 1)]);
        inbox.mark_done(&id("1"));
        assert_eq!(inbox.uncommitted(), [id("1")]);
        assert!(inbox.commit_done(&id("1")));
        assert!(!inbox.commit_done(&id("1")));
        inbox.undo_done(&id("1"));
        assert!(inbox.rows().is_empty());
        inbox.restore(&id("1"));
        assert_eq!(listed(&inbox), ["1"]);
    }
}
