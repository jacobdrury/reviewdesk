use std::cmp::Ordering;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::SharedString;
use gpui_kit::component::diff::{DiffFile, DiffSide};
use reviewdesk_core::{DiffAnchor, DiffLineSide, Patch, ProviderError};

/// Patch bytes plus per-file spans for lazy Diff materialization.
#[derive(Clone, Debug)]
pub struct PatchIndex {
    patch: Patch,
    entries: Vec<PatchFileEntry>,
}

#[derive(Clone, Debug)]
struct PatchFileEntry {
    path: SharedString,
    range: Range<usize>,
    /// Tells whether this file's part of the Patch is still the same.
    fingerprint: u64,
    /// This file's part of the Patch with every unchanged line added to it.
    whole: Option<Arc<str>>,
}

/// What came of adding a file's unchanged lines to its part of the Patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widened {
    Yes,
    /// The Patch had every line already.
    NothingToAdd,
    /// The text is of another version than the Patch.
    Mismatch,
}

/// A Patch with every file parsed, ready for the Diff.
#[derive(Clone)]
pub struct LoadedPatch {
    pub index: PatchIndex,
    pub files: Vec<(SharedString, Result<DiffFile, ProviderError>)>,
}

impl std::fmt::Debug for LoadedPatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let paths = self.files.iter().map(|(path, _)| path);
        f.debug_list().entries(paths).finish()
    }
}

/// Orders paths the way the file tree shows them: directories come before
/// files at every level, and names sort within each.
fn tree_order(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('/').peekable(), b.split('/').peekable());
    loop {
        let (Some(left), Some(right)) = (a.next(), b.next()) else {
            return Ordering::Equal;
        };
        let (left_is_file, right_is_file) = (a.peek().is_none(), b.peek().is_none());
        let order = (left_is_file, left).cmp(&(right_is_file, right));
        if order.is_ne() {
            return order;
        }
    }
}

/// FNV-1a. Fingerprints are stored, so they must not change between builds the
/// way the standard hasher may.
fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Indexes a Patch and parses its files. Large Patches take a while, so call
/// this off the UI thread.
pub fn load_patch(patch: Patch) -> Result<LoadedPatch, ProviderError> {
    let mut index = index_patch(patch)?;
    index.entries.sort_by(|a, b| tree_order(&a.path, &b.path));
    for entry in &mut index.entries {
        entry.fingerprint = fingerprint(&index.patch.as_str()[entry.range.clone()]);
    }
    let files = index
        .entries
        .iter()
        .map(|entry| (entry.path.clone(), index.materialize_entry(entry)))
        .collect();
    Ok(LoadedPatch { index, files })
}

/// The Patch bytes decide everything else in the index.
impl PartialEq for PatchIndex {
    fn eq(&self, other: &Self) -> bool {
        self.patch == other.patch
    }
}

/// One line of a file's Patch, on the side a comment would anchor to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatchLine {
    pub side: DiffSide,
    pub line: usize,
    pub changed: bool,
}

/// A line of code with its place in the Patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLine {
    pub place: PatchLine,
    pub text: SharedString,
}

/// Some text of the Patch that a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundText {
    /// Index into the files that were searched.
    pub file: usize,
    pub path: SharedString,
    pub side: DiffSide,
    pub line: usize,
    /// Index of the line in the file's part of the Patch.
    pub row: usize,
    /// Bytes of the line.
    pub span: Range<usize>,
}

/// A search stops here. Nobody steps through more.
pub const MAX_FOUND: usize = 100_000;

/// Finds `query` in one file's part of the Patch. Capital letters only count
/// when the query has some.
fn find_in(text: &str, query: &str) -> impl Iterator<Item = (usize, PatchLine, Range<usize>)> {
    let exact = query.chars().any(char::is_uppercase);
    let mut hunk = Hunk::default();
    let mut rows = 0;
    text.lines().flat_map(move |text| {
        let place = hunk.read(text);
        let row = rows;
        rows += usize::from(place.is_some());
        let code = text.get(1..).unwrap_or_default();
        // This keeps every byte where it was.
        let code = match (place, exact) {
            (None, _) => String::new(),
            (_, true) => code.to_string(),
            (_, false) => code.to_ascii_lowercase(),
        };
        let spans = code.match_indices(query);
        let spans: Vec<_> = spans.map(|(at, found)| at..at + found.len()).collect();
        spans
            .into_iter()
            .filter_map(move |span| Some((row, place?, span)))
    })
}

