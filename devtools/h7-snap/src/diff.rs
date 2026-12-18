//! Where two grids of one scene differ, as numbered regions.
//!
//! Cells that differ (after masks and normalization) are grown by one
//! cell, joined into 8-connected groups, boxed, and boxes within two
//! cells of each other merged. More than [`MAX_REGIONS`] become one
//! region around all of them.

use crate::grid::{Grid, Rect};

/// Past this many regions, one region covers them all.
pub const MAX_REGIONS: usize = 12;
/// More separate changes than this are one region without merging.
const MAX_MERGE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    /// Nothing was drawn there before.
    Added,
    /// Nothing is drawn there now.
    Removed,
    /// Different text.
    Text,
    /// The same text, drawn differently.
    Style,
    /// Only the cursor moved.
    Cursor,
}

impl RegionKind {
    pub fn name(self) -> &'static str {
        match self {
            RegionKind::Added => "added",
            RegionKind::Removed => "removed",
            RegionKind::Text => "text",
            RegionKind::Style => "style",
            RegionKind::Cursor => "cursor",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// 1-based, top to bottom then left to right.
    pub n: u8,
    pub rect: Rect,
    pub kind: RegionKind,
    /// The region's rows before and after, trailing spaces cut.
    pub before: Vec<String>,
    pub after: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneDiff {
    Same,
    Added,
    Removed,
    Resized {
        before: (u16, u16),
        after: (u16, u16),
    },
    Changed(Vec<Region>),
}

impl SceneDiff {
    pub fn name(&self) -> &'static str {
        match self {
            SceneDiff::Same => "same",
            SceneDiff::Added => "added",
            SceneDiff::Removed => "removed",
            SceneDiff::Resized { .. } => "resized",
            SceneDiff::Changed(_) => "changed",
        }
    }
}

/// The two grids with both grids' masks applied, normalized.
fn masked(before: &Grid, after: &Grid) -> (Grid, Grid) {
    let masks: Vec<Rect> = (before.masks.iter().chain(&after.masks)).copied().collect();
    let mut b = before.clone();
    let mut a = after.clone();
    b.masks.clone_from(&masks);
    a.masks = masks;
    b.normalize();
    a.normalize();
    (b, a)
}

/// How `after` differs from `before` (the same scene).
pub fn diff(before: &Grid, after: &Grid) -> SceneDiff {
    if (before.cols, before.rows) != (after.cols, after.rows) {
        return SceneDiff::Resized {
            before: (before.cols, before.rows),
            after: (after.cols, after.rows),
        };
    }
    let (b, a) = masked(before, after);
    let (cols, rows) = (usize::from(a.cols), usize::from(a.rows));
    let mut differs: Vec<bool> = (b.cells.iter().zip(&a.cells))
        .map(|(x, y)| x != y)
        .collect();
    // A wide grapheme changes whole: both its cells, in either grid.
    let half = |i: usize| b.cells[i].text.is_empty() || a.cells[i].text.is_empty();
    for i in 0..differs.len() {
        if !differs[i] {
            continue;
        }
        if i % cols != 0 && half(i) {
            differs[i - 1] = true;
        }
        if (i + 1) % cols != 0 && half(i + 1) {
            differs[i + 1] = true;
        }
    }
    let mut boxes = groups(&differs, cols, rows);
    // Many scattered changes are one region (and merging them would be slow).
    if boxes.len() > MAX_MERGE {
        let all = boxes.iter().copied().reduce(union);
        boxes = all.into_iter().collect();
    }
    merge_close(&mut boxes);
    let cursor_moved = b.cursor != a.cursor;
    let at = a.cursor.or(b.cursor).unwrap_or((0, 0));
    let cursor_alone = cursor_moved && !boxes.iter().any(|r| r.contains(at.0, at.1));
    if boxes.len() + usize::from(cursor_alone) > MAX_REGIONS {
        // One region, the cursor's cell in it.
        let cursor = Rect {
            row: at.0,
            col: at.1,
            rows: 1,
            cols: 1,
        };
        let all = boxes.iter().copied().reduce(union);
        let all = if cursor_alone {
            all.map(|r| union(r, cursor))
        } else {
            all
        };
        boxes = all.into_iter().collect();
    }
    if boxes.is_empty() && !cursor_moved {
        return SceneDiff::Same;
    }
    boxes.sort_by_key(|r| (r.row, r.col));
    let mut regions: Vec<Region> = boxes
        .into_iter()
        .map(|rect| Region {
            n: 0,
            rect,
            kind: kind(&b, &a, rect),
            before: lines(&b, rect),
            after: lines(&a, rect),
        })
        .collect();
    if cursor_moved {
        let inside = regions.iter().any(|r| r.rect.contains(at.0, at.1));
        if !inside {
            let rect = Rect {
                row: at.0,
                col: at.1,
                rows: 1,
                cols: 1,
            };
            regions.push(Region {
                n: 0,
                rect,
                kind: RegionKind::Cursor,
                before: lines(&b, rect),
                after: lines(&a, rect),
            });
            regions.sort_by_key(|r| (r.rect.row, r.rect.col));
        }
    }
    for (i, r) in regions.iter_mut().enumerate() {
        r.n = u8::try_from(i + 1).unwrap_or(u8::MAX);
    }
    SceneDiff::Changed(regions)
}

fn kind(b: &Grid, a: &Grid, rect: Rect) -> RegionKind {
    let cells = |g: &Grid| {
        let mut out = Vec::new();
        for row in rect.row..rect.row + rect.rows {
            for col in rect.col..rect.col + rect.cols {
                out.push(g.at(row, col).clone());
            }
        }
        out
    };
    let (before, after) = (cells(b), cells(a));
    if before.iter().all(|c| c.is_blank()) {
        RegionKind::Added
    } else if after.iter().all(|c| c.is_blank()) {
        RegionKind::Removed
    } else if before.iter().zip(&after).all(|(x, y)| x.text == y.text) {
        RegionKind::Style
    } else {
        RegionKind::Text
    }
}

fn lines(g: &Grid, rect: Rect) -> Vec<String> {
    (rect.row..rect.row + rect.rows)
        .map(|row| g.row_text(row, rect.col, rect.cols))
        .collect()
}

pub fn union(x: Rect, y: Rect) -> Rect {
    let row = x.row.min(y.row);
    let col = x.col.min(y.col);
    let end_row = (x.row.saturating_add(x.rows)).max(y.row.saturating_add(y.rows));
    let end_col = (x.col.saturating_add(x.cols)).max(y.col.saturating_add(y.cols));
    Rect {
        row,
        col,
        rows: end_row - row,
        cols: end_col - col,
    }
}

/// The boxes of the differing cells, grouped by 8-connectivity after
/// growing each by one cell.
fn groups(differs: &[bool], cols: usize, rows: usize) -> Vec<Rect> {
    // Grown: a cell next to a differing one (8 ways) joins its group.
    let mut grown = vec![false; differs.len()];
    for (i, _) in differs.iter().enumerate().filter(|(_, d)| **d) {
        let (r, c) = (i / cols, i % cols);
        for nr in r.saturating_sub(1)..=(r + 1).min(rows - 1) {
            for nc in c.saturating_sub(1)..=(c + 1).min(cols - 1) {
                grown[nr * cols + nc] = true;
            }
        }
    }
    let mut seen = vec![false; differs.len()];
    let mut boxes = Vec::new();
    for start in 0..differs.len() {
        if !grown[start] || seen[start] {
            continue;
        }
        // One group: its box is that of its differing cells only.
        let mut stack = vec![start];
        seen[start] = true;
        let mut bounds: Option<(usize, usize, usize, usize)> = None;
        while let Some(i) = stack.pop() {
            let (r, c) = (i / cols, i % cols);
            if differs[i] {
                bounds = Some(match bounds {
                    None => (r, c, r, c),
                    Some((r0, c0, r1, c1)) => (r0.min(r), c0.min(c), r1.max(r), c1.max(c)),
                });
            }
            for nr in r.saturating_sub(1)..=(r + 1).min(rows - 1) {
                for nc in c.saturating_sub(1)..=(c + 1).min(cols - 1) {
                    let j = nr * cols + nc;
                    if grown[j] && !seen[j] {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        if let Some((r0, c0, r1, c1)) = bounds {
            boxes.push(Rect {
                row: r0 as u16,
                col: c0 as u16,
                rows: (r1 - r0 + 1) as u16,
                cols: (c1 - c0 + 1) as u16,
            });
        }
    }
    boxes
}

/// The gap between two boxes in cells, each way (0 if they overlap).
fn gap(x: Rect, y: Rect) -> (u16, u16) {
    let along = |a0: u16, an: u16, b0: u16, bn: u16| {
        let (a1, b1) = (a0 + an, b0 + bn);
        if a1 <= b0 {
            b0 - a1
        } else {
            a0.saturating_sub(b1)
        }
    };
    (
        along(x.row, x.rows, y.row, y.rows),
        along(x.col, x.cols, y.col, y.cols),
    )
}

/// Merges boxes less than three cells apart both ways, until none are.
fn merge_close(boxes: &mut Vec<Rect>) {
    loop {
        let mut merged = false;
        'outer: for i in 0..boxes.len() {
            for j in i + 1..boxes.len() {
                let (dr, dc) = gap(boxes[i], boxes[j]);
                if dr <= 2 && dc <= 2 {
                    boxes[i] = union(boxes[i], boxes[j]);
                    boxes.remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::grid::{Attrs, Rgb, Style};

    fn grid() -> Grid {
        let mut g = Grid::blank("t", 40, 10);
        g.put(0, 0, "title", Style::default(), &[]);
        g.put(5, 0, "ctx 12%  opus", Style::default(), &[]);
        g
    }

    fn regions(d: SceneDiff) -> Vec<Region> {
        match d {
            SceneDiff::Changed(r) => r,
            other => panic!("not changed: {other:?}"),
        }
    }

    #[test]
    fn a_wide_change_marks_both_its_cells() {
        let mut before = grid();
        before.put(2, 4, "界", Style::default(), &["界"]);
        let mut after = grid();
        after.put(2, 4, "世", Style::default(), &["世"]);
        let r = regions(diff(&before, &after));
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].rect.col, r[0].rect.cols), (4, 2));
        assert_eq!(r[0].kind, RegionKind::Text);
        // Narrow then wide: the lead's text is the same, its half is new.
        let mut narrow = grid();
        narrow.put(2, 4, "界", Style::default(), &[]);
        let r = regions(diff(&narrow, &before));
        assert_eq!((r[0].rect.col, r[0].rect.cols), (4, 2));
        assert_ne!(r[0].kind, RegionKind::Added);
    }

    #[test]
    fn a_cursor_beyond_twelve_regions_makes_one() {
        let before = Grid::blank("t", 60, 1);
        let mut after = before.clone();
        for i in 0..12 {
            after.put(0, i * 4, "x", Style::default(), &[]);
        }
        assert_eq!(regions(diff(&before, &after)).len(), 12);
        after.cursor = Some((0, 58));
        let r = regions(diff(&before, &after));
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].rect.contains(0, 58));
    }

    #[test]
    fn scattered_changes_are_one_region_quickly() {
        let before = Grid::blank("t", 300, 200);
        let mut after = before.clone();
        for row in (0..200).step_by(4) {
            for col in (0..300).step_by(4) {
                after.put(row, col, "x", Style::default(), &[]);
            }
        }
        let r = regions(diff(&before, &after));
        assert_eq!(r.len(), 1);
    }

    #[test]
    fn the_same_grid_is_the_same() {
        assert_eq!(diff(&grid(), &grid()), SceneDiff::Same);
    }

    #[test]
    fn changed_text_is_one_text_region() {
        let mut after = grid();
        after.put(5, 4, "14", Style::default(), &[]);
        let r = regions(diff(&grid(), &after));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, RegionKind::Text);
        assert_eq!(
            r[0].rect,
            Rect {
                row: 5,
                col: 5,
                rows: 1,
                cols: 1
            }
        );
        assert_eq!(r[0].before, ["2"]);
        assert_eq!(r[0].after, ["4"]);
    }

    #[test]
    fn added_removed_and_style() {
        let mut after = grid();
        after.put(9, 20, "new", Style::default(), &[]);
        let bold = Style {
            attrs: Attrs(Attrs::BOLD),
            ..Style::default()
        };
        after.put(0, 0, "title", bold, &[]);
        for col in 0..13 {
            *after.at_mut(5, col) = crate::grid::Cell::blank();
        }
        let r = regions(diff(&grid(), &after));
        let kinds: Vec<RegionKind> = r.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [RegionKind::Style, RegionKind::Removed, RegionKind::Added]
        );
        assert_eq!(r.iter().map(|r| r.n).collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn close_changes_merge_and_many_become_one() {
        let mut after = grid();
        after.put(2, 0, "a", Style::default(), &[]);
        after.put(2, 3, "b", Style::default(), &[]);
        let r = regions(diff(&grid(), &after));
        assert_eq!(r.len(), 1, "{r:?}");
        assert_eq!(r[0].rect.cols, 4);

        // Three rows apart and nine columns apart: 32 regions, past the cap.
        let mut sparse = Grid::blank("t", 40, 30);
        let mut n = 0;
        for row in (0..30).step_by(4) {
            for col in (0..40).step_by(10) {
                sparse.put(row, col, "x", Style::default(), &[]);
                n += 1;
            }
        }
        assert!(n > MAX_REGIONS);
        let r = regions(diff(&Grid::blank("t", 40, 30), &sparse));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].rect.rows, 29);
        assert_eq!(r[0].rect.cols, 31);
    }

    #[test]
    fn masks_hide_changes_and_cursor_moves_show() {
        let mut before = grid();
        let mut after = grid();
        after.put(0, 0, "TITLE", Style::default(), &[]);
        after.masks.push(Rect {
            row: 0,
            col: 0,
            rows: 1,
            cols: 10,
        });
        assert_eq!(diff(&before, &after), SceneDiff::Same);
        before.cursor = Some((3, 3));
        after.cursor = Some((3, 4));
        let r = regions(diff(&before, &after));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, RegionKind::Cursor);
    }

    #[test]
    fn an_invisible_colour_change_is_no_change() {
        let mut after = grid();
        let red = Style {
            fg: Rgb(255, 0, 0),
            ..Style::default()
        };
        after.put(3, 3, "   ", red, &[]);
        let mut a = crate::grid::parse(&crate::grid::write(&after)).unwrap();
        a.scene = "t".into();
        assert_eq!(diff(&grid(), &a), SceneDiff::Same);
    }

    #[test]
    fn a_resize_is_its_own_kind() {
        assert!(matches!(
            diff(&grid(), &Grid::blank("t", 80, 24)),
            SceneDiff::Resized { .. }
        ));
    }
}
