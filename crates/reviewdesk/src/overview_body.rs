//! Split a PR description into markdown runs and HTML `<details>` blocks,
//! then flatten what is open into rows for the virtualized Overview list.

use gpui_kit::SharedString;

/// Bodies at or above this nested character count are not inlined on first
/// paint when the Provider marks `<details open>`, so Renovate-sized release
/// notes stay out of the Overview until the reviewer toggles them open.
pub const HEAVY_DETAILS_BODY_MIN_CHARS: usize = 1024;

/// Target size of one markdown row. `TextView` parses up to 4 KB before its
/// first layout, so a smaller row paints at its real height straight away.
const ROW_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodySegment {
    Markdown(String),
    Details(DetailsBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsBlock {
    pub id: usize,
    pub summary: String,
    pub default_open: bool,
    pub segments: Vec<BodySegment>,
}

/// One row of the Overview list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewRow {
    /// Title and status, above the description.
    Header,
    NoDescription,
    Markdown {
        /// Stable while other sections open and close.
        id: SharedString,
        text: SharedString,
        /// Continues the previous row's list, so it needs no paragraph gap.
        continues_list: bool,
        depth: usize,
    },
    Details {
        id: usize,
        summary: SharedString,
        open: bool,
        depth: usize,
    },
    CodeownersHeading,
    /// Index into the pull request's matched CODEOWNERS rules.
    CodeownersRule(usize),
}

/// Parse `source` into markdown segments and nested `<details>` blocks.
///
/// Ids are assigned in document order so the UI can keep toggle state stable
/// across re-renders of the same description.
pub fn parse_body_segments(source: &str) -> Vec<BodySegment> {
    let mut next_id = 0;
    parse_segments(source, &mut next_id)
}

/// `body` with one task checked or not. `text` is the row that shows the task
/// and `marker` is where its `[ ]` is in there. `None` when the row could be in
/// more than one place of the body.
pub fn with_task(
    body: &str,
    text: &str,
    marker: std::ops::Range<usize>,
    checked: bool,
) -> Option<String> {
    // A split row can end in link definitions from further down.
    let at = [text, text.get(..marker.end)?]
        .into_iter()
        .find_map(|part| {
            let mut places = body.match_indices(part);
            let (at, _) = places.next()?;
            places.next().is_none().then_some(at)
        })?;
    let mut body = body.to_string();
    let mark = if checked { "[x]" } else { "[ ]" };
    body.replace_range(at + marker.start..at + marker.end, mark);
    Some(body)
}

/// Whether two descriptions only differ in which tasks are checked.
pub fn same_but_for_tasks(a: &str, b: &str) -> bool {
    let unchecked = |text: &str| text.replace("[x]", "[ ]").replace("[X]", "[ ]");
    unchecked(a) == unchecked(b)
}

/// Flattens the open parts of a description, with the header above it and the
/// matched CODEOWNERS rules below.
pub fn overview_rows(
    segments: &[BodySegment],
    is_open: &dyn Fn(&DetailsBlock) -> bool,
    codeowners_rules: usize,
) -> Vec<OverviewRow> {
    let mut rows = vec![OverviewRow::Header];
    push_segment_rows(segments, "body", 0, is_open, &mut rows);
    if rows.len() == 1 {
        rows.push(OverviewRow::NoDescription);
    }
    if codeowners_rules > 0 {
        rows.push(OverviewRow::CodeownersHeading);
        rows.extend((0..codeowners_rules).map(OverviewRow::CodeownersRule));
    }
    rows
}

fn push_segment_rows(
    segments: &[BodySegment],
    parent: &str,
    depth: usize,
    is_open: &dyn Fn(&DetailsBlock) -> bool,
    rows: &mut Vec<OverviewRow>,
) {
    for (segment_ix, segment) in segments.iter().enumerate() {
        match segment {
            BodySegment::Markdown(markdown) => {
                let chunks = split_markdown(markdown.trim());
                rows.extend(chunks.into_iter().enumerate().map(|(ix, chunk)| {
                    OverviewRow::Markdown {
                        id: format!("{parent}-{segment_ix}-{ix}").into(),
                        text: chunk.text.into(),
                        continues_list: chunk.continues_list,
                        depth,
                    }
                }));
            }
            BodySegment::Details(block) => {
                let open = is_open(block);
                let summary = if block.summary.is_empty() {
                    "Details".into()
                } else {
                    block.summary.replace('\n', " ").into()
                };
                rows.push(OverviewRow::Details {
                    id: block.id,
                    summary,
                    open,
                    depth,
                });
                if open {
                    let parent = format!("details-{}", block.id);
                    push_segment_rows(&block.segments, &parent, depth + 1, is_open, rows);
                }
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct MarkdownChunk {
    pub text: String,
    continues_list: bool,
}

/// Splits long markdown between blocks, and between items of a top-level list.
///
/// Every chunk gets the link reference definitions, since any may use them.
pub(crate) fn split_markdown(markdown: &str) -> Vec<MarkdownChunk> {
    if markdown.is_empty() {
        return Vec::new();
    }
    if markdown.len() <= ROW_BYTES {
        return vec![MarkdownChunk {
            text: markdown.into(),
            continues_list: false,
        }];
    }

    let mut chunks: Vec<MarkdownChunk> = Vec::new();
    let mut definitions = String::new();
    let mut text = String::new();
    let mut continues_list = false;
    let mut fence: Option<&str> = None;
    let mut after_blank = false;
    for line in markdown.split_inclusive('\n') {
        let starts_item = starts_list_item(line);
        let starts_block = after_blank && !line.starts_with([' ', '\t', '\n', '\r']);
        if fence.is_none() && text.len() >= ROW_BYTES && (starts_block || starts_item) {
            chunks.push(MarkdownChunk {
                text: std::mem::take(&mut text),
                continues_list,
            });
            continues_list = starts_item && !after_blank;
        }
        fence = match (fence, fence_marker(line)) {
            (None, marker) => marker,
            (Some(open), Some(marker)) if marker.starts_with(open) => None,
            (open, _) => open,
        };
        if fence.is_none() && is_link_definition(line) {
            definitions.push_str(line);
        }
        text.push_str(line);
        after_blank = line.trim().is_empty();
    }
    chunks.push(MarkdownChunk {
        text,
        continues_list,
    });
    if !definitions.is_empty() {
        for chunk in &mut chunks {
            chunk.text = format!("{}\n\n{definitions}", chunk.text.trim_end());
        }
    }
    chunks
}

fn starts_list_item(line: &str) -> bool {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let marker = &line[digits..];
    let bullets: &[&str] = if digits == 0 {
        &["- ", "* ", "+ "]
    } else {
        &[". ", ") "]
    };
    bullets.iter().any(|bullet| marker.starts_with(bullet))
}

/// The backticks or tildes that open or close a code fence on this line.
fn fence_marker(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = line.chars().take_while(|c| *c == mark).count();
    (length >= 3).then(|| &line[..length])
}

fn is_link_definition(line: &str) -> bool {
    line.starts_with('[')
        && !line.starts_with("[^")
        && line
            .find("]:")
            .is_some_and(|end| !line[..end].contains("]("))
}

/// Ids of details blocks that are open, in ascending order.
pub fn open_details_ids(
    segments: &[BodySegment],
    is_open: &dyn Fn(&DetailsBlock) -> bool,
) -> Vec<usize> {
    let mut ids = Vec::new();
    collect_open_details_ids(segments, is_open, &mut ids);
    ids.sort_unstable();
    ids
}

fn collect_open_details_ids(
    segments: &[BodySegment],
    is_open: &dyn Fn(&DetailsBlock) -> bool,
    ids: &mut Vec<usize>,
) {
    for segment in segments {
        let BodySegment::Details(block) = segment else {
            continue;
        };
        if is_open(block) {
            ids.push(block.id);
        }
        collect_open_details_ids(&block.segments, is_open, ids);
    }
}

/// Whether a details block should show as open.
///
/// `user_override` is `Some` when the reviewer has toggled this block in the UI.
/// Provider `<details open>` with a heavy nested body stays closed until toggled.
pub fn details_effective_open(block: &DetailsBlock, user_override: Option<bool>) -> bool {
    if let Some(open) = user_override {
        return open;
    }
    if block.default_open && details_body_char_count(block) >= HEAVY_DETAILS_BODY_MIN_CHARS {
        return false;
    }
    block.default_open
}

fn details_body_char_count(block: &DetailsBlock) -> usize {
    block
        .segments
        .iter()
        .map(|segment| match segment {
            BodySegment::Markdown(text) => text.len(),
            BodySegment::Details(nested) => details_body_char_count(nested),
        })
        .sum()
}

fn parse_segments(source: &str, next_id: &mut usize) -> Vec<BodySegment> {
    let mut segments = Vec::new();
    let mut rest = source;

    while let Some(open_rel) = find_open_tag(rest, "details") {
        let before = &rest[..open_rel];
        push_markdown(&mut segments, before);

        let after_open = &rest[open_rel..];
        let Some(tag_end_rel) = after_open.find('>') else {
            push_markdown(&mut segments, rest);
            return segments;
        };
        let open_tag = &after_open[..=tag_end_rel];
        let default_open = open_tag_has_flag(open_tag, "open");
        let after_tag = &after_open[tag_end_rel + 1..];

        let Some(close_rel) = find_matching_close(after_tag, "details") else {
            push_markdown(&mut segments, rest);
            return segments;
        };

        let inner = &after_tag[..close_rel];
        let (summary, body) = split_summary(inner);
        let id = *next_id;
        *next_id += 1;
        segments.push(BodySegment::Details(DetailsBlock {
            id,
            summary: plain_text(&summary),
            default_open,
            segments: parse_segments(body.trim(), next_id),
        }));

        let Some(end) = find_close_tag_end(after_tag, close_rel, "details") else {
            return segments;
        };
        rest = &after_tag[end..];
    }

    push_markdown(&mut segments, rest);
    segments
}

fn push_markdown(segments: &mut Vec<BodySegment>, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    segments.push(BodySegment::Markdown(text.to_string()));
}

fn find_open_tag(haystack: &str, tag: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let tag_bytes = tag.as_bytes();
    let mut i = 0;
    while i + tag_bytes.len() + 1 < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let name_start = i + 1;
        let name_end = name_start + tag_bytes.len();
        if !eq_ignore_ascii_case(&bytes[name_start..name_end], tag_bytes) {
            i += 1;
            continue;
        }
        let boundary = bytes[name_end];
        if boundary == b'>' || boundary.is_ascii_whitespace() || boundary == b'/' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_matching_close(haystack: &str, tag: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}");
    let open_bytes = open_pat.as_bytes();
    let close_bytes = close_pat.as_bytes();
    let mut depth = 1usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if i + close_bytes.len() <= bytes.len()
            && eq_ignore_ascii_case(&bytes[i..i + close_bytes.len()], close_bytes)
        {
            let after = i + close_bytes.len();
            if after < bytes.len() {
                let boundary = bytes[after];
                if boundary != b'>' && !boundary.is_ascii_whitespace() {
                    i += 1;
                    continue;
                }
            }
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
            i += close_bytes.len();
            continue;
        }
        if i + open_bytes.len() <= bytes.len()
            && eq_ignore_ascii_case(&bytes[i..i + open_bytes.len()], open_bytes)
        {
            let after = i + open_bytes.len();
            if after < bytes.len() {
                let boundary = bytes[after];
                if boundary == b'>' || boundary.is_ascii_whitespace() || boundary == b'/' {
                    depth += 1;
                }
            }
        }
        i += 1;
    }
    None
}

fn find_close_tag_end(haystack: &str, close_at: usize, tag: &str) -> Option<usize> {
    let after = &haystack[close_at..];
    let close_prefix = format!("</{tag}");
    if after.len() < close_prefix.len() {
        return None;
    }
    if !eq_ignore_ascii_case(
        &after.as_bytes()[..close_prefix.len()],
        close_prefix.as_bytes(),
    ) {
        return None;
    }
    let gt = after.find('>')?;
    Some(close_at + gt + 1)
}

fn split_summary(inner: &str) -> (String, &str) {
    let Some(summary_at) = find_open_tag(inner, "summary") else {
        return (String::new(), inner);
    };
    let after_open = &inner[summary_at..];
    let Some(tag_end) = after_open.find('>') else {
        return (String::new(), inner);
    };
    let after_tag = &after_open[tag_end + 1..];
    let Some(close_at) = find_matching_close(after_tag, "summary") else {
        return (String::new(), inner);
    };
    let summary = &after_tag[..close_at];
    let Some(close_end) = find_close_tag_end(after_tag, close_at, "summary") else {
        return (summary.to_string(), "");
    };
    let body = &after_tag[close_end..];
    let body = body.strip_prefix('\n').unwrap_or(body);
    let body = body.strip_prefix('\r').unwrap_or(body);
    let body = body.strip_prefix('\n').unwrap_or(body);
    (summary.to_string(), body)
}

fn open_tag_has_flag(open_tag: &str, flag: &str) -> bool {
    let lower = open_tag.to_ascii_lowercase();
    let flag = flag.to_ascii_lowercase();
    for part in lower.split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>') {
        if part == flag || part.starts_with(&format!("{flag}=")) {
            return true;
        }
    }
    false
}

fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_basic_entities(out.trim())
}

fn decode_basic_entities(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b.iter())
            .all(|(l, r)| l.eq_ignore_ascii_case(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_changes_only_where_its_row_is_certain() {
        let body = "intro\r\n\r\n- [ ] one\r\n- [x] two\r\n";
        let text = body.trim();
        let marker = |mark| {
            let at = text.find(mark).unwrap() + 2;
            at..at + 3
        };
        let checked = with_task(body, text, marker("- [ ] one"), true).unwrap();
        assert_eq!(checked, "intro\r\n\r\n- [x] one\r\n- [x] two\r\n");
        assert!(same_but_for_tasks(body, &checked));
        let cleared = with_task(body, text, marker("- [x] two"), false).unwrap();
        assert_eq!(cleared, "intro\r\n\r\n- [ ] one\r\n- [ ] two\r\n");
        assert_eq!(with_task("- [ ] a\n\n- [ ] a", "- [ ] a", 2..5, true), None);
    }

    #[test]
    fn plain_markdown_is_one_segment() {
        let segments = parse_body_segments("## Hello\n\nWorld");
        assert_eq!(
            segments,
            vec![BodySegment::Markdown("## Hello\n\nWorld".into())]
        );
    }

    #[test]
    fn extracts_details_with_summary_and_body() {
        let source = "### Release Notes\n\n<details>\n<summary>pkg (image)</summary>\n\n### v1\n\n- fix\n</details>\n";
        let segments = parse_body_segments(source);
        assert_eq!(segments.len(), 2);
        assert!(
            matches!(&segments[0], BodySegment::Markdown(text) if text.contains("Release Notes"))
        );
        let BodySegment::Details(details) = &segments[1] else {
            panic!("expected details");
        };
        assert_eq!(details.id, 0);
        assert_eq!(details.summary, "pkg (image)");
        assert!(!details.default_open);
        assert_eq!(
            details.segments,
            vec![BodySegment::Markdown("### v1\n\n- fix".into())]
        );
    }

    #[test]
    fn respects_open_attribute_and_nesting() {
        let source = r#"<details open>
<summary>outer</summary>
before
<details>
<summary>inner</summary>
nested
</details>
after
</details>"#;
        let segments = parse_body_segments(source);
        let BodySegment::Details(outer) = &segments[0] else {
            panic!("expected outer details");
        };
        assert!(outer.default_open);
        assert_eq!(outer.summary, "outer");
        assert_eq!(outer.segments.len(), 3);
        assert!(matches!(&outer.segments[0], BodySegment::Markdown(_)));
        let BodySegment::Details(inner) = &outer.segments[1] else {
            panic!("expected inner details");
        };
        assert_eq!(inner.id, 1);
        assert_eq!(inner.summary, "inner");
        assert!(!inner.default_open);
        assert!(matches!(&outer.segments[2], BodySegment::Markdown(_)));
    }

    #[test]
    fn strips_tags_from_summary() {
        let source = "<details><summary><code>pkg</code> name</summary>body</details>";
        let segments = parse_body_segments(source);
        let BodySegment::Details(details) = &segments[0] else {
            panic!("expected details");
        };
        assert_eq!(details.summary, "pkg name");
    }

    fn rows(source: &str, user_override: Option<bool>) -> Vec<OverviewRow> {
        let segments = parse_body_segments(source);
        overview_rows(
            &segments,
            &|block| details_effective_open(block, user_override),
            0,
        )
    }

    fn details_open(rows: &[OverviewRow]) -> Vec<(&str, bool)> {
        rows.iter()
            .filter_map(|row| match row {
                OverviewRow::Details { summary, open, .. } => Some((summary.as_str(), *open)),
                _ => None,
            })
            .collect()
    }

    fn text(rows: &[OverviewRow]) -> String {
        rows.iter()
            .filter_map(|row| match row {
                OverviewRow::Markdown { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rows_list_toggles_and_only_open_bodies() {
        let rows = rows(
            "intro\n\n<details>\n<summary>closed</summary>\nhidden\n</details>\n\n<details open>\n<summary>open one</summary>\nvisible\n</details>\n",
            None,
        );
        assert_eq!(rows[0], OverviewRow::Header);
        assert_eq!(details_open(&rows), [("closed", false), ("open one", true)]);
        assert_eq!(text(&rows), "introvisible");
    }

    #[test]
    fn empty_description_says_so_and_rules_follow() {
        assert_eq!(
            overview_rows(&[], &|_| false, 1),
            [
                OverviewRow::Header,
                OverviewRow::NoDescription,
                OverviewRow::CodeownersHeading,
                OverviewRow::CodeownersRule(0),
            ]
        );
    }

    #[test]
    fn long_lists_split_between_items_and_keep_every_line() {
        let source: String = (0..300).map(|ix| format!("- change {ix}\n")).collect();
        let chunks = split_markdown(source.trim());
        assert!(chunks.len() > 1);
        assert!(!chunks[0].continues_list);
        assert!(chunks[1..].iter().all(|c| c.continues_list));
        assert!(chunks.iter().all(|c| c.text.starts_with("- change")));
        let joined: String = chunks.into_iter().map(|c| c.text).collect();
        assert_eq!(joined, source.trim());
    }

    #[test]
    fn code_fences_never_split_and_link_definitions_reach_every_row() {
        let code = "- not a list item\n\n".repeat(300);
        let source = format!("```text\n{code}```\n\nAfter [one].\n\n[one]: https://a.test\n");
        let chunks = split_markdown(&source);
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].text.contains("```\n\n[one]: https://a.test"));
        assert!(chunks[1].text.starts_with("After [one]."));
    }

    #[test]
    fn heavy_provider_open_body_stays_closed_until_opened() {
        let heavy_body = "x".repeat(HEAVY_DETAILS_BODY_MIN_CHARS + 1);
        let source = format!(
            "<details open>\n<summary>Renovate release notes</summary>\n\n{heavy_body}\n</details>"
        );
        let closed = rows(&source, None);
        assert_eq!(details_open(&closed), [("Renovate release notes", false)]);
        assert!(text(&closed).is_empty());

        let opened = rows(&source, Some(true));
        assert_eq!(details_open(&opened), [("Renovate release notes", true)]);
        assert_eq!(text(&opened), heavy_body);
    }

    #[test]
    fn light_provider_open_body_shows() {
        let source = "<details open>\n<summary>small</summary>\n\nshort body\n</details>";
        assert_eq!(text(&rows(source, None)), "short body");
    }

    #[test]
    fn open_details_ids_sorted_and_nested() {
        let segments = parse_body_segments(
            "<details open>\n<summary>outer</summary>\n<details>\n<summary>inner closed</summary>\nx\n</details>\n</details>\n\n<details open>\n<summary>second</summary>\ny\n</details>",
        );
        let ids = open_details_ids(&segments, &|block| block.default_open);
        assert_eq!(ids, vec![0, 2]);
    }
}
