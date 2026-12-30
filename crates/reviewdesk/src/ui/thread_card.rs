//! One review thread, drawn the same in Conversation and on the Diff.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    diff::DiffSide,
    h_flex,
    text::TextView,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, Div, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, Styled as _, StyledText, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{DiffAnchor, PullRequestState, ReviewVerdict, ThreadStatus, find_suggestion};

use crate::app::ReviewDesk;
use crate::code_colors::{self, within};
use crate::commands::{KEY_CONTEXT, Open, ToggleResolved};
use crate::composers::ComposerTarget;
use crate::messages::{age, line_words, sentence};
use crate::overview_body::split_markdown;
use crate::patch_index::CodeLine;
use crate::review_session::{ReviewCommentView, ThreadView};
use crate::review_writeback::ThreadsWrite;
use crate::ui::common::{Desk, act, avatar, muted, pill};
use crate::ui::composer::render_composer;
use crate::ui::files::position;
use crate::ui::picker::confirm_delete_comment;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CardPlace {
    /// `selected` marks the thread the keyboard acts on.
    Conversation {
        selected: bool,
    },
    Diff {
        selected: bool,
    },
}

pub(super) fn render_thread_card(
    thread: &ThreadView,
    place: CardPlace,
    desk: &Desk,
    _: &mut Window,
    cx: &App,
) -> AnyElement {
    let selected = match place {
        CardPlace::Conversation { selected } | CardPlace::Diff { selected } => selected,
    };
    let border = if selected {
        cx.theme().ring
    } else {
        cx.theme().border
    };
    let (pressed, on) = (thread.id.clone(), desk.clone());
    let lines = match place {
        CardPlace::Diff { .. } => thread.anchor.clone(),
        CardPlace::Conversation { .. } => None,
    };
    let mut card = v_flex()
        .id(SharedString::from(format!("thread-{}", thread.id.as_str())))
        // Keys act on the thread the reviewer used last, however they used it.
        .capture_any_mouse_down(move |_, _, cx| {
            on.update(cx, |desk, cx| {
                desk.conversation_cursor.follow(&pressed);
                if let Some(anchor) = &lines {
                    desk.select_commented(anchor, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .w_full()
        .gap_3()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(border)
        .bg(cx.theme().background)
        .children(render_header(thread, place, desk, cx));
    let folded = desk
        .upgrade()
        .is_some_and(|desk| desk.read(cx).is_folded(thread));
    if folded {
        let unsent = desk
            .upgrade()
            .is_some_and(|desk| desk.read(cx).has_unsent_in(thread, cx));
        return card
            .children(render_summary(thread, unsent, cx))
            .into_any_element();
    }
    // On the Diff the code is right above.
    if let (Some(anchor), CardPlace::Conversation { .. }) = (&thread.anchor, place) {
        let code = commented_code(anchor, desk, cx);
        card = card.children(render_code(&code, &language(anchor, desk, cx), cx));
    }
    for comment in thread.comments.iter() {
        card = card.child(render_comment(comment, thread, desk, cx));
    }
    // Timeline comments have no line to reply on.
    if thread.anchor.is_some()
        && let Some(reply) =
            render_open_composer(&ComposerTarget::Reply(thread.id.clone()), desk, cx)
    {
        card = card.child(div().w_full().pl(px(30.)).child(reply));
    }
    card.into_any_element()
}

/// One line of a resolved thread, enough to recognize it.
fn render_summary(thread: &ThreadView, unsent: bool, cx: &App) -> Option<Div> {
    let comment = thread.comments.first()?;
    let line = comment.body.lines().find(|line| !line.trim().is_empty())?;
    let drafts = thread.comments.iter().filter(|c| c.is_pending).count();
    let more = match thread.comments.len().saturating_sub(drafts) {
        0 | 1 => String::new(),
        2 => ", 1 reply".into(),
        count => format!(", {} replies", count - 1),
    };
    Some(
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                muted(format!("{}{more}: {line}", comment.author_login), cx)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .when(drafts > 0, |row| {
                row.child(pill("Draft", cx.theme().warning))
            })
            .when(unsent, |row| {
                row.child(pill("Unsent reply", cx.theme().warning))
            }),
    )
}

/// The composer for `target`, if the reviewer has it open.
pub(super) fn render_open_composer(target: &ComposerTarget, desk: &Desk, cx: &App) -> Option<Div> {
    let entity = desk.upgrade()?;
    let shell = entity.read(cx);
    let id = shell.view.selected_id.as_ref()?;
    let input = shell.composers.get(id, target)?.clone();
    let saving = target.is_saving(&shell.view.threads_writes);
    let takes_changes = shell
        .view
        .ready_detail()
        .is_some_and(|detail| detail.state == PullRequestState::Open);
    let same = shell.suggests_nothing(target, &input.read(cx).value());
    let focus = input.read(cx).focus_handle(cx);
    let (drawn, desk_too, grown) = (shell.painted.composer.clone(), desk.clone(), target.clone());
    let follow = canvas(
        move |bounds, window, _| {
            if !focus.is_focused(window) {
                return;
            }
            let before = drawn.replace(Some(bounds));
            if before.is_some_and(|before| bounds.size.height > before.size.height) {
                window.on_next_frame(move |_, cx| {
                    let follow = |desk: &mut ReviewDesk, cx: &mut Context<ReviewDesk>| {
                        desk.follow_composer(&grown, cx);
                    };
                    desk_too.update(cx, follow).ok();
                });
            }
        },
        |_, (), _, _| {},
    );
    let composer = render_composer(target, &input, saving, same, takes_changes, desk, cx);
    Some(composer.relative().child(follow.absolute().size_full()))
}

/// Where the thread is and what to do with it. A plain comment has neither.
fn render_header(thread: &ThreadView, place: CardPlace, desk: &Desk, cx: &App) -> Option<Div> {
    let anchor = thread.anchor.as_ref()?;
    let resolved = thread.status == ThreadStatus::Resolved;
    let selected = matches!(
        place,
        CardPlace::Conversation { selected: true } | CardPlace::Diff { selected: true }
    );
    // The keys act on the selected card only.
    let key = |key: &'static str| selected.then(|| div().text_xs().opacity(0.6).child(key));
    let mut row = h_flex().w_full().gap_2().items_center();
    row = match place {
        CardPlace::Conversation { .. } => {
            let target = anchor.clone();
            row.child(
                Button::new("thread-location")
                    .link()
                    .xsmall()
                    .label(location(anchor))
                    .tooltip("Show in Changes")
                    .on_click(act(desk, move |desk, _, cx| {
                        desk.show_in_changes(target.clone(), cx);
                    })),
            )
        }
        CardPlace::Diff { .. } => row.child(muted(sentence(&line_words(anchor)), cx)),
    };
    row = row.child(div().flex_1());
    match thread.status {
        ThreadStatus::Resolved => row = row.child(pill("Resolved", cx.theme().success)),
        ThreadStatus::Outdated => {
            row = row.child(pill("Outdated", cx.theme().muted_foreground));
        }
        ThreadStatus::Open => {}
    }
    if resolved {
        let id = thread.id.clone();
        let expanded = desk
            .upgrade()
            .is_some_and(|desk| !desk.read(cx).is_folded(thread));
        row = row.child(
            Button::new("thread-expand")
                .ghost()
                .xsmall()
                .label(if expanded { "Hide" } else { "Show" })
                .on_click(act(desk, move |desk, window, cx| {
                    desk.toggle_folded(&id, window, cx);
                })),
        );
        if !expanded {
            return Some(row);
        }
    }
    let is_draft = thread.comments.iter().all(|comment| comment.is_pending);
    let (replied, toggled) = (thread.id.clone(), thread.clone());
    row = row.child(
        Button::new("thread-reply")
            .ghost()
            .xsmall()
            .label("Reply")
            .children(key("↩"))
            .tooltip_with_action("Reply", &Open, Some(KEY_CONTEXT))
            .on_click(act(desk, move |desk, window, cx| {
                desk.open_composer(&ComposerTarget::Reply(replied.clone()), "", window, cx);
            })),
    );
    // GitHub cannot resolve a thread nobody else can see yet.
    let resolves = !is_draft && thread.status != ThreadStatus::Outdated;
    Some(row.when(resolves, |row| {
        row.child(
            Button::new("thread-resolve")
                .ghost()
                .xsmall()
                .label(if resolved { "Reopen" } else { "Resolve" })
                .children(key("X"))
                .tooltip_with_action(
                    if resolved {
                        "Reopen thread"
                    } else {
                        "Resolve thread"
                    },
                    &ToggleResolved,
                    Some(KEY_CONTEXT),
                )
                .on_click(act(desk, move |desk, window, cx| {
                    desk.toggle_resolved(&toggled, window, cx);
                })),
        )
    }))
}

fn render_comment(
    comment: &ReviewCommentView,
    thread: &ThreadView,
    desk: &Desk,
    cx: &App,
) -> AnyElement {
    let id = SharedString::from(format!("comment-{}", comment.id.as_str()));
    let anchor = thread.anchor.as_ref();
    let edit = ComposerTarget::Edit(comment.id.clone());
    let composer = render_open_composer(&edit, desk, cx);
    let is_editing = composer.is_some();
    let body = match composer {
        Some(composer) => composer.into_any_element(),
        None => {
            let is_short = desk
                .upgrade()
                .is_some_and(|desk| !desk.read(cx).long_comments.contains(&comment.id));
            let start = is_short.then(|| start_of(&comment.body)).flatten();
            let is_cut = start.is_some();
            let shown = start.as_deref().unwrap_or(&comment.body);
            let parts = body_parts(shown).into_iter().enumerate();
            v_flex()
                .w_full()
                .gap_2()
                .children(parts.map(|(ix, part)| {
                    match part {
                        BodyPart::Text(text) => TextView::markdown(
                            SharedString::from(format!("{id}-{ix}")),
                            SharedString::from(text.to_string()),
                        )
                        .text_sm()
                        .selectable(true)
                        .into_any_element(),
                        BodyPart::Suggestion(new) => {
                            let code = anchor.map(|anchor| commented_code(anchor, desk, cx));
                            let language = anchor.map(|anchor| language(anchor, desk, cx));
                            let copied = new.to_string();
                            let copy = Button::new(SharedString::from(format!("copy-{id}-{ix}")))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .label("Copy")
                                .on_click(act(desk, move |desk, _, cx| {
                                    desk.copy(copied.clone(), "Suggestion copied", cx);
                                }));
                            render_suggestion(
                                copy,
                                anchor,
                                &code.unwrap_or_default(),
                                new,
                                &language.unwrap_or_default(),
                                cx,
                            )
                        }
                    }
                }))
                .when(is_cut, |body| {
                    let opened = comment.id.clone();
                    body.child(
                        h_flex().child(
                            Button::new("comment-show-all")
                                .outline()
                                .xsmall()
                                .label("Show all of this comment")
                                .on_click(act(desk, move |desk, _, cx| {
                                    desk.long_comments.insert(opened.clone());
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .into_any_element()
        }
    };
    let is_draft = comment.is_pending;
    let sending = desk.upgrade().is_some_and(|desk| {
        let writes = &desk.read(cx).view.threads_writes;
        let sends = |write: &ThreadsWrite| matches!(write, ThreadsWrite::SubmitReview { .. });
        is_draft && writes.iter().any(sends)
    });
    let posted = comment.created_at.filter(|_| !is_draft);
    let mut meta = h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_medium()
                .child(comment.author_login.clone()),
        )
        .children(thread.verdict.map(|verdict| match verdict {
            ReviewVerdict::Approved => pill("Approved", cx.theme().success),
            ReviewVerdict::ChangesRequested => pill("Requested changes", cx.theme().danger),
        }))
        // Only its author sees a draft, and there the buttons need the room.
        .children(posted.map(|at| muted(age(at), cx).flex_none()));
    let group = SharedString::from(format!("comment-{id}"));
    if is_draft {
        meta = meta.child(pill("Draft", cx.theme().warning));
    }
    if comment.can_edit && !is_editing {
        let (text, deleted) = (comment.body.clone(), comment.id.clone());
        let buttons = h_flex()
            .flex_none()
            .ml_auto()
            .gap_2()
            .child(
                Button::new("comment-edit")
                    // The others only show under the pointer.
                    .tab_stop(is_draft)
                    .ghost()
                    .xsmall()
                    .label("Edit")
                    .disabled(sending)
                    .on_click(act(desk, move |desk, window, cx| {
                        desk.open_composer(&edit, &text, window, cx);
                    })),
            )
            .when(comment.can_delete, |row| {
                row.child(
                    Button::new("comment-delete")
                        .tab_stop(is_draft)
                        .ghost()
                        .xsmall()
                        .label("Delete")
                        .disabled(sending)
                        .on_click(act(desk, move |_, window, cx| {
                            confirm_delete_comment(deleted.clone(), is_draft, window, cx);
                        })),
                )
            })
            // Nobody else sees a draft, so changing it is the usual thing to do.
            .when(!is_draft, |row| {
                row.opacity(0.)
                    .group_hover(group.clone(), |row| row.opacity(1.))
            });
        meta = meta.child(buttons);
    }
    h_flex()
        .id(id)
        .group(group)
        .w_full()
        .gap_2()
        .items_start()
        .child(avatar(&comment.author_login, px(22.)))
        .child(v_flex().flex_1().min_w_0().gap_1().child(meta).child(body))
        .into_any_element()
}

/// A composer for a new thread, sitting under its line in the Diff.
pub(super) fn render_line_composer(anchor: &DiffAnchor, desk: &Desk, cx: &App) -> Option<Div> {
    let composer = render_open_composer(&ComposerTarget::Line(anchor.clone()), desk, cx)?;
    Some(
        v_flex()
            .w_full()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(muted(format!("Comment on {}", line_words(anchor)), cx))
            .child(composer),
    )
}

fn location(anchor: &DiffAnchor) -> String {
    format!("{}, {}", anchor.path, line_words(anchor))
}

/// The code a comment is about and a few lines before it.
fn commented_code(anchor: &DiffAnchor, desk: &Desk, cx: &App) -> Arc<[CodeLine]> {
    match desk.upgrade() {
        Some(desk) => desk.read(cx).session.commented_code(anchor),
        None => Arc::default(),
    }
}

fn language(anchor: &DiffAnchor, desk: &Desk, cx: &App) -> SharedString {
    let desk = desk.upgrade();
    let language = desk.and_then(|desk| desk.read(cx).session.language(&anchor.path));
    language.unwrap_or_else(|| "text".into())
}

/// A comment on a longer range shows only the end of it.
const MAX_CODE_LINES: usize = 12;

fn render_code(code: &[CodeLine], language: &SharedString, cx: &App) -> Option<Div> {
    let shown = &code[code.len().saturating_sub(MAX_CODE_LINES)..];
    if shown.is_empty() {
        return None;
    }
    let numbers = number_width(shown);
    let texts = shown.iter().map(|line| &*line.text);
    let texts = colored(texts, language, cx);
    let lines = shown.iter().zip(texts).map(|(line, text)| {
        let change = match (line.place.changed, line.place.side) {
            (false, _) => Change::None,
            (true, DiffSide::Original) => Change::Removed,
            (true, _) => Change::Added,
        };
        code_line(change, Some(line.place.line), numbers, text, cx)
    });
    Some(code_block(cx).py_1().children(lines))
}

/// Each line with its syntax colors. They are read as one text, so a string or
/// comment that goes on over several lines keeps its color.
fn colored<'a>(
    lines: impl Iterator<Item = &'a str>,
    language: &SharedString,
    cx: &App,
) -> Vec<StyledText> {
    let mut all = String::new();
    let mut ranges = Vec::new();
    for line in lines {
        let start = all.len();
        all.push_str(line);
        ranges.push(start..all.len());
        all.push('\n');
    }
    let texts = ranges.iter().map(|range| all[range.clone()].to_string());
    let texts: Vec<_> = texts.collect();
    let styles = code_colors::piece(language, all, cx);
    let colored = texts.into_iter().zip(ranges);
    colored
        .map(|(text, range)| StyledText::new(text).with_highlights(within(&styles, &range)))
        .collect()
}

/// Room for the longest line number.
fn number_width(code: &[CodeLine]) -> Pixels {
    let last = code.iter().map(|line| line.place.line).max().unwrap_or(0);
    px(8. * last.max(10).to_string().len() as f32)
}

#[derive(Clone, Copy)]
enum Change {
    None,
    Added,
    Removed,
}

fn code_block(cx: &App) -> Div {
    v_flex()
        .w_full()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().border)
        .overflow_hidden()
        .text_xs()
        .line_height(px(20.))
        .font_family(cx.theme().mono_font_family.clone())
}

fn code_line(
    change: Change,
    number: Option<usize>,
    numbers: Pixels,
    text: StyledText,
    cx: &App,
) -> Div {
    let (sign, color) = match change {
        Change::None => (" ", None),
        Change::Added => ("+", Some(cx.theme().success)),
        Change::Removed => ("−", Some(cx.theme().danger)),
    };
    h_flex()
        .w_full()
        .px_2()
        .gap_2()
        .items_start()
        .when_some(color, |row, color| row.bg(color.opacity(0.14)))
        .child(
            div()
                .flex_none()
                .w(numbers)
                .text_right()
                .text_color(cx.theme().muted_foreground)
                .children(number.map(|number| number.to_string())),
        )
        .child(
            div()
                .flex_none()
                .w(px(8.))
                .when_some(color, |sign, color| sign.text_color(color))
                .child(sign),
        )
        .child(div().flex_1().min_w_0().child(text))
}

/// A piece of a comment. GitHub's suggestion fences mean nothing to the Markdown
/// view, so they are drawn as the change they ask for.
#[derive(Debug, PartialEq, Eq)]
enum BodyPart<'a> {
    Text(&'a str),
    Suggestion(&'a str),
}

/// The start of a comment that is too long to draw whole each time.
fn start_of(body: &str) -> Option<String> {
    const SHOWN: usize = 2;
    // Most comments. This runs in every frame.
    if body.len() < 4096 {
        return None;
    }
    let chunks = split_markdown(body);
    (chunks.len() > SHOWN).then(|| {
        let shown = chunks.into_iter().take(SHOWN);
        shown.map(|chunk| chunk.text).collect()
    })
}

fn body_parts(body: &str) -> Vec<BodyPart<'_>> {
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(found) = find_suggestion(rest) {
        if !found.before.trim().is_empty() {
            parts.push(BodyPart::Text(found.before));
        }
        parts.push(BodyPart::Suggestion(found.code));
        rest = found.after;
    }
    if !rest.trim().is_empty() {
        parts.push(BodyPart::Text(rest));
    }
    parts
}

/// The lines a suggestion replaces, then its own.
fn render_suggestion(
    copy: Button,
    anchor: Option<&DiffAnchor>,
    code: &[CodeLine],
    new: &str,
    language: &SharedString,
    cx: &App,
) -> AnyElement {
    let old = code.iter().filter(|line| {
        anchor.is_some_and(|anchor| {
            let lines = anchor.start_line as usize..=anchor.end_line as usize;
            line.place.side == position(anchor).side() && lines.contains(&line.place.line)
        })
    });
    let old: Vec<_> = old.cloned().collect();
    let numbers = number_width(&old);
    let removed = colored(old.iter().map(|line| &*line.text), language, cx);
    let removed = old
        .iter()
        .zip(removed)
        .map(|(line, text)| code_line(Change::Removed, Some(line.place.line), numbers, text, cx));
    let added = colored(new.lines(), language, cx).into_iter();
    let added = added.map(|text| code_line(Change::Added, None, numbers, text, cx));
    code_block(cx)
        .child(
            h_flex()
                .pl_2()
                .pr_1()
                .py_0p5()
                .justify_between()
                .font_family(cx.theme().font_family.clone())
                .child(muted("Suggested change", cx))
                .child(copy),
        )
        .children(removed)
        .children(added)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use reviewdesk_core::DiffLineSide;

    use super::*;

    #[test]
    fn suggestions_split_from_the_text_around_them() {
        use BodyPart::{Suggestion, Text};
        assert_eq!(body_parts("plain"), [Text("plain")]);
        assert_eq!(
            body_parts("Try\n```suggestion\nlet x = 1;\n```\nok?"),
            [Text("Try\n"), Suggestion("let x = 1;"), Text("\nok?")]
        );
        assert_eq!(
            body_parts("```suggestion:-0+0\r\na\n```"),
            [Suggestion("a")]
        );
    }

    #[test]
    fn locations_name_one_line_or_a_range() {
        let mut anchor = DiffAnchor {
            path: "src/a.rs".into(),
            side: DiffLineSide::Right,
            start_line: 4,
            end_line: 4,
        };
        assert_eq!(location(&anchor), "src/a.rs, line 4");
        anchor.end_line = 9;
        assert_eq!(location(&anchor), "src/a.rs, lines 4 to 9");
        anchor.side = DiffLineSide::Left;
        assert_eq!(location(&anchor), "src/a.rs, removed lines 4 to 9");
    }
}
