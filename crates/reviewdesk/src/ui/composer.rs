//! A text box with its buttons, as shown in Conversation, threads, and the Diff.

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Textarea, TextareaState},
    v_flex,
};
use gpui_kit::{
    App, Div, Entity, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _,
};

use reviewdesk_core::DiffLineSide;

use crate::composers::ComposerTarget;
use crate::ui::common::{Desk, act, muted, send_key};

const DRAFT_HINT: &str = "Sent with your review";

/// Takes what it needs from the desk as values: Conversation draws it while the
/// desk is being updated, and reading the desk then aborts the app.
pub(super) fn render_composer(
    target: &ComposerTarget,
    input: &Entity<TextareaState>,
    saving: bool,
    suggests_nothing: bool,
    takes_changes: bool,
    desk: &Desk,
    cx: &App,
) -> Div {
    let (submit, hint) = match target {
        ComposerTarget::Timeline => ("Comment", "Everyone sees this right away"),
        ComposerTarget::Edit(_) => ("Save", ""),
        ComposerTarget::Reply(_) => ("Add reply", DRAFT_HINT),
        ComposerTarget::Line(_) => ("Add comment", DRAFT_HINT),
        ComposerTarget::Summary => ("Submit", ""),
    };
    let hint = if saving { "Saving…" } else { hint };
    let text = input.read(cx).value();
    let hint = if suggests_nothing {
        "Edit the code first"
    } else {
        hint
    };
    let empty = text.trim().is_empty() || suggests_nothing;
    let has_code = text.contains("```");
    // Nobody can take over a change to a line that is gone.
    let suggests = match target {
        ComposerTarget::Line(anchor)
            if takes_changes
                && anchor.side == DiffLineSide::Right
                && !text.contains("```suggestion") =>
        {
            Some(anchor.clone())
        }
        _ => None,
    };
    let (submitted, closed) = (target.clone(), target.clone());
    v_flex()
        .w_full()
        .gap_2()
        .child(
            div()
                .w_full()
                .when(has_code, |el| {
                    el.font_family(cx.theme().mono_font_family.clone())
                })
                .child(Textarea::new(input).disabled(saving)),
        )
        .child(
            // In a narrow card the last two buttons go below the hint.
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_2()
                .items_center()
                .child(muted(hint, cx).flex_grow(1.).whitespace_nowrap())
                .when_some(suggests, |row, anchor| {
                    row.child(
                        Button::new("composer-suggest")
                            .ghost()
                            .small()
                            .label("Suggest a change")
                            .tooltip("Adds the code for you to edit")
                            .disabled(saving)
                            .on_click(act(desk, move |desk, window, cx| {
                                desk.suggest_change(&anchor, window, cx);
                            })),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .ml_auto()
                        .gap_2()
                        .when(target.is_inline(), |row| {
                            row.child(
                                Button::new("composer-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .disabled(saving)
                                    .on_click(act(desk, move |desk, window, cx| {
                                        desk.close_composer(&closed, window, cx);
                                    })),
                            )
                        })
                        .child(
                            Button::new("composer-submit")
                                .primary()
                                .small()
                                .label(submit)
                                .child(send_key())
                                .loading(saving)
                                .disabled(empty || saving)
                                .on_click(act(desk, move |desk, window, cx| {
                                    desk.submit_composer(&submitted, window, cx);
                                })),
                        ),
                ),
        )
        .text_color(cx.theme().foreground)
}
