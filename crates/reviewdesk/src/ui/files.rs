//! Changes tab: the file tree and the Diff.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    diff::{
        Diff, DiffAnnotation, DiffGutterMarker, DiffLinePosition, DiffLineRange, DiffMode,
        DiffSide, DiffSpanHighlight,
    },
    h_flex,
    input::Input,
    resizable::{h_resizable, resizable_panel},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Action, AnyElement, App, Context, ElementId, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, prelude::FluentBuilder as _, px, uniform_list,
};
use reviewdesk_core::{DiffAnchor, DiffLineSide};

use crate::app::{COMFORTABLE_SPLIT_WIDTH, ReviewDesk};
use crate::commands::{
    FindNext, FindPrevious, KEY_CONTEXT, ToggleDiffLayout, ToggleFileTree, ToggleSingleFile,
    ToggleViewed, ToggleWholeFile,
};
use crate::composers::ComposerTarget;
use crate::diff_cursor::end_of;
use crate::messages::grouped;
use crate::patch_index::PatchLine;
use crate::review_session::{
    FileThreads, Intent, LineCounts, LoadState, MetadataDock, SessionView,
};
use crate::ui::common::{
    Desk, act, disclosure, empty, failed, header_bar, hovered, loading, muted, note_bounds,
    remove_button, scrolling, selected, send,
};
use crate::ui::file_icons::{dir_icon_color, dir_icons, file_icon, file_icon_color};
use crate::ui::file_tree::{TreeRowKind, VisibleTreeRow};
use crate::ui::metadata::METADATA_WIDTH;
use crate::ui::sidebar::SIDEBAR_WIDTH;
use crate::ui::thread_card::{CardPlace, render_line_composer, render_thread_card};

/// The file tree makes room for Metadata rather than leave the Diff less than this.
const MIN_DIFF_WIDTH: Pixels = px(480.);

/// Below this the file tree is as narrow as it gets.
const ROOMY_DIFF_WIDTH: Pixels = px(560.);
/// A narrower tree drops the line counts, so names stay readable.
const ROOMY_TREE_WIDTH: Pixels = px(230.);
const TREE_WIDTHS: std::ops::Range<Pixels> = px(180.)..px(420.);

/// Behind text that the search found.
const FOUND: Hsla = Hsla {
    h: 0.13,
    s: 0.95,
    l: 0.6,
    a: 1.,
};

/// How wide the Diff is when nothing else is beside it.
fn widest_diff(desk: &ReviewDesk, window: &Window) -> Pixels {
    let sidebar = if desk.sidebar_open {
        SIDEBAR_WIDTH
    } else {
        px(0.)
    };
    window.viewport_size().width - sidebar
}

