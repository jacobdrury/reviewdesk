//! Text the reviewer is writing. It outlives the pane that shows it, so
//! switching tabs or a failed write never loses it.

use std::collections::HashMap;

use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::{App, AppContext as _, Context, Entity, Focusable as _, Subscription, Window};
use reviewdesk_core::{DiffAnchor, PullRequestId, ReviewCommentId, ThreadId};

use crate::app::ReviewDesk;
use crate::review_session::Intent;
use crate::review_writeback::ThreadsWrite;

/// What a composer writes to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ComposerTarget {
    /// The pull request's conversation. Posts at once.
    Timeline,
    /// The summary sent with the review.
    Summary,
    Reply(ThreadId),
    Edit(ReviewCommentId),
    Line(DiffAnchor),
}

impl ComposerTarget {
    /// The composer that a write came from.
    pub fn of_write(write: &ThreadsWrite) -> Option<Self> {
        match write {
            ThreadsWrite::AddDraft(comment) => Some(match &comment.reply_to_thread {
                Some(thread_id) => Self::Reply(thread_id.clone()),
                None => Self::Line(comment.anchor.clone()),
            }),
            ThreadsWrite::EditDraft { comment_id, .. }
            | ThreadsWrite::EditPosted { comment_id, .. } => Some(Self::Edit(comment_id.clone())),
            ThreadsWrite::SubmitReview { .. } => Some(Self::Summary),
            ThreadsWrite::TimelineComment(_) => Some(Self::Timeline),
            ThreadsWrite::DeleteDraft(_)
            | ThreadsWrite::DeletePosted { .. }
            | ThreadsWrite::DiscardReview
            | ThreadsWrite::SetStatus { .. } => None,
        }
    }

    pub fn is_saving(&self, writes: &[ThreadsWrite]) -> bool {
        writes
            .iter()
            .any(|write| Self::of_write(write).as_ref() == Some(self))
    }

    /// Composers the reviewer opens and closes, as opposed to ones that are
    /// always on screen.
    pub fn is_inline(&self) -> bool {
        !matches!(self, Self::Timeline | Self::Summary)
    }

    fn placeholder(&self) -> &'static str {
        match self {
            Self::Timeline => "Leave a comment",
            Self::Summary => "Summarize your review",
            Self::Reply(_) => "Write a reply",
            Self::Edit(_) => "Edit your comment",
            Self::Line(_) => "Write a comment",
        }
    }
}

struct Composer {
    input: Entity<TextareaState>,
    /// The comment an edit started from.
    original: Option<String>,
    _events: Subscription,
}

impl Composer {
    /// Whether closing it would lose something the reviewer wrote.
    fn has_unsent(&self, cx: &App) -> bool {
        let text = self.input.read(cx).value();
        let text = text.trim();
        let original = self.original.as_deref().unwrap_or_default();
        !text.is_empty() && text != original.trim()
    }
}

#[derive(Default)]
pub struct Composers {
    open: HashMap<(PullRequestId, ComposerTarget), Composer>,
    /// Discarded texts, for Undo.
    discarded: HashMap<(PullRequestId, ComposerTarget), Composer>,
}

impl Composers {
    pub fn get(
        &self,
        id: &PullRequestId,
        target: &ComposerTarget,
    ) -> Option<&Entity<TextareaState>> {
        self.open
            .get(&(id.clone(), target.clone()))
            .map(|composer| &composer.input)
    }

    /// Diff lines with an open composer on this pull request.
    pub fn lines<'a>(&'a self, id: &'a PullRequestId) -> impl Iterator<Item = &'a DiffAnchor> {
        self.open
            .keys()
            .filter_map(move |(owner, target)| match target {
                ComposerTarget::Line(anchor) if owner == id => Some(anchor),
                _ => None,
            })
    }

    /// The focused inline composer, if nothing new is written in it.
    pub fn focused_unused(
        &self,
        id: &PullRequestId,
        window: &Window,
        cx: &App,
    ) -> Option<ComposerTarget> {
        let mut open = self.open.iter();
        let ((_, target), _) = open.find(|((owner, target), composer)| {
            owner == id
                && target.is_inline()
                && composer.input.focus_handle(cx).is_focused(window)
                && !composer.has_unsent(cx)
        })?;
        Some(target.clone())
    }

    /// Closes a composer whose text was not sent. Returns whether that discards
    /// something the reviewer wrote.
    pub fn cancel(&mut self, id: &PullRequestId, target: &ComposerTarget, cx: &App) -> bool {
        let key = (id.clone(), target.clone());
        let Some(composer) = self.open.remove(&key) else {
            return false;
        };
        let loses = composer.has_unsent(cx);
        if loses {
            self.discarded.insert(key, composer);
        }
        loses
    }

    /// Opens a composer again with the text it had. One opened since then wins.
    pub fn restore(&mut self, id: &PullRequestId, target: &ComposerTarget) {
        let key = (id.clone(), target.clone());
        if let Some(composer) = self.discarded.remove(&key) {
            self.open.entry(key).or_insert(composer);
        }
    }

