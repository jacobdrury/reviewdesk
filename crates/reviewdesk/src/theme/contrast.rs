//! Keeps text readable on any Zed theme.
//!
//! Zed themes pick colors for Zed's own chrome. Review Desk uses status and
//! muted colors as text, so they are moved toward the text color until they
//! reach WCAG AA contrast on every background they can sit on.

use serde_json::{Map, Value};

/// WCAG AA for body text.
const MIN_CONTRAST: f32 = 4.5;
/// For code on a changed word. More would turn every syntax color into gray.
const MIN_CODE_CONTRAST: f32 = 3.5;
/// The Diff washes a changed line with the status color, and a changed word
/// again on top of that. Both amounts are fixed in the toolkit.
const LINE_WASH: f32 = 0.12;
const WORD_WASH: f32 = 0.3;
const STEPS: u8 = 20;

const TEXT_ROLES: [&str; 5] = [
    "muted.foreground",
    "success.background",
    "danger.background",
    "warning.background",
    "info.background",
];

type Rgb = [f32; 3];

/// Fills in the roles Zed has no color for, and fixes the ones that are too
/// faint, in the chrome and in `syntax`.
pub(super) fn make_readable(colors: &mut Map<String, Value>, syntax: &mut [&mut Value]) {
    let get = |colors: &Map<String, Value>, key: &str| {
        colors.get(key).and_then(Value::as_str).and_then(parse)
    };
    let (Some(background), Some(mut text)) = (get(colors, "background"), get(colors, "foreground"))
    else {
        return;
    };
    let mut set = |key: &str, color: Rgb, alpha: &str| {
        colors.insert(key.into(), Value::String(format(color, alpha)));
    };

    let extreme = if luminance(background) > 0.18 {
        [0.; 3]
    } else {
        [1.; 3]
    };
    text = readable(text, extreme, &[background], MIN_CONTRAST);
    set("foreground", text, "ff");
    set("primary.background", text, "ff");
    set(
        "primary.hover.background",
        mix(text, background, 0.12),
        "ff",
    );
    set(
        "primary.active.background",
        mix(text, background, 0.22),
        "ff",
    );
    set("primary.foreground", background, "ff");
    // Selected and pressed buttons.
    set("secondary.background", mix(background, text, 0.08), "ff");
    set(
        "secondary.hover.background",
        mix(background, text, 0.13),
        "ff",
    );
    set(
        "secondary.active.background",
        mix(background, text, 0.18),
        "ff",
    );
    set("secondary.foreground", text, "ff");
    // Behind menu rows, hovered buttons, and inline code.
    set("accent.background", text, "1f");
    set("accent.foreground", text, "ff");
    set("link", text, "ff");
    // Its track would cover the last characters of a row.
    set("scrollbar.background", background, "00");
    // Focus looks the same on every theme.
    set(
        "ring",
        readable(SELECTION, text, &[background], MIN_CONTRAST),
        "ff",
    );

    if let (Some(warning), Some(danger)) = (
        get(colors, "warning.background"),
        get(colors, "danger.background"),
    ) && distance(warning, danger) < 0.3
    {
        // A pull request that waits must not look like one that was refused.
        colors.insert(
            "warning.background".into(),
            Value::String(format(AMBER, "ff")),
        );
    }

    let mut backgrounds = vec![background];
    backgrounds.extend(get(colors, "sidebar.background"));
    // Rows under the cursor are lighter or darker than the pane.
    backgrounds.push(mix(background, text, 0.12));
    for role in TEXT_ROLES {
        if let Some(color) = get(colors, role) {
            let mut color = readable(color, text, &backgrounds, MIN_CONTRAST);
            // The Diff washes lines with these. On a light background a dark,
            // dull green makes a wash that looks gray.
            if extreme == [0.; 3] {
                color = readable(vivid(color), extreme, &backgrounds, MIN_CONTRAST);
            }
            colors.insert(role.into(), Value::String(format(color, "ff")));
        }
    }
    if let Some(danger) = get(colors, "danger.background") {
        let on_danger = if contrast(background, danger) >= contrast(text, danger) {
            background
        } else {
            text
        };
        colors.insert(
            "danger.foreground".into(),
            Value::String(format(on_danger, "ff")),
        );
    }

    let mut behind_code = vec![background];
    for status in ["success.background", "danger.background"] {
        behind_code.extend(get(colors, status).map(|status| changed_word(background, status)));
    }
    let mut code = vec![text];
    for value in syntax {
        if let Some(color) = value.as_str().and_then(parse) {
            let color = readable(color, extreme, &behind_code, MIN_CODE_CONTRAST);
            **value = Value::String(format(color, "ff"));
            code.push(color);
        }
    }
    let (selection, alpha) = selection(background, &code);
    colors.insert(
        "selection.background".into(),
        Value::String(format(selection, &alpha)),
    );
}

/// What the Diff paints behind a changed word.
fn changed_word(background: Rgb, status: Rgb) -> Rgb {
    mix(mix(background, status, LINE_WASH), status, WORD_WASH)
}

const AMBER: Rgb = [0.89, 0.7, 0.25];

const SELECTION: Rgb = [0.25, 0.48, 0.98];

/// The strongest selection wash that every code color still reads on, with its
/// alpha. Colors that were faint to begin with only have to stay about as clear.
fn selection(background: Rgb, code: &[Rgb]) -> (Rgb, String) {
    let reads = |alpha: f32| {
        let wash = mix(background, SELECTION, alpha);
        code.iter().all(|color| {
            contrast(*color, wash) >= MIN_CONTRAST.min(contrast(*color, background) * 0.85)
        })
    };
    let alpha = (3..=5)
        .rev()
        .map(|step| f32::from(step as u8) * 0.05)
        .find(|alpha| reads(*alpha))
        .unwrap_or(0.15);
    (SELECTION, std::format!("{:02x}", (alpha * 255.) as u8))
}

