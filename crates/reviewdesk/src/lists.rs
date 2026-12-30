//! List state the panes keep between frames: scroll, cursor, and derived rows.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::hash::Hash;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use reviewdesk_core::PullRequestListRow;

use gpui_kit::{Bounds, ListAlignment, ListState, Pixels, px};

/// A keyboard cursor that follows its row when the list changes, and stays in
/// place when its row is gone.
#[derive(Debug, Clone)]
pub struct ListCursor<K> {
    ix: usize,
    key: Option<K>,
}

impl<K> Default for ListCursor<K> {
    fn default() -> Self {
        Self { ix: 0, key: None }
    }
}

impl<K: Clone + PartialEq> ListCursor<K> {
    /// Nobody has moved the cursor yet.
    pub fn is_unset(&self) -> bool {
        self.key.is_none()
    }

    pub fn key(&self) -> Option<&K> {
        self.key.as_ref()
    }

    pub fn is_on(&self, key: &K) -> bool {
        self.key.as_ref() == Some(key)
    }

    /// Moves to the row `key`, wherever it is. A cursor already on a copy of
    /// it stays there.
    pub fn follow(&mut self, key: &K) {
        if self.key.as_ref() != Some(key) {
            self.key = Some(key.clone());
        }
    }

    /// Moves to the row `key`, which is at `ix`, unless the cursor is on a copy
    /// of it already.
    pub fn follow_to(&mut self, ix: usize, key: &K) {
        if !self.is_on(key) {
            self.set(ix, key.clone());
        }
    }

    pub fn set(&mut self, ix: usize, key: K) {
        self.ix = ix;
        self.key = Some(key);
    }

    /// Where the cursor is among `len` rows, or `None` when there are none.
    pub fn resolve(&self, len: usize, key_at: impl Fn(usize) -> K) -> Option<usize> {
        if let Some(key) = &self.key {
            // Checking the remembered row first keeps the cursor on the right
            // copy when grouping by label lists a pull request twice.
            if self.ix < len && key_at(self.ix) == *key {
                return Some(self.ix);
            }
            if let Some(ix) = (0..len).find(|ix| key_at(*ix) == *key) {
                return Some(ix);
            }
        }
        len.checked_sub(1).map(|last| self.ix.min(last))
    }

    /// Moves by `delta` rows and returns the new position.
    pub fn step(&mut self, delta: isize, len: usize, key_at: impl Fn(usize) -> K) -> Option<usize> {
        let ix = self.resolve(len, &key_at)?;
        let next = ix.saturating_add_signed(delta).min(len - 1);
        self.set(next, key_at(next));
        Some(next)
    }
}

/// The Pull requests row to go to when `key` is no longer in its group: the one
/// that came after it there, or else before it. `None` when it is still there.
pub fn next_in_group(
    old: &[PullRequestListRow],
    new: &[PullRequestListRow],
    key: &str,
) -> Option<String> {
    let old = by_group(old);
    let new: HashSet<_> = by_group(new).into_iter().collect();
    let at = old.iter().position(|(_, id)| *id == key)?;
    if new.contains(&old[at]) {
        return None;
    }
    let after = old[at + 1..].iter();
    let mut near = after.chain(old[..at].iter().rev());
    let next = near.find(|row| row.0 == old[at].0 && new.contains(row))?;
    Some(next.1.to_string())
}

/// Every pull request with the group it is listed in.
fn by_group(rows: &[PullRequestListRow]) -> Vec<(&str, &str)> {
    let mut group = "";
    let mut items = Vec::new();
    for row in rows {
        match row {
            PullRequestListRow::Group { key, .. } => group = key,
            PullRequestListRow::Item { item, .. } => items.push((group, item.id.as_str())),
        }
    }
    items
}

/// Recomputes a value only when one of its two shared inputs is replaced.
pub struct Memo<A: ?Sized, B: ?Sized, V> {
    cached: Option<(Arc<A>, Arc<B>, V)>,
}

