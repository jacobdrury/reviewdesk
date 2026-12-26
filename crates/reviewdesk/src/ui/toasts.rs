//! What just happened, at the bottom of the sidebar.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, button::Button, h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
};

use crate::app::{ReviewDesk, Toast};
use crate::review_session::NoticeKind;
use crate::ui::common::{Desk, act, remove_button};
use crate::ui::sidebar::SIDEBAR_WIDTH;

/// The newest message, with the newest failure and the newest thing to undo
/// when a later message would hide them. Older ones wait underneath, so a row
/// of quick actions never piles up cards.
pub(crate) fn render_toasts(desk: &ReviewDesk, cx: &Context<ReviewDesk>) -> Option<AnyElement> {
    let newest = desk.toasts.iter().rfind(|toast| !toast.quiet)?;
    let failed = |toast: &&Toast| toast.kind == NoticeKind::Error && !toast.quiet;
    let failure = desk.toasts.iter().rfind(failed);
    let failure = failure.filter(|toast| toast.key != newest.key);
    let can_undo = |toast: &&Toast| matches!(toast.kind, NoticeKind::Undo(_)) && !toast.quiet;
    let undo = desk.toasts.iter().rfind(can_undo);
    let undo = undo.filter(|toast| newest.kind != NoticeKind::Error && toast.key != newest.key);
    let entity = cx.entity().downgrade();
    let shown: Vec<_> = if desk.sidebar_open {
        failure.into_iter().chain(undo).chain([newest]).collect()
    } else {
        // The title bar has room for one.
        vec![failure.unwrap_or(newest)]
    };
    Some(
        v_flex()
            .absolute()
            .map(|place| {
                if desk.sidebar_open {
                    place.left(px(8.)).bottom(px(8.)).w(SIDEBAR_WIDTH - px(17.))
                } else {
                    // Over the title bar.
                    place.top(px(2.)).left_0().w_full().items_center()
                }
            })
            .gap_2()
            .children(
                shown
                    .into_iter()
                    .map(|toast| render_toast(toast, desk.sidebar_open, &entity, cx)),
            )
            .into_any_element(),
    )
}

fn render_toast(toast: &Toast, fills: bool, desk: &Desk, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let key = toast.key;
    let icon = match toast.kind {
        NoticeKind::Success | NoticeKind::Reviewed(_) | NoticeKind::AllViewed => {
            Some((IconName::CircleCheck, theme.success))
        }
        NoticeKind::Error => Some((IconName::CircleX, theme.danger)),
        NoticeKind::Hint | NoticeKind::Undo(_) => None,
    };
    let next = match &toast.kind {
        NoticeKind::AllViewed => {
            let button = Button::new("viewed-review").outline().xsmall();
            let button = button.label("Review").tooltip("Finish your review (R)");
            Some(button.on_click(act(desk, move |desk, window, cx| {
                desk.open_review(window, cx);
            })))
        }
        NoticeKind::Reviewed(thread) => {
            let thread = thread.clone();
            let button = Button::new("reviewed-done").outline().xsmall();
            let button = button
                .label("Mark as done")
                .tooltip("Takes it out of the Inbox");
            Some(button.on_click(act(desk, move |desk, _, cx| {
                desk.dismiss_toast(key, cx);
                desk.finish_notification(thread.clone(), cx);
            })))
        }
        _ => None,
    };
    h_flex()
        .id(("toast", key))
        .occlude()
        .map(|card| {
            if fills {
                card.w_full()
            } else {
                card.max_w(px(520.))
            }
        })
        // Hidden, the sidebar leaves only the title bar.
        .min_h(px(28.))
        .pl_2p5()
        .pr_1p5()
        .map(|card| if fills { card.py_1() } else { card.py_px() })
        .gap_2()
        .items_center()
        // Beside the words, not the button under them.
        .when(fills && next.is_some(), |card| card.items_start())
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_md()
        .children(icon.map(|(icon, color)| {
            let icon = Icon::new(icon).xsmall().text_color(color);
            h_flex().flex_none().h(px(20.)).items_center().child(icon)
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                // The sidebar has no room for both next to each other.
                .map(|words| {
                    if fills {
                        words.v_flex().items_start().gap_1()
                    } else {
                        words.h_flex().gap_2()
                    }
                })
                .text_sm()
                .child(div().min_w_0().child(toast.message.clone()))
                .children(next),
        )
        .when(matches!(toast.kind, NoticeKind::Undo(_)), |row| {
            row.child(
                Button::new("undo")
                    .outline()
                    .xsmall()
                    .label("Undo")
                    .tooltip("Undo (⌘Z)")
                    .on_click(act(desk, move |desk, window, cx| {
                        desk.undo(Some(key), window, cx);
                    })),
            )
        })
        .when(toast.kind == NoticeKind::Error, |row| {
            row.child(
                remove_button("dismiss", "Dismiss".into())
                    .on_click(act(desk, move |desk, _, cx| desk.dismiss_toast(key, cx))),
            )
        })
        .into_any_element()
}