/// Lines `lines` of one side, after up to `before` lines that lead to them in
/// the same hunk.
fn code_lines(
    text: &str,
    side: DiffSide,
    lines: &std::ops::RangeInclusive<usize>,
    before: usize,
) -> Vec<CodeLine> {
    let mut hunk = Hunk::default();
    let mut code: Vec<(PatchLine, &str)> = Vec::new();
    let mut first = None;
    for text in text.lines() {
        let Some(place) = hunk.read(text) else {
            if first.is_none() && !text.starts_with('\\') {
                code.clear();
            }
            continue;
        };
        if place.side == side && lines.contains(&place.line) {
            first.get_or_insert(code.len());
        }
        code.push((place, text.get(1..).unwrap_or_default()));
        if place.side == side && place.line >= *lines.end() {
            break;
        }
    }
    let Some(first) = first else {
        return Vec::new();
    };
    code[first.saturating_sub(before)..]
        .iter()
        .map(|(place, text)| CodeLine {
            place: *place,
            text: text.to_string().into(),
        })
        .collect()
}

/// Reads the lines out of one file's hunks, in Patch order.
fn patch_lines(text: &str) -> Vec<PatchLine> {
    let mut hunk = Hunk::default();
    text.lines().filter_map(|text| hunk.read(text)).collect()
}

/// The lines still to come in the hunk being read. The counts say where a hunk
/// ends, so a removed `-- ` line inside one is never mistaken for a header.
#[derive(Default)]
struct Hunk {
    original: Range<usize>,
    modified: Range<usize>,
}

impl Hunk {
    fn is_open(&self) -> bool {
        !self.original.is_empty() || !self.modified.is_empty()
    }

    fn read(&mut self, text: &str) -> Option<PatchLine> {
        if !self.is_open() {
            if let Some((original, modified)) = hunk_ranges(text) {
                *self = Self { original, modified };
            }
            return None;
        }
        let (side, line, changed) = match text.as_bytes().first() {
            Some(b'-') => (DiffSide::Original, self.original.next(), true),
            Some(b'+') => (DiffSide::Modified, self.modified.next(), true),
            Some(b'\\') => return None,
            _ => {
                self.original.next();
                (DiffSide::Modified, self.modified.next(), false)
            }
        };
        Some(PatchLine {
            side,
            line: line?,
            changed,
        })
    }
}

/// The original and modified lines a `@@ -1,5 +1,8 @@` header covers.
fn hunk_ranges(header: &str) -> Option<(Range<usize>, Range<usize>)> {
    let (old, rest) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |text: &str| {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        let start: usize = start.parse().ok()?;
        Some(start..start + count.parse::<usize>().ok()?)
    };
    Some((range(old)?, range(new)?))
}

/// Adds the unchanged lines of `new`, the file after the change, to its part of
/// a Patch. The result has one hunk from the first line to the last. `None`
/// when the hunks do not fit the text.
fn widen(slice: &str, new: &str) -> Option<String> {
    let first = slice.find("\n@@ -")? + 1;
    let file: Vec<&str> = new.split_inclusive('\n').collect();
    let (mut old_count, mut at) = (0, 0);
    let mut body = String::new();
    let mut hunk = Hunk::default();
    for line in slice[first..].split_inclusive('\n') {
        let text = line.strip_suffix('\n').unwrap_or(line);
        if text.starts_with('\\') {
            body.push_str(line);
            continue;
        }
        if !hunk.is_open() {
            if let Some((_, modified)) = hunk_ranges(text) {
                // A hunk without new lines names the line before it.
                let next = modified.start.saturating_sub(1);
                let until = if modified.is_empty() {
                    modified.start
                } else {
                    next
                };
                for line in file.get(at..until)? {
                    body.push(' ');
                    body.push_str(line);
                }
                old_count += until - at;
                at = until;
            }
            hunk.read(text);
            continue;
        }
        let is_new = !text.starts_with('-');
        if is_new {
            let same = file.get(at)?;
            if same.strip_suffix('\n').unwrap_or(same) != text.get(1..).unwrap_or_default() {
                return None;
            }
            at += 1;
        }
        old_count += usize::from(!text.starts_with('+'));
        hunk.read(text);
        body.push_str(line);
    }
    old_count += file.len() - at;
    for line in &file[at..] {
        body.push(' ');
        body.push_str(line);
        if !line.ends_with('\n') {
            body.push_str("\n\\ No newline at end of file\n");
        }
    }
    let header = &slice[..first];
    let new_count = file.len();
    Some(format!(
        "{header}@@ -1,{old_count} +1,{new_count} @@\n{body}"
    ))
}

