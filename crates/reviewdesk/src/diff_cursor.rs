//! The keyboard's place in the Diff: a line, or a range with one end moving.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::diff::{DiffLinePosition, DiffLineRange, DiffMode, DiffSide, DiffState};
use gpui_kit::{App, Bounds, Context, Entity, Pixels, SharedString, Window, px};

use reviewdesk_core::{DiffAnchor, DiffLineSide, ThreadStatus};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use crate::app::{ReviewDesk, Screen, after_next_frame};
use crate::commands::NO_THREADS;
use crate::patch_index::PatchLine;
use crate::review_session::{ReviewTab, ThreadView};
use crate::ui::position;

/// Lines kept above the cursor when the Diff scrolls to it.
const CONTEXT_LINES: usize = 3;
/// Removed lines kept above the cursor as well.
const MAX_REMOVED_ABOVE: usize = 12;
/// Room for the file header pinned over the top of the Diff.
const HEADER: Pixels = px(44.);
/// Lines that the pinned file header covers. Most lines wrap in Split.
fn covered_lines(mode: DiffMode) -> usize {
    match mode {
        DiffMode::Split => 1,
        _ => 2,
    }
}
/// How far below the top of the Diff a file header may be and still be the one
/// the reviewer is reading under.
const TOP_HEADER: Pixels = px(30.);
/// Height of a line of code that does not wrap.
const LINE_HEIGHT: Pixels = px(20.);
/// Height of a new comment box, which opens under its line.
const COMPOSER_ROOM: Pixels = px(190.);
/// In a narrower box the buttons take a second row, this much higher.
const COMPOSER_ROW_WIDTH: Pixels = px(560.);
const COMPOSER_SECOND_ROW: Pixels = px(40.);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Line {
        extend: bool,
    },
    /// To the start of the next or previous run of changed lines.
    Change,
}

/// Where the last frame drew something, if it did.
pub(crate) type DrawnAt = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Where the last frame drew what a key press may have to scroll to. Neither the
/// Diff nor our lists say where their rows are.
#[derive(Clone, Default)]
pub(crate) struct Painted {
    pub pane: DrawnAt,
    pub cursor: DrawnAt,
    /// The text box with the keyboard, and its buttons.
    pub composer: DrawnAt,
    /// The selected card in Conversation.
    pub card: DrawnAt,
    /// File headers in the Diff, with how far down each one is.
    pub headers: Rc<RefCell<Headers>>,
    chosen: Rc<RefCell<Chosen>>,
    /// Frames until `cursor` is about the line selected last.
    late: Rc<Cell<u8>>,
    /// What [`Self::settle`] saw last.
    seen: Rc<RefCell<(Option<SharedString>, bool)>>,
}

type Headers = Vec<(SharedString, Pixels)>;

/// Whether the file the reviewer picked is still where the Diff scrolled to.
/// Files near the end cannot reach the top, so the top one is not always it.
#[derive(Default)]
enum Chosen {
    #[default]
    Left,
    /// Rows get their real heights over the first frames.
    Arriving {
        frames: u8,
    },
    At(Headers),
}

impl Painted {
    /// Whether the cursor's line shows with `room` below it.
    pub(crate) fn cursor_is_visible(&self, room: Pixels) -> bool {
        match (self.pane.get(), self.cursor.get()) {
            (Some(pane), Some(cursor)) => {
                cursor.top() >= pane.top() + HEADER && cursor.bottom() + room <= pane.bottom()
            }
            _ => false,
        }
    }

    /// Notes that the Diff may have to scroll before the line shows.
    pub(crate) fn cursor_moved(&self) {
        self.late.set(4);
    }

    /// Whether the reviewer scrolled away from the selected line.
    pub(crate) fn left_cursor(&self) -> bool {
        self.late.get() == 0 && !self.cursor_is_visible(px(0.))
    }

    pub(crate) fn choose_file(&self) {
        *self.chosen.borrow_mut() = Chosen::Arriving { frames: 2 };
    }

    fn has_chosen_file(&self) -> bool {
        !matches!(*self.chosen.borrow(), Chosen::Left)
    }

    pub(crate) fn forget_files(&self) {
        self.headers.borrow_mut().clear();
        *self.chosen.borrow_mut() = Chosen::Left;
    }

    /// The file whose header is at the top of the Diff, pinned there or not.
    fn top_file(&self) -> Option<SharedString> {
        let limit = self.pane.get()?.top() + TOP_HEADER;
        let headers = self.headers.borrow();
        let above = headers.iter().filter(|(_, top)| *top <= limit);
        let top = above.max_by(|(_, a), (_, b)| a.as_f32().total_cmp(&b.as_f32()));
        top.map(|(path, _)| path.clone())
    }