pub(super) fn render_files(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    desk.sync_find(window, cx);
    let entity = cx.entity().downgrade();
    let mut width = widest_diff(desk, window);
    if view.metadata_dock == MetadataDock::Open {
        width -= METADATA_WIDTH;
    }
    let tree = desk.file_tree_width.min(width - ROOMY_DIFF_WIDTH);
    let tree = tree.max(TREE_WIDTHS.start);
    let least = match view.diff_mode {
        Some(DiffMode::Split) => COMFORTABLE_SPLIT_WIDTH,
        _ => MIN_DIFF_WIDTH,
    };
    // One file needs no list.
    let helps = width - tree >= least && view.file_paths.len() != 1;
    let shows_tree = desk.wants_file_tree.unwrap_or(helps);
    desk.shows_file_tree = shows_tree;
    if shows_tree {
        width -= tree;
    }
    let widest = if shows_tree { width + tree } else { width };
    // The panes keep the width they first had, so a narrowed tree has its own.
    let narrowed = tree < desk.file_tree_width;
    desk.sync_diff_mode(width, widest, cx);
    match &view.patch_index {
        LoadState::Idle | LoadState::Loading => return loading("Loading changes…", cx),
        LoadState::Error(error) => {
            return failed(
                "Could not load the changes",
                error,
                send(&entity, || Intent::RetryPatch),
                cx,
            );
        }
        LoadState::Ready(()) if view.file_paths.is_empty() => {
            return empty(
                "No changed files",
                "This pull request has no difference from its base branch.",
                cx,
            )
            .into_any_element();
        }
        LoadState::Ready(()) => {}
    }
    let diff = v_flex()
        .size_full()
        .min_h_0()
        .min_w_0()
        .child(render_diff_header(
            view,
            desk.diff_layout,
            desk.too_narrow_to_split(),
            shows_tree,
            &entity,
            cx,
        ))
        .children(render_find(desk, &entity, cx))
        .children(render_unreadable_notice(view, cx))
        .child(match (&view.selected_file_error, &view.focused_file) {
            (Some(error), Some(path)) => {
                let path = path.clone();
                failed(
                    "Could not read this file's changes",
                    error,
                    send(&entity, move || Intent::RetryFile(path.clone())),
                    cx,
                )
            }
            _ => render_diff(desk, view, window.has_focused_input(cx), &entity, cx),
        });
    if !shows_tree {
        return diff.into_any_element();
    }
    let resized = entity.clone();
    h_resizable(if narrowed {
        "files-split-narrow"
    } else {
        "files-split"
    })
    .on_resize(move |panels, _, cx| {
        if narrowed {
            return;
        }
        let width = panels.read(cx).sizes().first().copied();
        resized
            .update(cx, |desk, cx| {
                desk.file_tree_width = width.unwrap_or(desk.file_tree_width);
                cx.notify();
            })
            .ok();
    })
    .child(
        resizable_panel()
            // It keeps its width when the panes around it come and go.
            .fixed()
            .size(tree)
            .size_range(TREE_WIDTHS)
            .child(render_tree(desk, view, tree, &entity, cx)),
    )
    .child(resizable_panel().child(diff))
    .into_any_element()
}

fn render_tree(
    desk: &mut ReviewDesk,
    view: &SessionView,
    width: Pixels,
    entity: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    let rows = desk.file_rows();
    let total = view
        .line_counts
        .values()
        .fold(LineCounts::default(), |sum, counts| LineCounts {
            added: sum.added + counts.added,
            removed: sum.removed + counts.removed,
        });
    let files = match (view.viewed_files.len(), view.file_paths.len()) {
        (0, 1) => "1 file".to_string(),
        (0, count) => format!("{count} files"),
        (viewed, count) => format!("{viewed} of {count} viewed"),
    };
    let current = desk
        .reading_file
        .or_else(|| desk.current_file(cx))
        .and_then(|ix| view.file_paths.get(ix).cloned());
    let (counts, entity) = (view.line_counts.clone(), entity.clone());
    let (viewed, threads) = (view.viewed_files.clone(), view.file_threads.clone());
    let mut open = HashMap::<String, usize>::new();
    for path in desk.unsent_paths(cx) {
        *open.entry(path).or_default() += 1;
    }
    let list = uniform_list("file-tree", rows.len(), move |range, _, cx| {
        range
            .map(|ix| {
                let row = &rows[ix];
                let is_current = current.as_deref() == Some(row.path.as_str());
                let mut threads = threads.get(row.path.as_str()).copied().unwrap_or_default();
                threads.drafts += open.get(&row.path).copied().unwrap_or(0);
                let file = FileFacts {
                    width,
                    counts: counts.get(row.path.as_str()).copied(),
                    viewed: viewed.contains(row.path.as_str()),
                    threads,
                };
                render_tree_row(ix, row, is_current, file, &entity, cx)
            })
            .collect()
    })
    .size_full()
    .track_scroll(&desk.files_scroll);
    v_flex()
        .size_full()
        .min_h_0()
        .child(
            header_bar(cx)
                .px_3()
                .child(div().flex_1().text_sm().font_medium().child(files))
                .child(line_counts(total, cx)),
        )
        .child(scrolling(list, &desk.files_scroll))
}