impl PatchIndex {
    /// The file's part of the Patch as it came from the Provider.
    fn slice(&self, entry: &PatchFileEntry) -> &str {
        &self.patch.as_str()[entry.range.clone()]
    }

    /// The file's part of the Patch as it shows.
    fn text<'a>(&'a self, entry: &'a PatchFileEntry) -> &'a str {
        entry.whole.as_deref().unwrap_or(self.slice(entry))
    }

    /// Files that may have more unchanged lines than the Patch shows.
    pub fn partial_files(&self) -> impl Iterator<Item = &SharedString> {
        let partial = |entry: &&PatchFileEntry| {
            let mut lines = self.slice(entry).lines();
            let header = lines.by_ref().take_while(|line| !line.starts_with("@@ -"));
            let header: Vec<_> = header.collect();
            let is_missing = |line: &&str| matches!(*line, "--- /dev/null" | "+++ /dev/null");
            !header.iter().any(is_missing) && lines.next().is_some()
        };
        self.entries.iter().filter(partial).map(|entry| &entry.path)
    }

    /// Shows all of `path`, whose text after the change is `new`.
    pub fn widen(&mut self, path: &str, new: &str) -> Widened {
        let Some(ix) = self.entries.iter().position(|entry| entry.path == *path) else {
            return Widened::Mismatch;
        };
        let slice = self.slice(&self.entries[ix]);
        let Some(whole) = widen(slice, new) else {
            return Widened::Mismatch;
        };
        if patch_lines(&whole).len() == patch_lines(slice).len() {
            return Widened::NothingToAdd;
        }
        self.entries[ix].whole = Some(whole.into());
        Widened::Yes
    }

    /// Shows only the lines of `path` that the Provider's Patch has.
    pub fn narrow(&mut self, path: &str) {
        let mut entries = self.entries.iter_mut();
        if let Some(entry) = entries.find(|entry| entry.path == *path) {
            entry.whole = None;
        }
    }

    /// Whether the Provider's own Patch has the lines of `anchor` in one hunk.
    /// GitHub refuses comments anywhere else.
    pub fn takes_comment(&self, anchor: &DiffAnchor) -> bool {
        let mut entries = self.entries.iter();
        let Some(entry) = entries.find(|entry| entry.path == *anchor.path) else {
            return false;
        };
        let (start, end) = (anchor.start_line as usize, anchor.end_line as usize);
        let mut hunk = Hunk::default();
        self.slice(entry).lines().any(|text| {
            let ranges = if hunk.is_open() {
                None
            } else {
                hunk_ranges(text)
            };
            hunk.read(text);
            ranges.is_some_and(|(original, modified)| {
                let lines = match anchor.side {
                    DiffLineSide::Left => original,
                    DiffLineSide::Right => modified,
                };
                lines.contains(&start) && lines.contains(&end)
            })
        })
    }

    /// The lines of `path`, or none when the Patch does not have it.
    pub fn lines(&self, path: &str) -> Vec<PatchLine> {
        self.entries
            .iter()
            .find(|entry| entry.path.as_str() == path)
            .map(|entry| patch_lines(self.text(entry)))
            .unwrap_or_default()
    }