    /// Runs after the Diff was laid out. Returns whether the file being read
    /// may be another one now.
    pub(crate) fn settle(&self) -> bool {
        self.late.set(self.late.get().saturating_sub(1));
        let headers = self.headers.borrow();
        let mut chosen = self.chosen.borrow_mut();
        let next = match &*chosen {
            Chosen::Arriving { frames: 0 } => Some(Chosen::At(headers.clone())),
            Chosen::Arriving { frames } => Some(Chosen::Arriving { frames: frames - 1 }),
            Chosen::At(before) if *before != *headers => Some(Chosen::Left),
            Chosen::At(_) | Chosen::Left => None,
        };
        let left = matches!(next, Some(Chosen::Left));
        if let Some(next) = next {
            *chosen = next;
        }
        let seen = (self.top_file(), self.cursor_is_visible(px(0.)));
        let moved = *self.seen.borrow() != seen;
        *self.seen.borrow_mut() = seen;
        moved || left
    }
}

/// Where the reviewer is in a file, to go back to after the Diff changed.
pub(crate) enum Place {
    /// The keyboard cursor, which is on screen.
    Cursor(DiffLineRange),
    /// The first line below the pinned header.
    Line(DiffLinePosition),
    /// The top of the file, or no line of it to go by.
    Header,
}

/// Which line is at the top of the Diff. The Diff reports one line for each
/// side, and for a side that is not on screen the last line above it. `old` and
/// `new` are indexes into `lines`.
fn top_line(
    lines: &[PatchLine],
    mode: DiffMode,
    old: Option<usize>,
    new: Option<usize>,
) -> Option<usize> {
    let (Some(old), Some(new)) = (old, new) else {
        return old.or(new);
    };
    let (first, last) = (old.min(new), old.max(new));
    let is_last = match mode {
        // The columns run side by side, so the one that is further into its run
        // of changed lines is on screen.
        DiffMode::Split => {
            let into_run = |ix: usize| {
                let same = |line: &&PatchLine| line.changed && line.side == lines[ix].side;
                lines[..ix].iter().rev().take_while(same).count()
            };
            into_run(last) > into_run(first)
        }
        // The first one is above the screen if lines of the other side came
        // after it and before the last one.
        _ => lines[first + 1..last]
            .iter()
            .any(|line| line.side == lines[last].side),
    };
    Some(if is_last { last } else { first })
}

/// Whether a change step stops at `ix`: the first added line of each run of
/// changed lines, because comments are mostly about the new code. A run that
/// only removes lines has its first one instead. One that removes more than
/// fits above the added line has both, unless they are side by side.
fn starts_change(lines: &[PatchLine], ix: usize, mode: DiffMode) -> bool {
    let changed = |line: &&PatchLine| line.changed;
    let added = |line: &PatchLine| line.side == DiffSide::Modified;
    let mut before = lines[..ix].iter().rev().take_while(changed);
    if !lines[ix].changed {
        false
    } else if added(&lines[ix]) {
        !before.any(added)
    } else {
        let run = || lines[ix..].iter().take_while(changed);
        let removed = run().take_while(|line| !added(line)).count();
        before.next().is_none()
            && (!run().any(added) || mode != DiffMode::Split && removed > MAX_REMOVED_ABOVE)
    }
}

/// The index a step leads to, or `None` when it leaves the file.
fn target(
    lines: &[PatchLine],
    from: Option<usize>,
    step: Step,
    delta: isize,
    mode: DiffMode,
) -> Option<usize> {
    let starts_change = |ix: usize| starts_change(lines, ix, mode);
    let next = match (from, delta > 0) {
        (Some(ix), true) => ix + 1,
        (Some(ix), false) => ix.checked_sub(1)?,
        (None, true) => 0,
        (None, false) => lines.len().checked_sub(1)?,
    };
    match step {
        Step::Line { .. } => (next < lines.len()).then_some(next),
        Step::Change if delta > 0 => (next..lines.len()).find(|ix| starts_change(*ix)),
        Step::Change => (0..=next).rev().find(|ix| starts_change(*ix)),
    }
}

/// The line in view a comment is most likely about: where a change starts, else
/// a changed line, else the first one.
fn line_in_view(lines: &[PatchLine], view: Range<usize>, mode: DiffMode) -> Option<usize> {
    let view = view.start..view.end.min(lines.len());
    let mut starts = view.clone().filter(|&ix| starts_change(lines, ix, mode));
    let mut changed = view.clone().filter(|&ix| lines[ix].changed);
    let first = view.clone().next();
    starts.next().or_else(|| changed.next()).or(first)
}

