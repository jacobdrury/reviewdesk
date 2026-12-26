//! Private paint modules. Not a behavioral seam: they read [`SessionView`] and
//! the shell's list state, and send every change back as an intent.
//!
//! [`SessionView`]: crate::review_session::SessionView

mod check_rollup;
mod common;
mod composer;
mod conversation;
#[cfg(test)]
mod diff_scroll_tests;
mod file_icons;
mod file_tree;
mod files;
mod inbox;
mod list_filters;
mod metadata;
mod overview;
mod picker;
mod pipelines_tab;
mod pull_requests;
mod review_pane;
mod review_popover;
mod sidebar;
mod thread_card;
mod toasts;

pub(crate) use file_tree::{VisibleTreeRow, visible_file_tree_rows};
pub(crate) use files::position;
pub(crate) use inbox::render_inbox;
pub(crate) use metadata::METADATA_WIDTH;
pub(crate) use picker::{confirm_with, open_commands, open_files, open_filters, open_views};
pub(crate) use pull_requests::render_pull_requests;
pub(crate) use review_pane::render_review_pane;
pub(crate) use sidebar::{SIDEBAR_WIDTH, render_sidebar};
pub(crate) use toasts::render_toasts;