/// What a file's tree row shows beside its name.
struct FileFacts {
    /// Of the whole tree.
    width: Pixels,
    /// `None` when the file could not be read.
    counts: Option<LineCounts>,
    viewed: bool,
    threads: FileThreads,
}

fn render_tree_row(
    ix: usize,
    row: &VisibleTreeRow,
    is_current: bool,
    file: FileFacts,
    entity: &Desk,
    cx: &App,
) -> AnyElement {
    let hover = hovered(cx);
    let path = SharedString::from(row.path.clone());
    let count = |icon: IconName, words: &'static str, count: usize| {
        (count > 0).then(|| {
            h_flex()
                .id(words)
                .flex_none()
                .gap_0p5()
                .items_center()
                .tooltip(move |window, cx| Tooltip::new(words).build(window, cx))
                .child(Icon::new(icon).xsmall().text_color(cx.theme().warning))
                .child(muted(count.to_string(), cx))
        })
    };
    let narrow = file.width < ROOMY_TREE_WIDTH;
    let step = if narrow { 8. } else { 12. };
    let indent = px(8. + step * f32::from(row.depth));
    let beside = match row.kind {
        TreeRowKind::Dir => px(0.),
        TreeRowKind::File => {
            let badges = [file.threads.drafts, file.threads.unresolved];
            let badges = badges.iter().filter(|count| **count > 0).count();
            let lines = match file.counts {
                Some(_) if narrow => 8.,
                Some(_) if file.viewed => 18.,
                Some(counts) => {
                    let digits = grouped(counts.added).len() + grouped(counts.removed).len();
                    12. + 7. * (digits + 2) as f32
                }
                None => 18.,
            };
            px(28. * badges as f32 + lines)
        }
    };
    // The icons before the name, and the space around it.
    let room = file.width - indent - px(if narrow { 24. } else { 40. }) - beside;
    let name = match row.kind {
        // Folders differ at the start.
        TreeRowKind::Dir => row.name.clone().into(),
        TreeRowKind::File => shortened(&row.name, room),
    };
    let base = h_flex()
        .id(ix)
        .w_full()
        .h(px(26.))
        .pl(indent)
        .pr_3()
        .gap_1()
        .items_center()
        .cursor_pointer()
        .when(is_current, |el| el.bg(selected(cx)))
        .when(!is_current, |el| el.hover(move |el| el.bg(hover)));
    let name = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_sm()
        .when(file.viewed, |el| el.text_color(cx.theme().muted_foreground))
        .child(name);
    match row.kind {
        TreeRowKind::Dir => {
            let (_, folder) = dir_icons(row.expanded);
            base.on_click(act(entity, move |desk, _, cx| {
                desk.toggle_collapsed_dir(&path, cx);
            }))
            .child(disclosure(row.expanded, cx))
            .child(folder.text_color(dir_icon_color(cx.theme().is_dark())))
            .child(name)
        }
        TreeRowKind::File => {
            let desk = entity.clone();
            let full = path.clone();
            base.tooltip(move |window, cx| {
                let full = full.clone();
                Tooltip::element(move |_, cx| {
                    v_flex()
                        .child(full.clone())
                        .child(muted("⌘-click to read it alone", cx))
                })
                .build(window, cx)
            })
            .on_click(move |event, _, cx| {
                let focus = event.modifiers().secondary(cx);
                let path = path.clone();
                desk.update(cx, |desk, cx| {
                    let only = focus || desk.view.focused_file.is_some();
                    let intent = if only {
                        Intent::FocusFile(path)
                    } else {
                        Intent::SelectFile(path)
                    };
                    desk.dispatch(intent, cx);
                })
                .ok();
            })
            // Lines file icons up with the folder icons above them.
            .when(!narrow, |el| el.child(div().flex_none().w(px(12.))))
            .child(
                file_icon(&row.name).text_color(file_icon_color(&row.name, cx.theme().is_dark())),
            )
            .child(name)
            .children(count(
                IconName::Pencil,
                "Comments you have not sent",
                file.threads.drafts,
            ))
            .children(count(
                IconName::MessageSquare,
                "Unresolved threads",
                file.threads.unresolved,
            ))
            .child(match file.counts {
                Some(_) if file.viewed => Icon::new(IconName::Check)
                    .xsmall()
                    .text_color(cx.theme().muted_foreground)
                    .into_any_element(),
                Some(_) if narrow => div().into_any_element(),
                Some(counts) => line_counts(counts, cx).into_any_element(),
                None => Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(cx.theme().warning)
                    .into_any_element(),
            })
        }
    }
    .into_any_element()
}