    /// Every place in `paths` that says `query`, in their order. A common word
    /// has too many, and then the ones from file `first` on are kept. It reads
    /// the whole Patch, so call it off the UI thread.
    pub fn find(
        &self,
        query: &str,
        paths: &[(usize, SharedString)],
        first: usize,
    ) -> Vec<FoundText> {
        if query.is_empty() {
            return Vec::new();
        }
        let entries = self.entries.iter().map(|entry| (&entry.path, entry));
        let entries: HashMap<_, _> = entries.collect();
        let (above, below) = paths.split_at(paths.partition_point(|(file, _)| *file < first));
        let files = below.iter().chain(above).filter_map(|(file, path)| {
            let text = self.text(entries.get(path)?);
            Some(find_in(text, query).map(|(row, place, span)| FoundText {
                file: *file,
                path: path.clone(),
                side: place.side,
                line: place.line,
                row,
                span,
            }))
        });
        let mut found: Vec<_> = files.flatten().take(MAX_FOUND).collect();
        found.sort_by_key(|hit| hit.file);
        found
    }

    /// The code `anchor` points at, after up to `before` lines leading to it.
    pub fn code(&self, anchor: &DiffAnchor, before: usize) -> Vec<CodeLine> {
        let side = match anchor.side {
            DiffLineSide::Left => DiffSide::Original,
            DiffLineSide::Right => DiffSide::Modified,
        };
        let lines = anchor.start_line as usize..=anchor.end_line as usize;
        let mut entries = self.entries.iter();
        entries
            .find(|entry| entry.path.as_str() == anchor.path)
            .map(|entry| code_lines(self.text(entry), side, &lines, before))
            .unwrap_or_default()
    }

    /// What to remember about `path` to notice later that it changed.
    pub fn fingerprint(&self, path: &str) -> Option<String> {
        let mut entries = self.entries.iter();
        let entry = entries.find(|entry| entry.path.as_str() == path)?;
        Some(format!("{:016x}", entry.fingerprint))
    }

    pub fn is_same_patch(&self, patch: &Patch) -> bool {
        self.patch == *patch
    }

    pub fn paths(&self) -> impl ExactSizeIterator<Item = &SharedString> {
        self.entries.iter().map(|entry| &entry.path)
    }

    pub fn materialize(&self, path: &str) -> Result<DiffFile, ProviderError> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == path)
            .ok_or_else(|| ProviderError::other(format!("unknown patch file: {path}")))?;
        self.materialize_entry(entry)
    }

    fn materialize_entry(&self, entry: &PatchFileEntry) -> Result<DiffFile, ProviderError> {
        let path = entry.path.as_str();
        let files = DiffFile::parse(self.text(entry)).map_err(parse_error)?;
        files
            .into_iter()
            .find(|file| file.path().as_str() == path)
            .ok_or_else(|| ProviderError::other(format!("patch slice did not contain {path}")))
    }
}

/// Builds a path index from Patch bytes without materializing every file's Diff rows.
pub fn index_patch(patch: Patch) -> Result<PatchIndex, ProviderError> {
    let text = patch.as_str();
    if text.trim().is_empty() {
        return Ok(PatchIndex {
            patch,
            entries: Vec::new(),
        });
    }

    let mut entries = Vec::new();
    let mut file_start: Option<usize> = None;
    let mut pending_path: Option<SharedString> = None;
    let mut bytes = 0usize;
    let mut hunk = Hunk::default();

    for line in text.split_inclusive('\n') {
        let line_start = bytes;
        bytes += line.len();
        let trimmed = line.strip_suffix('\n').unwrap_or(line);
        let content = trimmed.strip_suffix('\r').unwrap_or(trimmed);

        if content.starts_with("diff --git ") {
            if let Some(start) = file_start.take() {
                push_entry(&mut entries, pending_path.take(), start..line_start);
            }
            file_start = Some(line_start);
            pending_path = git_display_path(content.strip_prefix("diff --git ").unwrap_or(content))
                .map(SharedString::from);
            hunk = Hunk::default();
            continue;
        }

        let in_hunk = hunk.is_open();
        hunk.read(content);
        if in_hunk {
            continue;
        }

        if content == "-- " || content == "--" {
            if let Some(start) = file_start.take() {
                push_entry(&mut entries, pending_path.take(), start..line_start);
            }
            continue;
        }

        if let Some(raw) = content.strip_prefix("--- ") {
            if file_start.is_none() {
                file_start = Some(line_start);
            }
            if pending_path.is_none() {
                pending_path = header_display_path(raw).map(SharedString::from);
            }
            continue;
        }

        if let Some(raw) = content.strip_prefix("+++ ") {
            if let Some(path) = header_display_path(raw) {
                pending_path = Some(SharedString::from(path));
            }
            continue;
        }

        if let Some(raw) = content.strip_prefix("rename to ") {
            pending_path = Some(SharedString::from(decode_path_token(raw)));
            continue;
        }
    }

    if let Some(start) = file_start {
        push_entry(&mut entries, pending_path.take(), start..bytes);
    }

    if entries.is_empty() {
        return Err(ProviderError::other("expected a unified or Git diff"));
    }

    Ok(PatchIndex { patch, entries })
}