/// The closest color to `color`, on the way to `target`, that reads on all of
/// `backgrounds`.
fn readable(color: Rgb, target: Rgb, backgrounds: &[Rgb], minimum: f32) -> Rgb {
    (0..=STEPS)
        .map(|step| mix(color, target, f32::from(step) / f32::from(STEPS)))
        .find(|candidate| {
            backgrounds
                .iter()
                .all(|background| contrast(*candidate, *background) >= minimum)
        })
        .unwrap_or(target)
}

/// `color` with at least a moderate spread between its channels, unless it is
/// close to gray on purpose.
fn vivid(color: Rgb) -> Rgb {
    const SPREAD: f32 = 0.45;
    let (min, max) = (
        color.into_iter().fold(1., f32::min),
        color.into_iter().fold(0., f32::max),
    );
    let spread = max - min;
    if !(0.08..SPREAD).contains(&spread) {
        return color;
    }
    let middle = (min + max) / 2.;
    color.map(|channel| (middle + (channel - middle) * SPREAD / spread).clamp(0., 1.))
}

fn distance(a: Rgb, b: Rgb) -> f32 {
    let squares = std::array::from_fn::<f32, 3, _>(|ix| (a[ix] - b[ix]).powi(2));
    squares.iter().sum::<f32>().sqrt()
}

fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    std::array::from_fn(|ix| from[ix] + (to[ix] - from[ix]) * amount)
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn luminance(color: Rgb) -> f32 {
    let [r, g, b] = color.map(|channel| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Reads the red, green, and blue of `#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa`.
fn parse(hex: &str) -> Option<Rgb> {
    let hex = hex.strip_prefix('#')?;
    let digits = hex
        .chars()
        .map(|digit| digit.to_digit(16))
        .collect::<Option<Vec<_>>>()?;
    let channels = match digits.as_slice() {
        [r, g, b] | [r, g, b, _] => [r * 17, g * 17, b * 17],
        [r1, r2, g1, g2, b1, b2] | [r1, r2, g1, g2, b1, b2, _, _] => {
            [r1 * 16 + r2, g1 * 16 + g2, b1 * 16 + b2]
        }
        _ => return None,
    };
    Some(channels.map(|channel| channel as f32 / 255.))
}

fn format(color: Rgb, alpha: &str) -> String {
    let [r, g, b] = color.map(|channel| (channel * 255.).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}{alpha}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn colors(value: Value) -> Map<String, Value> {
        let mut colors = value.as_object().unwrap().clone();
        make_readable(&mut colors, &mut []);
        colors
    }

    fn color(colors: &Map<String, Value>, key: &str) -> Rgb {
        parse(colors[key].as_str().unwrap()).unwrap()
    }

    #[test]
    fn faint_text_reaches_the_minimum_on_light_and_dark_themes() {
        for (background, text) in [("#ffffff", "#202020"), ("#101010", "#e0e0e0")] {
            let colors = colors(json!({
                "background": background,
                "foreground": text,
                "muted.foreground": "#808080",
                "warning.background": "#dec184",
                "danger.background": "#8b2020",
            }));
            for role in [
                "muted.foreground",
                "warning.background",
                "danger.background",
            ] {
                let got = contrast(color(&colors, role), parse(background).unwrap());
                assert!(got >= MIN_CONTRAST, "{role} on {background}: {got}");
            }
            assert!(
                contrast(
                    color(&colors, "primary.background"),
                    color(&colors, "primary.foreground")
                ) >= MIN_CONTRAST
            );
        }
    }

    #[test]
    fn code_stays_readable_on_a_selected_line() {
        let code = [[0.44, 0.47, 1.], [0.9; 3], [0.55, 0.75, 0.5]];
        let background = [0.04; 3];
        let (color, alpha) = selection(background, &code);
        let alpha = f32::from(u8::from_str_radix(&alpha, 16).unwrap()) / 255.;
        let wash = mix(background, color, alpha);
        for code in code {
            let got = contrast(code, wash);
            assert!(got >= MIN_CONTRAST, "{code:?}: {got}");
        }
    }

    #[test]
    fn code_stays_readable_on_a_changed_word() {
        for (background, text) in [("#ffffff", "#202020"), ("#101010", "#e0e0e0")] {
            let mut colors = json!({
                "background": background,
                "foreground": text,
                "success.background": "#669f59",
                "danger.background": "#d36151",
            });
            let colors = colors.as_object_mut().unwrap();
            let (mut comment, mut number) = (json!("#a2a3a7"), json!("#ad6e25"));
            make_readable(colors, &mut [&mut comment, &mut number]);
            for status in ["success.background", "danger.background"] {
                let word = changed_word(parse(background).unwrap(), color(colors, status));
                for code in [&comment, &number] {
                    let got = contrast(parse(code.as_str().unwrap()).unwrap(), word);
                    assert!(got >= MIN_CODE_CONTRAST - 0.05, "{code} on {status}: {got}");
                }
            }
        }
    }

    #[test]
    fn readable_colors_stay_as_the_theme_chose_them() {
        let colors = colors(json!({
            "background": "#000000",
            "foreground": "#ffffff",
            "success.background": "#a1c181ff",
        }));
        assert_eq!(colors["success.background"], "#a1c181ff");
    }

    #[test]
    fn themes_without_a_text_color_keep_the_defaults() {
        let colors = colors(json!({ "background": "#000000" }));
        assert_eq!(colors.len(), 1);
    }
}