/// The next line a selection can grow to. A comment covers one side of one
/// hunk, so lines of the other side are passed over and a gap ends it.
fn extended(lines: &[PatchLine], from: usize, delta: isize) -> Option<usize> {
    let here = lines[from];
    let mut next = from;
    loop {
        next = next.checked_add_signed(delta.signum())?;
        let line = lines.get(next)?;
        if line.side == here.side {
            return (line.line == here.line.checked_add_signed(delta.signum())?).then_some(next);
        }
    }
}

/// Where a comment on `range` goes. A drag can run upward or across both sides
/// of the Diff, but GitHub takes lines of one side in order, so it keeps the
/// lines on the side where the drag ended.
pub(crate) fn anchor_for(range: &DiffLineRange, lines: &[PatchLine]) -> DiffAnchor {
    let (from, to) = (range.start(), range.end());
    let start = if range.side() == range.end_side() {
        from
    } else {
        let ends = [
            index_of(lines, range.side(), from),
            index_of(lines, range.end_side(), to),
        ];
        let across = match ends {
            [Some(a), Some(b)] => &lines[a.min(b)..=a.max(b)],
            _ => &[],
        };
        let kept = across.iter().filter(|line| line.side == range.end_side());
        // The far end of the lines kept, whichever way the drag ran.
        kept.map(|line| line.line)
            .max_by_key(|line| line.abs_diff(to))
            .unwrap_or(to)
    };
    DiffAnchor {
        path: range.path().to_string(),
        side: match range.end_side() {
            DiffSide::Original => DiffLineSide::Left,
            DiffSide::Modified => DiffLineSide::Right,
        },
        start_line: start.min(to) as u32,
        end_line: start.max(to) as u32,
    }
}

pub(crate) fn range_of(anchor: &DiffAnchor) -> DiffLineRange {
    let end = position(anchor);
    let (start, line) = (anchor.start_line as usize, end.line());
    DiffLineRange::new(end.path().clone(), end.side(), start, line)
}

/// The end of a range that moves, which is where the cursor is.
pub(crate) fn end_of(range: &DiffLineRange) -> DiffLinePosition {
    DiffLinePosition::new(range.path().clone(), range.end_side(), range.end())
}

/// The first line of a file that shows while the unchanged lines above its first
/// change are folded.
fn first_shown(lines: &[PatchLine], diff: &DiffState) -> usize {
    let Some(context) = diff.context_lines() else {
        return 0;
    };
    let unchanged = lines.iter().take_while(|line| !line.changed).count();
    let hidden = unchanged.saturating_sub(context);
    if hidden < diff.min_collapsed_lines() {
        0
    } else {
        hidden
    }
}

fn top_line_of(diff: &DiffState, path: &SharedString, lines: &[PatchLine]) -> Option<usize> {
    let top = |side| {
        let top = diff.top_visible_line(side)?;
        let here = top.path() == path;
        here.then(|| index_of(lines, side, top.line())).flatten()
    };
    let (old, new) = (top(DiffSide::Original), top(DiffSide::Modified));
    top_line(lines, diff.mode(), old, new)
}

/// The line at the top of the Diff, on the side of `position` in Split.
fn top_row_of(diff: &DiffState, position: &DiffLinePosition, lines: &[PatchLine]) -> Option<usize> {
    if diff.mode() != DiffMode::Split {
        return top_line_of(diff, position.path(), lines);
    }
    let top = diff.top_visible_line(position.side())?;
    let here = top.path() == position.path();
    here.then(|| index_of(lines, position.side(), top.line()))
        .flatten()
}

/// Whether `other` has a row of its own above or below `line`. In Split the
/// changed lines of the other side run beside it.
fn takes_a_row(other: &PatchLine, line: PatchLine, mode: DiffMode) -> bool {
    mode != DiffMode::Split || !other.changed || other.side == line.side
}

fn index_of(lines: &[PatchLine], side: DiffSide, line: usize) -> Option<usize> {
    lines
        .iter()
        .position(|other| other.side == side && other.line == line)
}

