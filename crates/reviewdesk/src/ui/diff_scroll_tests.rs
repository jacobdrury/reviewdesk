//! Wheel scrolling through a multi-file Diff, as the Changes tab mounts it.
//!
//! GPUI's `list` drops its row-height estimates on first layout and on every
//! width change. If gpui-kit does not restore them, unseen rows count as 0px
//! and the wheel stops at the last rendered row.

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render, ScrollDelta,
    ScrollEvent, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};

const FILES: usize = 12;
const LINES: usize = 60;

type RenderedFiles = Rc<RefCell<BTreeSet<String>>>;

struct Host {
    state: Entity<DiffState>,
    rendered: RenderedFiles,
    width: Pixels,
    soft_wrap: bool,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rendered = self.rendered.clone();
        div().w(self.width).h(px(300.)).child(
            Diff::new(&self.state)
                .size_full()
                .soft_wrap(self.soft_wrap)
                .render_header_suffix(move |file, _, _| {
                    rendered.borrow_mut().insert(file.path().to_string());
                    div()
                }),
        )
    }
}

fn path(file: usize) -> String {
    format!("file_{file:02}.txt")
}

fn long_patch() -> Vec<DiffFile> {
    let text = (0..FILES)
        .map(|file| {
            let path = path(file);
            let old = (0..LINES)
                .map(|line| format!("-old {line} {}\n", "word ".repeat(40)))
                .collect::<String>();
            let new = (0..LINES)
                .map(|line| format!("+new {line} {}\n", "word ".repeat(40)))
                .collect::<String>();
            format!("--- a/{path}\n+++ b/{path}\n@@ -1,{LINES} +1,{LINES} @@\n{old}{new}")
        })
        .collect::<String>();
    DiffFile::parse(&text).expect("valid patch")
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn mount(
    cx: &mut TestAppContext,
    soft_wrap: bool,
) -> (Entity<Host>, RenderedFiles, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let rendered = RenderedFiles::default();
    let state = cx.new(|cx| DiffState::new(long_patch(), cx).with_mode(DiffMode::Split));
    let (host, cx) = cx.add_window_view({
        let rendered = rendered.clone();
        move |_, _| Host {
            state,
            rendered,
            width: px(600.),
            soft_wrap,
        }
    });
    cx.simulate_resize(size(px(1000.), px(600.)));
    for _ in 0..3 {
        draw(cx);
    }
    (host, rendered, cx)
}

/// Spins the wheel until the last file shows, with travel to spare.
fn assert_wheel_reaches_last_file(rendered: &RenderedFiles, cx: &mut VisualTestContext) {
    rendered.borrow_mut().clear();
    for _ in 0..2_000 {
        if rendered.borrow().contains(&path(FILES - 1)) {
            return;
        }
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(150.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
            ..Default::default()
        });
        draw(cx);
    }
    panic!("wheel stopped early, rendered only {:?}", rendered.borrow());
}

#[gpui_kit::test]
fn wheel_crosses_every_file_on_first_open(cx: &mut TestAppContext) {
    let (_, rendered, cx) = mount(cx, true);
    assert_wheel_reaches_last_file(&rendered, cx);
}

#[gpui_kit::test]
fn wheel_crosses_every_file_without_soft_wrap(cx: &mut TestAppContext) {
    let (_, rendered, cx) = mount(cx, false);
    assert_wheel_reaches_last_file(&rendered, cx);
}

#[gpui_kit::test]
fn wheel_keeps_working_after_jumping_to_a_file(cx: &mut TestAppContext) {
    let (host, rendered, cx) = mount(cx, true);
    host.update(cx, |host, cx| {
        host.state
            .update(cx, |state, cx| state.scroll_to_file(&path(4), cx));
    });
    draw(cx);
    assert_wheel_reaches_last_file(&rendered, cx);
}

#[gpui_kit::test]
fn wheel_keeps_working_after_the_pane_is_resized(cx: &mut TestAppContext) {
    let (host, rendered, cx) = mount(cx, true);
    host.update(cx, |host, cx| {
        host.width = px(450.);
        cx.notify();
    });
    for _ in 0..3 {
        draw(cx);
    }
    assert_wheel_reaches_last_file(&rendered, cx);
}