    /// Everything written but not sent, with its text.
    fn unsent<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (&'a PullRequestId, &'a ComposerTarget, String)> {
        self.open.iter().filter_map(|((id, target), composer)| {
            let text = || composer.input.read(cx).value().to_string();
            composer.has_unsent(cx).then(|| (id, target, text()))
        })
    }

    /// Comments, replies, and edits on this pull request that are not drafts
    /// yet, in a stable order.
    pub fn unsent_comments(&self, id: &PullRequestId, cx: &App) -> Vec<(ComposerTarget, String)> {
        let unsent = self.unsent(cx);
        let mut comments: Vec<_> = unsent
            .filter(|(owner, target, _)| *owner == id && target.is_inline())
            .map(|(_, target, text)| (target.clone(), text))
            .collect();
        comments.sort_by_key(|(target, _)| format!("{target:?}"));
        comments
    }

    /// How many texts are waiting on each pull request.
    pub fn unsent_counts(&self, cx: &App) -> HashMap<PullRequestId, u32> {
        let mut counts = HashMap::new();
        for ((id, _), composer) in &self.open {
            if composer.has_unsent(cx) {
                *counts.entry(id.clone()).or_default() += 1;
            }
        }
        counts
    }

    pub fn remove(&mut self, id: &PullRequestId, target: &ComposerTarget) {
        self.open.remove(&(id.clone(), target.clone()));
    }

    /// The composer for `target`, created with `text` when it is not open.
    pub fn ensure(
        &mut self,
        id: &PullRequestId,
        target: &ComposerTarget,
        text: &str,
        window: &mut Window,
        cx: &mut Context<ReviewDesk>,
    ) -> Entity<TextareaState> {
        let key = (id.clone(), target.clone());
        if let Some(composer) = self.open.get(&key) {
            return composer.input.clone();
        }
        let text = text.to_string();
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder(target.placeholder())
                .default_value(text.clone())
        });
        // Writing goes on after the text that is already there.
        input.update(cx, |input, cx| {
            input.set_selected_range(text.len()..text.len(), cx);
        });
        let original = matches!(target, ComposerTarget::Edit(_)).then_some(text);
        let submit = target.clone();
        let events = cx.subscribe_in(&input, window, move |desk, _, event, window, cx| {
            match event {
                InputEvent::PressEnter {
                    secondary: true, ..
                } => desk.submit_composer(&submit, window, cx),
                // The submit button enables with the first character.
                InputEvent::Change => cx.notify(),
                _ => {}
            }
        });
        self.open.insert(
            key,
            Composer {
                input: input.clone(),
                original,
                _events: events,
            },
        );
        input
    }
}

/// The write a finished composer asks for. The review summary is not here
/// because it also needs a verdict.
pub fn composer_intent(target: &ComposerTarget, body: String) -> Option<Intent> {
    Some(match target {
        ComposerTarget::Timeline => Intent::PublishTimelineComment { body },
        ComposerTarget::Reply(thread_id) => Intent::ReplyToThread {
            thread_id: thread_id.clone(),
            body,
        },
        ComposerTarget::Edit(comment_id) => Intent::EditComment {
            comment_id: comment_id.clone(),
            body,
        },
        ComposerTarget::Line(anchor) => Intent::AddDiffReviewComment {
            anchor: anchor.clone(),
            body,
        },
        ComposerTarget::Summary => return None,
    })
}

#[cfg(test)]
mod tests {
    use reviewdesk_core::{
        DiffLineSide, PendingDiffReviewComment, ReviewSubmitEvent, TimelineConversationComment,
    };

    use super::*;

    #[test]
    fn a_write_marks_only_its_own_composer_as_saving() {
        let anchor = DiffAnchor {
            path: "a.rs".into(),
            side: DiffLineSide::Right,
            start_line: 3,
            end_line: 4,
        };
        let draft = |reply_to_thread| {
            ThreadsWrite::AddDraft(PendingDiffReviewComment {
                reply_to_thread,
                anchor: anchor.clone(),
                body: "x".into(),
            })
        };
        let thread = ThreadId::new("t");
        let comment = ReviewCommentId::new("c");
        let cases = [
            (draft(None), ComposerTarget::Line(anchor.clone())),
            (
                draft(Some(thread.clone())),
                ComposerTarget::Reply(thread.clone()),
            ),
            (
                ThreadsWrite::EditDraft {
                    comment_id: comment.clone(),
                    body: "x".into(),
                },
                ComposerTarget::Edit(comment.clone()),
            ),
            (
                ThreadsWrite::SubmitReview {
                    event: ReviewSubmitEvent::Approve,
                    summary_body: None,
                },
                ComposerTarget::Summary,
            ),
            (
                ThreadsWrite::TimelineComment(TimelineConversationComment { body: "x".into() }),
                ComposerTarget::Timeline,
            ),
        ];
        for (write, target) in &cases {
            for (_, other) in &cases {
                assert_eq!(
                    other.is_saving(std::slice::from_ref(write)),
                    other == target
                );
            }
        }
        assert_eq!(ComposerTarget::of_write(&ThreadsWrite::DiscardReview), None);
    }
}