impl<A: ?Sized, B: ?Sized, V> Default for Memo<A, B, V> {
    fn default() -> Self {
        Self { cached: None }
    }
}

impl<A: ?Sized, B: ?Sized, V: Clone> Memo<A, B, V> {
    pub fn get(&mut self, a: &Arc<A>, b: &Arc<B>, build: impl FnOnce(&A, &B) -> V) -> V {
        if let Some((cached_a, cached_b, value)) = &self.cached
            && Arc::ptr_eq(cached_a, a)
            && Arc::ptr_eq(cached_b, b)
        {
            return value.clone();
        }
        let value = build(a, b);
        self.cached = Some((a.clone(), b.clone(), value.clone()));
        value
    }
}

/// Rows of a variable-height list, kept in step with its scroll state.
pub struct SyncedList<O, T> {
    pub state: ListState,
    rows: Arc<[T]>,
    owner: Option<O>,
    /// Where the last frame drew each row it drew. GPUI's own record is gone
    /// once the list has its height estimates back.
    pub drawn: DrawnRows,
}

pub type DrawnRows = Rc<RefCell<BTreeMap<usize, Bounds<Pixels>>>>;

impl<O, T> Default for SyncedList<O, T> {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(400.)),
            rows: Arc::from([]),
            owner: None,
            drawn: DrawnRows::default(),
        }
    }
}

impl<O: Clone + Eq + Hash, T: PartialEq> SyncedList<O, T> {
    /// Shows `rows`, once per frame. The scroll position holds while `owner`
    /// stays the same.
    pub fn sync(&mut self, owner: &O, rows: &Arc<[T]>) {
        self.drawn.borrow_mut().clear();
        if self.owner.as_ref() != Some(owner) {
            self.owner = Some(owner.clone());
            self.rows = rows.clone();
            self.state.reset(rows.len());
            return;
        }
        if Arc::ptr_eq(&self.rows, rows) {
            return;
        }
        let (old, count) = changed_rows(&self.rows, rows);
        if old.len() == count {
            self.state.remeasure_items(old);
        } else {
            self.state.splice(old, count);
        }
        self.rows = rows.clone();
    }

    /// Where a step by `delta` goes when the cursor's row is off screen: the
    /// nearest row that shows, so scrolling and then stepping keeps the place.
    /// `None` when the row at `ix` shows.
    pub fn step_from_view(&self, ix: usize, delta: isize) -> Option<usize> {
        nearest_shown(
            &self.drawn.borrow(),
            self.state.viewport_bounds(),
            ix,
            delta,
        )
    }

    /// Scrolls only as far as it takes to show the whole row.
    pub fn reveal(&self, ix: usize) {
        let before = self.state.logical_scroll_top();
        self.state.scroll_to_reveal_item(ix);
        // GPUI puts a row that starts lower down at the bottom of the pane,
        // even when it already shows higher up.
        let after = self.state.logical_scroll_top();
        let moved_up =
            (after.item_ix, after.offset_in_item) < (before.item_ix, before.offset_in_item);
        if ix > before.item_ix && moved_up {
            self.state.scroll_to(before);
        }
    }
}

fn nearest_shown(
    drawn: &BTreeMap<usize, Bounds<Pixels>>,
    pane: Bounds<Pixels>,
    ix: usize,
    delta: isize,
) -> Option<usize> {
    let shows = |row: &Bounds<Pixels>| row.bottom() > pane.top() && row.top() < pane.bottom();
    let is_whole = |row: &Bounds<Pixels>| row.top() >= pane.top() && row.bottom() <= pane.bottom();
    if drawn.get(&ix).is_some_and(shows) {
        return None;
    }
    let shown: Vec<_> = drawn.iter().filter(|(_, row)| shows(row)).collect();
    let whole = |(_, row): &&(&usize, &Bounds<Pixels>)| is_whole(row);
    let found = if delta > 0 {
        shown.iter().find(whole).or(shown.last())
    } else {
        shown.iter().rfind(whole).or(shown.first())
    };
    found.map(|(ix, _)| **ix)
}

