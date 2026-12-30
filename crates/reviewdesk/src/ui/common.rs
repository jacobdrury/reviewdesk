//! Pieces that more than one pane draws.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::Scrollbar,
    spinner::Spinner,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Bounds, ClickEvent, Context,
    Div, EmptyView, Hsla, InteractiveElement as _, IntoElement, ListState, ParentElement as _,
    Pixels, Rgba, SharedString, Stateful, StatefulInteractiveElement as _, Styled, TextStyle,
    UniformListScrollHandle, WeakEntity, Window, canvas, div, hsla, list,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{ProviderError, PullRequestLabel, ReviewState};

use crate::app::ReviewDesk;
use crate::commands::BRANCH_COPIED;
use crate::diff_cursor::DrawnAt;
use crate::messages::describe_error;
use crate::review_session::Intent;

pub(super) type Desk = WeakEntity<ReviewDesk>;

/// Click handler that sends an intent.
pub(super) fn send(
    desk: &Desk,
    intent: impl Fn() -> Intent + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    act(desk, move |desk, _, cx| desk.dispatch(intent(), cx))
}

/// Click handler that calls into the shell.
pub(super) fn act(
    desk: &Desk,
    run: impl Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let desk = desk.clone();
    move |_, window, cx| {
        // A row can hold buttons, and their clicks must not open the row.
        cx.stop_propagation();
        desk.update(cx, |desk, cx| run(desk, window, cx)).ok();
    }
}

// Backgrounds come from the text color, so they show on every theme.
pub(super) fn raised(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.04)
}

pub(super) fn hovered(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.06)
}

pub(super) fn selected(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.12)
}

pub(super) fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

pub(super) fn section_title(text: impl Into<SharedString>, cx: &App) -> Div {
    muted(text, cx).font_medium()
}

/// Hues and lightness far enough apart to tell people by.
const AVATAR_COLORS: [(f32, f32); 10] = [
    (4., 0.44),
    (28., 0.38),
    (48., 0.32),
    (92., 0.32),
    (150., 0.30),
    (184., 0.32),
    (208., 0.42),
    (238., 0.52),
    (276., 0.46),
    (326., 0.42),
];

/// Initial on a color that stays the same for each person.
pub(super) fn avatar(login: &str, size: Pixels) -> Div {
    let hash = login
        .bytes()
        .fold(7_u32, |hash, byte| hash.wrapping_mul(31) ^ u32::from(byte));
    let (hue, lightness) = AVATAR_COLORS[hash as usize % AVATAR_COLORS.len()];
    let initial = login.chars().next().unwrap_or('?').to_uppercase();
    div()
        .flex_none()
        .size(size)
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(hue / 360., 0.5, lightness, 1.))
        .text_color(hsla(0., 0., 1., 1.))
        .text_size(size * 0.5)
        .font_medium()
        .child(initial.to_string())
}

pub(super) fn pill(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(color.opacity(0.5))
        .bg(color.opacity(0.12))
        .text_xs()
        .font_medium()
        .text_color(color)
        .child(text.into())
}

/// Comments the reviewer wrote on a pull request and has not sent yet.
/// Drafts and open composers that nobody else can see yet.
pub(super) fn drafts_pill(count: u32, cx: &App) -> Option<Div> {
    let words = match count {
        0 => return None,
        1 => "1 draft".to_string(),
        count => format!("{count} drafts"),
    };
    Some(pill(words, cx.theme().warning))
}

/// The shortcut on a button that sends what was written.
pub(super) fn send_key() -> Div {
    div().text_xs().opacity(0.6).child("⌘↩")
}

/// Shows `words` when the pointer rests on `el`.
pub(super) fn hint(
    id: &'static str,
    words: impl Into<SharedString>,
    el: impl IntoElement,
) -> impl IntoElement {
    let words = words.into();
    div()
        .id(id)
        .flex_none()
        .tooltip(move |window, cx| Tooltip::new(words.clone()).build(window, cx))
        .child(el)
}

