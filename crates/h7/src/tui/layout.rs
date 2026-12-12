//! Where the regions of the screen go: transcript, plugin panels, the
//! approval card, queued messages, the status rule, input and footer.

use ratatui::layout::Rect;

/// Rows of the status rule and of the footer.
pub const RULE_ROWS: u16 = 1;
pub const FOOTER_ROWS: u16 = 1;
/// The most rows queued messages preview in.
pub const MAX_QUEUED_ROWS: u16 = 3;

/// What the bottom stack needs, in rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Bottom {
    pub input_rows: u16,
    pub card_rows: u16,
    pub queued_rows: u16,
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
    pub transcript: Rect,
    pub sidebar: Vec<(String, Rect)>,
    pub bottom: Vec<(String, Rect)>,
    pub card: Option<Rect>,
    pub queued: Option<Rect>,
    pub rule: Rect,
    pub input: Rect,
    pub footer: Rect,
}

/// Splits `area`. From the bottom: footer, input, rule, queued messages and
/// the approval card (at most a third of the screen); the rest is the upper
/// area, shared by the transcript and M8's panels.
pub fn compute(area: Rect, bottom: Bottom, demand: &Demand) -> Layout {
    let mut left = area.height;
    let mut take = |rows: u16| {
        let rows = rows.min(left);
        left -= rows;
        rows
    };
    let footer_height = take(FOOTER_ROWS);
    let input_height = take(bottom.input_rows);
    let rule_height = take(RULE_ROWS);
    let queued_height = take(bottom.queued_rows.min(MAX_QUEUED_ROWS));
    let card_height = if bottom.card_rows == 0 {
        0
    } else {
        let third = (area.height / 3).max(bottom.card_rows.min(4));
        take(bottom.card_rows.min(third))
    };
    let upper_height = left;
    let row = |y: u16, height: u16| Rect::new(area.x, y, area.width, height).intersection(area);
    let mut upper = row(area.y, upper_height);
    let card = row(upper.bottom(), card_height);
    let queued = row(card.bottom(), queued_height);
    let rule = row(queued.bottom(), rule_height);
    let input = row(rule.bottom(), input_height);
    let footer = row(input.bottom(), footer_height);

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
        card: (card_height > 0).then_some(card),
        queued: (queued_height > 0).then_some(queued),
        rule,
        input,
        footer,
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
    fn the_bottom_stack_is_rule_input_footer() {
        let l = compute(area(100, 30), one(), &Demand::default());
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 27));
        assert_eq!(l.rule, Rect::new(0, 27, 100, 1));
        assert_eq!(l.input, Rect::new(0, 28, 100, 1));
        assert_eq!(l.footer, Rect::new(0, 29, 100, 1));
        assert_eq!(l.card, None);
        assert_eq!(l.queued, None);
    }

    #[test]
    fn card_and_queued_rows_sit_above_the_rule() {
        let b = Bottom {
            input_rows: 2,
            card_rows: 6,
            queued_rows: 1,
        };
        let l = compute(area(100, 30), b, &Demand::default());
        assert_eq!(l.footer.y, 29);
        assert_eq!(l.input, Rect::new(0, 27, 100, 2));
        assert_eq!(l.rule.y, 26);
        assert_eq!(l.queued, Some(Rect::new(0, 25, 100, 1)));
        assert_eq!(l.card, Some(Rect::new(0, 19, 100, 6)));
        assert_eq!(l.transcript.height, 19);
    }

    #[test]
    fn the_card_never_takes_more_than_a_third() {
        let b = Bottom {
            input_rows: 1,
            card_rows: 20,
            queued_rows: 0,
        };
        let l = compute(area(80, 24), b, &Demand::default());
        assert_eq!(l.card.unwrap().height, 8);
    }

    #[test]
    fn a_short_terminal_keeps_footer_and_input_first() {
        let l = compute(area(80, 2), one(), &Demand::default());
        assert_eq!(l.footer, Rect::new(0, 1, 80, 1));
        assert_eq!(l.input, Rect::new(0, 0, 80, 1));
        assert_eq!(l.transcript.height, 0);
    }

    #[test]
    fn the_sidebar_takes_the_right_of_the_upper_area() {
        let d = Demand {
            sidebar: vec![("p/s".into(), 30)],
            bottom: vec![],
        };
        let l = compute(area(100, 30), one(), &d);
        assert_eq!(l.sidebar, vec![("p/s".into(), Rect::new(70, 0, 30, 27))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 27));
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
        assert_eq!(l.sidebar[0].1, Rect::new(70, 0, 30, 13));
        assert_eq!(l.sidebar[1].1, Rect::new(70, 13, 30, 14));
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
        assert_eq!(l.bottom, vec![("p/a".into(), Rect::new(0, 22, 100, 5))]);
        assert_eq!(l.transcript, Rect::new(0, 0, 100, 22));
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
        assert_eq!(l.bottom[0].1, Rect::new(0, 23, 70, 4));
        assert_eq!(l.transcript, Rect::new(0, 0, 70, 23));
    }
}
