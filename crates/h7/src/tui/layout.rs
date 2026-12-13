//! Where the regions of the screen go, top to bottom: the header (a plugin
//! slot, zero rows by default), transcript, plugin panels, the approval card,
//! queued messages, the status rule, input and the status line (a plugin
//! slot, zero rows by default).

use ratatui::layout::Rect;

/// Rows of the status rule.
pub const RULE_ROWS: u16 = 1;
/// Rows a bar (header, status line) takes when a plugin fills it.
pub const BAR_ROWS: u16 = 1;
/// The most rows queued messages preview in.
pub const MAX_QUEUED_ROWS: u16 = 3;

/// What the bottom stack needs, in rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bottom {
    pub input_rows: u16,
    pub card_rows: u16,
    pub queued_rows: u16,
    /// 0 while no plugin fills the header, else `BAR_ROWS`.
    pub header_rows: u16,
    /// 0 while no plugin fills the status line, else `BAR_ROWS`.
    pub statusline_rows: u16,
}

/// Narrower terminals show no sidebar.
pub const SIDEBAR_MIN_COLUMNS: u16 = 80;
pub const SIDEBAR_MIN: u16 = 16;
pub const SIDEBAR_DEFAULT: u16 = 32;
/// Border plus one row.
pub const PANEL_MIN_ROWS: u16 = 3;
pub const MIN_TRANSCRIPT_ROWS: u16 = 3;
/// Content rows when a bottom panel gives no height.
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
    /// The top bar; zero rows while empty.
    pub header: Rect,
    pub transcript: Rect,
    pub sidebar: Vec<(String, Rect)>,
    pub bottom: Vec<(String, Rect)>,
    pub card: Option<Rect>,
    pub queued: Option<Rect>,
    pub rule: Rect,
    pub input: Rect,
    /// The status line; zero rows while empty.
    pub statusline: Rect,
}