/// One line of text that shows the rest in a tooltip when it does not fit.
pub(super) fn title_line(id: &'static str, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    let drawn: Rc<Cell<Option<(Pixels, TextStyle)>>> = Rc::default();
    let (noted, shown) = (drawn.clone(), text.clone());
    div()
        .id(id)
        .relative()
        .min_w_0()
        .truncate()
        .child(shown)
        .child(
            canvas(
                move |bounds, window, _| {
                    noted.set(Some((bounds.size.width, window.text_style())));
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .tooltip(move |window, cx| {
            let fits = drawn.take().is_some_and(|(width, style)| {
                let size = style.font_size.to_pixels(window.rem_size());
                let run = style.to_run(text.len());
                let line = window
                    .text_system()
                    .shape_line(text.clone(), size, &[run], None);
                line.width <= width
            });
            if fits {
                return cx.new(|_| EmptyView).into();
            }
            Tooltip::new(text.clone()).build(window, cx)
        })
}

/// A label with its GitHub color as a dot. The text keeps the theme's color,
/// because label colors are often unreadable as text.
pub(super) fn label_pill(label: &PullRequestLabel, cx: &App) -> Div {
    label_pill_with(label, label_dot(label_color(&label.color), cx), cx)
}

/// A label with something else in place of its dot.
pub(super) fn label_pill_with(label: &PullRequestLabel, lead: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px_1p5()
        .rounded_full()
        .border_1()
        // The theme's border color can match a selected row.
        .border_color(cx.theme().foreground.opacity(0.2))
        .child(lead)
        .child(
            div()
                .max_w(px(140.))
                .truncate()
                .text_xs()
                .child(label.name.clone()),
        )
}

pub(super) fn label_dot(color: Option<Hsla>, cx: &App) -> Div {
    div()
        .flex_none()
        .size(px(7.))
        .rounded_full()
        .bg(color.unwrap_or(cx.theme().muted_foreground))
}

pub(super) fn label_color(hex: &str) -> Option<Hsla> {
    let hex = hex.trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    Rgba::try_from(format!("#{hex}").as_str())
        .ok()
        .map(Into::into)
}

pub(super) fn review_state_symbol(state: ReviewState, is_draft: bool) -> IconName {
    match state {
        _ if is_draft => IconName::GitPullRequestDraft,
        ReviewState::Approved => IconName::UserCheck,
        ReviewState::ChangesRequested => IconName::UserX,
        ReviewState::Pending => IconName::Eye,
        ReviewState::Commented => IconName::MessageSquare,
        ReviewState::Dismissed | ReviewState::Unknown => IconName::Minus,
    }
}

pub(super) fn review_state_color(state: ReviewState, is_draft: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    match state {
        _ if is_draft => theme.muted_foreground,
        ReviewState::Approved => theme.success,
        ReviewState::ChangesRequested => theme.danger,
        ReviewState::Pending => theme.warning,
        ReviewState::Commented | ReviewState::Dismissed | ReviewState::Unknown => {
            theme.muted_foreground
        }
    }
}

pub(super) fn review_state_icon(state: ReviewState, is_draft: bool, cx: &App) -> Icon {
    Icon::new(review_state_symbol(state, is_draft))
        .xsmall()
        .text_color(review_state_color(state, is_draft, cx))
}

fn centered() -> Div {
    v_flex()
        .size_full()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
}

pub(super) fn loading(text: &'static str, cx: &App) -> AnyElement {
    let words = centered().child(
        h_flex()
            .gap_2()
            .items_center()
            .child(Spinner::new().small())
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            ),
    );
    after_a_moment(text, words)
}

/// Shows `el` only when it stays for a moment. Most answers arrive sooner, and
/// it would only flash.
pub(super) fn after_a_moment(
    id: &'static str,
    el: impl IntoElement + Styled + 'static,
) -> AnyElement {
    const WAIT: Duration = Duration::from_millis(250);
    el.with_animation(id, Animation::new(WAIT), |el, passed| {
        el.opacity(if passed < 1. { 0. } else { 1. })
    })
    .into_any_element()
}

/// A branch name that a click copies.
pub(super) fn copies_branch(name: &str, el: Stateful<Div>, desk: &Desk) -> Stateful<Div> {
    let name = name.to_string();
    let full = SharedString::from(format!("Copy {name}"));
    el.cursor_pointer()
        .hover(|el| el.underline())
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
        .on_click(act(desk, move |desk, _, cx| {
            desk.copy(name.clone(), BRANCH_COPIED, cx);
        }))
}

/// Says what failed, why, and offers another try.
pub(super) fn failed(
    what: &'static str,
    error: &ProviderError,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    empty(what, describe_error(error), cx)
        .child(
            Button::new("retry")
                .outline()
                .small()
                .icon(IconName::RefreshCw)
                .label("Try again")
                .on_click(retry),
        )
        .into_any_element()
}

pub(super) fn empty(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> Div {
    centered().child(
        v_flex()
            .max_w(px(440.))
            .gap_1()
            .items_center()
            .text_center()
            .child(div().text_sm().font_medium().child(title.into()))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail.into()),
            ),
    )
}

/// Fills its parent and notes where the parent was drawn.
pub(super) fn note_bounds(drawn: &DrawnAt) -> impl IntoElement {
    let drawn = drawn.clone();
    tell_bounds(move |bounds| drawn.set(Some(bounds)))
}

/// Fills its parent and tells `note` where the parent is drawn.
pub(super) fn tell_bounds(note: impl FnOnce(Bounds<Pixels>) + 'static) -> impl IntoElement {
    canvas(move |bounds, _, _| note(bounds), |_, (), _, _| {})
        .absolute()
        .top_0()
        .left_0()
        .size_full()
}

/// A list whose rows have different heights, with its scrollbar.
///
/// GPUI forgets the estimated height of unseen rows on first layout and on
/// every width change, and then the wheel stops early. The canvas puts the
/// estimate back after each layout.
pub(super) fn row_list(
    state: &ListState,
    row_height: Pixels,
    render: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
) -> Div {
    let hinted = state.clone();
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(list(state.clone(), render).size_full())
        .child(
            canvas(
                move |_, _, _| {
                    hinted.with_uniform_item_height(row_height);
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_0(),
        )
        .child(Scrollbar::vertical(state))
}

/// Wraps a `uniform_list` so it fills the pane, with its scrollbar.
pub(super) fn scrolling(rows: impl IntoElement, scroll: &UniformListScrollHandle) -> Div {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(rows)
        .child(Scrollbar::vertical(scroll))
}

/// Pane header strip with a bottom border.
pub(super) fn header_bar(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .w_full()
        .h(px(40.))
        .px_4()
        .gap_2()
        .items_center()
        .border_b_1()
        .border_color(cx.theme().border)
}

/// Ghost icon button used for removing one item from a set.
pub(super) fn remove_button(id: impl Into<SharedString>, tooltip: String) -> Button {
    Button::new(id.into())
        .ghost()
        .xsmall()
        .compact()
        .icon(IconName::Close)
        .tooltip(tooltip)
}

pub(super) fn disclosure(open: bool, cx: &App) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .xsmall()
    .text_color(cx.theme().muted_foreground)
}

/// A row in a list pane: full width, with hover and cursor backgrounds.
pub(super) fn list_row(is_selected: bool, cx: &App) -> Div {
    div()
        .w_full()
        .border_b_1()
        .border_color(cx.theme().border.opacity(0.5))
        .when(is_selected, |row| row.bg(selected(cx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_colors_parse_with_or_without_a_hash() {
        assert!(label_color("d73a4a").is_some());
        assert_eq!(label_color("#d73a4a"), label_color("d73a4a"));
        assert_eq!(label_color(""), None);
        assert_eq!(label_color("zzzzzz"), None);
    }
}