/// `name` without its middle when it is wider than `room`. File names often
/// differ only at the end.
pub(super) fn shortened(name: &str, room: Pixels) -> SharedString {
    const LETTER: Pixels = px(6.8);
    const FEWEST: usize = 9;
    let fits = ((room / LETTER).max(0.) as usize).max(FEWEST);
    let letters: Vec<char> = name.chars().collect();
    if letters.len() <= fits {
        return name.to_string().into();
    }
    let end = (fits - 1) * 2 / 3;
    let start: String = letters[..fits - 1 - end].iter().collect();
    let end: String = letters[letters.len() - end..].iter().collect();
    format!("{start}…{end}").into()
}

pub(super) fn line_counts(counts: LineCounts, cx: &App) -> impl IntoElement + use<> {
    counts_in(counts, grouped, cx)
}

/// The same in a column that has room for four digits.
pub(super) fn short_line_counts(counts: LineCounts, cx: &App) -> impl IntoElement + use<> {
    counts_in(counts, short_count, cx)
}

fn short_count(count: usize) -> String {
    match count {
        0..10_000 => grouped(count),
        10_000..1_000_000 => format!("{}k", count / 1_000),
        _ => format!("{}m", count / 1_000_000),
    }
}

fn counts_in(counts: LineCounts, write: fn(usize) -> String, cx: &App) -> impl IntoElement + use<> {
    let part = |sign: char, count: usize, color| {
        (count > 0).then(|| {
            div()
                .text_color(color)
                .child(format!("{sign}{}", write(count)))
        })
    };
    h_flex()
        .flex_none()
        .gap_1()
        .text_xs()
        .children(part('+', counts.added, cx.theme().success))
        .children(part('−', counts.removed, cx.theme().danger))
}

fn render_diff_header(
    view: &SessionView,
    shown: DiffMode,
    too_narrow: Option<&'static str>,
    shows_tree: bool,
    entity: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    // The file header below has the path.
    let what = view.focused_file.as_ref().map(|path| {
        let ix = view.file_paths.iter().position(|other| other == path);
        let ix = ix.unwrap_or(0) + 1;
        SharedString::from(format!("File {ix} of {}", view.file_paths.len()))
    });
    let files = |id: &'static str, label: &'static str, alone: bool| {
        Button::new(id)
            .ghost()
            .xsmall()
            .label(label)
            .selected(view.focused_file.is_some() == alone)
            .tooltip_with_action(
                if alone {
                    "Show only this file"
                } else {
                    "Show all files"
                },
                &ToggleSingleFile,
                Some(KEY_CONTEXT),
            )
            .on_click(act(entity, move |desk, _, cx| {
                if desk.view.focused_file.is_some() != alone {
                    desk.toggle_single_file(cx);
                }
            }))
    };
    let layout = |id: &'static str, label: &'static str, mode: DiffMode| {
        let too_narrow = too_narrow.filter(|_| mode == DiffMode::Split);
        Button::new(id)
            .ghost()
            .xsmall()
            .label(label)
            .selected(shown == mode)
            .disabled(too_narrow.is_some())
            .map(|button| {
                if let Some(why) = too_narrow {
                    button.tooltip(why)
                } else {
                    button.tooltip_with_action(
                        format!("{label} view"),
                        &ToggleDiffLayout,
                        Some(KEY_CONTEXT),
                    )
                }
            })
            .on_click(act(entity, move |desk, _, cx| desk.choose_layout(mode, cx)))
    };
    header_bar(cx)
        .px_3()
        .child(
            Button::new("file-tree-toggle")
                .ghost()
                .xsmall()
                .icon(IconName::FolderTree)
                .tooltip_with_action(
                    if shows_tree {
                        "Hide the file tree"
                    } else {
                        "Show the file tree"
                    },
                    &ToggleFileTree,
                    Some(KEY_CONTEXT),
                )
                .on_click(act(entity, |desk, _, cx| desk.toggle_file_tree(cx))),
        )
        .when(view.file_paths.len() > 1, |row| {
            row.child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(files("all-files", "All files", false))
                    .child(files("one-file", "One file", true)),
            )
        })
        .children(what.map(|what| muted(what, cx).min_w_0().truncate()))
        .child(div().flex_1())
        .child(
            h_flex()
                .flex_none()
                .gap_0p5()
                .child(layout("diff-split", "Split", DiffMode::Split))
                .child(layout("diff-unified", "Unified", DiffMode::Unified)),
        )
}

