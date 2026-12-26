// The demo build skips GitHub sign-in and the real database path.
#![cfg_attr(feature = "demo", allow(dead_code))]

mod app;
mod auth;
mod code_colors;
mod commands;
mod composers;
#[cfg(any(feature = "demo", test))]
mod demo;
mod diff_cursor;
mod diff_find;
mod inbox_state;
mod lists;
mod messages;
mod metadata_write;
mod overview_body;
mod patch_index;
mod paths;
mod pull_requests_pane;
mod review_session;
mod review_writeback;
#[cfg(test)]
mod screen_tests;
mod sync;
mod theme;
mod ui;
mod write_queue;

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, Menu, MenuItem, QuitMode, WindowBounds, WindowOptions, component::TitleBar,
    px, size,
};
use reviewdesk_core::Provider;
#[cfg(not(feature = "demo"))]
use reviewdesk_github::GitHubProvider;
use reviewdesk_localstore::TursoLocalStore;
use tokio::runtime::Runtime;

use app::{ReviewDesk, appearance_from_system};
#[cfg(not(feature = "demo"))]
use auth::resolve_credentials;
use paths::ensure_db_parent;
#[cfg(not(feature = "demo"))]
use paths::local_store_db_path;
use sync::AppLocalStore;
use theme::{apply_sync_result, discover_macos};

/// The GitHub Provider, or exits with setup instructions.
#[cfg(not(feature = "demo"))]
fn provider() -> Arc<dyn Provider> {
    let credentials = match resolve_credentials() {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("Review Desk needs a GitHub token.");
            eprintln!("Set GITHUB_TOKEN or GH_TOKEN, or run `gh auth login`.");
            eprintln!("{error}");
            std::process::exit(1);
        }
    };

    match GitHubProvider::new(credentials) {
        Ok(provider) => Arc::new(provider),
        Err(error) => {
            eprintln!("Failed to create GitHub provider: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(feature = "demo")]
fn provider() -> Arc<dyn Provider> {
    Arc::new(demo::DemoProvider::new())
}

fn main() {
    let provider = provider();

    let runtime = match Runtime::new() {
        Ok(runtime) => Arc::new(runtime),
        Err(error) => {
            eprintln!("Failed to start tokio runtime: {error}");
            std::process::exit(1);
        }
    };

    // Lives until `main` returns, so the demo never reads or writes real data.
    #[cfg(feature = "demo")]
    let demo_dir = tempfile::tempdir().expect("temporary demo directory");
    #[cfg(feature = "demo")]
    let db_path: Result<_, String> = Ok(demo_dir.path().join("demo.db"));
    #[cfg(not(feature = "demo"))]
    let db_path = local_store_db_path();
    let db_path = match db_path {
        Ok(path) => path,
        Err(error) => {
            eprintln!("Failed to resolve local database path: {error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = ensure_db_parent(&db_path) {
        eprintln!("Failed to create application data directory: {error}");
        std::process::exit(1);
    }

    let store = match runtime.block_on(async { TursoLocalStore::open(&db_path).await }) {
        Ok(store) => Arc::new(AppLocalStore::new(Arc::new(store))),
        Err(error) => {
            eprintln!(
                "Failed to open local store at {}: {error}",
                db_path.display()
            );
            std::process::exit(1);
        }
    };

    gpui_kit::application()
        // The default set lacks some icons this app uses, and a missing one paints nothing.
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            commands::init(cx);
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            cx.set_menus([Menu {
                name: "Review Desk".into(),
                items: vec![MenuItem::action("Quit Review Desk", commands::Quit)],
                disabled: false,
            }]);
            // Boot with discovery before the first window so paint is not kit light.
            // Use system appearance (same mapping as the window path) for mode:system.
            // ReviewDesk re-syncs on create and on later focus.
            let boot = discover_macos().sync(appearance_from_system(cx.window_appearance()));
            apply_sync_result(cx, &boot);
            code_colors::init(cx);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx)),
                window_min_size: Some(size(px(960.), px(600.))),
                app_id: Some("reviewdesk".into()),
                ..TitleBar::window_options()
            };

            let opening = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| ReviewDesk::new(provider, store, runtime, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(error) = opening.await {
                    eprintln!("Failed to open Review Desk window: {error}");
                    std::process::exit(1);
                }
                cx.update(|cx| cx.activate(true));
            })
            .detach();
        });
}

/// Pull requests list auto-refresh interval while the app is foregrounded.
pub const PULL_REQUESTS_REFRESH: Duration = Duration::from_secs(5 * 60);
