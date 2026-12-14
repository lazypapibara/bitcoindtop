//! Where the overview's panels go: columns beside the star, bands above and below it, or the
//! star alone.

use ratatui::layout::Rect;

use super::{DROP, ORDER, Panel};

/// The width of a column of panels beside the star.
const COLUMN: u16 = 32;
/// The most columns of panels.
const MOST_COLUMNS: u16 = 3;
/// The height of a band of panels above or below the star.
const BAND: u16 = 9;
/// The most bands.
const MOST_BANDS: u16 = 4;
/// The columns each panel of a band needs at least.
const BAND_PANEL: u16 = 30;
/// The fewest columns the star keeps beside columns of panels.
const STAR_WIDTH: u16 = 56;
/// The fewest rows the star keeps between bands.
const STAR_HEIGHT: u16 = 22;

/// Where the panels go: columns beside the star, or bands above and below it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Placement {
    /// The star alone.
    #[default]
    Alone,
    /// A column on the left and one on the right; the right one twice as wide when `wide`.
    Columns {
        /// The left column, top to bottom.
        left: Vec<Panel>,
        /// The right column, top to bottom.
        right: Vec<Panel>,
        /// Whether the right column is two wide.
        wide: bool,
    },
    /// Bands top to bottom, `above` of them above the star.
    Bands {
        /// Each band's panels, left to right.
        bands: Vec<Vec<Panel>>,
        /// How many go above the star.
        above: usize,
    },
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

/// Where the panels go in a window `width` × `height`, with the panels `kept`.
fn place(width: u16, height: u16, kept: &[Panel]) -> Placement {
    let (w, h) = (i32::from(width), i32::from(height));
    let columns = (1..=MOST_COLUMNS)
        .take_while(|&n| w - i32::from(COLUMN * n) >= i32::from(STAR_WIDTH).max(2 * h))
        .last()
        .unwrap_or(0);
    let without = |panels: &[Panel], out: &[Panel]| -> Vec<Panel> {
        panels.iter().copied().filter(|p| !out.contains(p)).collect()
    };
    match columns {
        1 => return Placement::Columns { left: Vec::new(), right: kept.to_vec(), wide: false },
        2 => {
            let fixed: Vec<Panel> = kept.iter().copied().filter(|p| !p.grows()).collect();
            let half = fixed.len().div_ceil(2);
            let (mut left, mut right) =
                (fixed.get(..half).unwrap_or_default().to_vec(), fixed.get(half..).unwrap_or_default().to_vec());
            left.extend(kept.iter().filter(|&&p| p == Panel::Traffic));
            right.extend(kept.iter().filter(|&&p| p == Panel::Events));
            return Placement::Columns { left, right, wide: false };
        }
        3 => {
            let right: Vec<Panel> = kept.iter().copied().filter(|&p| p == Panel::Events).collect();
            return Placement::Columns { left: without(kept, &[Panel::Events]), right, wide: true };
        }
        _ => {}
    }
    let bands = (1..=MOST_BANDS)
        .take_while(|&n| {
            h - i32::from(BAND * n) >= i32::from(STAR_HEIGHT).max(w / 2 - 10)
                && usize::from(n - 1) * usize::from(per_band(width)) < ORDER.len()
        })
        .last()
        .map_or(0, usize::from);
    if bands == 0 || kept.is_empty() {
        return Placement::Alone;
    }
    // The order split as evenly as it goes over the bands, top to bottom.
    let (base, extra) = (kept.len() / bands, kept.len() % bands);
    let mut rest = kept;
    let mut split = Vec::new();
    for i in 0..bands {
        let (band, after) = rest.split_at((base + usize::from(i < extra)).min(rest.len()));
        split.push(band.to_vec());
        rest = after;
    }
    Placement::Bands { bands: split, above: bands / 2 }
}

/// How many panels a band of `width` columns holds.
fn per_band(width: u16) -> u16 {
    (width / BAND_PANEL).max(1)
}

/// Whether `placement` fits a window `width` × `height`: every column's panels have their rows,
/// every band its columns.
fn fits(placement: &Placement, width: u16, height: u16) -> bool {
    let rows = |panels: &[Panel]| panels.iter().map(|p| p.least()).sum::<u16>() <= height;
    match placement {
        Placement::Alone => true,
        Placement::Columns { left, right, .. } => rows(left) && rows(right),
        Placement::Bands { bands, .. } => bands.iter().all(|b| b.len() <= usize::from(per_band(width))),
    }
}

