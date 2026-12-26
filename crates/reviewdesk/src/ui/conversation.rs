//! Conversation tab: every thread in one list, with a composer docked below.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    v_flex,
};
use gpui_kit::{
    AnyElement, Context, IntoElement, ListOffset, ParentElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::ThreadStatus;

use crate::app::{Reveal, ReviewDesk};
use crate::commands::{KEY_CONTEXT, ToggleHideResolved};
use crate::composers::ComposerTarget;
use crate::review_session::{Intent, LoadState, SessionView};
use crate::ui::common::{empty, failed, header_bar, loading, muted, row_list, send, tell_bounds};
use crate::ui::composer::render_composer;
use crate::ui::thread_card::{CardPlace, render_thread_card};

/// Reading width, so long comments do not stretch across a wide window.
const MAX_WIDTH: f32 = 880.;
/// Height of a thread with one short comment, used until a row is measured.
const ROW_HEIGHT: f32 = 130.;

pub(super) fn render_conversation(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    match &view.threads {
        LoadState::Idle | LoadState::Loading => return loading("Loading conversation…", cx),
        LoadState::Error(error) => {
            return failed(
                "Could not load the conversation",
                error,
                send(&entity, || Intent::Refresh),
                cx,
            );
        }
        LoadState::Ready(()) => {}
    }
    let Some(id) = &view.selected_id else {
        return div().into_any_element();
    };

    let threads = desk.conversation_threads();
    desk.conversation.sync(id, &threads);
    if std::mem::take(&mut desk.reveal_last_thread)
        && let Some(last) = threads.len().checked_sub(1)
    {
        // Its height is not known yet. From the last row the list fills upward.
        desk.conversation.state.scroll_to(ListOffset {
            item_ix: last,
            offset_in_item: px(0.),
        });
    }
    if let Some(id) = desk.grown_thread.take() {
        desk.reveal_card(&id, Reveal::Bottom, window, cx);
    }
    let cursor = desk
        .conversation_cursor
        .resolve(threads.len(), |ix| threads[ix].id.clone());
    let input = desk
        .composers
        .ensure(id, &ComposerTarget::Timeline, "", window, cx);

    let resolved = view
        .shared_threads
        .iter()
        .filter(|thread| thread.status == ThreadStatus::Resolved)
        .count();
    let count = match view.unresolved_count() {
        0 => "No unresolved threads".to_string(),
        1 => "1 unresolved thread".to_string(),
        count => format!("{count} unresolved threads"),
    };
    let on_code = view.shared_threads.iter();
    let on_code = on_code.filter(|thread| thread.anchor.is_some()).count();
    let count = match view.shared_threads.len() - on_code {
        0 => count,
        1 => format!("{count}, 1 comment"),
        comments => format!("{count}, {comments} comments"),
    };
    let header = header_bar(cx)
        .child(muted(count, cx))
        .child(div().flex_1())
        .when(resolved > 0, |row| {
            row.child(
                Button::new("toggle-resolved")
                    .ghost()
                    .small()
                    .label(if view.hide_resolved_threads {
                        format!("Show {resolved} resolved")
                    } else {
                        format!("Hide {resolved} resolved")
                    })
                    .tooltip_with_action(
                        "Show or hide resolved threads",
                        &ToggleHideResolved,
                        Some(KEY_CONTEXT),
                    )
                    .on_click(send(&entity, || Intent::ToggleHideResolvedThreads)),
            )
        });

    let list = if threads.is_empty() {
        let detail = if view.hide_resolved_threads && resolved > 0 {
            "Every thread is resolved."
        } else {
            "Write one below, or comment on a line in Changes."
        };
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(empty("No comments", detail, cx))
    } else {
        let last = threads.len() - 1;
        let entity = entity.clone();
        let selected = desk.painted.card.clone();
        let drawn = desk.conversation.drawn.clone();
        row_list(
            &desk.conversation.state,
            px(ROW_HEIGHT),
            move |ix, window, cx| {
                let Some(thread) = threads.get(ix) else {
                    return div().into_any_element();
                };
                let is_selected = cursor == Some(ix);
                let place = CardPlace::Conversation {
                    selected: is_selected,
                };
                let (selected, drawn) = (selected.clone(), drawn.clone());
                div()
                    .w_full()
                    .px_4()
                    .pt_3()
                    .when(ix == last, |row| row.pb_4())
                    .child(
                        div()
                            .w_full()
                            .max_w(px(MAX_WIDTH))
                            .mx_auto()
                            .relative()
                            .child(render_thread_card(thread, place, &entity, window, cx))
                            .child(tell_bounds(move |at| {
                                if is_selected {
                                    selected.set(Some(at));
                                }
                                drawn.borrow_mut().insert(ix, at);
                            })),
                    )
                    .into_any_element()
            },
        )
    };

    let saving = ComposerTarget::Timeline.is_saving(&view.threads_writes);
    v_flex()
        .size_full()
        .min_h_0()
        .when(!view.shared_threads.is_empty(), |pane| pane.child(header))
        .child(list)
        .child(
            div()
                .flex_none()
                .w_full()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().background)
                .child(
                    div()
                        .w_full()
                        .max_w(px(MAX_WIDTH))
                        .mx_auto()
                        .child(render_composer(
                            &ComposerTarget::Timeline,
                            &input,
                            saving,
                            false,
                            false,
                            &entity,
                            cx,
                        )),
                ),
        )
        .into_any_element()
}