/// Splits `area`. From the bottom: status line, input, rule, queued messages
/// and the approval card (at most a third of the screen); then the header
/// on top; the rest is the upper area, shared by the transcript and M8's
/// panels.
pub fn compute(area: Rect, bottom: Bottom, demand: &Demand) -> Layout {
    let mut left = area.height;
    let mut take = |rows: u16| {
        let rows = rows.min(left);
        left -= rows;
        rows
    };
    let statusline_height = take(bottom.statusline_rows);
    let input_height = take(bottom.input_rows);
    let rule_height = take(RULE_ROWS);
    let queued_height = take(bottom.queued_rows.min(MAX_QUEUED_ROWS));
    let card_height = if bottom.card_rows == 0 {
        0
    } else {
        let third = (area.height / 3).max(bottom.card_rows.min(4));
        take(bottom.card_rows.min(third))
    };
    let header_height = take(bottom.header_rows);
    let upper_height = left;
    let row = |y: u16, height: u16| Rect::new(area.x, y, area.width, height).intersection(area);
    let header = row(area.y, header_height);
    let mut upper = row(header.bottom(), upper_height);
    let card = row(upper.bottom(), card_height);
    let queued = row(card.bottom(), queued_height);
    let rule = row(queued.bottom(), rule_height);
    let input = row(rule.bottom(), input_height);
    let statusline = row(input.bottom(), statusline_height);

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
        header,
        transcript,
        sidebar,
        bottom,
        card: (card_height > 0).then_some(card),
        queued: (queued_height > 0).then_some(queued),
        rule,
        input,
        statusline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(w: u16, h: u16) -> Rect {
        Rect::new(0, 0, w, h)
    }

    fn one() -> Bottom {
        Bottom {
            input_rows: 1,
            ..Bottom::default()
        }
    }

    #[test]
    fn empty_bars_take_no_rows() {
        let l = compute(area(100, 30), one(), &Demand::default());
        assert_eq!(l.header.height, 0);
        assert_eq!(l.statusline.height, 0);
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 28));
        assert_eq!(l.rule, Rect::new(0, 28, 100, 1));
        assert_eq!(l.input, Rect::new(0, 29, 100, 1));
        assert_eq!(l.card, None);
        assert_eq!(l.queued, None);
    }

    #[test]
    fn filled_bars_take_the_top_and_bottom_rows() {
        let b = Bottom {
            header_rows: BAR_ROWS,
            statusline_rows: BAR_ROWS,
            ..one()
        };
        let l = compute(area(100, 30), b, &Demand::default());
        assert_eq!(l.header, Rect::new(0, 0, 100, 1));
        assert_eq!(l.transcript, Rect::new(0, 1, 100, 26));
        assert_eq!(l.rule, Rect::new(0, 27, 100, 1));
        assert_eq!(l.input, Rect::new(0, 28, 100, 1));
        assert_eq!(l.statusline, Rect::new(0, 29, 100, 1));
        // A short terminal gives up the header before the input.
        let l = compute(area(100, 3), b, &Demand::default());
        assert_eq!((l.statusline.height, l.input.height), (1, 1));
        assert_eq!((l.rule.height, l.header.height), (1, 0));
    }

    #[test]
    fn card_and_queued_rows_sit_above_the_rule() {
        let b = Bottom {
            input_rows: 2,
            card_rows: 6,
            queued_rows: 1,
            ..Bottom::default()
        };
        let l = compute(area(100, 30), b, &Demand::default());
        assert_eq!(l.input, Rect::new(0, 28, 100, 2));
        assert_eq!(l.rule.y, 27);
        assert_eq!(l.queued, Some(Rect::new(0, 26, 100, 1)));
        assert_eq!(l.card, Some(Rect::new(0, 20, 100, 6)));
        assert_eq!(l.transcript.height, 20);
    }

    #[test]
    fn the_card_never_takes_more_than_a_third() {
        let b = Bottom {
            input_rows: 1,
            card_rows: 20,
            ..Bottom::default()
        };
        let l = compute(area(80, 24), b, &Demand::default());
        assert_eq!(l.card.unwrap().height, 8);
    }

    #[test]
    fn a_short_terminal_keeps_input_and_rule_first() {
        let l = compute(area(80, 2), one(), &Demand::default());
        assert_eq!(l.input, Rect::new(0, 1, 80, 1));
        assert_eq!(l.rule, Rect::new(0, 0, 80, 1));
        assert_eq!(l.transcript.height, 0);
    }

    #[test]
    fn the_sidebar_takes_the_right_of_the_upper_area() {
        let d = Demand {
            sidebar: vec![("p/s".into(), 30)],
            bottom: vec![],
        };
        let l = compute(area(100, 30), one(), &d);
        assert_eq!(l.sidebar, vec![("p/s".into(), Rect::new(70, 0, 30, 28))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 28));
        // Clamped to 40 % and at least 16; none below 80 columns.
        let wide = Demand {
            sidebar: vec![("p/s".into(), 90)],
            bottom: vec![],
        };
        assert_eq!(compute(area(100, 30), one(), &wide).sidebar[0].1.width, 40);
        let thin = Demand {
            sidebar: vec![("p/s".into(), 4)],
            bottom: vec![],
        };
        assert_eq!(compute(area(100, 30), one(), &thin).sidebar[0].1.width, 16);
        assert!(compute(area(79, 30), one(), &d).sidebar.is_empty());
    }

    #[test]
    fn sidebar_panels_share_its_height() {
        let d = Demand {
            sidebar: vec![("p/a".into(), 30), ("p/b".into(), 20)],
            bottom: vec![],
        };
        let l = compute(area(100, 30), one(), &d);
        assert_eq!(l.sidebar[0].1, Rect::new(70, 0, 30, 14));
        assert_eq!(l.sidebar[1].1, Rect::new(70, 14, 30, 14));
        // Five upper rows hold one panel of at least three.
        let l = compute(area(100, 7), one(), &d);
        assert_eq!(l.sidebar.len(), 1);
    }

    #[test]
    fn bottom_panels_take_at_most_a_third() {
        let d = Demand {
            sidebar: vec![],
            bottom: vec![("p/a".into(), 5), ("p/b".into(), 5)],
        };
        let l = compute(area(100, 30), one(), &d);
        assert_eq!(l.bottom, vec![("p/a".into(), Rect::new(0, 23, 100, 5))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 23));
        // Too short: the transcript keeps its rows and the panel is not shown.
        assert!(compute(area(100, 10), one(), &d).bottom.is_empty());
    }

    #[test]
    fn bottom_panels_sit_left_of_the_sidebar() {
        let d = Demand {
            sidebar: vec![("p/s".into(), 30)],
            bottom: vec![("p/a".into(), 4)],
        };
        let l = compute(area(100, 30), one(), &d);
        assert_eq!(l.bottom[0].1, Rect::new(0, 24, 70, 4));
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 24));
    }
}