/// The overview's areas in `area`.
pub(super) fn areas(area: Rect) -> Areas {
    let (width, height) = (area.width, area.height);
    let mut kept = ORDER.to_vec();
    let mut placement = place(width, height, &kept);
    for panel in DROP {
        if fits(&placement, width, height) {
            break;
        }
        kept.retain(|&p| p != panel);
        placement = place(width, height, &kept);
    }
    match placement {
        Placement::Alone => {
            let status = Rect { height: area.height.min(1), ..area };
            let star = Rect { y: area.y + status.height, height: area.height - status.height, ..area };
            Areas { star, status: Some(status), panels: Vec::new() }
        }
        Placement::Columns { left, right, wide } => {
            let left_width = if left.is_empty() { 0 } else { COLUMN };
            let right_width = if right.is_empty() {
                0
            } else if wide {
                2 * COLUMN
            } else {
                COLUMN
            };
            let star_width = width.saturating_sub(left_width + right_width);
            let mut panels = column(&left, Rect { width: left_width, ..area });
            panels.extend(column(&right, Rect { x: area.x + left_width + star_width, width: right_width, ..area }));
            Areas { star: Rect { x: area.x + left_width, width: star_width, ..area }, status: None, panels }
        }
        Placement::Bands { bands, above } => {
            let bands: Vec<Vec<Panel>> = bands.into_iter().filter(|b| !b.is_empty()).collect();
            let above = above.min(bands.len());
            let count = u16::try_from(bands.len()).unwrap_or(u16::MAX);
            let mut star_height = height.saturating_sub(BAND.saturating_mul(count));
            let mut heights = vec![BAND; bands.len()];
            // The star needs only the rows its width can use; the last band, with Recent events,
            // takes the rest.
            let need = STAR_HEIGHT.max((width / 2).saturating_sub(10).saturating_add(width % 2) + 4);
            if star_height > need
                && let Some(last) = heights.last_mut()
            {
                *last += star_height - need;
                star_height = need;
            }
            let mut y = area.y;
            let mut star = Rect { y, height: star_height, ..area };
            let mut panels = Vec::new();
            for (i, (band, rows)) in bands.iter().zip(heights).enumerate() {
                if i == above {
                    star.y = y;
                    y += star_height;
                }
                panels.extend(band_row(band, Rect { y, height: rows, ..area }));
                y += rows;
            }
            if above >= bands.len() {
                star.y = y;
            }
            Areas { star, status: None, panels }
        }
    }
}

/// The panels of a column in `area`, top to bottom; the one that grows takes the spare rows, or
/// the last when none does.
fn column(panels: &[Panel], area: Rect) -> Vec<(Panel, Rect)> {
    let spare = area.height.saturating_sub(panels.iter().map(|p| p.least()).sum());
    let stretched = panels.iter().position(|&p| p == Panel::Events).or_else(|| panels.iter().position(|p| p.grows()));
    let stretched = stretched.or(panels.len().checked_sub(1));
    let mut y = area.y;
    panels
        .iter()
        .enumerate()
        .map(|(i, &panel)| {
            let rows = panel.least() + if Some(i) == stretched { spare } else { 0 };
            let rect = Rect { y, height: rows.min(area.bottom().saturating_sub(y)), ..area };
            y = y.saturating_add(rows);
            (panel, rect)
        })
        .collect()
}

/// The panels of a band in `area`, left to right, sharing its columns; the last takes what is
/// left.
fn band_row(panels: &[Panel], area: Rect) -> Vec<(Panel, Rect)> {
    let count = u16::try_from(panels.len()).unwrap_or(u16::MAX).max(1);
    let each = area.width / count;
    panels
        .iter()
        .enumerate()
        .map(|(i, &panel)| {
            let i = u16::try_from(i).unwrap_or(0);
            let x = area.x + i * each;
            let width = if i + 1 == count { area.right().saturating_sub(x) } else { each };
            (panel, Rect { x, width, ..area })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The panels and their areas in a terminal `width` × `height`, the footer's row left out.
    fn at(width: u16, height: u16) -> Areas {
        areas(Rect::new(0, 0, width, height - 1))
    }

    /// The panels placed, in the order they are listed.
    fn panels(areas: &Areas) -> Vec<Panel> {
        areas.panels.iter().map(|&(panel, _)| panel).collect()
    }

    /// The rule at the sizes it was set by.
    #[test]
    fn layout_rule() {
        use Panel::{Core, Events, Mempool, Network, Networks, System, Traffic};
        // One column on the right.
        let a = at(120, 40);
        assert_eq!(panels(&a), [System, Core, Network, Traffic, Events]);
        assert_eq!(a.star, Rect::new(0, 0, 88, 39));
        // A column on each side, Traffic at the bottom left and Recent events at the bottom right.
        assert_eq!(panels(&at(160, 48)), [System, Core, Mempool, Traffic, Networks, Network, Events]);
        // Three columns: all but Recent events on the left, Recent events twice as wide.
        let a = at(240, 67);
        assert_eq!(panels(&a), [System, Core, Mempool, Networks, Network, Traffic, Events]);
        assert_eq!(a.panels.last().map(|&(_, r)| r), Some(Rect::new(176, 0, 64, 66)));
        // Bands: three panels above, three below.
        let a = at(100, 60);
        assert_eq!(panels(&a), [System, Core, Mempool, Network, Traffic, Events]);
        assert_eq!(a.star, Rect::new(0, 9, 100, 50 - 9));
        // Tall and narrow: four bands, two above; the star keeps the rows its width uses, and
        // Recent events takes the rest.
        let a = at(60, 90);
        assert_eq!(panels(&a), [System, Core, Mempool, Networks, Network, Traffic, Events]);
        assert_eq!(a.star, Rect::new(0, 18, 60, 24));
        assert_eq!(a.panels.last().map(|&(_, r)| r), Some(Rect::new(0, 51, 60, 38)));
        // The star alone below the status line.
        let a = at(80, 24);
        assert!(a.panels.is_empty());
        assert_eq!((a.status, a.star), (Some(Rect::new(0, 0, 80, 1)), Rect::new(0, 1, 80, 22)));
    }

    /// Panels that don't fit leave in their order: here a column too short for more than two.
    #[test]
    fn panels_leave_in_order() {
        assert_eq!(panels(&at(160, 23)), [Panel::System, Panel::Core, Panel::Events]);
    }
}