impl ReviewDesk {
    pub(crate) fn move_diff_cursor(
        &mut self,
        step: Step,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.view.clone();
        let paths = match &view.focused_file {
            Some(path) => std::slice::from_ref(path),
            None => &*view.file_paths,
        };
        let selected = self.diff().read(cx).selected_lines();
        let current = selected.as_ref().map(end_of);
        let position_of = |path: &str| paths.iter().position(|other| other.as_str() == path);
        let placed = current
            .as_ref()
            .and_then(|current| position_of(current.path()));
        let Some(mut file) = placed.or_else(|| {
            let path = view.file_paths.get(self.current_file(cx)?)?;
            position_of(path)
        }) else {
            return;
        };
        let mut lines = self.session.patch_lines(&paths[file]);
        let mut from = match &current {
            Some(current) => index_of(&lines, current.side(), current.line()),
            None => top_line_of(self.diff().read(cx), &paths[file], &lines)
                // The line at the top is itself where the first step goes.
                .and_then(|ix| {
                    if delta > 0 {
                        ix.checked_sub(1)
                    } else {
                        Some(ix)
                    }
                }),
        };
        let mode = self.diff().read(cx).mode();
        let extend = step == Step::Line { extend: true };
        let ix = loop {
            // Without a line to extend, the first press selects one.
            let next = if extend && current.is_some() {
                from.and_then(|from| extended(&lines, from, delta))
            } else {
                target(&lines, from, step, delta, mode)
            };
            if let Some(ix) = next {
                break ix;
            }
            // A comment covers lines of one file.
            let next = file.checked_add_signed(delta.signum());
            match next.filter(|next| !extend && *next < paths.len()) {
                Some(next) => file = next,
                None => return,
            }
            // Folded away, so stepping into it would open it again.
            if self.view.viewed_files.contains(&paths[file]) {
                lines = Arc::from([]);
                from = None;
                continue;
            }
            lines = self.session.patch_lines(&paths[file]);
            from = None;
        };
        let (path, line) = (paths[file].clone(), lines[ix]);
        let range = match selected.filter(|_| extend) {
            Some(range) => DiffLineRange::new(path, range.side(), range.start(), line.line)
                .with_end_side(line.side),
            None => DiffLineRange::new(path, line.side, line.line, line.line),
        };
        self.place_diff_cursor(range, px(0.), window, cx);
    }