fn render_find(desk: &ReviewDesk, entity: &Desk, cx: &App) -> Option<impl IntoElement + use<>> {
    let find = desk.find.as_ref()?;
    let status = find.status(&find.input.read(cx).value());
    let step = |id: &'static str, icon: IconName, tooltip: &'static str, delta: isize| {
        let action: &dyn Action = if delta > 0 { &FindNext } else { &FindPrevious };
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(icon)
            .disabled(find.found.is_empty())
            .tooltip_with_action(tooltip, action, Some(KEY_CONTEXT))
            .on_click(act(entity, move |desk, window, cx| {
                desk.step_find(delta, window, cx);
            }))
    };
    Some(
        header_bar(cx)
            .px_3()
            .child(
                div()
                    .w(px(320.))
                    .min_w_0()
                    .child(Input::new(&find.input).small()),
            )
            .child(step(
                "find-previous",
                IconName::ChevronUp,
                "Previous match",
                -1,
            ))
            .child(step("find-next", IconName::ChevronDown, "Next match", 1))
            .children(status.map(|status| muted(status, cx).flex_none()))
            .child(div().flex_1())
            .child(
                remove_button("find-close", "Close (Escape)".into()).on_click(act(
                    entity,
                    |desk, window, cx| {
                        desk.close_find(window, cx);
                    },
                )),
            ),
    )
}

/// Says which files are missing from the Diff, so a gap never looks like
/// there was nothing to review.
fn render_unreadable_notice(view: &SessionView, cx: &App) -> Option<impl IntoElement + use<>> {
    let text = match (view.unreadable_files(), &view.focused_file) {
        (0, _) | (_, Some(_)) => return None,
        (1, None) => "1 file could not be read and is not shown below.".to_string(),
        (count, None) => format!("{count} files could not be read and are not shown below."),
    };
    Some(
        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Icon::new(IconName::TriangleAlert)
                    .small()
                    .text_color(cx.theme().warning),
            )
            .child(div().text_sm().child(text))
            .child(muted("Select one in the file list for the reason.", cx)),
    )
}

/// Something drawn under a Diff line.
enum Note {
    /// Index into the session's threads.
    Thread(usize),
    Composer(DiffAnchor),
}

