# UI performance

How to keep Review Desk snappy when building Overview, Diff, Pull requests, or any scrollable pane.

Read this before choosing a scroll or disclosure layout. Coding-standards judgement for review lives in root `CODING_STANDARDS.md` (Snappy UI).

**Zed is the default reference** for scroll, list, sticky chrome, and disclosure on GPUI. Prefer matching Zed’s patterns over inventing a new layout. Review Desk keeps gpui-kit primitives (`TextView::scrollable`, `uniform_list`, Diff’s variable-height `list`); use the table below when you need a concrete example in upstream Zed.

## Goal

Unbounded content must not lay out or paint the whole document on every scroll frame. Prefer one virtualized scroll surface for a pane. Tradeoffs that break that rule need engineer approval on the ticket or PR.

## Look here in Zed

| Principle | What it means in Review Desk | Where to look in [zed-industries/zed](https://github.com/zed-industries/zed) |
| --- | --- | --- |
| **Virtualize first** | Pull requests, Inbox, Pipelines, and the Changes file list use `uniform_list`; Overview and Conversation use a variable-height `list` through `row_list`; Diff uses gpui-kit’s own `list`. Do not lay out unbounded content in fit mode inside a scrolling div. | [`crates/gpui/src/elements/uniform_list.rs`](https://github.com/zed-industries/zed/blob/main/crates/gpui/src/elements/uniform_list.rs), [`crates/gpui/src/elements/list.rs`](https://github.com/zed-industries/zed/blob/main/crates/gpui/src/elements/list.rs) (`ListState`, scroll-to) |
| **Flatten collapsed rows** | A closed `<details>` is one row. An open one adds its body as rows below it, one per markdown block. File tree UIs omit children of collapsed folders from the visible row model. | [`crates/project_panel/src/project_panel.rs`](https://github.com/zed-industries/zed/blob/main/crates/project_panel/src/project_panel.rs) (`visible_entries`, expanded-dir filtering) |
| **One vertical scroll owner** | Overview is one `list` with one vertical scrollbar (title, meta, toggles, and body rows scroll together). Pull requests is one list scroller under its header. | [`crates/agent_ui/src/conversation_view.rs`](https://github.com/zed-industries/zed/blob/main/crates/agent_ui/src/conversation_view.rs) (single `list` + `ListState` for the thread) |
| **Sticky as list decoration** | Sticky path/hunk headers must not add a second vertical scroller; they ride on the existing virtualized list as decorations. | [`crates/ui/src/components/sticky_items.rs`](https://github.com/zed-industries/zed/blob/main/crates/ui/src/components/sticky_items.rs) (`UniformListDecoration`, sticky on the list surface) |
| **Horizontal-only nested scroll** | Wide code, tables, or diff hunks may use horizontal overflow inside a row; the pane’s vertical wheel still drives the pane’s vertical owner. | GPUI [`overflow_x_scroll`](https://github.com/zed-industries/zed/blob/main/crates/gpui/src/elements/div.rs) on inner content; avoid pairing it with a second vertical scroller for the same pane |

## Review Desk panes

### Overview (one pane, one vertical scrollbar)

Title, meta, disclosure toggles, and body are rows of **one** `list`. `overview_rows` splits the body into short markdown blocks, and each block is its own small fit-mode `TextView`. Toggling a section splices rows, so the rest of the document keeps its measured heights. Do not pin meta above a nested scrollable body.

### Changes tab (two panes, two vertical scrollbars; multibuffer Diff)

The Changes tab (still rendered by `render_files`) is a **horizontal split**, not one nested scroll region:

1. **File list pane** — virtualized path list under the “FILES” / “ALL FILES” chrome, with its own vertical scrollbar.
2. **Diff pane** — gpui-kit `Diff` / `DiffState` with its own vertical scrollbar.

**Default:** the Diff pane is a **multibuffer** — `DiffState::set_files` with every materialized Patch file in order. gpui-kit Diff already virtualizes rows across files (one `list` / `ListState`, file headers + hunks + code rows). Plain click highlights a path and calls `scroll_to_file`; Cmd/Ctrl+click focuses a single file; “ALL FILES” / the chrome clears focus back to the multibuffer.

**Materialization tradeoff (recorded):** Patch bytes stay lazy via `PatchIndex` spans; `load_patch` parses every file off the UI thread, sorted to match the file tree. `DiffState::set_files` runs only once the Changes tab is on screen, because it highlights code and many reviews never open the tab. A file whose Patch does not parse is counted in a notice above the Diff. The desk keeps two `DiffState`s, one for all files and one for the focused file, so switching between them does not highlight the code again. Only one is mounted. Do **not** mount a separate Diff widget per file. Offscreen rows stay recycled by Diff’s list; do not lay out every file’s full document in fit mode.

Two vertical scrollbars in one tab is intentional: each pane owns its vertical scroll. Do not merge the list and Diff into a single scroller without engineer approval on the ticket or PR.

### Pull requests

Same shape as other single-pane lists: pinned “PULL REQUESTS” header, then one `uniform_list` scroller below (bounded height under the header).

## Local persistence and the Pull requests list

[LocalStore](../adr/0001-localstore-turso-local-first.md) makes the Pull requests list and PR data available without waiting on the network, but the list UI must still **virtualize**: use `uniform_list` (or equivalent) so only visible rows lay out each frame. Loading from disk is not a reason to mount or measure every Pull requests row on every scroll tick. Background Provider sync updates LocalStore; the virtualized Pull requests list reads from the store and refreshes when data changes.

### Conversation

One `row_list` with one row per Thread. The composer sits below it, outside the scroller.

## gpui-kit patterns

### Variable-height lists need a height estimate

GPUI's `list` drops its estimated row heights on first layout and on every width change. Unmeasured rows then count as zero, the scroll range is too short, and the wheel stops partway down. Always build a `list` through `row_list` in `ui/common.rs`, which puts the estimate back after each layout. gpui-component 1.1.0 does the same for Diff. `ui/diff_scroll_tests.rs` covers it.

### TextView fit vs scrollable

| Mode | When | Cost |
| --- | --- | --- |
| Default fit (`TextView::markdown` without `.scrollable(true)`) | Small labels, titles, short prose | Lays out every block. Fine when the content is tiny. |
| `.scrollable(true)` | PR bodies, long markdown, anything that can grow without a fixed bound | Virtualizes by block via `list`. Parent must give a **bounded height** (`size_full` / `flex_1().min_h_0()` chain to the pane). |

Do not put a large fit-mode `TextView` inside `overflow_y_scroll`. That combination is the usual source of Overview jank: the div scrolls, but every frame still lays out the full document.

### One scrollbar per pane

The Overview (and similar **single-pane** surfaces) should feel like one surface: title, meta, toggles, and body share a single virtualized scroller.

Avoid:

- A pinned header or toggle row that leaves a smaller nested `TextView::scrollable` for the rest
- Nested **vertical** scroll regions (outer `overflow_y_scroll` + inner vertical virtualized scroll) unless the ticket records engineer approval
- Mounting heavy disclosure bodies while they are closed

The Changes tab is the documented exception: two panes, two vertical scrollbars; Diff is multibuffer-by-default via gpui-kit’s multi-file virtualized list (see above).

### Bounded flex under pinned chrome

Pinned chrome (title bar, Pull requests header, Review tab bar, Files header) is fine when the virtualized child sits in a **`flex_1().min_h_0()`** (or equivalent) chain so the scroller gets a max height. Pinned chrome that is not itself a scroller is allowed; pinned chrome that shrinks the rest into a **nested vertical scroller** for the main content is not.

### Disclosure (`<details>` / `<summary>`)

GitHub and Renovate bodies use HTML `<details>`. gpui-kit `TextView` does not turn those into toggles by itself.

Working pattern used by Overview:

1. Parse `<details>` out of the PR body into segments (`overview_body`).
2. Turn the segments into rows for the Overview `list`.
3. A closed section is a single toggle row. Default closed. Do not build its body rows while closed.
4. An open section adds its body as markdown rows after the toggle, one per block.
5. A Provider-supplied `<details open>` with a body of at least `HEAVY_DETAILS_BODY_MIN_CHARS` still starts closed. Lighter ones may start open.

Closed-by-default is both UX (matches GitHub) and perf (Renovate release notes are huge).

## Heavy fixture

When a ticket touches scroll, markdown, lists, or disclosure, name a concrete heavy case in acceptance criteria. Examples:

- **Overview:** one scrollbar stays smooth with a Renovate / Dependabot release-notes body (for example `home-assistant/core` image updates), including when large `<details>` sections are opened.
- **Changes / Diff:** file list and multibuffer Diff stay responsive on a **multi-file Patch** (many paths; large hunks on at least one file). Scrolling the Diff must not lay out every file’s rows each frame.

If the design needs nested vertical scroll or pinned chrome that shrinks content into a nested scroller, the ticket must say the engineer approved that tradeoff.

## Checklist before you call a UI change done

- [ ] Unbounded content uses a virtualized surface (`TextView::scrollable`, `list`, or `uniform_list`), not fit layout in a scrolling div
- [ ] Single-pane surfaces (Overview, Pull requests, each Changes sub-pane) have one vertical scrollbar unless a recorded tradeoff says otherwise; Changes tab is two panes (list + multibuffer Diff), each with its own vertical scrollbar
- [ ] Changes Diff mounts one gpui-kit `DiffState`, either all files or the focused file, not N mounted Diff documents
- [ ] Virtualized children under pinned chrome sit in a bounded `flex_1().min_h_0()` (or equivalent) flex chain so virtualization engages
- [ ] Sticky headers (if any) are list decorations on the existing vertical owner, not a second vertical scroller
- [ ] Nested scroll is horizontal-only inside rows; the pane’s vertical wheel drives the pane’s vertical owner
- [ ] Heavy disclosure starts closed and does not mount its body until open
- [ ] A named heavy fixture is in the ticket acceptance criteria and you have reasoned about it (Renovate/Dependabot Overview; multi-file Patch for Files/Diff)
