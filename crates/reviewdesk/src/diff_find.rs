//! Finding text in the Diff.

use std::sync::Arc;

use gpui_kit::component::diff::{DiffFile, DiffLinePosition, DiffLineRange};
use gpui_kit::component::input::{InputEvent, InputState, SelectAll};
use gpui_kit::{AppContext as _, Context, Entity, Focusable as _, Subscription, Task, Window, px};

use crate::app::{ReviewDesk, Screen};
use crate::messages::grouped;
use crate::patch_index::{FoundText, MAX_FOUND};
use crate::review_session::ReviewTab;

/// Lines above and below the first one on screen whose matches the Diff marks.
/// It scrolls a little before it asks again.
const LINES_ABOVE: usize = 120;
const LINES_BELOW: usize = 180;
/// Matches at the end of the file above, which can still show.
const MARKED_ABOVE: usize = 100;

pub(crate) struct Find {
    pub input: Entity<InputState>,
    pub found: Arc<[FoundText]>,
    /// Index into `found` of the match the reviewer went to last.
    pub current: Option<usize>,
    /// The file and line that typing searches from.
    origin: (usize, usize),
    /// The files that `found` is from.
    files: Arc<[DiffFile]>,
    /// Replaced by the next search.
    search: Option<Task<()>>,
    _events: Subscription,
}

impl Find {
    /// `3 of 17`, or nothing before the reviewer typed.
    pub fn status(&self, query: &str) -> Option<String> {
        let total = match self.found.len() {
            MAX_FOUND => format!("{}+", grouped(MAX_FOUND)),
            count => grouped(count),
        };
        match self.current {
            _ if query.is_empty() => None,
            _ if self.found.is_empty() && self.search.is_some() => None,
            _ if self.found.is_empty() => Some("No matches".into()),
            // The first ones may be missing, so there is no telling which it is.
            Some(ix) if self.found.len() < MAX_FOUND => {
                Some(format!("{} of {total}", grouped(ix + 1)))
            }
            _ => Some(format!("{total} found")),
        }
    }

    /// The matches that can be on screen while `file` is read from its line
    /// `row`, with their index in `found`.
    pub fn near(&self, file: usize, row: usize) -> impl Iterator<Item = (usize, &FoundText)> {
        near(&self.found, file, row).map(|ix| (ix, &self.found[ix]))
    }
}

fn near(found: &[FoundText], file: usize, row: usize) -> impl Iterator<Item = usize> {
    let above = found.partition_point(|hit| hit.file + 1 < file);
    let start = found.partition_point(|hit| hit.file < file);
    let top = row.saturating_sub(LINES_ABOVE);
    let here = found.partition_point(|hit| (hit.file, hit.row) < (file, top));
    let mut lines = 0;
    let mut last = None;
    let below = (here..found.len()).take_while(move |&ix| {
        let line = Some((found[ix].file, found[ix].row));
        lines += usize::from(line != last);
        last = line;
        lines <= LINES_ABOVE + LINES_BELOW
    });
    (above.max(start.saturating_sub(MARKED_ABOVE))..start).chain(below)
}

/// The match a step leads to, going around at the ends.
fn stepped(current: Option<usize>, count: usize, delta: isize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match (current, delta > 0) {
        (Some(ix), true) if ix < last => ix + 1,
        (None | Some(_), true) => 0,
        (Some(ix), false) if ix > 0 => ix - 1,
        (None | Some(_), false) => last,
    })
}

