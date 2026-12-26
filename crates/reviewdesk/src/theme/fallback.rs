use gpui_kit::component::ThemeConfig;

use super::adapter::{AdaptError, adapt_zed_family};
use super::sync::Appearance;

/// Vendored Zed One theme family (`assets/themes/one/one.json`).
pub const ONE_FAMILY_JSON: &str = include_str!("vendor/one.json");

/// The theme used when Zed has none, for each system appearance.
pub fn fallback_theme_name(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Light => "One Light",
        Appearance::Dark => "One Dark",
    }
}

/// Adapt the vendored One family and return its theme for `appearance`.
pub fn fallback_theme(appearance: Appearance) -> Result<ThemeConfig, AdaptError> {
    let name = fallback_theme_name(appearance);
    let themes = adapt_zed_family(ONE_FAMILY_JSON)?;
    themes
        .into_iter()
        .find(|theme| theme.name.as_ref() == name)
        .ok_or(AdaptError::ThemeNotFound(name.to_string()))
}
