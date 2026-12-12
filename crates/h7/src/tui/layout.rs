//! Where the regions of the screen go: transcript, plugin panels, approval
//! bar, input and status line.

use ratatui::layout::Rect;

use super::app::{APPROVAL_BAR_LINES, STATUS_LINES, transcript_height};

/// Narrower terminals show no sidebar.
pub const SIDEBAR_MIN_COLUMNS: u16 = 80;
pub const SIDEBAR_MIN: u16 = 16;
pub const SIDEBAR_DEFAULT: u16 = 32;
/// Border plus one row.
pub const PANEL_MIN_ROWS: u16 = 3;
pub const MIN_TRANSCRIPT_ROWS: u16 = 3;
/// Content rows when a bottom panel gives no height.
#[allow(dead_code)] // Used when panels are wired in.
pub const BOTTOM_DEFAULT_ROWS: u16 = 8;

/// What the panels ask of the layout: (id, width) for the sidebar and
/// (id, rows including the border) for the bottom, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Demand {
    pub sidebar: Vec<(String, u16)>,
    pub bottom: Vec<(String, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub transcript: Rect,
    pub sidebar: Vec<(String, Rect)>,
    pub bottom: Vec<(String, Rect)>,
    pub approval: Option<Rect>,
    pub input: Rect,
    pub status: Rect,
}

/// Splits `area`: `input_rows` is the first field of `App::input_layout`.
pub fn compute(area: Rect, input_rows: u16, approval: bool, demand: &Demand) -> Layout {
    // Today's rows: status, input, approval bar; the rest is the upper area.
    let bar_height = if approval { APPROVAL_BAR_LINES } else { 0 };
    let upper_height = transcript_height(area.height, usize::from(input_rows), approval);
    // On a terminal too short for the whole input box the upper area is
    // already empty, and the input gets the rows that are left.
    let input_height = area
        .height
        .saturating_sub(STATUS_LINES)
        .saturating_sub(bar_height)
        .saturating_sub(upper_height)
        .min(input_rows);
    let row = |y: u16, height: u16| Rect::new(area.x, y, area.width, height).intersection(area);
    let mut upper = row(area.y, upper_height);
    let bar = row(upper.bottom(), bar_height);
    let input = row(bar.bottom(), input_height);
    let status = row(input.bottom(), STATUS_LINES);

    let mut sidebar = Vec::new();
    if area.width >= SIDEBAR_MIN_COLUMNS
        && !demand.sidebar.is_empty()
        && upper.height >= PANEL_MIN_ROWS
    {
        let asked = demand
            .sidebar
            .iter()
            .map(|(_, w)| *w)
            .max()
            .unwrap_or(SIDEBAR_DEFAULT);
        let width = asked.clamp(SIDEBAR_MIN, (area.width * 2 / 5).max(SIDEBAR_MIN));
        let column = Rect::new(upper.right() - width, upper.y, width, upper.height);
        upper.width -= width;
        let count = demand
            .sidebar
            .len()
            .min(usize::from(column.height / PANEL_MIN_ROWS));
        let count16 = u16::try_from(count).unwrap_or(1).max(1);
        let each = column.height / count16;
        for (index, (id, _)) in demand.sidebar.iter().take(count).enumerate() {
            let index = u16::try_from(index).unwrap_or(0);
            let y = column.y + index * each;
            let height = if index + 1 == count16 {
                column.bottom() - y
            } else {
                each
            };
            sidebar.push((id.clone(), Rect::new(column.x, y, column.width, height)));
        }
    }

    let budget = upper.height / 3;
    let mut used = 0u16;
    let mut placed = Vec::new();
    for (id, rows) in &demand.bottom {
        let rows = (*rows).max(PANEL_MIN_ROWS);
        if used.saturating_add(rows) > budget
            || upper.height.saturating_sub(used.saturating_add(rows)) < MIN_TRANSCRIPT_ROWS
        {
            break;
        }
        placed.push((id.clone(), rows));
        used += rows;
    }
    let mut y = upper.bottom() - used;
    let bottom = placed
        .into_iter()
        .map(|(id, rows)| {
            let rect = Rect::new(upper.x, y, upper.width, rows);
            y += rows;
            (id, rect)
        })
        .collect();
    let transcript = Rect::new(upper.x, upper.y, upper.width, upper.height - used);
    Layout {
        transcript,
        sidebar,
        bottom,
        approval: approval.then_some(bar),
        input,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(w: u16, h: u16) -> Rect {
        Rect::new(0, 0, w, h)
    }

    #[test]
    fn without_panels_it_is_todays_layout() {
        let l = compute(area(100, 30), 1, false, &Demand::default());
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 28));
        assert_eq!(l.input, Rect::new(0, 28, 100, 1));
        assert_eq!(l.status, Rect::new(0, 29, 100, 1));
        let l = compute(area(100, 30), 2, true, &Demand::default());
        assert_eq!(l.transcript.height, 26);
        assert_eq!(l.approval, Some(Rect::new(0, 26, 100, 1)));
    }

    #[test]
    fn the_sidebar_takes_the_right_of_the_upper_area() {
        let d = Demand {
            sidebar: vec![("p/s".into(), 30)],
            bottom: vec![],
        };
        let l = compute(area(100, 30), 1, false, &d);
        assert_eq!(l.sidebar, vec![("p/s".into(), Rect::new(70, 0, 30, 28))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 28));
        // Clamped to 40 % and at least 16; none below 80 columns.
        let wide = Demand {
            sidebar: vec![("p/s".into(), 90)],
            bottom: vec![],
        };
        assert_eq!(
            compute(area(100, 30), 1, false, &wide).sidebar[0].1.width,
            40
        );
        let thin = Demand {
            sidebar: vec![("p/s".into(), 4)],
            bottom: vec![],
        };
        assert_eq!(
            compute(area(100, 30), 1, false, &thin).sidebar[0].1.width,
            16
        );
        assert!(compute(area(79, 30), 1, false, &d).sidebar.is_empty());
    }

    #[test]
    fn sidebar_panels_share_its_height() {
        let d = Demand {
            sidebar: vec![("p/a".into(), 30), ("p/b".into(), 20)],
            bottom: vec![],
        };
        let l = compute(area(100, 30), 1, false, &d);
        assert_eq!(l.sidebar[0].1, Rect::new(70, 0, 30, 14));
        assert_eq!(l.sidebar[1].1, Rect::new(70, 14, 30, 14));
        // Five upper rows hold one panel of at least three.
        let l = compute(area(100, 7), 1, false, &d);
        assert_eq!(l.sidebar.len(), 1);
    }

    #[test]
    fn bottom_panels_take_at_most_a_third() {
        let d = Demand {
            sidebar: vec![],
            bottom: vec![("p/a".into(), 5), ("p/b".into(), 5)],
        };
        let l = compute(area(100, 30), 1, false, &d);
        assert_eq!(l.bottom, vec![("p/a".into(), Rect::new(0, 23, 100, 5))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 23));
        // Too short: the transcript keeps its rows and the panel is not shown.
        assert!(compute(area(100, 10), 1, false, &d).bottom.is_empty());
    }

    #[test]
    fn bottom_panels_sit_left_of_the_sidebar() {
        let d = Demand {
            sidebar: vec![("p/s".into(), 30)],
            bottom: vec![("p/a".into(), 4)],
        };
        let l = compute(area(100, 30), 1, false, &d);
        assert_eq!(l.bottom[0].1, Rect::new(0, 24, 70, 4));
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 24));
    }
}
