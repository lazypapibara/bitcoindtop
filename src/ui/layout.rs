//! Size classes and the placement rules every screen shares.
//!
//! The window's width and height each fall into a class, and
//! together they decide what is drawn:
//!
//! - under 40 columns, only the "too small" screen;
//! - from 40 columns but under 12 rows, a summary strip of one or two lines, without panels or footer;
//! - otherwise the dashboard: the current screen's panels above the footer bar.
//!
//! Panels whose lines don't fill them centre those lines vertically; [`centre`] says where.
//!
//! Panels whose size varies share the room of a row, or of a column, by one rule: each
//! says what it [`Need`]s, and [`share`] gives each its least, then the spare room to those still
//! hiding content, by priority, until all of their content shows, then the rest to those with
//! graphs or lists that grow.

use ratatui::layout::Rect;

/// The fewest columns the dashboard and the strip need.
pub const MIN_WIDTH: u16 = 40;
/// The fewest rows the dashboard needs; fewer give the strip.
pub const MIN_HEIGHT: u16 = 12;

/// How wide the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Width {
    /// 40–79 columns: panels stack, two side by side where they fit.
    Compact,
    /// 80–99 columns.
    Narrow,
    /// 100–159 columns.
    Regular,
    /// 160 columns and more.
    Wide,
}

/// How tall the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Height {
    /// 1–11 rows: the summary strip.
    Strip,
    /// 12–23 rows: graphs give up rows first, then the panels that go first.
    Compact,
    /// 24–39 rows.
    Short,
    /// 40 rows and more.
    Tall,
}

/// The classes of a window `width` × `height`.
pub fn classes(width: u16, height: u16) -> (Width, Height) {
    let w = match width {
        0..80 => Width::Compact,
        80..100 => Width::Narrow,
        100..160 => Width::Regular,
        _ => Width::Wide,
    };
    let h = match height {
        0..12 => Height::Strip,
        12..24 => Height::Compact,
        24..40 => Height::Short,
        _ => Height::Tall,
    };
    (w, h)
}

/// What the window has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Under 40 columns: the current and the needed size, nothing else.
    TooSmall,
    /// Under 12 rows: one or two summary lines.
    Strip,
    /// The screens and the footer bar.
    Dashboard,
}

/// The mode for a window `width` × `height`.
pub fn mode(width: u16, height: u16) -> Mode {
    if width < MIN_WIDTH {
        Mode::TooSmall
    } else if height < MIN_HEIGHT {
        Mode::Strip
    } else {
        Mode::Dashboard
    }
}

/// `area` split into the body and the footer bar, its last row.
pub fn body_and_footer(area: Rect) -> (Rect, Rect) {
    let footer_height = area.height.min(1);
    let body = Rect { height: area.height - footer_height, ..area };
    let footer = Rect { y: area.y + body.height, height: footer_height, ..area };
    (body, footer)
}

/// How many blank rows go above `lines` lines in a space `rows` tall, so they are centred:
/// the spare rows are split above and below, an odd one going below, so content is never closer to
/// the bottom than to the top. Lines that don't fit get no padding.
pub fn centre(lines: usize, rows: usize) -> usize {
    rows.saturating_sub(lines) / 2
}

/// How many of `lines` count for centring: blank lines at the end don't.
pub fn counted_lines<T>(lines: &[T], is_blank: impl Fn(&T) -> bool) -> usize {
    lines.iter().rposition(|line| !is_blank(line)).map_or(0, |last| last + 1)
}

/// What a panel needs along one direction, a row's width or a column's height, borders included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need {
    /// The least it can be drawn in.
    pub least: u16,
    /// The size at which all of its content shows, without being cut, wrapped or left out; at
    /// least `least`.
    pub full: u16,
    /// Whether it has a graph or a list that uses room past `full`.
    pub grows: bool,
    /// Which goes first, the lowest number first: for the least room when not every panel gets
    /// it, and for the spare room up to `full`.
    pub priority: u8,
}

impl Need {
    /// A panel that needs `least` and shows everything at `full`.
    pub const fn new(least: u16, full: u16) -> Self {
        Self { least, full: if full > least { full } else { least }, grows: false, priority: 0 }
    }

    /// The same, with a graph or list that takes the room left.
    #[must_use]
    pub const fn growing(self) -> Self {
        Self { grows: true, ..self }
    }

    /// The same, at `priority`.
    #[must_use]
    pub const fn at(self, priority: u8) -> Self {
        Self { priority, ..self }
    }
}

