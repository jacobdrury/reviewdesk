//! Zed theme sync and adapter for Review Desk.
//!
//! #22 owns Fallback One Dark activation and the Zed→gpui-kit rewrite.
//! #23 extends discovery, focus re-sync, and missing-name toast.

mod adapter;
mod contrast;
mod discovery;
mod fallback;
pub(crate) mod sync;

pub use discovery::discover_macos;
pub use sync::{
    Appearance, ToastIntent, apply_sync_result, missing_theme_notification,
    should_sync_on_activation,
};
