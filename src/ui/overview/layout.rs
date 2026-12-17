//! Where the overview's panels go: columns beside the star, bands above and below it, a column and
//! a band, or the star alone.

use std::cmp::Reverse;
use std::iter;

use ratatui::layout::Rect;

use super::{DROP, ORDER, Panel};
use crate::ui::layout::{Need, share};

/// The width of a column of panels beside the star.
const COLUMN: u16 = 32;
/// The most columns of panels.
const MOST_COLUMNS: u16 = 3;
/// The height of a band of panels above or below the star.
const BAND: u16 = 9;
/// The height of the band beside a column of panels, and of Traffic at the bottom of that column, so
/// that their borders line up.
const LOW_BAND: u16 = 8;
/// The most bands: a window too narrow for two panels side by side has one in each.
const MOST_BANDS: u16 = 7;
/// The columns each panel of a band needs at least.
const BAND_PANEL: u16 = 30;
/// The fewest columns the star keeps beside columns of panels: its centre, and on either side a
/// label and some room for the dots.
const STAR_WIDTH: u16 = 56;
/// The columns from which the star has room for most labels, so that more columns of panels may
/// go beside it.
const STAR_AT_EASE: u16 = 88;
/// The fewest rows the star keeps between bands.
const STAR_HEIGHT: u16 = 22;
/// The rows a graph grows to before the spare ones go to the next.
const GRAPH: u16 = 14;
/// The rows that show all of the initial block download's progress.
const DOWNLOAD: u16 = 8;

/// A way to arrange panels around the star.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// This many bands, half of them, rounded down, above the star.
    Bands(u16),
    /// This many columns: one on the left; one on each side; or the right one twice as wide.
    Columns(u16),
    /// A column on the left, and a band below the star, as tall as Traffic beside it.
    ColumnAndBand,
}

/// The overview's areas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Areas {
    /// The star.
    pub(super) star: Rect,
    /// The status line, when the star is alone.
    pub(super) status: Option<Rect>,
    /// Each panel's area.
    pub(super) panels: Vec<(Panel, Rect)>,
}

impl Shape {
    /// Every shape.
    fn all() -> impl Iterator<Item = Self> {
        (1..=MOST_BANDS)
            .map(Self::Bands)
            .chain((1..=MOST_COLUMNS).map(Self::Columns))
            .chain(iter::once(Self::ColumnAndBand))
    }

    /// Its columns and its bands.
    fn counts(self) -> (u16, u16) {
        match self {
            Self::Bands(bands) => (0, bands),
            Self::Columns(columns) => (columns, 0),
            Self::ColumnAndBand => (1, 1),
        }
    }

    /// `kept` in this shape: the left column's panels in a window `height` rows tall, top to bottom,
    /// and the others in their order, for the right column or the bands.
    fn split(self, kept: &[Panel], height: u16) -> (Vec<Panel>, Vec<Panel>) {
        match self {
            Self::Bands(_) => (Vec::new(), kept.to_vec()),
            Self::Columns(1) => (kept.to_vec(), Vec::new()),
            Self::Columns(_) => fill_left(kept, height, Panel::Traffic.least()),
            Self::ColumnAndBand => fill_left(kept, height, LOW_BAND),
        }
    }

    /// Whether a window `width` × `height` has room for `kept` in this shape, and for the star.
    fn fits(self, kept: &[Panel], width: u16, height: u16) -> bool {
        let (columns, bands) = self.counts();
        let band = if self == Self::ColumnAndBand { LOW_BAND } else { BAND };
        let beside = width.saturating_sub(COLUMN * columns);
        if (columns > 0 && beside < STAR_WIDTH) || (bands > 0 && height < STAR_HEIGHT + band * bands) {
            return false;
        }
        let (left, rest) = self.split(kept, height);
        let rest_fits = match self {
            Self::Bands(_) => rest.len() <= usize::from(bands * (width / BAND_PANEL)),
            Self::Columns(1 | 2) => least(&rest) <= height,
            Self::Columns(_) => wide_rows(&rest).map(tallest).sum::<u16>() <= height,
            // Mempool takes the column's spare rows, so Traffic stays as tall as the band. A band with
            // room for one panel would come and go as the window grows taller.
            Self::ColumnAndBand => {
                let most = usize::from(beside / BAND_PANEL);
                left.contains(&Panel::Mempool) && most > 1 && rest.len() <= most
            }
        };
        least(&left) <= height && rest_fits
    }