/// `total` shared among panels side by side (or one above another), in the order given:
///
/// 1. each gets its least, by priority while they fit; one that doesn't gets 0 and is left out,
///    while one that needs nothing is always there;
/// 2. the spare room goes, by priority, to each panel until it reaches its full size;
/// 3. what is left goes in equal parts to the panels that grow, or to all of them when none do,
///    the odd units to the last ones, as the screens split equal columns.
///
/// The sizes add up to `total` unless every panel is left out.
pub fn share(total: u16, needs: &[Need]) -> Vec<u16> {
    let mut order: Vec<usize> = (0..needs.len()).collect();
    order.sort_by_key(|&i| needs.get(i).map_or(u8::MAX, |need| need.priority));
    let mut sizes = vec![0_u16; needs.len()];
    let mut shown = vec![false; needs.len()];
    let mut left = total;
    for &i in &order {
        let (Some(need), Some(size), Some(shown)) = (needs.get(i), sizes.get_mut(i), shown.get_mut(i)) else {
            continue;
        };
        if need.least <= left {
            *size = need.least;
            *shown = true;
            left -= need.least;
        }
    }
    for &i in order.iter().filter(|&&i| shown.get(i) == Some(&true)) {
        let (Some(need), Some(size)) = (needs.get(i), sizes.get_mut(i)) else { continue };
        let more = need.full.saturating_sub(*size).min(left);
        *size += more;
        left -= more;
    }
    let shown = |i: &usize| shown.get(*i) == Some(&true);
    let mut takers: Vec<usize> =
        (0..needs.len()).filter(shown).filter(|&i| needs.get(i).is_some_and(|need| need.grows)).collect();
    if takers.is_empty() {
        takers = (0..needs.len()).filter(shown).collect();
    }
    let count = u16::try_from(takers.len()).unwrap_or(u16::MAX);
    if let (Some(each), Some(odd)) = (left.checked_div(count), left.checked_rem(count)) {
        for (n, &i) in takers.iter().enumerate() {
            let extra = each + u16::from(u16::try_from(n).unwrap_or(u16::MAX) >= count - odd);
            if let Some(size) = sizes.get_mut(i) {
                *size += extra;
            }
        }
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every boundary of the classes.
    #[test]
    fn size_classes() {
        assert_eq!(classes(40, 12), (Width::Compact, Height::Compact));
        assert_eq!(classes(79, 23), (Width::Compact, Height::Compact));
        assert_eq!(classes(80, 24), (Width::Narrow, Height::Short));
        assert_eq!(classes(99, 39), (Width::Narrow, Height::Short));
        assert_eq!(classes(100, 40), (Width::Regular, Height::Tall));
        assert_eq!(classes(159, 11), (Width::Regular, Height::Strip));
        assert_eq!(classes(160, 48), (Width::Wide, Height::Tall));
        assert_eq!(classes(240, 67), (Width::Wide, Height::Tall));
    }

    /// The sizes of the small layouts.
    #[test]
    fn modes() {
        assert_eq!(mode(36, 10), Mode::TooSmall);
        assert_eq!(mode(39, 50), Mode::TooSmall);
        assert_eq!(mode(120, 4), Mode::Strip);
        assert_eq!(mode(50, 1), Mode::Strip);
        assert_eq!(mode(40, 12), Mode::Dashboard);
        assert_eq!(mode(80, 23), Mode::Dashboard);
        assert_eq!(mode(0, 0), Mode::TooSmall);
    }

    /// The footer is the last row; a window with no rows has neither.
    #[test]
    fn footer_row() {
        let (body, footer) = body_and_footer(Rect::new(0, 0, 80, 24));
        assert_eq!((body, footer), (Rect::new(0, 0, 80, 23), Rect::new(0, 23, 80, 1)));
        let (body, footer) = body_and_footer(Rect::new(0, 0, 80, 0));
        assert_eq!((body.height, footer.height), (0, 0));
    }

    /// Centring: an odd spare row goes below; a single spare row keeps the content at the top.
    #[test]
    fn centring() {
        assert_eq!(centre(3, 7), 2);
        assert_eq!(centre(3, 8), 2);
        assert_eq!(centre(3, 4), 0);
        assert_eq!(centre(5, 3), 0);
        let lines = ["a", "b", "", ""];
        assert_eq!(counted_lines(&lines, |line| line.is_empty()), 2);
        assert_eq!(counted_lines(&["", ""], |line: &&str| line.is_empty()), 0);
    }

    /// The sharing rule: least first, then the panels still hiding content by priority, then the
    /// growing ones; the sizes always add up.
    #[test]
    fn sharing() {
        let a = Need::new(10, 20);
        let b = Need::new(10, 30).at(1);
        let graph = Need::new(10, 10).growing().at(2);
        // Room for the least only.
        assert_eq!(share(30, &[a, b, graph]), [10, 10, 10]);
        // The spare room goes to the first by priority, then to the next.
        assert_eq!(share(45, &[a, b, graph]), [20, 15, 10]);
        assert_eq!(share(45, &[a.at(1), b.at(0), graph]), [10, 25, 10]);
        // Once all content shows, the graph takes the rest.
        assert_eq!(share(80, &[a, b, graph]), [20, 30, 30]);
        // Without a graph, the rest is shared, the odd columns going to the last ones.
        assert_eq!(share(55, &[a, b]), [22, 33]);
        assert_eq!(share(55, &[Need::new(10, 10), Need::new(10, 10), Need::new(10, 10)]), [18, 18, 19]);
        // Two graphs share it.
        assert_eq!(share(41, &[graph, a, graph.at(3)]), [10, 20, 11]);
        // Too little room: the last by priority is left out, and the others take its room.
        assert_eq!(share(25, &[a, b, graph]), [15, 10, 0]);
        assert_eq!(share(5, &[a, b]), [0, 0]);
        assert!(share(10, &[]).is_empty());
        // A panel that needs nothing is still there to take what is left.
        assert_eq!(share(60, &[Need::new(20, 20), Need::new(0, 0).growing().at(1)]), [20, 40]);
        // At any size the panels shown fill it.
        for total in 20..200 {
            let sizes = share(total, &[a, b, graph, Need::new(5, 40).at(4)]);
            assert_eq!(sizes.iter().sum::<u16>(), total, "{total}");
        }
    }
}
