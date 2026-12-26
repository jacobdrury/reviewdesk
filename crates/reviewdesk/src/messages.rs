//! Words shared by the panes: ages, and Provider failures a reviewer can act on.

use chrono::{DateTime, Utc};
use reviewdesk_core::{DiffAnchor, DiffLineSide, ProviderError, PullRequestId};

/// A repository or pull request without its owner, such as `widgets#418`.
pub fn short_repo(full: &str) -> &str {
    full.rsplit_once('/').map_or(full, |(_, name)| name)
}

/// Compact age for list columns, such as `5m` or `3w`.
pub fn short_age(at: DateTime<Utc>) -> String {
    let minutes = Utc::now().signed_duration_since(at).num_minutes();
    match minutes {
        ..1 => "now".into(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        1440..20160 => format!("{}d", minutes / 1440),
        _ => format!("{}w", minutes / 10080),
    }
}

/// Age for a sentence, such as `just now` or `5m ago`.
pub fn age(at: DateTime<Utc>) -> String {
    match short_age(at).as_str() {
        "now" => "just now".into(),
        short => format!("{short} ago"),
    }
}

/// How long something ran, such as "3m 12s".
pub fn duration(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let seconds = (to - from).num_seconds().max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        _ => format!("{hours}h {minutes}m"),
    }
}

/// Says what went wrong and, where the reviewer can fix it, how.
pub fn describe_error(error: &ProviderError) -> String {
    match error {
        ProviderError::Auth => "GitHub rejected the token. Run `gh auth login`, then reopen \
                                Review Desk."
            .into(),
        ProviderError::RateLimit => {
            "GitHub's rate limit is used up. It resets within an hour.".into()
        }
        ProviderError::NotFound => {
            "GitHub could not find it. It may be deleted, or your token may lack access.".into()
        }
        ProviderError::Other(message) => {
            let mut chars = message.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => "GitHub gave no reason.".into(),
            }
        }
    }
}

/// Which lines a comment is on. Old and new lines can share a number, so removed ones say so.
/// Splits `owner/repo#12` into its repository and `#12`.
pub fn repo_and_number(id: &PullRequestId) -> (&str, &str) {
    let raw = id.as_str();
    raw.find('#').map_or((raw, ""), |ix| raw.split_at(ix))
}

/// `text` with a capital first letter.
pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().map(char::to_uppercase);
    first.into_iter().flatten().chain(letters).collect()
}

pub fn line_words(anchor: &DiffAnchor) -> String {
    let removed = match anchor.side {
        DiffLineSide::Left => "removed ",
        DiffLineSide::Right => "",
    };
    if anchor.start_line == anchor.end_line {
        format!("{removed}line {}", anchor.end_line)
    } else {
        format!(
            "{removed}lines {} to {}",
            anchor.start_line, anchor.end_line
        )
    }
}

/// `20000` as `20,000`.
pub fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    #[test]
    fn ids_split_into_repository_and_number() {
        let id = PullRequestId::new("acme/widgets#1234").unwrap();
        assert_eq!(repo_and_number(&id), ("acme/widgets", "#1234"));
    }

    #[test]
    fn ages_use_the_largest_useful_unit() {
        let ago = |duration| short_age(Utc::now() - duration);
        assert_eq!(ago(Duration::seconds(20)), "now");
        assert_eq!(ago(Duration::minutes(59)), "59m");
        assert_eq!(ago(Duration::hours(23)), "23h");
        assert_eq!(ago(Duration::hours(47)), "1d");
        assert_eq!(ago(Duration::days(3)), "3d");
        assert_eq!(ago(Duration::days(30)), "4w");
        assert_eq!(age(Utc::now()), "just now");
        assert_eq!(age(Utc::now() - Duration::hours(2)), "2h ago");
    }
}
