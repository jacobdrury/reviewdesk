//! Draws every screen of the whole app. GPUI aborts when something reads the
//! desk while the desk renders, and no other test would notice.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use reviewdesk_localstore::TursoLocalStore;
use tokio::runtime::Runtime;

use crate::app::ReviewDesk;
use crate::commands::{AddComment, Open, ShowCommands, StartReview};
use crate::composers::ComposerTarget;
use crate::demo::DemoProvider;
use crate::review_session::{Intent, LoadState, ReviewTab, SessionView};
use crate::sync::AppLocalStore;

const TABS: [ReviewTab; 4] = [
    ReviewTab::Overview,
    ReviewTab::Pipelines,
    ReviewTab::Conversation,
    ReviewTab::Changes,
];

struct App<'a> {
    desk: Entity<ReviewDesk>,
    cx: &'a mut VisualTestContext,
    _folder: tempfile::TempDir,
}

impl<'a> App<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        let runtime = Arc::new(Runtime::new().unwrap());
        let path = folder.path().join("test.db");
        let store = runtime.block_on(TursoLocalStore::open(&path)).unwrap();
        let store = Arc::new(AppLocalStore::new(Arc::new(store)));
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::commands::init(cx);
            crate::code_colors::init(cx);
        });
        let mut desk = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let provider = Arc::new(DemoProvider::new());
            let view = cx.new(|cx| ReviewDesk::new(provider, store, runtime, window, cx));
            desk = Some(view.clone());
            Root::new(view, window, cx)
        });
        let desk = desk.unwrap();
        Self {
            desk,
            cx,
            _folder: folder,
        }
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// Draws frames until `ready`. The Provider answers from other threads.
    fn wait(&mut self, ready: impl Fn(&SessionView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.draw();
            if self.desk.read_with(self.cx, |desk, _| ready(&desk.view)) {
                return self.draw();
            }
            assert!(Instant::now() < end, "the screen never loaded");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn dispatch(&mut self, intent: Intent) {
        self.desk
            .update(self.cx, |desk, cx| desk.dispatch(intent, cx));
    }

    fn wait_for_review(&mut self) {
        self.wait(|view| {
            view.ready_detail().is_some()
                && matches!(view.threads, LoadState::Ready(()))
                && matches!(view.patch_index, LoadState::Ready(()))
                && matches!(view.pipelines, LoadState::Ready(_))
        });
    }
}

fn inbox_is_ready(view: &SessionView) -> bool {
    matches!(&view.inbox, LoadState::Ready(items) if !items.is_empty())
}

#[gpui_kit::test]
fn every_tab_draws_with_its_boxes_open(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    app.cx.dispatch_action(Open);
    app.wait_for_review();
    let thread = app.desk.read_with(app.cx, |desk, _| {
        let mut threads = desk.view.shared_threads.iter();
        let on_code = threads.find(|thread| thread.anchor.is_some());
        on_code.expect("a thread on code").id.clone()
    });
    for tab in TABS {
        app.dispatch(Intent::SetReviewTab(tab));
        app.draw();
        app.draw();
        app.cx.dispatch_action(AddComment);
        app.draw();
        app.desk.update_in(app.cx, |desk, window, cx| {
            let reply = ComposerTarget::Reply(thread.clone());
            desk.open_composer(&reply, "Text", window, cx);
        });
        app.draw();
        app.draw();
        app.cx.dispatch_action(StartReview);
        app.draw();
        app.draw();
    }
}

#[gpui_kit::test]
fn every_kind_of_notification_opens(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    let items = app
        .desk
        .read_with(app.cx, |desk, _| match &desk.view.inbox {
            LoadState::Ready(items) => items.clone(),
            _ => unreachable!(),
        });
    let mut seen = Vec::new();
    for item in items.iter() {
        if seen.contains(&item.reason) {
            continue;
        }
        seen.push(item.reason);
        app.dispatch(Intent::SelectNotification(item.id.clone()));
        app.wait(|view| {
            view.ready_detail().is_some() && matches!(view.threads, LoadState::Ready(()))
        });
        app.dispatch(Intent::BackToPullRequests);
        app.draw();
    }
}

#[gpui_kit::test]
fn the_lists_and_the_palette_draw(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    app.cx.dispatch_action(ShowCommands);
    app.draw();
    app.dispatch(Intent::SelectSidebarTab(
        crate::review_session::SidebarTab::PullRequests,
    ));
    app.wait(|view| !view.pull_requests_pane.rows.is_empty());
}

#[gpui_kit::test]
fn a_list_opened_from_the_palette_takes_enter(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    app.cx.dispatch_action(Open);
    app.wait_for_review();
    let labels = |app: &mut App| {
        let labels = |desk: &ReviewDesk| desk.view.ready_detail().map(|d| d.labels.clone());
        app.desk.read_with(app.cx, |desk, _| labels(desk)).unwrap()
    };
    let before = labels(&mut app);
    app.cx.dispatch_action(ShowCommands);
    for _ in 0..3 {
        app.draw();
    }
    app.cx.simulate_input("change labels");
    app.draw();
    app.cx.simulate_keystrokes("enter");
    for _ in 0..8 {
        app.draw();
    }
    app.cx.simulate_keystrokes("enter");
    app.draw();
    assert_ne!(labels(&mut app), before);
}

#[gpui_kit::test]
fn enter_follows_the_cursor_and_not_a_focused_button(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    app.cx.simulate_keystrokes("tab tab");
    app.draw();
    app.cx.simulate_keystrokes("j enter");
    app.wait_for_review();
}

#[gpui_kit::test]
fn a_file_shows_every_line_and_only_its_changes_again(cx: &mut TestAppContext) {
    let mut app = App::open(cx);
    app.wait(inbox_is_ready);
    app.cx.dispatch_action(Open);
    app.wait_for_review();
    app.dispatch(Intent::SetReviewTab(ReviewTab::Changes));
    app.draw();
    let path = app
        .desk
        .read_with(app.cx, |desk, _| desk.view.file_paths[0].clone());
    let before = app
        .desk
        .update(app.cx, |desk, _| desk.session.patch_lines(&path).len());
    app.dispatch(Intent::ToggleWholeFile(path.clone()));
    let whole = path.clone();
    app.wait(move |view| view.whole_files.contains(&whole));
    app.draw();
    let after = app
        .desk
        .update(app.cx, |desk, _| desk.session.patch_lines(&path).len());
    assert!(after > before);
    app.dispatch(Intent::ToggleWholeFile(path.clone()));
    app.draw();
    let again = app
        .desk
        .update(app.cx, |desk, _| desk.session.patch_lines(&path).len());
    assert_eq!(again, before);
}