impl ReviewDesk {
    /// Opens the search box, or goes back to it.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.reading_line(cx);
        let find = self.find.take().unwrap_or_else(|| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in changes"));
            let events =
                cx.subscribe_in(&input, window, |desk, _, event, window, cx| match event {
                    InputEvent::Change => desk.search_diff(true, window, cx),
                    InputEvent::PressEnter { shift, .. } => {
                        desk.step_find(if *shift { -1 } else { 1 }, window, cx);
                    }
                    _ => {}
                });
            Find {
                input,
                found: Arc::from([]),
                current: None,
                origin,
                files: self.view.diff_files.clone(),
                search: None,
                _events: events,
            }
        });
        let input = find.input.clone();
        self.find = Some(Find { origin, ..find });
        cx.notify();
        window.on_next_frame(move |window, cx| {
            input.update(cx, |input, cx| input.focus(window, cx));
            // Typing replaces the last search.
            window.dispatch_action(Box::new(SelectAll), cx);
        });
    }

    /// Returns whether the search box was open.
    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.screen() != Screen::Review(ReviewTab::Changes) || self.find.take().is_none() {
            return false;
        }
        window.focus(&self.focus, cx);
        cx.notify();
        true
    }

    pub(crate) fn is_finding(&self, window: &Window, cx: &Context<Self>) -> bool {
        let input = self.find.as_ref().map(|find| find.input.read(cx));
        input.is_some_and(|input| input.focus_handle(cx).is_focused(window))
    }

    /// Searches again when the Diff shows other files than before.
    pub(crate) fn sync_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = &self.view.diff_files;
        if let Some(find) = &mut self.find
            && !Arc::ptr_eq(&find.files, files)
        {
            find.files = files.clone();
            self.search_diff(false, window, cx);
        }
    }

    /// Looks for what the box says. `follow` goes to the first match from where
    /// the reviewer started, which typing does and a refresh does not.
    pub(crate) fn search_diff(
        &mut self,
        follow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = &mut self.find else {
            return;
        };
        let query = find.input.read(cx).value().to_string();
        let search = self.session.search(query, find.origin.0);
        let search = cx.background_spawn(async move { search() });
        find.search = Some(cx.spawn_in(window, async move |desk, cx| {
            let found: Arc<[_]> = search.await.into();
            desk.update_in(cx, |desk, window, cx| {
                let Some(find) = &mut desk.find else {
                    return;
                };
                find.search = None;
                let current = find.current.and_then(|ix| find.found.get(ix));
                find.current = current.and_then(|hit| found.iter().position(|new| new == hit));
                find.found = found;
                let from = find.origin;
                let next = find
                    .found
                    .iter()
                    .position(|hit| (hit.file, hit.line) >= from);
                if follow && !find.found.is_empty() {
                    desk.go_to_found(next.unwrap_or(0), window, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn step_find(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else {
            self.hint("Press ⌘F to find text first", cx);
            return;
        };
        if let Some(next) = stepped(find.current, find.found.len(), delta) {
            self.go_to_found(next, window, cx);
            // Typing on goes on from this match.
            if let Some(find) = &mut self.find {
                let hit = &find.found[next];
                find.origin = (hit.file, hit.line);
            }
        }
    }

    fn go_to_found(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        find.current = Some(ix);
        let hit = &find.found[ix];
        let range = DiffLineRange::new(hit.path.clone(), hit.side, hit.line, hit.line);
        self.place_diff_cursor(range, px(40.), window, cx);
    }

    /// The file being read, with the cursor's line when it has one.
    fn reading_line(&self, cx: &Context<Self>) -> (usize, usize) {
        let file = self.current_file(cx).unwrap_or(0);
        let path = self.view.file_paths.get(file);
        let selected = self.diff().read(cx).selected_lines();
        let selected = selected.filter(|range| Some(range.path()) == path);
        (file, selected.map_or(0, |range| range.start()))
    }
}

impl FoundText {
    pub fn position(&self) -> DiffLinePosition {
        DiffLinePosition::new(self.path.clone(), self.side, self.line)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::DiffSide;

    use super::*;

    #[test]
    fn marks_every_match_around_the_first_line_on_screen() {
        let hit = |file, row| FoundText {
            file,
            path: "a".into(),
            side: DiffSide::Modified,
            // Line numbers say nothing about the order of the Patch.
            line: 1_000 - row,
            row,
            span: 0..1,
        };
        let hits = |file| (0..1_000).map(move |row| hit(file, row));
        let found: Vec<_> = hits(0).chain(hits(1)).chain(hits(2)).collect();
        let marked: Vec<_> = near(&found, 1, 500).collect();
        assert_eq!(marked[..100], (900..1_000).collect::<Vec<_>>());
        assert_eq!(marked[100..], (1_380..1_680).collect::<Vec<_>>());
        // The end of a file shows the start of the next one.
        assert_eq!(near(&found, 1, 990).last(), Some(2_169));
    }

    #[test]
    fn steps_go_around_at_the_ends() {
        assert_eq!(stepped(None, 0, 1), None);
        assert_eq!(stepped(None, 3, 1), Some(0));
        assert_eq!(stepped(None, 3, -1), Some(2));
        assert_eq!(stepped(Some(2), 3, 1), Some(0));
        assert_eq!(stepped(Some(0), 3, -1), Some(2));
        assert_eq!(stepped(Some(1), 3, -1), Some(0));
    }
}