    /// The rows `panel` needs in a column of this shape; `syncing` during the initial block
    /// download, whose progress takes Mempool's place. The spare rows go first to that progress,
    /// until all of it shows; then to Recent events; in a column without it, to the graphs, Traffic's
    /// first, unless it keeps to the rows of the band beside it.
    fn need(self, panel: Panel, syncing: bool) -> Need {
        let least = panel.least();
        let beside_band = self == Self::ColumnAndBand;
        match panel {
            Panel::Events => Need::new(least, u16::MAX).at(1),
            Panel::Traffic if beside_band => Need::new(LOW_BAND, LOW_BAND),
            Panel::Traffic => Need::new(least, GRAPH).growing().at(2),
            // Without a graph, it grows only to keep Traffic in line with the band.
            Panel::Mempool if syncing => Need { grows: beside_band, ..Need::new(least, DOWNLOAD) },
            Panel::Mempool => Need::new(least, GRAPH).growing().at(3),
            _ => Need::new(least, least),
        }
    }
}

/// The `count` panels that leave last, in the order they are placed.
fn kept(count: usize) -> Vec<Panel> {
    ORDER.into_iter().filter(|panel| DROP.iter().rev().take(count).any(|kept| kept == panel)).collect()
}

/// The rows `panels` need on top of each other.
fn least(panels: &[Panel]) -> u16 {
    panels.iter().map(|panel| panel.least()).sum()
}

/// The rows `panels` need side by side.
fn tallest(panels: &[Panel]) -> u16 {
    panels.iter().map(|panel| panel.least()).max().unwrap_or(0)
}

/// `kept` in a left column `height` rows tall, Traffic in `traffic` rows at its bottom, and what
/// comes after the first panel that doesn't fit; Recent events always goes there.
fn fill_left(kept: &[Panel], height: u16, traffic: u16) -> (Vec<Panel>, Vec<Panel>) {
    let has_traffic = kept.contains(&Panel::Traffic);
    let mut room = height.saturating_sub(if has_traffic { traffic } else { 0 });
    let (mut left, mut rest) = (Vec::new(), Vec::new());
    for &panel in kept.iter().filter(|panel| !matches!(panel, Panel::Traffic | Panel::Events)) {
        if rest.is_empty() && panel.least() <= room {
            room -= panel.least();
            left.push(panel);
        } else {
            rest.push(panel);
        }
    }
    left.extend(has_traffic.then_some(Panel::Traffic));
    rest.extend(kept.iter().filter(|&&panel| panel == Panel::Events));
    (left, rest)
}

/// The rows of the double right column: its panels two by two, Recent events alone at the bottom.
fn wide_rows(panels: &[Panel]) -> impl Iterator<Item = &[Panel]> {
    let fixed = panels.iter().position(|&panel| panel == Panel::Events).unwrap_or(panels.len());
    let (fixed, events) = panels.split_at(fixed);
    fixed.chunks(2).chain(events.chunks(1))
}