/// The old rows that changed, and how many new rows replace them.
fn changed_rows<T: PartialEq>(old: &[T], new: &[T]) -> (Range<usize>, usize) {
    let shorter = old.len().min(new.len());
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(shorter - prefix)
        .take_while(|(a, b)| a == b)
        .count();
    (prefix..old.len() - suffix, new.len() - prefix - suffix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{point, size};

    #[test]
    fn a_step_starts_from_what_shows() {
        let at =
            |top: f32, height: f32| Bounds::new(point(px(0.), px(top)), size(px(100.), px(height)));
        let pane = at(0., 300.);
        // Row 4 is cut at the top, row 7 at the bottom, and row 8 is below.
        let drawn = [(4, at(-50., 100.)), (5, at(50., 100.)), (6, at(150., 100.))];
        let mut drawn = BTreeMap::from(drawn);
        drawn.extend([(7, at(250., 100.)), (8, at(350., 100.))]);
        assert_eq!(nearest_shown(&drawn, pane, 5, 1), None);
        assert_eq!(nearest_shown(&drawn, pane, 0, 1), Some(5));
        assert_eq!(nearest_shown(&drawn, pane, 20, -1), Some(6));
        // No row fits, as with long threads.
        let tall = BTreeMap::from([(2, at(-400., 500.)), (3, at(100., 500.))]);
        assert_eq!(nearest_shown(&tall, pane, 0, 1), Some(3));
        assert_eq!(nearest_shown(&tall, pane, 9, -1), Some(2));
        assert_eq!(nearest_shown(&BTreeMap::new(), pane, 0, 1), None);
    }

    #[test]
    fn cursor_follows_its_row_and_stays_put_when_the_row_goes() {
        let rows = ["a", "b", "c", "d"];
        let mut cursor = ListCursor::default();
        assert_eq!(cursor.step(1, 4, |ix| rows[ix]), Some(1));

        let moved = ["b", "a", "c", "d"];
        assert_eq!(cursor.resolve(4, |ix| moved[ix]), Some(0));

        let gone = ["a", "c", "d"];
        assert_eq!(cursor.resolve(3, |ix| gone[ix]), Some(1));
        assert_eq!(cursor.step(9, 3, |ix| gone[ix]), Some(2));
        assert_eq!(cursor.step(-9, 3, |ix| gone[ix]), Some(0));
        assert_eq!(cursor.resolve(0, |_| "none"), None);
    }

    #[test]
    fn cursor_keeps_to_the_copy_it_was_on() {
        let rows = ["x", "y", "x"];
        let mut cursor = ListCursor::default();
        cursor.set(2, "x");
        assert_eq!(cursor.resolve(3, |ix| rows[ix]), Some(2));
    }

    #[test]
    fn memo_rebuilds_only_for_new_inputs() {
        let mut memo = Memo::default();
        let mut builds = 0;
        let (a, b) = (Arc::new(1), Arc::new(2));
        for _ in 0..3 {
            assert_eq!(
                memo.get(&a, &b, |a, b| {
                    builds += 1;
                    a + b
                }),
                3
            );
        }
        assert_eq!(builds, 1);
        assert_eq!(memo.get(&Arc::new(5), &b, |a, b| a + b), 7);
    }

    #[test]
    fn only_the_changed_rows_are_replaced() {
        assert_eq!(changed_rows(&[1, 2, 3], &[1, 2, 3]), (3..3, 0));
        assert_eq!(changed_rows(&[1, 2, 3], &[1, 9, 9, 3]), (1..2, 2));
        assert_eq!(changed_rows(&[1, 1], &[1, 1, 1]), (2..2, 1));
        assert_eq!(changed_rows(&[1, 2, 3], &[]), (0..3, 0));
    }
}
