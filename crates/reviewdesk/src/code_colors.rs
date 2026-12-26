//! Syntax colors for code outside the Diff: fenced blocks in comments and the
//! lines a comment is about.
//!
//! The first highlighter of a language compiles its grammar queries, which takes
//! up to 140 ms. The toolkit does that while it lays the text out. Here a
//! background task does it, and the code is plain until that is done.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gpui_kit::base::TextViewDefaults;
use gpui_kit::component::highlighter::{HighlightTheme, LanguageRegistry, SyntaxHighlighter};
use gpui_kit::component::{ActiveTheme as _, Rope, RopeExt as _};
use gpui_kit::{App, Global, HighlightStyle, SharedString};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tree_sitter::{InputEdit, Point};

pub(crate) type Styles = Vec<(Range<usize>, HighlightStyle)>;

#[derive(Clone)]
struct CodeColors(Arc<Shared>);

impl Global for CodeColors {}

struct Shared {
    languages: Mutex<HashMap<SharedString, Language>>,
    /// Styles of the short pieces drawn every frame, by language and text.
    pieces: Mutex<HashMap<(SharedString, String), Arc<Styles>>>,
    /// Languages to load.
    wanted: UnboundedSender<SharedString>,
}

enum Language {
    Loading,
    Ready(Box<SyntaxHighlighter>),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// The styles of `code`, or `None` while its language loads.
    fn styles(&self, language: &str, code: &str, theme: &HighlightTheme) -> Option<Styles> {
        let Some(config) = LanguageRegistry::singleton().language(language) else {
            return Some(Vec::new());
        };
        let mut languages = lock(&self.languages);
        match languages.get_mut(&config.name) {
            Some(Language::Ready(highlighter)) => Some(highlight(highlighter, code, theme)),
            Some(Language::Loading) => None,
            None => {
                languages.insert(config.name.clone(), Language::Loading);
                self.wanted.send(config.name).ok();
                None
            }
        }
    }
}

fn highlight(highlighter: &mut SyntaxHighlighter, code: &str, theme: &HighlightTheme) -> Styles {
    let (old, new) = (highlighter.text().clone(), Rope::from_str(code));
    let end = |text: &Rope| {
        let end = text.offset_to_point(text.len());
        Point::new(end.row, end.column)
    };
    let edit = InputEdit {
        start_byte: 0,
        old_end_byte: old.len(),
        new_end_byte: new.len(),
        start_position: Point::new(0, 0),
        old_end_position: end(&old),
        new_end_position: end(&new),
    };
    highlighter.update(Some(edit), &new, None);
    highlighter.styles(&(0..code.len()), theme)
}

pub(crate) fn init(cx: &mut App) {
    let (wanted, mut requests) = unbounded_channel();
    let shared = Arc::new(Shared {
        languages: Mutex::default(),
        pieces: Mutex::default(),
        wanted,
    });
    cx.set_global(CodeColors(shared.clone()));
    install(cx);
    cx.spawn(async move |cx| {
        while let Some(name) = requests.recv().await {
            let language = name.clone();
            let build = async move { Box::new(SyntaxHighlighter::new(&language)) };
            let highlighter = cx.background_executor().spawn(build).await;
            lock(&shared.languages).insert(name, Language::Ready(highlighter));
            cx.update(|cx| {
                install(cx);
                cx.refresh_windows();
            });
        }
    })
    .detach();
}

/// Makes Markdown use these colors. Call it after a theme change, which puts the
/// toolkit's own highlighter back. Text views keep the styles they have until
/// they get another highlighter, so a loaded language needs this too.
pub(crate) fn install(cx: &mut App) {
    let Some(CodeColors(shared)) = cx.try_global::<CodeColors>().cloned() else {
        return;
    };
    lock(&shared.pieces).clear();
    let theme = cx.theme().highlight_theme.clone();
    TextViewDefaults::global(cx)
        .with_code_block_highlighter(move |block| {
            let language = block.lang();
            let styles = language.and_then(|name| shared.styles(&name, &block.code(), &theme));
            styles.unwrap_or_default()
        })
        .install(cx);
}

/// The styles of a short piece of code that is drawn again every frame.
pub(crate) fn piece(language: &SharedString, code: String, cx: &App) -> Arc<Styles> {
    let Some(CodeColors(shared)) = cx.try_global::<CodeColors>() else {
        return Arc::default();
    };
    let key = (language.clone(), code);
    if let Some(styles) = lock(&shared.pieces).get(&key) {
        return styles.clone();
    }
    let theme = &cx.theme().highlight_theme;
    let Some(styles) = shared.styles(&key.0, &key.1, theme) else {
        return Arc::default();
    };
    let styles = Arc::new(styles);
    lock(&shared.pieces).insert(key, styles.clone());
    styles
}

/// The part of `styles` inside `range`, counted from its start.
pub(crate) fn within(styles: &Styles, range: &Range<usize>) -> Styles {
    let inside = styles.iter().filter_map(|(at, style)| {
        let (start, end) = (at.start.max(range.start), at.end.min(range.end));
        (start < end).then(|| (start - range.start..end - range.start, *style))
    });
    inside.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_are_cut_to_a_line() {
        let style = HighlightStyle::default();
        let styles = vec![(0..4, style), (3..12, style), (14..16, style)];
        let ranges = |range| {
            let cut = within(&styles, &range).into_iter();
            cut.map(|(range, _)| range).collect::<Vec<_>>()
        };
        assert_eq!(ranges(2..15), [0..2, 1..10, 12..13]);
        assert!(ranges(12..14).is_empty());
    }

    #[test]
    fn a_language_is_asked_for_once() {
        let (wanted, mut requests) = unbounded_channel();
        let shared = Shared {
            languages: Mutex::default(),
            pieces: Mutex::default(),
            wanted,
        };
        let theme = HighlightTheme::default_dark();
        assert!(shared.styles("rs", "fn a() {}", &theme).is_none());
        assert!(shared.styles("rust", "fn a() {}", &theme).is_none());
        let name = requests.try_recv().expect("one request");
        assert!(requests.try_recv().is_err());
        let ready = Language::Ready(Box::new(SyntaxHighlighter::new(&name)));
        lock(&shared.languages).insert(name, ready);
        let styles = shared.styles("rust", "fn a() {}", &theme);
        assert!(styles.is_some_and(|styles| !styles.is_empty()));
        assert_eq!(shared.styles("no such language", "a", &theme), Some(vec![]));
    }
}
