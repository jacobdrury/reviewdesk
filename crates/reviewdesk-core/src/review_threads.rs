use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::PullRequestId;

/// Side of the unified diff for a line anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiffLineSide {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiffAnchor {
    pub path: String,
    pub side: DiffLineSide,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ThreadId(pub String);

impl ThreadId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewCommentId(pub String);

impl ReviewCommentId {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThreadStatus {
    Open,
    Resolved,
    Outdated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: ReviewCommentId,
    pub author_login: String,
    pub body: String,
    pub is_pending: bool,
    /// Replacement text from a suggestion block, if present.
    pub suggestion: Option<String>,
    /// Absent in rows cached before this field existed.
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
    /// Where the Provider keeps it, which decides how to change it. Absent in
    /// rows cached before this field existed.
    #[serde(default)]
    pub kind: Option<CommentKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentKind {
    /// On lines of the Patch.
    Diff,
    /// In the conversation, on its own.
    Timeline,
    /// The summary of a submitted review. It cannot be deleted.
    Review,
}

/// What a submitted review decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewVerdict {
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub anchor: Option<DiffAnchor>,
    pub status: ThreadStatus,
    pub comments: Vec<ReviewComment>,
    /// Set when the thread is a submitted review rather than a comment.
    #[serde(default)]
    pub verdict: Option<ReviewVerdict>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReview {
    pub pull_request_id: PullRequestId,
    pub provider_review_id: Option<String>,
    pub summary_body: Option<String>,
}

/// Shared Thread set for a pull request (Conversation + Diff surfaces).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PullRequestThreads {
    pub threads: Vec<Thread>,
    pub pending_review: Option<PendingReview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewSubmitEvent {
    Comment,
    Approve,
    RequestChanges,
}

/// Timeline Conversation remark (no diff anchor; publishes immediately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineConversationComment {
    pub body: String,
}

/// New diff-anchored remark on the viewer's Pending review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDiffReviewComment {
    pub reply_to_thread: Option<ThreadId>,
    pub anchor: DiffAnchor,
    pub body: String,
}

/// The first suggested change in `body`, with the text before and after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Suggestion<'a> {
    pub before: &'a str,
    /// The lines to put in place of the commented ones.
    pub code: &'a str,
    pub after: &'a str,
}

/// Finds a fence that GitHub reads as a suggested change. Like there, it has no
/// other word on its line and runs to the end when nothing closes it.
pub fn find_suggestion(body: &str) -> Option<Suggestion<'_>> {
    let mut start = 0;
    for line in body.split_inclusive('\n') {
        let rest = start + line.len();
        // Some tools add which lines it covers, as in `suggestion:-0+0`.
        let info = line.trim_end().strip_prefix("```suggestion");
        if !info.is_some_and(|info| info.is_empty() || info.starts_with(':')) {
            start = rest;
            continue;
        }
        let mut end = rest;
        for line in body[rest..].split_inclusive('\n') {
            let next = end + line.len();
            if line.starts_with("```") {
                return Some(Suggestion {
                    before: &body[..start],
                    code: without_newline(&body[rest..end]),
                    after: &body[end + line.trim_end().len()..],
                });
            }
            end = next;
        }
        return Some(Suggestion {
            before: &body[..start],
            code: without_newline(&body[rest..]),
            after: "",
        });
    }
    None
}

fn without_newline(text: &str) -> &str {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.strip_suffix('\r').unwrap_or(text)
}

/// Extracts suggestion replacement text from a Review comment body, if fenced.
pub fn suggestion_from_body(body: &str) -> Option<String> {
    find_suggestion(body).map(|found| found.code.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_from_body_parses_fenced_block() {
        let body = "Please fix:\n```suggestion\nlet x = 1;\n```\n";
        assert_eq!(suggestion_from_body(body), Some("let x = 1;".to_string()));
    }

    #[test]
    fn only_an_exact_fence_is_a_suggestion() {
        assert_eq!(find_suggestion("```suggestion2\nlet x = 1;\n```"), None);
        assert_eq!(find_suggestion("see ```suggestion\nx\n```"), None);
        let open = find_suggestion("Try:\n```suggestion\nlet x = 1;").unwrap();
        assert_eq!((open.before, open.code), ("Try:\n", "let x = 1;"));
        let found = find_suggestion("```suggestion\r\na\r\nb\r\n```\nThanks").unwrap();
        assert_eq!((found.code, found.after), ("a\r\nb", "\nThanks"));
        assert_eq!(find_suggestion("```suggestion\n```").unwrap().code, "");
    }

    #[test]
    fn suggestion_from_body_absent_when_no_fence() {
        assert_eq!(suggestion_from_body("plain comment"), None);
    }
}