fn push_entry(entries: &mut Vec<PatchFileEntry>, path: Option<SharedString>, range: Range<usize>) {
    let Some(path) = path else {
        return;
    };
    if range.is_empty() {
        return;
    }
    entries.push(PatchFileEntry {
        path,
        range,
        fingerprint: 0,
        whole: None,
    });
}

fn parse_error(error: gpui_kit::component::diff::DiffParseError) -> ProviderError {
    ProviderError::other(format!(
        "failed to parse patch at line {}: {}",
        error.line(),
        error.message()
    ))
}

fn git_display_path(header: &str) -> Option<String> {
    let (old, new) = split_git_paths(header)?;
    Some(preferred_display_path(&old, &new))
}

fn split_git_paths(value: &str) -> Option<(String, String)> {
    if value.starts_with('"') {
        let end = quoted_end(value)?;
        let old = decode_path_token(&value[..end]);
        let new = decode_path_token(value[end..].trim_start());
        return Some((old, new));
    }
    if value.ends_with('"') {
        let start = value
            .match_indices(" \"")
            .map(|(ix, _)| ix + 1)
            .find(|ix| quoted_end(&value[*ix..]) == Some(value.len() - ix))?;
        let old = value[..start - 1].to_owned();
        let new = decode_path_token(&value[start..]);
        return Some((old, new));
    }
    for (old_prefix, new_prefix) in GIT_PREFIXES {
        if let Some((old, new)) = value.match_indices(' ').find_map(|(ix, _)| {
            let (left, right) = value.split_at(ix);
            let right = right.strip_prefix(' ')?;
            let path = left.strip_prefix(old_prefix)?;
            if path.is_empty() {
                return None;
            }
            right.strip_prefix(new_prefix).filter(|p| *p == path)?;
            Some((left.to_owned(), right.to_owned()))
        }) {
            return Some((old, new));
        }
        if let Some(ix) = value.rfind(&format!(" {new_prefix}"))
            && value.starts_with(old_prefix)
        {
            let old = value[..ix].to_owned();
            let new = value[ix + 1..].to_owned();
            return Some((old, new));
        }
    }
    let (old, new) = value.split_once(' ')?;
    Some((old.to_owned(), new.to_owned()))
}

const GIT_PREFIXES: [(&str, &str); 7] = [
    ("a/", "b/"),
    ("i/", "w/"),
    ("c/", "w/"),
    ("c/", "i/"),
    ("o/", "w/"),
    ("1/", "2/"),
    ("", ""),
];

fn preferred_display_path(old: &str, new: &str) -> String {
    let old_path = strip_git_prefix(old);
    let new_path = strip_git_prefix(new);
    if !new_path.is_empty() {
        new_path
    } else {
        old_path
    }
}

fn strip_git_prefix(path: &str) -> String {
    for (old_prefix, new_prefix) in GIT_PREFIXES {
        if let Some(stripped) = path.strip_prefix(old_prefix)
            && !old_prefix.is_empty()
        {
            return stripped.to_owned();
        }
        if let Some(stripped) = path.strip_prefix(new_prefix)
            && !new_prefix.is_empty()
        {
            return stripped.to_owned();
        }
    }
    path.to_owned()
}