/// The most panels a window `width` × `height` has room for, and the shape that holds them, if any
/// does: a larger window never has fewer. Among the shapes that hold as many, columns come before
/// bands; then a star at ease; then fewer bands; then more columns.
fn place(width: u16, height: u16) -> Option<(Shape, Vec<Panel>)> {
    (1..=ORDER.len()).rev().find_map(|count| {
        let kept = kept(count);
        let shapes = Shape::all().filter(|shape| shape.fits(&kept, width, height));
        let shape = shapes.max_by_key(|shape| {
            let (columns, bands) = shape.counts();
            let at_ease = width.saturating_sub(COLUMN * columns) >= STAR_AT_EASE;
            (columns > 0, at_ease, Reverse(bands), columns)
        })?;
        Some((shape, kept))
    })
}

/// The overview's areas in `area`; `syncing` during the initial block download.
pub(super) fn areas(area: Rect, syncing: bool) -> Areas {
    let Some((shape, kept)) = place(area.width, area.height) else {
        let status = Rect { height: area.height.min(1), ..area };
        let star = Rect { y: area.y + status.height, height: area.height - status.height, ..area };
        return Areas { star, status: Some(status), panels: Vec::new() };
    };
    let (left, rest) = shape.split(&kept, area.height);
    let mut star = area;
    let mut panels = Vec::new();
    if !left.is_empty() {
        panels.extend(column(&left, Rect { width: COLUMN, ..area }, |panel| shape.need(panel, syncing)));
        star.x += COLUMN;
        star.width -= COLUMN;
    }
    match shape {
        Shape::Bands(count) => star = bands(&rest, count, area, &mut panels),
        Shape::Columns(1) => {}
        Shape::Columns(count) => {
            let width = COLUMN * (count - 1);
            star.width -= width;
            let right = Rect { x: star.right(), width, ..area };
            if count == 2 {
                panels.extend(column(&rest, right, |panel| shape.need(panel, syncing)));
            } else {
                panels.extend(wide_column(&rest, right));
            }
        }
        Shape::ColumnAndBand => {
            star.height -= LOW_BAND;
            panels.extend(band(&rest, Rect { y: star.bottom(), height: LOW_BAND, ..star }));
        }
    }
    Areas { star, status: None, panels }
}

/// Adds `kept` to `panels` in `count` bands of `area`, as evenly as they go, and returns the
/// star's area between them.
fn bands(kept: &[Panel], count: u16, area: Rect, panels: &mut Vec<(Panel, Rect)>) -> Rect {
    let mut rest = kept;
    let split: Vec<&[Panel]> = (0..count)
        .map(|i| {
            let (these, after) = rest.split_at(rest.len().div_ceil(usize::from(count - i)));
            rest = after;
            these
        })
        .collect();
    // The last band, where Recent events is, takes the rows beyond those the star's width can use.
    let most = STAR_HEIGHT.max(area.width / 2);
    let mut star = Rect { height: (area.height - BAND * count).min(most), ..area };
    let mut y = area.y;
    for (i, these) in (0..count).zip(split) {
        if i == count / 2 {
            star.y = y;
            y = star.bottom();
        }
        let height = if i + 1 == count { area.bottom() - y } else { BAND };
        panels.extend(band(these, Rect { y, height, ..area }));
        y += height;
    }
    star
}

/// The panels of a column in `area`, top to bottom, in the rows each one's `need` gives it.
fn column(panels: &[Panel], area: Rect, need: impl Fn(Panel) -> Need) -> Vec<(Panel, Rect)> {
    let needs: Vec<Need> = panels.iter().map(|&panel| need(panel)).collect();
    let mut y = area.y;
    let place = |(&panel, height)| {
        let rect = Rect { y, height, ..area };
        y += height;
        (panel, rect)
    };
    panels.iter().zip(share(area.height, &needs)).map(place).collect()
}

/// The panels of the double right column in `area`: Recent events takes the spare rows.
fn wide_column(panels: &[Panel], area: Rect) -> Vec<(Panel, Rect)> {
    let mut y = area.y;
    wide_rows(panels)
        .flat_map(|row| {
            let height = if row.contains(&Panel::Events) { area.bottom() - y } else { tallest(row) };
            let placed = band(row, Rect { y, height, ..area });
            y += height;
            placed
        })
        .collect()
}