    /// Opening or closing a dialog drops every selection in the window. This puts
    /// the cursor back, for the command chosen there and for the way out.
    pub(crate) fn keep_cursor_behind_dialogs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            self.behind_dialog = true;
        } else if self.behind_dialog {
            // The window drops selections once more while it draws this frame.
            after_next_frame(window, cx, |desk, _, cx| {
                desk.restore_diff_cursor(cx);
                desk.behind_dialog = false;
            });
        }
        if self.behind_dialog {
            self.restore_diff_cursor(cx);
        } else {
            self.last_cursor = self.diff().read(cx).selected_lines();
        }
    }

    /// Selects the lines a dialog took the selection from.
    pub(crate) fn restore_diff_cursor(&mut self, cx: &mut Context<Self>) {
        let selected = self.diff().read(cx).selected_lines();
        if selected.is_some() {
            self.last_cursor = selected;
        } else if let Some(last) = self.last_cursor.clone() {
            self.painted.cursor_moved();
            self.diff()
                .update(cx, |diff, cx| diff.set_selected_lines(Some(last), cx));
        }
    }

    /// The thread below the selected line, an open one first.
    pub(crate) fn thread_at_diff_cursor(&self, cx: &App) -> Option<(usize, ThreadView)> {
        let line = end_of(&self.diff().read(cx).selected_lines()?);
        let threads = self.view.shared_threads.iter().enumerate();
        let here = threads.filter(|(_, thread)| {
            let anchor = thread.anchor.as_ref();
            anchor.is_some_and(|anchor| position(anchor) == line)
        });
        let (ix, thread) = here.min_by_key(|(_, thread)| thread.status != ThreadStatus::Open)?;
        Some((ix, thread.clone()))
    }

    /// Selects the line of the next or previous unresolved thread.
    pub(crate) fn step_thread(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.screen() != Screen::Review(ReviewTab::Changes) {
            return;
        }
        let view = self.view.clone();
        let file_of = |path: &str| view.file_paths.iter().position(|p| p.as_str() == path);
        let mut stops: Vec<_> = view
            .shared_threads
            .iter()
            .filter(|thread| thread.status == ThreadStatus::Open)
            .filter_map(|thread| {
                let anchor = thread.anchor.as_ref()?;
                let shown = view
                    .focused_file
                    .as_deref()
                    .is_none_or(|p| p == anchor.path);
                let place = (file_of(&anchor.path)?, anchor.end_line);
                shown.then_some((place, anchor))
            })
            .collect();
        stops.sort_by_key(|(place, _)| *place);
        let line = self.diff().read(cx).selected_lines().map(|r| end_of(&r));
        let line = line.and_then(|line| Some((file_of(line.path())?, line.line() as u32)));
        let from = line.or_else(|| Some((self.current_file(cx)?, 0)));
        let Some(from) = from else {
            return;
        };
        let next = if delta > 0 {
            stops.iter().find(|(place, _)| *place > from)
        } else {
            stops.iter().rev().find(|(place, _)| *place < from)
        };
        match next {
            Some((_, anchor)) => {
                self.place_diff_cursor(range_of(anchor), self.composer_room(), window, cx);
            }
            None if !view.shared_threads.iter().any(|t| t.anchor.is_some()) => {
                self.hint(NO_THREADS, cx);
            }
            None if stops.is_empty() => self.hint("Every thread is resolved", cx),
            None => {
                let (here, there) = if delta > 0 {
                    ("below", "above")
                } else {
                    ("above", "below")
                };
                // Those with a line under the cursor are neither.
                let left = stops.iter().filter(|(place, _)| *place != from).count();
                self.hint(
                    match left {
                        0 => format!("No unresolved threads {here}"),
                        left => format!("No unresolved threads {here}, {left} {there}"),
                    },
                    cx,
                );
            }
        }
    }

    /// Selects a line the reviewer can see, for a comment without a cursor.
    pub(crate) fn select_line_in_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.current_file(cx);
        let path = file.and_then(|ix| self.view.file_paths.get(ix).cloned());
        let Some((path, pane)) = path.zip(self.painted.pane.get()) else {
            return;
        };
        let lines = self.session.patch_lines(&path);
        let mode = self.diff().read(cx).mode();
        let top = top_line_of(self.diff().read(cx), &path, &lines);
        // The file header covers the first lines, except at the start. Two more,
        // so the Diff need not scroll back.
        let top = top.filter(|top| *top > 0);
        let top = top.map_or(0, |top| top + covered_lines(mode) + 2);
        let rows = (pane.size.height / LINE_HEIGHT) as usize;
        match line_in_view(&lines, top..top + rows / 2, mode) {
            Some(ix) => {
                let line = lines[ix];
                let range = DiffLineRange::new(path, line.side, line.line, line.line);
                self.place_diff_cursor(range, px(0.), window, cx);
            }
            // The rest of the file is off screen.
            None => self.move_diff_cursor(Step::Change, 1, window, cx),
        }
    }

    /// Selects a line that is on screen.
    pub(crate) fn select_clicked(&mut self, range: DiffLineRange, cx: &mut Context<Self>) {
        self.painted.cursor_moved();
        self.diff()
            .update(cx, |diff, cx| diff.set_selected_lines(Some(range), cx));
        cx.notify();
    }

    /// Selects `range` and scrolls to its end if the next frame does not show it
    /// with `room` below.
    pub(crate) fn place_diff_cursor(
        &mut self,
        range: DiffLineRange,
        room: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = end_of(&range);
        self.hides_add_button = true;
        self.painted.cursor_moved();
        self.painted.cursor.set(None);
        // Without a frame in between when the line is certain to be off screen.
        if self.is_far(&position, cx) {
            self.scroll_diff_to(&position, cx);
        }
        self.diff()
            .update(cx, |diff, cx| diff.set_selected_lines(Some(range), cx));
        cx.notify();
        let painted = self.painted.clone();
        after_next_frame(window, cx, move |this, window, cx| {
            if painted.cursor_is_visible(room) {
                this.follow_diff(cx);
                return;
            }
            if painted.cursor_is_visible(px(0.))
                && let (Some(pane), Some(line)) = (painted.pane.get(), painted.cursor.get())
            {
                // The line stays about where the reviewer is looking.
                let hidden = line.bottom() + room - pane.bottom();
                this.scroll_diff_by(&position, Some(hidden), cx);
                return;
            }
            this.scroll_diff_to(&position, cx);
            painted.cursor.set(None);
            // A thread or long lines can fill the pane before the line shows.
            after_next_frame(window, cx, move |this, _, cx| {
                if !painted.cursor_is_visible(room) {
                    this.scroll_diff_near(&position, 1, cx);
                }
            });
        });
    }

    /// Height of a new comment box in the Diff as wide as it is now.
    pub(crate) fn composer_room(&self) -> Pixels {
        let pane = self.painted.pane.get().map(|pane| pane.size.width);
        let columns = match self.diff_layout {
            DiffMode::Split => 2.,
            _ => 1.,
        };
        if pane.is_some_and(|width| width / columns < COMPOSER_ROW_WIDTH) {
            COMPOSER_ROOM + COMPOSER_SECOND_ROW
        } else {
            COMPOSER_ROOM
        }
    }

    /// Whether the last frame cannot have shown a line. Lines are at least
    /// `LINE_HEIGHT` high, and more when they wrap.
    fn is_far(&mut self, position: &DiffLinePosition, cx: &App) -> bool {
        let Some(pane) = self.painted.pane.get() else {
            return false;
        };
        let lines = self.session.patch_lines(position.path());
        let line = index_of(&lines, position.side(), position.line());
        let diff = self.diff().read(cx);
        match (line, top_row_of(diff, position, &lines)) {
            (Some(line), Some(top)) if line >= top => {
                let between = lines[top..line].iter();
                let rows = between.filter(|other| takes_a_row(other, lines[line], diff.mode()));
                rows.count() as f32 > pane.size.height / LINE_HEIGHT
            }
            (Some(_), Some(_)) => true,
            _ => {
                let headers = self.painted.headers.borrow();
                !headers.iter().any(|(path, _)| path == position.path())
            }
        }
    }

    /// Scrolls down until `hidden` more of what is below `position` shows, but
    /// never past the line itself.
    pub(crate) fn scroll_diff_by(
        &mut self,
        position: &DiffLinePosition,
        hidden: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let lines = self.session.patch_lines(position.path());
        let line = index_of(&lines, position.side(), position.line());
        let diff = self.diff().read(cx);
        let top = top_row_of(diff, position, &lines);
        let line = match (line, top, hidden) {
            (Some(line), Some(top), Some(hidden)) => {
                // The top row can be cut off already.
                let rows = (hidden / LINE_HEIGHT).ceil().max(0.) as usize + 1;
                let mut below =
                    (top..line).filter(|&ix| takes_a_row(&lines[ix], lines[line], diff.mode()));
                below.nth(rows).unwrap_or(line)
            }
            (Some(line), ..) => line,
            (None, ..) => return,
        };
        let line = lines[line];
        let line = DiffLinePosition::new(position.path().clone(), line.side, line.line);
        self.diff()
            .update(cx, |diff, cx| diff.scroll_to_line(line, cx));
    }

    /// Scrolls to a line and leaves a few lines above it in view.
    pub(crate) fn scroll_diff_to(&mut self, position: &DiffLinePosition, cx: &mut Context<Self>) {
        let lines = self.session.patch_lines(position.path());
        let Some(ix) = index_of(&lines, position.side(), position.line()) else {
            return;
        };
        // The lines an added one replaces belong in view with it. In Split they
        // are beside it.
        let mode = self.diff().read(cx).mode();
        let removed = lines[..ix].iter().rev();
        let removed = removed.filter(|other| takes_a_row(other, lines[ix], mode));
        let removed = removed
            .take_while(|line| line.changed)
            .take(MAX_REMOVED_ABOVE);
        self.scroll_diff_near(position, CONTEXT_LINES + removed.count(), cx);
    }

    /// Puts the line `above` lines over `position` at the top of the Diff.
    fn scroll_diff_near(
        &mut self,
        position: &DiffLinePosition,
        above: usize,
        cx: &mut Context<Self>,
    ) {
        let lines = self.session.patch_lines(position.path());
        let Some(ix) = index_of(&lines, position.side(), position.line()) else {
            return;
        };
        let mode = self.diff().read(cx).mode();
        let before = lines[..ix].iter().rev();
        let before = before.filter(|other| takes_a_row(other, lines[ix], mode));
        let top = before.take(above).last().copied().unwrap_or(lines[ix]);
        let top = DiffLinePosition::new(position.path().clone(), top.side, top.line);
        self.diff().update(cx, |diff, cx| {
            diff.set_file_collapsed(position.path(), false, cx);
            diff.scroll_to_line(top, cx);
        });
    }

    /// The first line of `path` on screen in the last frame, in the order of
    /// the Patch. Zero when the file starts below it.
    pub(crate) fn top_row(&mut self, path: &SharedString, cx: &App) -> usize {
        let lines = self.session.patch_lines(path);
        top_line_of(self.diff().read(cx), path, &lines).unwrap_or(0)
    }

    /// The file being read: the one with the cursor when that shows, else the
    /// one at the top of the Diff, or the one just selected while the Diff is still settling on it.
    pub(crate) fn current_file(&self, cx: &App) -> Option<usize> {
        let view = &self.view;
        let position = |path: &str| view.file_paths.iter().position(|p| p.as_str() == path);
        if let Some(path) = &view.focused_file {
            return position(path);
        }
        if self.painted.cursor_is_visible(px(0.))
            && let Some(cursor) = self.diff().read(cx).selected_lines()
        {
            return position(cursor.path());
        }
        let selected = || view.selected_file.as_deref().and_then(position);
        if self.painted.has_chosen_file()
            && let Some(selected) = selected()
        {
            return Some(selected);
        }
        let top = self.painted.top_file().as_deref().and_then(position);
        top.or_else(selected)
            .or((!view.file_paths.is_empty()).then_some(0))
    }

    /// Where the reviewer is in `path`, which `diff` showed in the last frame.
    pub(crate) fn place_in(
        &mut self,
        diff: &Entity<DiffState>,
        path: &SharedString,
        cx: &App,
    ) -> Place {
        let diff = diff.read(cx);
        if self.painted.cursor_is_visible(px(0.))
            && let Some(range) = diff.selected_lines()
            && range.path() == path
        {
            return Place::Cursor(range);
        }
        let lines = self.session.patch_lines(path);
        let first = first_shown(&lines, diff);
        let top = top_line_of(diff, path, &lines).filter(|top| *top > first);
        let Some(top) = top else {
            return Place::Header;
        };
        let covered = covered_lines(diff.mode());
        // How many lines the header covers depends on how they wrap. Going back
        // and forth without scrolling must not move the Diff a line each time.
        let kept = self.kept_line.as_ref().filter(|kept| kept.path() == path);
        let kept = kept.and_then(|kept| index_of(&lines, kept.side(), kept.line()));
        let kept = kept.filter(|kept| (top..=top + 3).contains(kept));
        let Some(top) = lines.get(kept.unwrap_or(top + covered)) else {
            return Place::Header;
        };
        Place::Line(DiffLinePosition::new(path.clone(), top.side, top.line))
    }

    /// Scrolls the Diff on screen to a place in `path` it had before.
    pub(crate) fn go_to_place(
        &mut self,
        path: &SharedString,
        place: Place,
        cx: &mut Context<Self>,
    ) {
        match place {
            Place::Cursor(range) => {
                self.scroll_diff_to(&end_of(&range), cx);
                self.diff()
                    .update(cx, |diff, cx| diff.set_selected_lines(Some(range), cx));
            }
            Place::Line(line) => {
                self.kept_line = Some(line.clone());
                self.diff()
                    .update(cx, |diff, cx| diff.scroll_to_line(line, cx));
            }
            Place::Header => {
                if self.view.selected_file.as_ref() == Some(path) {
                    self.painted.choose_file();
                }
                self.diff()
                    .update(cx, |diff, cx| diff.scroll_to_file(path, cx));
            }
        }
    }

    /// Marks the file being read in the tree and keeps its row in view.
    pub(crate) fn follow_diff(&mut self, cx: &mut Context<Self>) {
        if self.screen() != Screen::Review(ReviewTab::Changes) {
            return;
        }
        let current = self.current_file(cx);
        if self.reading_file == current {
            return;
        }
        self.reading_file = current;
        if let Some(path) = current.and_then(|ix| self.view.file_paths.get(ix).cloned()) {
            self.reveal_tree_row(&path);
        }
        cx.notify();
    }

    pub(crate) fn reveal_tree_row(&mut self, path: &SharedString) {
        let rows = self.file_rows();
        if let Some(row) = rows.iter().position(|row| row.path == path.as_str()) {
            self.files_scroll
                .scroll_to_item(row, gpui_kit::ScrollStrategy::Nearest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(marks: &str) -> Vec<PatchLine> {
        marks
            .chars()
            .enumerate()
            .map(|(ix, mark)| PatchLine {
                side: DiffSide::Modified,
                line: ix + 1,
                changed: mark == '+',
            })
            .collect()
    }

    #[test]
    fn change_steps_land_on_the_first_line_of_each_run() {
        let lines = lines(" ++ + ");
        let next = |from| target(&lines, from, Step::Change, 1, DiffMode::Unified);
        assert_eq!(next(None), Some(1));
        assert_eq!(next(Some(1)), Some(4));
        assert_eq!(next(Some(4)), None);
        let previous = |from| target(&lines, from, Step::Change, -1, DiffMode::Unified);
        assert_eq!(previous(None), Some(4));
        assert_eq!(previous(Some(4)), Some(1));
        assert_eq!(previous(Some(1)), None);
    }

    #[test]
    fn line_steps_stop_at_the_ends_of_the_file() {
        let lines = lines("  ");
        let step = Step::Line { extend: false };
        assert_eq!(target(&lines, Some(0), step, 1, DiffMode::Unified), Some(1));
        assert_eq!(target(&lines, Some(1), step, 1, DiffMode::Unified), None);
        assert_eq!(target(&lines, Some(0), step, -1, DiffMode::Unified), None);
        assert_eq!(target(&[], None, step, 1, DiffMode::Unified), None);
        assert_eq!(target(&[], None, step, -1, DiffMode::Unified), None);
    }

    /// Two removed lines, two added ones, then an unchanged one.
    fn replaced() -> Vec<PatchLine> {
        let line = |side, line, changed| PatchLine {
            side,
            line,
            changed,
        };
        vec![
            line(DiffSide::Original, 4, true),
            line(DiffSide::Original, 5, true),
            line(DiffSide::Modified, 4, true),
            line(DiffSide::Modified, 5, true),
            line(DiffSide::Modified, 6, false),
            line(DiffSide::Modified, 40, false),
        ]
    }

    #[test]
    fn the_top_line_is_the_one_on_screen() {
        let mut lines = vec![PatchLine {
            side: DiffSide::Modified,
            line: 1,
            changed: false,
        }];
        // 40 removed lines, then 40 added ones.
        for side in [DiffSide::Original, DiffSide::Modified] {
            lines.extend((2..42).map(|line| PatchLine {
                side,
                line,
                changed: true,
            }));
        }
        let unified = |old, new| top_line(&lines, DiffMode::Unified, old, new);
        assert_eq!(unified(Some(1), Some(0)), Some(0));
        // The line before the run is above the screen.
        assert_eq!(unified(Some(20), Some(0)), Some(20));
        // Both runs are on screen.
        assert_eq!(unified(Some(30), Some(41)), Some(30));
        assert_eq!(unified(Some(40), Some(50)), Some(50));
        assert_eq!(unified(None, Some(3)), Some(3));
        let split = |old, new| top_line(&lines, DiffMode::Split, old, new);
        assert_eq!(split(Some(11), Some(51)), Some(11));
        assert_eq!(split(Some(5), Some(60)), Some(60));
        assert_eq!(split(Some(30), Some(45)), Some(30));
    }

    #[test]
    fn a_selection_grows_on_one_side_of_one_hunk() {
        let lines = replaced();
        assert_eq!(extended(&lines, 0, 1), Some(1));
        assert_eq!(extended(&lines, 1, 1), None);
        assert_eq!(extended(&lines, 3, 1), Some(4));
        assert_eq!(extended(&lines, 4, 1), None);
        assert_eq!(extended(&lines, 2, -1), None);
    }

    #[test]
    fn upward_drags_and_drags_across_sides_become_valid_anchors() {
        let anchor = |range: DiffLineRange| {
            let anchor = anchor_for(&range, &replaced());
            (anchor.side, anchor.start_line, anchor.end_line)
        };
        let up = DiffLineRange::new("a.rs", DiffSide::Original, 5, 4);
        assert_eq!(anchor(up), (DiffLineSide::Left, 4, 5));
        let down = DiffLineRange::new("a.rs", DiffSide::Original, 5, 6);
        let down = down.with_end_side(DiffSide::Modified);
        assert_eq!(anchor(down), (DiffLineSide::Right, 4, 6));
        let back = DiffLineRange::new("a.rs", DiffSide::Modified, 5, 4);
        let back = back.with_end_side(DiffSide::Original);
        assert_eq!(anchor(back), (DiffLineSide::Left, 4, 5));
        let unknown = DiffLineRange::new("a.rs", DiffSide::Original, 90, 7);
        let unknown = unknown.with_end_side(DiffSide::Modified);
        assert_eq!(anchor(unknown), (DiffLineSide::Right, 7, 7));
    }

    #[test]
    fn change_steps_prefer_the_new_code() {
        let sides = [
            (DiffSide::Original, true),
            (DiffSide::Original, true),
            (DiffSide::Modified, true),
            (DiffSide::Modified, true),
            (DiffSide::Modified, false),
            (DiffSide::Original, true),
            (DiffSide::Original, true),
        ];
        let lines: Vec<_> = sides
            .into_iter()
            .map(|(side, changed)| PatchLine {
                side,
                line: 1,
                changed,
            })
            .collect();
        let next = |from| target(&lines, from, Step::Change, 1, DiffMode::Unified);
        assert_eq!(next(None), Some(2));
        assert_eq!(next(Some(2)), Some(5));
        assert_eq!(next(Some(5)), None);
        assert_eq!(
            target(&lines, Some(5), Step::Change, -1, DiffMode::Unified),
            Some(2)
        );
    }

    #[test]
    fn a_comment_goes_on_a_line_in_view() {
        let lines = lines(" ++++ + ");
        let line = |view| line_in_view(&lines, view, DiffMode::Unified);
        assert_eq!(line(0..8), Some(1));
        assert_eq!(line(2..8), Some(6));
        assert_eq!(line(2..5), Some(2));
        assert_eq!(line(5..6), Some(5));
        assert_eq!(line(8..12), None);
    }

    #[test]
    fn change_steps_stop_at_both_ends_of_a_long_removal() {
        let side = |ix| match ix {
            0..20 => DiffSide::Original,
            _ => DiffSide::Modified,
        };
        let lines: Vec<_> = (0..25)
            .map(|ix| PatchLine {
                side: side(ix),
                line: ix + 1,
                changed: true,
            })
            .collect();
        let next = |from, mode| target(&lines, from, Step::Change, 1, mode);
        assert_eq!(next(None, DiffMode::Unified), Some(0));
        assert_eq!(next(Some(0), DiffMode::Unified), Some(20));
        // They are side by side.
        assert_eq!(next(None, DiffMode::Split), Some(20));
    }
}