fn header_display_path(raw: &str) -> Option<String> {
    let token = raw.split('\t').next()?.trim();
    if token == "/dev/null" {
        return None;
    }
    Some(strip_git_prefix(&decode_path_token(token)))
}

fn decode_path_token(value: &str) -> String {
    let value = value.trim_matches('"');
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let Some(next) = chars.next() else {
                out.push('\\');
                break;
            };
            if next.is_ascii_digit() {
                let mut octal = next.to_string();
                for _ in 0..2 {
                    if chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                        octal.push(chars.next().unwrap());
                    }
                }
                if let Ok(byte) = u8::from_str_radix(&octal, 8) {
                    out.push(byte as char);
                    continue;
                }
            }
            out.push(next);
        } else {
            out.push(ch);
        }
    }
    out
}

fn quoted_end(value: &str) -> Option<usize> {
    if !value.starts_with('"') {
        return None;
    }
    let mut escaped = false;
    for (ix, ch) in value.char_indices().skip(1) {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            return Some(ix + ch.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MULTI_FILE: &str = "diff --git a/new b/new\nnew file mode 100644\n--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+added\ndiff --git a/old b/old\ndeleted file mode 100644\n--- a/old\n+++ /dev/null\n@@ -1 +0,0 @@\n-deleted\ndiff --git a/from b/to\nsimilarity index 100%\nrename from from\nrename to to\ndiff --git a/pic b/pic\nBinary files a/pic and b/pic differ\n";

    const TWO_HUNKS: &str = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n\
        @@ -3,2 +3,3 @@ three\n three\n+new\n four\n@@ -8,2 +9,1 @@\n-eight\n nine\n";
    const WHOLE: &str = "one\ntwo\nthree\nnew\nfour\nfive\nsix\nseven\nnine\nten";

    #[test]
    fn a_widened_file_has_every_line() {
        let mut index = load_patch(Patch::new(TWO_HUNKS)).unwrap().index;
        assert_eq!(index.partial_files().count(), 1);
        assert_eq!(index.widen("a.txt", WHOLE), Widened::Yes);
        let file = index.materialize("a.txt").unwrap();
        assert_eq!((file.additions(), file.deletions()), (1, 1));
        let lines = index.lines("a.txt");
        let new = lines.iter().filter(|line| line.side == DiffSide::Modified);
        assert!(new.map(|line| line.line).eq(1..=10));
        let removed = lines.iter().find(|line| line.side == DiffSide::Original);
        assert_eq!(removed.unwrap().line, 8);
        index.narrow("a.txt");
        assert_eq!(index.lines("a.txt").len(), 5);
    }

    #[test]
    fn text_of_another_version_does_not_widen_a_file() {
        let mut index = load_patch(Patch::new(TWO_HUNKS)).unwrap().index;
        assert_eq!(index.widen("a.txt", "one\ntwo\nthree\n"), Widened::Mismatch);
        assert_eq!(index.lines("a.txt").len(), 5);
    }

    #[test]
    fn only_lines_of_one_hunk_take_a_comment() {
        let mut index = load_patch(Patch::new(TWO_HUNKS)).unwrap().index;
        index.widen("a.txt", WHOLE);
        let takes = |side, start_line, end_line| {
            index.takes_comment(&DiffAnchor {
                path: "a.txt".into(),
                side,
                start_line,
                end_line,
            })
        };
        assert!(takes(DiffLineSide::Right, 3, 5));
        assert!(takes(DiffLineSide::Left, 8, 8));
        assert!(!takes(DiffLineSide::Right, 6, 6));
        assert!(!takes(DiffLineSide::Right, 5, 9));
    }

    #[test]
    fn index_lists_every_path_without_eager_rows() {
        let index = index_patch(Patch::new(MULTI_FILE)).unwrap();
        let paths: Vec<_> = index.paths().map(|p| p.as_str()).collect();
        assert_eq!(paths, ["new", "old", "to", "pic"]);
    }

    #[test]
    fn materialize_matches_full_parse_per_file() {
        let patch = Patch::new(MULTI_FILE);
        let eager = DiffFile::parse(MULTI_FILE).unwrap();
        let index = index_patch(patch).unwrap();

        for file in &eager {
            let path = file.path().as_str();
            let lazy = index.materialize(path).unwrap();
            assert_eq!(lazy.path().as_str(), path);
            assert_eq!(lazy.additions(), file.additions());
            assert_eq!(lazy.deletions(), file.deletions());
            assert_eq!(lazy.status(), file.status());
        }
    }

    #[test]
    fn first_file_materializes_before_other_files_parse() {
        let mut broken = MULTI_FILE.to_owned();
        broken.push_str("diff --git a/bad b/bad\n--- a/bad\n+++ b/bad\n@@ not a hunk @@\n");
        let index = index_patch(Patch::new(&broken)).unwrap();
        assert_eq!(index.paths().count(), 5);
        assert!(index.materialize("new").is_ok());
        assert!(index.materialize("bad").is_err());
    }

    #[test]
    fn find_minds_capitals_only_when_the_query_has_some() {
        let text = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,2 +3,2 @@ fn token\n token Token\n\
                    -a token\n+the TOKEN\n";
        let index = index_patch(Patch::new(text)).unwrap();
        let lines = index.lines("a");
        let rows = |hit: &FoundText| {
            let is_here = |line: &PatchLine| (line.side, line.line) == (hit.side, hit.line);
            lines.iter().position(is_here).unwrap()
        };
        let find = |query| {
            let found = index.find(query, &[(4, "a".into())], 0);
            let places = found.into_iter().map(|hit| {
                assert_eq!(hit.file, 4);
                assert_eq!(hit.row, rows(&hit));
                (hit.side, hit.line, hit.span)
            });
            places.collect::<Vec<_>>()
        };
        let any = [
            (DiffSide::Modified, 3, 0..5),
            (DiffSide::Modified, 3, 6..11),
            (DiffSide::Original, 4, 2..7),
            (DiffSide::Modified, 4, 4..9),
        ];
        assert_eq!(find("token"), any);
        assert_eq!(find("Token"), any[1..2]);
        assert_eq!(find(""), []);
    }

    #[test]
    fn patch_lines_match_what_the_diff_shows() {
        let text = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -3,3 +3,3 @@ fn x\n one\n--- two\n+++ \
                    two\n three\n@@ -20 +20,2 @@\n-x\n+y\n+z\n\\ No newline at end of file\n";
        let index = index_patch(Patch::new(text)).unwrap();
        let ours: Vec<_> = index
            .lines("a")
            .iter()
            .map(|line| (line.side, line.line))
            .collect();
        let file = index.materialize("a").unwrap();
        let theirs: Vec<_> = file
            .source_lines()
            .map(|(position, _)| (position.side(), position.line()))
            .collect();
        assert_eq!(ours, theirs);
        let changed = index.lines("a").iter().filter(|line| line.changed).count();
        assert_eq!(changed, file.additions() + file.deletions());
    }

    #[test]
    fn tree_order_puts_directories_before_files_at_each_level() {
        let mut paths = ["a.rs", "src/z.rs", "src/ui/a.rs", "src/a.rs", "lib/b.rs"];
        paths.sort_by(|a, b| tree_order(a, b));
        assert_eq!(
            paths,
            ["lib/b.rs", "src/ui/a.rs", "src/a.rs", "src/z.rs", "a.rs"]
        );
    }

    #[test]
    fn code_stays_in_the_hunk_of_the_lines_it_leads_to() {
        let patch = "@@ -1,2 +1,2 @@\n a\n b\n@@ -9,3 +9,3 @@\n i\n-old\n+new\n k\n";
        let code = |side, line| -> Vec<String> {
            let lines = code_lines(patch, side, &(line..=line), 3);
            lines.iter().map(|line| line.text.to_string()).collect()
        };
        assert_eq!(code(DiffSide::Modified, 10), ["i", "old", "new"]);
        assert_eq!(code(DiffSide::Original, 10), ["i", "old"]);
        assert_eq!(code(DiffSide::Modified, 2), ["a", "b"]);
        assert!(code(DiffSide::Modified, 5).is_empty());
    }
}