/// `panels` side by side in `area`, sharing its columns; the spare ones go to the last panels.
fn band(panels: &[Panel], area: Rect) -> Vec<(Panel, Rect)> {
    let mut rest = area;
    let place = |(&panel, left)| {
        let width = rest.width / left;
        let rect = Rect { width, ..rest };
        rest = Rect { x: rect.right(), width: rest.width - width, ..rest };
        (panel, rect)
    };
    let count = u16::try_from(panels.len()).unwrap_or(u16::MAX);
    panels.iter().zip((1..=count).rev()).map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The panels and their areas in a terminal `width` × `height`, the footer's row left out.
    fn at(width: u16, height: u16) -> Areas {
        areas(Rect::new(0, 0, width, height - 1), false)
    }

    /// The panels placed, in the order they are listed.
    fn panels(areas: &Areas) -> Vec<Panel> {
        areas.panels.iter().map(|&(panel, _)| panel).collect()
    }

    /// The panels placed, by their number in the order they are placed.
    fn numbers(areas: &Areas) -> Vec<usize> {
        let mut numbers: Vec<usize> =
            panels(areas).iter().map(|panel| ORDER.iter().position(|p| p == panel).unwrap()).collect();
        numbers.sort_unstable();
        numbers
    }

    /// The area of `panel`.
    fn rect(areas: &Areas, panel: Panel) -> Rect {
        areas.panels.iter().find(|&&(p, _)| p == panel).unwrap().1
    }

    /// Each shape, at sizes it is taken at.
    #[test]
    fn shapes() {
        use Panel::{Core, Events, Mempool, Network, Networks, System, Traffic};
        // The star alone below the status line.
        for (width, height) in [(80, 24), (87, 30)] {
            let a = at(width, height);
            assert!(a.panels.is_empty());
            assert_eq!((a.status, a.star), (Some(Rect::new(0, 0, width, 1)), Rect::new(0, 1, width, height - 2)));
        }
        // Bands, from the first height that leaves the star its rows.
        assert!(at(80, 31).panels.is_empty());
        let a = at(80, 32);
        assert_eq!((panels(&a), a.star), (vec![Core, Events], Rect::new(0, 0, 80, 22)));
        // One column, on the left, from the first width that leaves the star its room.
        assert_eq!(at(88, 30).star, Rect::new(32, 0, 56, 29));
        let a = at(100, 30);
        assert_eq!(panels(&a), [System, Core, Network, Events]);
        assert_eq!(a.star, Rect::new(32, 0, 68, 29));
        let a = at(100, 60);
        assert_eq!(panels(&a), ORDER);
        assert_eq!((a.star, rect(&a, Events)), (Rect::new(32, 0, 68, 59), Rect::new(0, 45, 32, 14)));
        // A column and a band below the star.
        let a = at(120, 40);
        assert_eq!(panels(&a), [System, Core, Mempool, Networks, Traffic, Network, Events]);
        assert_eq!(a.star, Rect::new(32, 0, 88, 31));
        assert_eq!((rect(&a, Network), rect(&a, Events)), (Rect::new(32, 31, 44, 8), Rect::new(76, 31, 44, 8)));
        assert_eq!(rect(&a, Traffic), Rect::new(0, 31, 32, 8));
        // Its spare rows go to Mempool, so Traffic and the band keep their borders in line.
        let a = at(96, 37);
        assert_eq!(panels(&a), [System, Core, Mempool, Traffic, Network, Events]);
        assert_eq!(
            (rect(&a, Mempool).height, rect(&a, Traffic), rect(&a, Network)),
            (12, Rect::new(0, 28, 32, 8), Rect::new(32, 28, 32, 8))
        );
        // The band comes from the first width with room for two panels in it.
        assert_eq!(panels(&at(91, 40)), [System, Core, Network, Traffic, Events]);
        assert_eq!(panels(&at(92, 40)), [System, Core, Mempool, Networks, Traffic, Network, Events]);
        // It holds a third panel from the first width that leaves each its columns; below it, a column
        // on each side shows as many.
        assert_eq!(at(121, 32).star, Rect::new(32, 0, 57, 31));
        let a = at(122, 32);
        assert_eq!(panels(&a), [System, Core, Mempool, Traffic, Networks, Network, Events]);
        assert_eq!(rect(&a, Networks), Rect::new(32, 23, 30, 8));
        // A column on each side.
        let a = at(132, 24);
        assert_eq!(panels(&a), [System, Core, Traffic, Mempool, Network, Events]);
        assert_eq!(a.star, Rect::new(32, 0, 68, 23));
        let a = at(160, 48);
        assert_eq!(panels(&a), ORDER);
        assert_eq!((a.star, rect(&a, Events)), (Rect::new(32, 0, 96, 47), Rect::new(128, 0, 32, 47)));
        // Panels fill the left column in order: here Mempool would fit but comes after Bitcoin Core.
        assert_eq!(panels(&at(160, 22)), [System, Traffic, Core, Mempool, Networks, Network, Events]);
        // With as many panels, a star at ease and then more columns.
        assert_eq!(at(140, 40).star, Rect::new(32, 0, 108, 31));
        assert_eq!([151, 152, 183, 184].map(|width| at(width, 50).star.width), [119, 88, 119, 88]);
        // The right column twice as wide, with two panels side by side in a low window.
        let a = at(160, 23);
        assert_eq!(panels(&a), [System, Core, Traffic, Mempool, Networks, Network, Events]);
        assert_eq!((rect(&a, Mempool), rect(&a, Networks)), (Rect::new(96, 0, 32, 8), Rect::new(128, 0, 32, 8)));
        assert_eq!((rect(&a, Network), rect(&a, Events)), (Rect::new(96, 8, 64, 8), Rect::new(96, 16, 64, 6)));
        for height in [47, 53, 80] {
            let a = at(188, height);
            assert_eq!(panels(&a), ORDER);
            assert_eq!(
                (a.star, rect(&a, Events)),
                (Rect::new(32, 0, 92, height - 1), Rect::new(124, 0, 64, height - 1))
            );
        }
        // Bands, half above and half below; Recent events, in the last, takes the spare rows.
        let a = at(60, 50);
        assert_eq!(panels(&a), [System, Core, Mempool, Network, Traffic, Events]);
        assert_eq!(a.star, Rect::new(0, 9, 60, 22));
        let a = at(60, 90);
        assert_eq!(panels(&a), ORDER);
        assert_eq!((a.star, rect(&a, Events)), (Rect::new(0, 18, 60, 30), Rect::new(0, 57, 60, 32)));
        // Too narrow for two panels side by side, the window has a band for each.
        assert_eq!(panels(&at(50, 90)), ORDER);
    }

    /// The spare rows of a column without Recent events: Traffic's graph first, then Mempool's, and
    /// the rest shared.
    #[test]
    fn graphs_take_the_spare_rows() {
        let rows = |height| {
            let a = at(188, height);
            (rect(&a, Panel::Mempool).height, rect(&a, Panel::Traffic).height)
        };
        assert_eq!([rows(46), rows(53), rows(54), rows(61), rows(64)], [(7, 6), (7, 13), (7, 14), (14, 14), (15, 16)]);
        // The download's progress, in Mempool's place, has no graph: once all of it shows, Traffic
        // takes them, but for those that keep it as tall as the band beside it.
        let download = |width: u16, height: u16, other| {
            let a = areas(Rect::new(0, 0, width, height - 1), true);
            (rect(&a, Panel::Mempool).height, rect(&a, other).height)
        };
        let traffic = |width, height| download(width, height, Panel::Traffic);
        assert_eq!([traffic(188, 47), traffic(188, 64), traffic(96, 37)], [(8, 6), (8, 23), (12, 8)]);
        // It comes before Recent events too.
        assert_eq!(download(100, 51, Panel::Events), (8, 4));
    }

    /// At every size: a wider or taller window shows every panel a smaller one does, which are
    /// the last to leave; every panel has its rows and the star its room; nothing overlaps.
    #[test]
    fn every_size() {
        let (widths, heights) = (0..=260_u16, 0..=120_u16);
        let placed = |width, height| areas(Rect::new(3, 1, width, height), false);
        for width in widths {
            for height in heights.clone() {
                let a = placed(width, height);
                let shown = numbers(&a);
                let last: Vec<usize> =
                    kept(shown.len()).iter().map(|panel| ORDER.iter().position(|p| p == panel).unwrap()).collect();
                assert_eq!(shown, last, "{width}x{height}");
                for larger in [placed(width + 1, height), placed(width, height + 1)] {
                    let larger = numbers(&larger);
                    assert!(shown.iter().all(|panel| larger.contains(panel)), "{width}x{height}: {shown:?} {larger:?}");
                }
                assert_eq!(a.status.is_some(), a.panels.is_empty(), "{width}x{height}");
                // The initial download changes only the rows within a column.
                let syncing = areas(Rect::new(3, 1, width, height), true);
                assert_eq!((syncing.star, panels(&syncing)), (a.star, panels(&a)), "{width}x{height}");
                for &(panel, r) in a.panels.iter().chain(&syncing.panels) {
                    assert!(r.height >= panel.least() && r.width >= BAND_PANEL, "{width}x{height}: {panel:?} {r:?}");
                    if r.top() < a.star.bottom() && r.bottom() > a.star.top() {
                        assert!(a.star.width >= STAR_WIDTH, "{width}x{height}: {:?}", a.star);
                    } else {
                        assert!(a.star.height >= STAR_HEIGHT, "{width}x{height}: {:?}", a.star);
                    }
                }
                for a in [&a, &syncing] {
                    // Panels right next to each other at the window's bottom start on the same row.
                    let bottom = |r: &Rect| r.bottom() == height + 1;
                    for (_, r) in a.panels.iter().filter(|(_, r)| bottom(r)) {
                        let beside = a.panels.iter().find(|(_, other)| bottom(other) && other.x == r.right());
                        assert!(beside.is_none_or(|(_, other)| other.y == r.y), "{width}x{height}: {r:?} {beside:?}");
                    }
                    // Together the areas cover the window once.
                    let all: Vec<Rect> = a.panels.iter().map(|&(_, r)| r).chain(a.status).chain([a.star]).collect();
                    let whole = Rect::new(3, 1, width, height);
                    assert!(all.iter().all(|&r| whole.intersection(r) == r), "{width}x{height}: {all:?}");
                    assert_eq!(all.iter().map(|r| r.area()).sum::<u32>(), whole.area(), "{width}x{height}: {all:?}");
                    for (i, r) in all.iter().enumerate() {
                        let apart = all[i + 1..].iter().all(|other| r.intersection(*other).is_empty());
                        assert!(apart, "{width}x{height}: {all:?}");
                    }
                }
            }
        }
    }

    /// Resizing seldom changes the kind of shape, however many bands it has: twice at most while the
    /// window grows taller, six times while it grows wider.
    #[test]
    fn shapes_are_steady() {
        let kind = |width, height| place(width, height).map(|(shape, _)| (shape.counts().0, shape.counts().1 > 0));
        let changes = |kinds: Vec<_>| kinds.windows(2).filter(|pair| pair.first() != pair.last()).count();
        for width in 40..=260 {
            assert!(changes((10..=120).map(|height| kind(width, height)).collect()) <= 2, "{width} wide");
        }
        for height in 10..=120 {
            assert!(changes((40..=260).map(|width| kind(width, height)).collect()) <= 6, "{height} tall");
        }
    }
}