/// `typing` is whether a text box has the keyboard.
fn render_diff(
    desk: &mut ReviewDesk,
    view: &SessionView,
    typing: bool,
    entity: &Desk,
    cx: &App,
) -> AnyElement {
    let shown = |anchor: &DiffAnchor| match &view.focused_file {
        Some(path) => path.as_str() == anchor.path,
        None => view.line_counts.contains_key(anchor.path.as_str()),
    };
    let mut annotations = Vec::new();
    let mut notes = HashMap::new();
    // Above the threads on the same line, so a new comment opens beside its line.
    let open = view
        .selected_id
        .iter()
        .flat_map(|id| desk.composers.lines(id));
    let mut open: Vec<_> = open.filter(|anchor| shown(anchor)).cloned().collect();
    open.sort_by(|a, b| {
        (&a.path, a.end_line, a.start_line).cmp(&(&b.path, b.end_line, b.start_line))
    });
    for anchor in open {
        let id = format!(
            "new:{}:{:?}:{}:{}",
            anchor.path, anchor.side, anchor.start_line, anchor.end_line
        );
        let id = ElementId::from(SharedString::from(id));
        annotations.push(DiffAnnotation::line(id.clone(), position(&anchor)));
        notes.insert(id, Note::Composer(anchor));
    }
    for (ix, thread) in view.shared_threads.iter().enumerate() {
        let Some(anchor) = thread.anchor.as_ref().filter(|anchor| shown(anchor)) else {
            continue;
        };
        let id = ElementId::from(SharedString::from(thread.id.as_str().to_string()));
        annotations.push(DiffAnnotation::line(id.clone(), position(anchor)));
        notes.insert(id, Note::Thread(ix));
    }

    let cursor = desk.diff().read(cx).selected_lines();
    let selected_changes: Vec<_> = cursor
        .iter()
        .flat_map(|range| {
            let lines = desk.session.patch_lines(range.path());
            marked_lines(&lines, range, desk.diff_layout == DiffMode::Unified)
        })
        .collect();
    let (painted, pane) = (desk.painted.clone(), desk.painted.clone());
    let (pointer, clicked) = (entity.clone(), entity.clone());
    let (headers, settled) = (desk.painted.headers.clone(), desk.painted.clone());
    let follower = entity.clone();
    // The marker column appears with the first marker, so without a cursor an
    // unused marker keeps the code from shifting sideways.
    let marked = cursor.map_or_else(
        || DiffLinePosition::new("", DiffSide::Modified, 0),
        |range| end_of(&range),
    );
    let markers: Vec<_> = std::iter::once(marked.clone())
        .chain(
            selected_changes
                .iter()
                .map(|(position, _)| position.clone()),
        )
        .enumerate()
        .map(|(ix, position)| DiffGutterMarker::new(ix, position).with_label("Current line"))
        .collect();
    let read = desk.current_file(cx).unwrap_or(0);
    let top = match (&desk.find, view.file_paths.get(read)) {
        (Some(_), Some(path)) => desk.top_row(path, cx),
        _ => 0,
    };
    let found: Vec<_> = desk
        .find
        .iter()
        .flat_map(|find| {
            find.near(read, top)
                .map(|(ix, hit)| (find.current == Some(ix), hit))
        })
        .map(|(is_current, hit)| {
            let span = DiffSpanHighlight::new(hit.position(), hit.span.clone());
            // Black on yellow reads on any theme.
            if is_current {
                span.with_background(FOUND)
                    .with_foreground(gpui_kit::black())
            } else {
                span.with_background(FOUND.opacity(0.35))
            }
        })
        .collect();
    let installing = desk.installing;
    let on_thread = desk.thread_at_diff_cursor(cx).filter(|(_, thread)| {
        // Keys go to the box the reviewer writes in.
        let reply = ComposerTarget::Reply(thread.id.clone());
        let id = view.selected_id.as_ref();
        !typing || id.is_some_and(|id| desk.composers.get(id, &reply).is_some())
    });
    let on_thread = on_thread.map(|(ix, _)| ix);

    let threads = view.shared_threads.clone();
    let notes = Rc::new(notes);
    let (card_desk, add_desk) = (entity.clone(), entity.clone());
    let (viewed, header_desk) = (view.viewed_files.clone(), entity.clone());
    let (partial, whole) = (view.partial_files.clone(), view.whole_files.clone());
    let widening = view.widening.clone();
    // The Diff only draws visible rows when its height is bounded.
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .relative()
        .child(
            canvas(
                // Runs before the Diff, which notes the cursor again if it shows.
                move |bounds, _, _| {
                    pane.pane.set(Some(bounds));
                    pane.cursor.set(None);
                    pane.headers.borrow_mut().clear();
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(
            Diff::new(desk.diff())
                .size_full()
                .soft_wrap(desk.wraps_lines)
                .annotations(annotations)
                .span_highlights(found)
                .gutter_markers(markers)
                .render_gutter_marker(move |marker, _, cx| {
                    let is_end = *marker.position() == marked;
                    let mut changes = selected_changes.iter();
                    let change = changes.find(|(position, _)| position == marker.position());
                    let color = change.map(|(_, line)| match line {
                        Marked::Plain => cx.theme().ring,
                        Marked::Changed(DiffSide::Original) => cx.theme().danger,
                        Marked::Changed(DiffSide::Modified) => cx.theme().success,
                    });
                    div()
                        .relative()
                        .size_full()
                        .when(is_end, |lane| lane.child(note_bounds(&painted.cursor)))
                        // The selection hides the color of an added or removed line.
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .h_full()
                                .w(px(4.))
                                .bg(color.unwrap_or(cx.theme().ring)),
                        )
                })
                .render_annotation(move |annotation, window, cx| {
                    let note = match notes.get(annotation.id()) {
                        Some(Note::Thread(ix)) => threads.get(*ix).map(|thread| {
                            let selected = on_thread == Some(*ix);
                            let place = CardPlace::Diff { selected };
                            render_thread_card(thread, place, &card_desk, window, cx)
                        }),
                        Some(Note::Composer(anchor)) => {
                            render_line_composer(anchor, &card_desk, cx)
                                .map(IntoElement::into_any_element)
                        }
                        None => None,
                    };
                    div().w_full().max_w(px(760.)).p_2().children(note)
                })
                .render_header_suffix(move |file, _, _| {
                    let path = file.path().clone();
                    let is_viewed = viewed.contains(&path);
                    let is_whole = whole.contains(&path);
                    let widened = path.clone();
                    let lines = partial.contains(&path).then(|| {
                        Button::new("whole-file")
                            .ghost()
                            .xsmall()
                            .icon(if is_whole {
                                IconName::ChevronsDownUp
                            } else {
                                IconName::ChevronsUpDown
                            })
                            .loading(widening.contains(&path))
                            .tooltip_with_action(
                                if is_whole {
                                    "Hide the unchanged lines"
                                } else {
                                    "Show every line of this file"
                                },
                                &ToggleWholeFile,
                                Some(KEY_CONTEXT),
                            )
                            .on_click(act(&header_desk, move |desk, _, cx| {
                                desk.dispatch(Intent::ToggleWholeFile(widened.clone()), cx);
                            }))
                    });
                    let (headers, noted) = (headers.clone(), path.clone());
                    let note = canvas(
                        move |bounds, _, _| headers.borrow_mut().push((noted, bounds.top())),
                        |_, (), _, _| {},
                    );
                    let button = Button::new("viewed")
                        .ghost()
                        .xsmall()
                        .icon(if is_viewed {
                            IconName::SquareCheck
                        } else {
                            IconName::Square
                        })
                        .label("Viewed")
                        .tooltip_with_action(
                            if is_viewed {
                                "Mark as not viewed"
                            } else {
                                "Mark as viewed and go on"
                            },
                            &ToggleViewed,
                            Some(KEY_CONTEXT),
                        )
                        .on_click(act(&header_desk, move |desk, _, cx| {
                            desk.set_viewed(&path, !is_viewed, cx);
                        }));
                    div()
                        .relative()
                        .child(note.absolute().top_0().left_0().size_full())
                        .child(h_flex().gap_1().children(lines).child(button))
                })
                // The next comment goes on the line that was clicked. The second
                // click of two selects a word.
                .on_line_click(move |line, event, _, cx| {
                    if event.click_count() != 1 {
                        return;
                    }
                    let (path, side, line) = (line.path().clone(), line.side(), line.line());
                    let range = DiffLineRange::new(path, side, line, line);
                    clicked
                        .update(cx, |desk, cx| desk.select_clicked(range, cx))
                        .ok();
                })
                .when(!desk.hides_add_button, |diff| {
                    diff.on_add_annotation(move |range, window, cx| {
                        add_desk
                            .update(cx, |desk, cx| desk.comment_on_lines(range, window, cx))
                            .ok();
                    })
                }),
        )
        .when(desk.hides_add_button, |pane| {
            pane.on_mouse_move(move |_, _, cx| {
                pointer
                    .update(cx, |desk, cx| {
                        desk.hides_add_button = false;
                        cx.notify();
                    })
                    .ok();
            })
        })
        .child(
            // Runs after the Diff.
            canvas(
                move |_, window, cx| {
                    if installing {
                        window.on_next_frame(move |_, cx| {
                            follower.update(cx, |desk, cx| desk.install_diff(cx)).ok();
                        });
                    } else if settled.settle() {
                        cx.defer(move |cx| {
                            follower.update(cx, |desk, cx| desk.follow_diff(cx)).ok();
                        });
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .size_0(),
        )
        .into_any_element()
}

/// How the gutter shows a line of the selection.
#[derive(Debug, PartialEq, Eq)]
enum Marked {
    Changed(DiffSide),
    /// An unchanged line, or one of the other side in the middle.
    Plain,
}

/// The lines a selection reaches across, so the bar in the gutter has no
/// holes. A selection covers one side. With `both_sides` the lines of the other
/// side that are in between count too.
fn marked_lines(
    lines: &[PatchLine],
    range: &DiffLineRange,
    both_sides: bool,
) -> Vec<(DiffLinePosition, Marked)> {
    let covered = range.start().min(range.end())..=range.start().max(range.end());
    let is_own = |line: &PatchLine| line.side == range.end_side() || !line.changed;
    let is_covered = |line: &PatchLine| is_own(line) && covered.contains(&line.line);
    let Some(first) = lines.iter().position(is_covered) else {
        return Vec::new();
    };
    let last = lines.iter().rposition(is_covered).unwrap_or(first);
    let reached = lines[first..=last].iter();
    reached
        .filter(|line| both_sides || is_own(line))
        .map(|line| {
            let position = DiffLinePosition::new(range.path().clone(), line.side, line.line);
            let marked = if line.changed && is_own(line) {
                Marked::Changed(line.side)
            } else {
                Marked::Plain
            };
            (position, marked)
        })
        .collect()
}

pub(crate) fn position(anchor: &DiffAnchor) -> DiffLinePosition {
    let side = match anchor.side {
        DiffLineSide::Left => DiffSide::Original,
        DiffLineSide::Right => DiffSide::Modified,
    };
    DiffLinePosition::new(
        SharedString::from(anchor.path.clone()),
        side,
        anchor.end_line as usize,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selection_marks_the_removed_lines_it_passes() {
        let line = |side, line, changed| PatchLine {
            side,
            line,
            changed,
        };
        let lines = [
            line(DiffSide::Original, 1, true),
            line(DiffSide::Modified, 1, true),
            line(DiffSide::Original, 2, true),
            line(DiffSide::Modified, 2, true),
            line(DiffSide::Original, 3, true),
        ];
        let range = DiffLineRange::new("a.rs", DiffSide::Modified, 1, 2);
        let marks = |both_sides| -> Vec<_> {
            let marked = marked_lines(&lines, &range, both_sides);
            marked.into_iter().map(|(_, marked)| marked).collect()
        };
        let added = || Marked::Changed(DiffSide::Modified);
        assert_eq!(marks(true), [added(), Marked::Plain, added()]);
        assert_eq!(marks(false), [added(), added()]);
    }

    #[test]
    fn counts_in_a_column_stay_short() {
        let counts = [80, 9_999, 20_000, 999_999, 3_200_000];
        assert_eq!(
            counts.map(short_count),
            ["80", "9,999", "20k", "999k", "3m"]
        );
    }

    #[test]
    fn long_counts_are_grouped() {
        assert_eq!(
            [7, 999, 1_000, 20_000, 1_234_567].map(grouped),
            ["7", "999", "1,000", "20,000", "1,234,567"]
        );
    }
}
