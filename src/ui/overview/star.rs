//! The overview's star of peers: the node in a small panel at the centre, each peer a dot around
//! it with a line to it, as many labels as fit, and a legend in a free corner.
//!
//! - The star fills its area rather than a circle: at each angle a dot may go as far as the
//!   area's edge, keeping room at the sides for labels. A dot keeps its place round the star while
//!   the peer stays; the place is a share of the area, so the corners, which have more room, take
//!   more dots. The shape depends on the area's size alone, so that the centre panel, whose width
//!   changes with its text, doesn't turn the dots. A dot's distance follows the last ping, fastest
//!   nearest; one that would land on another goes nearer or farther on its own ray, and turns only
//!   when that is full.
//! - The area's first and last rows stay blank but for the legend: no dot, line or label goes there.
//! - Dots take the connection type's colour, the same however long the peer has been connected. A
//!   peer gone in the last minute is a hollow dot without a line.
//! - Lines are orange to the peer of the latest block, cyan to peers that sent new transactions
//!   since the last reading, faint otherwise, and stop at the centre panel and short of the dot.
//!   Where lines share a cell, it shows only the strongest one's dots, as a cell has one colour.
//! - Labels go by importance: the latest block's peer, outbound full relay, block relay, manual,
//!   inbound, the rest, the oldest connection first. Every connected peer first gets its id, beside
//!   its dot where that fits, the side away from the centre first, else above or below it. Then, by
//!   the same order, the ids on that first side get the ping after them, on the same row, so that
//!   it is plain whose it is; and then, for outbound peers, the client, network and transport on
//!   the row below. On the left of a dot all this is mirrored: the id is still next to the dot, with
//!   the ping before it, and both rows end there. Disconnected peers keep their id where room is
//!   left beside them.
//! - A label never covers a dot, the centre, the legend, another label or its own line, and keeps two
//!   blank cells from another label on its row. It may cover other peers' lines, but with more
//!   than the id only a few cells of them, so that the lines can still be followed. No other label
//!   touches its second row, which would then read as that one's.
//! - The legend has the bottom left corner kept for it when it takes little of the area: the star's
//!   edge then goes round it, so no dot or line reaches it. Otherwise it takes the first corner with
//!   no dot and no line in it: bottom left, bottom right, top left, top right; with none free it is
//!   left out.
//!
//! Positions are worked out in units where a cell is one wide and two tall, so circles stay round.

use std::collections::{BTreeMap, HashMap};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::symbols::border;
use ratatui::widgets::Block;

use super::super::common::{Ctx, fg};
use super::super::theme::{Shade, Shades};
use super::super::widgets::Symbols;
use crate::format;
use crate::model::peers;
use crate::model::star::{Kind, Point};
use crate::rpc::types::PeerInfo;

/// Seconds the centre panel's border stays lit after a new block.
const NEW_BLOCK_LIT: u64 = 10;

/// The centre panel's height: three lines in a border.
const CENTRE_HEIGHT: i32 = 5;
/// The braille dot of each sub-cell, by column then row.
const BRAILLE: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
/// A braille cell with the middle two rows set: the legend's sample of a line.
const LINE_SAMPLE: u8 = 0x02 | 0x10 | 0x04 | 0x20;
/// How many rays either side of its own a dot tries when that one is taken all along.
const TURNS: i32 = 8;
/// How far from the centre the nearest dots are with a centre panel of the usual width.
const USUAL_NEAR: f64 = 11.0;
/// The most cells of other peers' lines a label may cover beyond the ones its id covers.
const MOST_COVERED: usize = 4;
/// How many even angles the star's area is measured at, to turn a share of it into an angle.
const SHARES: u32 = 2048;
/// The largest share of the star's area the legend may take to have its corner kept.
const LEGEND_COST: f64 = 0.1;

/// What a line says about its peer, in the order they cover each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Activity {
    /// Nothing new.
    Idle = 1,
    /// New transactions since the last reading.
    Tx = 2,
    /// The latest block.
    Block = 3,
}

/// The star area's cells and what holds them.
#[derive(Debug)]
struct Grid {
    /// Its width in cells.
    width: i32,
    /// Its height in cells.
    height: i32,
    /// Cells no label may take: the centre panel, the legend and the dots.
    blocked: Vec<bool>,
    /// The dots.
    dots: Vec<bool>,
    /// The braille dots of the lines.
    bits: Vec<u8>,
    /// The strongest line through each cell.
    activity: Vec<Option<Activity>>,
    /// Whose label each cell holds.
    labels: Vec<Option<u64>>,
}

impl Grid {
    /// An empty grid `width` × `height`.
    fn new(width: u16, height: u16) -> Self {
        let cells = usize::from(width) * usize::from(height);
        Self {
            width: i32::from(width),
            height: i32::from(height),
            blocked: vec![false; cells],
            dots: vec![false; cells],
            bits: vec![0; cells],
            activity: vec![None; cells],
            labels: vec![None; cells],
        }
    }

    /// The index of cell (`x`, `y`), if inside.
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        usize::try_from(y * self.width + x).ok()
    }

    /// Whether (`x`, `y`) is inside.
    fn inside(&self, x: i32, y: i32) -> bool {
        self.index(x, y).is_some()
    }

    /// Whether a dot or a label may take row `y`: any but the first and the last.
    fn open_row(&self, y: i32) -> bool {
        y > 0 && y < self.height - 1
    }

    /// Whether (`x`, `y`) is blocked.
    fn is_blocked(&self, x: i32, y: i32) -> bool {
        self.index(x, y).and_then(|i| self.blocked.get(i)).copied().unwrap_or(false)
    }

    /// Whether (`x`, `y`) holds a dot.
    fn is_dot(&self, x: i32, y: i32) -> bool {
        self.index(x, y).and_then(|i| self.dots.get(i)).copied().unwrap_or(false)
    }

    /// Whether a line goes through (`x`, `y`).
    fn has_line(&self, x: i32, y: i32) -> bool {
        self.index(x, y).and_then(|i| self.activity.get(i)).copied().flatten().is_some()
    }

    /// Whose label holds (`x`, `y`).
    fn label(&self, x: i32, y: i32) -> Option<u64> {
        self.index(x, y).and_then(|i| self.labels.get(i)).copied().flatten()
    }

    /// Blocks the `width` × `height` cells from (`x`, `y`).
    fn block(&mut self, x: i32, y: i32, width: i32, height: i32) {
        for j in y..y + height {
            for i in x..x + width {
                if let Some(cell) = self.index(i, j).and_then(|k| self.blocked.get_mut(k)) {
                    *cell = true;
                }
            }
        }
    }
}

/// A peer's dot, where it landed.
#[derive(Clone, Copy, Debug)]
struct Dot {
    /// The peer's id.
    id: u64,
    /// Its place on the star.
    point: Point,
    /// The column.
    x: i32,
    /// The row.
    y: i32,
    /// The angle it landed at, in radians clockwise from the top.
    angle: f64,
}

impl Dot {
    /// Whether the peer is still connected.
    fn connected(&self) -> bool {
        self.point.gone.is_none()
    }
}

/// How a label's text is coloured: worked out when painted, so a layout kept from an earlier draw
/// takes the theme of the draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ink {
    /// As the peer's dot, bold while connected: the id.
    Dot,
    /// Faint.
    Faint,
    /// A warning.
    Warning,
}

/// A run of text with one colour.
type Segment = (String, Ink);

/// A line of a label.
#[derive(Clone, Debug)]
struct Row {
    /// Its first column.
    x: i32,
    /// Its row.
    y: i32,
    /// Its text.
    segments: Line,
}

impl Row {
    /// How many cells it takes.
    fn len(&self) -> i32 {
        width_of(&self.segments)
    }

    /// The cells it takes.
    fn span(&self) -> Span {
        (self.x, self.y, self.len())
    }
}

/// A label's line: its pieces, each with its ink.
type Line = Vec<Segment>;

/// A run of cells on a row: the first one's column, the row and how many.
type Span = (i32, i32, i32);

/// How many cells a line takes.
fn width_of(line: &[Segment]) -> i32 {
    let chars: usize = line.iter().map(|(text, _)| text.chars().count()).sum();
    i32::try_from(chars).unwrap_or(i32::MAX)
}

/// Where the centre is and how far the star reaches, in units where a cell is one wide and two
/// tall.
#[derive(Clone, Copy, Debug)]
struct Geometry {
    /// The centre's column.
    x: f64,
    /// The centre's row, in half cells.
    y: f64,
    /// Half the centre panel's width.
    half_width: f64,
    /// The radius of the nearest circle.
    near: f64,
    /// How far the star reaches left and right of the centre.
    reach_x: f64,
    /// How far it reaches above.
    reach_up: f64,
    /// How far it reaches below.
    reach_down: f64,
    /// The legend's box with a cell around it, as left, right, top and bottom, when the star's
    /// edge goes round it.
    legend: Option<[f64; 4]>,
}

/// How far from the centre a dot may go at `angle`, in radians clockwise from the top: to the
/// star's edge, or short of the legend where the edge goes round it, and past the nearest circle.
fn reach(at: Geometry, angle: f64) -> f64 {
    let (dx, dy) = (angle.sin(), -angle.cos());
    let edge = |half: f64, d: f64| if d.abs() < 1e-9 { f64::INFINITY } else { half / d.abs() };
    let mut reach = edge(at.reach_x, dx).min(edge(if dy < 0.0 { at.reach_up } else { at.reach_down }, dy));
    if let Some(legend) = at.legend {
        reach = reach.min(enters(at, legend, dx, dy) - 1.5);
    }
    reach.max(at.near + 1.0)
}

/// How far from the centre the ray going (`dx`, `dy`) enters the box `[left, right, top, bottom]`;
/// infinite when it misses.
fn enters(at: Geometry, [left, right, top, bottom]: [f64; 4], dx: f64, dy: f64) -> f64 {
    let (mut from, mut to) = (0.0_f64, f64::INFINITY);
    for (start, d, low, high) in [(at.x, dx, left, right), (at.y, dy, top, bottom)] {
        if d.abs() < 1e-9 {
            if start < low || start > high {
                return f64::INFINITY;
            }
            continue;
        }
        let (a, b) = ((low - start) / d, (high - start) / d);
        from = from.max(a.min(b));
        to = to.min(a.max(b));
    }
    if from <= to { from } else { f64::INFINITY }
}

/// The star's area between the nearest circle and its edge, added up going round from the top:
/// entry `i` is the area before the `i`th of [`SHARES`] even angles, the last entry all of it.
fn area(at: Geometry) -> Vec<f64> {
    let mut sum = 0.0;
    let mut sums = vec![sum];
    for i in 0..SHARES {
        let angle = (f64::from(i) + 0.5) / f64::from(SHARES) * std::f64::consts::TAU;
        let reach = reach(at, angle);
        sum += (reach * reach - at.near * at.near).max(1e-6);
        sums.push(sum);
    }
    sums
}

/// The angle, in radians clockwise from the top, before which `share` of the area `sums` lies.
fn angle_at(sums: &[f64], share: f64) -> f64 {
    let total = sums.last().copied().unwrap_or(0.0);
    let target = share.rem_euclid(1.0) * total;
    let after = sums.partition_point(|&sum| sum <= target).clamp(1, sums.len().saturating_sub(1).max(1));
    let before = after.saturating_sub(1);
    let (low, high) = (sums.get(before).copied().unwrap_or(0.0), sums.get(after).copied().unwrap_or(total));
    let part = if high > low { (target - low) / (high - low) } else { 0.0 };
    let step = f64::from(u32::try_from(before).unwrap_or(SHARES));
    (step + part) / f64::from(SHARES) * std::f64::consts::TAU
}

/// The star's edge for an area `width` × `height` with the centre and nearest circle of `at`:
/// the edge, its area going round, and the legend's corner if kept for it, as column, row, width
/// and height.
fn outline(width: u16, height: u16, at: Geometry) -> (Geometry, Vec<f64>, Option<Cells>) {
    let near = at.near;
    let open = Geometry {
        reach_x: (f64::from(width) / 2.0 - 13.0).max(near + 2.0),
        // To the second row and the last but one, a little inside them. The centre panel can sit half
        // a row off the middle, so the two differ.
        reach_up: (at.y - 2.2).max(near + 2.0),
        reach_down: (f64::from(height) * 2.0 - at.y - 2.2).max(near + 2.0),
        legend: None,
        ..at
    };
    let (legend_width, legend_height) = legend_size();
    let (x, y) = (0, i32::from(height) - legend_height);
    let kept = Geometry {
        legend: Some([
            f64::from(x) - 1.0,
            f64::from(x + legend_width) + 1.0,
            f64::from(y - 1) * 2.0,
            f64::from(y + legend_height) * 2.0 + 2.0,
        ]),
        ..open
    };
    let (open_area, kept_area) = (area(open), area(kept));
    let share = |sums: &[f64]| sums.last().copied().unwrap_or(0.0);
    let cost = 1.0 - share(&kept_area) / share(&open_area);
    if y >= 0 && legend_width <= i32::from(width) && cost <= LEGEND_COST {
        (kept, kept_area, Some((x, y, legend_width, legend_height)))
    } else {
        (open, open_area, None)
    }
}

/// A rectangle of cells: column, row, width and height.
type Cells = (i32, i32, i32, i32);

/// `value` rounded down to a whole cell.
fn floor(value: f64) -> i32 {
    #[expect(clippy::cast_possible_truncation, reason = "clamped to the range of i32 first")]
    let whole = value.floor().clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    whole
}

/// The style of a shade on the star.
fn shade_style(shade: Shade) -> Style {
    let mut style = fg(shade.color);
    if shade.dim {
        style = style.add_modifier(Modifier::DIM);
    }
    if shade.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

/// The shades of a connection type.
fn shades<'a>(ctx: &'a Ctx<'_>, kind: Kind) -> &'a Shades {
    let star = &ctx.theme.star;
    match kind {
        Kind::Full => &star.full,
        Kind::Block => &star.block,
        Kind::Manual => &star.manual,
        Kind::Inbound => &star.inbound,
        Kind::Other => &star.other,
    }
}

/// What the star's layout depends on: while it stays the same, the layout of the last draw is
/// painted again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutKey {
    /// The area's width and height.
    size: (u16, u16),
    /// The centre panel's width, which follows its text, such as the block age gaining a digit.
    centre_width: i32,
    /// The star's reading: its peers, their pings, clients and lines.
    generation: u64,
    /// The chain's height, which the labels count the blocks a peer is behind from.
    tip: Option<u64>,
    /// `--hide-addresses`.
    hide_addresses: bool,
    /// The symbol set.
    symbols: Symbols,
}

/// The star laid out: where the centre panel, the dots, the lines, the labels and the legend go.
/// Kept between draws while its [`LayoutKey`] stays the same, and painted at every draw, so the
/// block age and the centre's border follow the clock.
#[derive(Debug)]
pub(in crate::ui) struct Layout {
    /// What it was laid out for.
    key: LayoutKey,
    /// The centre panel's column and row.
    centre: (i32, i32),
    /// The cells and what holds them.
    grid: Grid,
    /// The dots, by id.
    dots: Vec<Dot>,
    /// The legend's column, row, width and height, if a corner was free.
    legend: Option<(i32, i32, i32, i32)>,
    /// The rows of each peer's label.
    labels: BTreeMap<u64, Vec<Row>>,
    /// The peer that sent the latest block.
    block_peer: Option<u64>,
}

/// Draws the star into `area`, with the centre panel's three lines.
pub(super) fn draw(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let Some(overview) = ctx.app.overview.as_deref() else { return };
    let centre = centre_lines(ctx);
    let centre_width = centre.iter().map(|(text, _)| text.chars().count()).max().unwrap_or(0) + 4;
    let centre_width = i32::try_from(centre_width).unwrap_or(i32::MAX);
    if centre_width + 4 > i32::from(area.width) || CENTRE_HEIGHT + 2 > i32::from(area.height) {
        return;
    }
    let key = LayoutKey {
        size: (area.width, area.height),
        centre_width,
        generation: overview.peer_list.star().generation(),
        tip: overview.chain.as_ref().map(|c| c.blocks),
        hide_addresses: ctx.app.hide_addresses,
        symbols: ctx.symbols,
    };
    let mut kept = ctx.app.view.star.borrow_mut();
    if kept.as_ref().is_none_or(|layout| layout.key != key) {
        *kept = Some(lay_out(overview, key));
    }
    if let Some(layout) = kept.as_ref() {
        paint(frame, area, ctx, overview, layout, &centre);
    }
}

/// Lays the star out for `key`: the centre panel, the dots, the lines, the legend, the labels.
fn lay_out(overview: &crate::collector::Overview, key: LayoutKey) -> Layout {
    let ((width, height), centre_width) = (key.size, key.centre_width);
    let mut grid = Grid::new(width, height);
    let (cx, cy) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let bx = floor(cx - f64::from(centre_width) / 2.0 + 0.5);
    let by = floor(cy - f64::from(CENTRE_HEIGHT) / 2.0 + 0.5);
    grid.block(bx, by, centre_width, CENTRE_HEIGHT);
    let near = (f64::from(centre_width) / 2.0).max(f64::from(CENTRE_HEIGHT)) + 3.0;
    let centre = Geometry {
        x: f64::from(bx) + f64::from(centre_width) / 2.0,
        y: (f64::from(by) + f64::from(CENTRE_HEIGHT) / 2.0) * 2.0,
        half_width: f64::from(centre_width) / 2.0,
        near,
        reach_x: near,
        reach_up: near,
        reach_down: near,
        legend: None,
    };
    // Worked out as if the panel had its usual width, so that the star keeps its shape, and every
    // dot its angle, when the panel's text gets longer or shorter.
    let usual = Geometry { x: f64::from(width) / 2.0, near: USUAL_NEAR, ..centre };
    let (outlined, sums, kept_legend) = outline(width, height, usual);
    // The dots keep clear of the panel as it is; the lines start from it.
    let geometry = Geometry { near: centre.near, ..outlined };
    if let Some((x, y, width, height)) = kept_legend {
        grid.block(x, y, width, height);
    }
    let star = overview.peer_list.star();
    let block_peer = star.block_peer();
    let dots = place_dots(&mut grid, star.points(), geometry, &sums);
    let activity = |id: u64| {
        if block_peer == Some(id) {
            Activity::Block
        } else if star.sent_tx(id) {
            Activity::Tx
        } else {
            Activity::Idle
        }
    };
    let own_lines = draw_lines(&mut grid, &dots, centre, &activity);
    let legend = kept_legend.or_else(|| {
        let free = legend_place(&grid);
        if let Some((x, y, width, height)) = free {
            grid.block(x, y, width, height);
        }
        free
    });
    let info: HashMap<u64, &PeerInfo> = overview.peer_list.peers().iter().map(|p| (p.id, p)).collect();
    let labels = place_labels(&mut grid, &dots, &own_lines, &info, key.tip, block_peer);
    Layout { key, centre: (bx, by), grid, dots, legend, labels, block_peer }
}

/// Paints `layout` into `area`: the lines, the centre panel with its `centre` lines, the legend,
/// the labels, and the dots last.
fn paint(
    frame: &mut Frame<'_>,
    area: Rect,
    ctx: &Ctx<'_>,
    overview: &crate::collector::Overview,
    layout: &Layout,
    centre: &[(String, Style)],
) {
    let (grid, dots, labels, legend, block_peer) =
        (&layout.grid, &layout.dots, &layout.labels, layout.legend, layout.block_peer);
    let ((bx, by), centre_width) = (layout.centre, layout.key.centre_width);
    let buffer = frame.buffer_mut();
    let colors = &ctx.theme.star;
    let line_style = |activity: Activity| {
        fg(match activity {
            Activity::Block => colors.line_block,
            Activity::Tx => colors.line_tx,
            Activity::Idle => colors.line_idle,
        })
    };
    let put = |buffer: &mut ratatui::buffer::Buffer, x: i32, y: i32, symbol: &str, style: Style| {
        let (Ok(x), Ok(y)) = (u16::try_from(x), u16::try_from(y)) else { return };
        if x >= area.width || y >= area.height {
            return;
        }
        if let Some(cell) = buffer.cell_mut((area.x + x, area.y + y)) {
            cell.set_symbol(symbol).set_style(style);
        }
    };
    for y in 0..grid.height {
        for x in 0..grid.width {
            let Some(i) = grid.index(x, y) else { continue };
            let (Some(&bits), Some(&Some(activity))) = (grid.bits.get(i), grid.activity.get(i)) else { continue };
            let symbol = line_symbol(ctx.symbols, bits);
            put(buffer, x, y, symbol.encode_utf8(&mut [0; 4]), line_style(activity));
        }
    }
    let set = if ctx.symbols == Symbols::Tty { border::PLAIN } else { border::ROUNDED };
    let panel = |x: i32, y: i32, width: i32, height: i32| -> Option<Rect> {
        Some(Rect {
            x: area.x + u16::try_from(x).ok()?,
            y: area.y + u16::try_from(y).ok()?,
            width: u16::try_from(width).ok()?,
            height: u16::try_from(height).ok()?,
        })
    };
    if let Some(rect) = panel(bx, by, centre_width, CENTRE_HEIGHT) {
        // Lit as the lines that carry a block, for a while after a new one; not when the clock has
        // gone back past it, which would keep it lit for as long as the step.
        let lit =
            overview.new_block_at.is_some_and(|at| ctx.app.now.checked_sub(at).is_some_and(|age| age < NEW_BLOCK_LIT));
        if lit {
            ctx.app.view.ticking.set(true);
        }
        let color = if lit { ctx.theme.star.line_block } else { ctx.theme.accent.chain };
        let block = Block::bordered().border_set(set).border_style(fg(color));
        frame.render_widget(block, rect);
    }
    let buffer = frame.buffer_mut();
    for (j, (text, style)) in centre.iter().enumerate() {
        let width = i32::try_from(text.chars().count()).unwrap_or(0);
        let x = bx + (centre_width - width) / 2;
        let y = by + 1 + i32::try_from(j).unwrap_or(0);
        for (i, ch) in text.chars().enumerate() {
            put(buffer, x + i32::try_from(i).unwrap_or(0), y, ch.encode_utf8(&mut [0; 4]), *style);
        }
    }
    if let Some((x, y, width, height)) = legend
        && let Some(rect) = panel(x, y, width, height)
    {
        frame.render_widget(Block::bordered().border_set(set).border_style(fg(ctx.theme.faint)), rect);
        let buffer = frame.buffer_mut();
        for (j, row) in legend_items(ctx).iter().enumerate() {
            let mut at = x + 2;
            for ((symbol, style, name), column) in row.iter().zip(legend_columns()) {
                let y = y + 1 + i32::try_from(j).unwrap_or(0);
                put(buffer, at, y, symbol, *style);
                for (i, ch) in name.chars().enumerate() {
                    put(
                        buffer,
                        at + 2 + i32::try_from(i).unwrap_or(0),
                        y,
                        ch.encode_utf8(&mut [0; 4]),
                        ctx.styles.faint,
                    );
                }
                at += column + 2;
            }
        }
    }
    let buffer = frame.buffer_mut();
    for (id, rows) in labels {
        // The id takes its dot's shade, bold while connected.
        let dot = dots.binary_search_by_key(id, |dot| dot.id).ok().and_then(|i| dots.get(i));
        let id_style = dot.map_or(ctx.styles.faint, |dot| {
            let (_, style) = dot_look(ctx, dot, block_peer);
            if dot.connected() { style.add_modifier(Modifier::BOLD) } else { style }
        });
        for row in rows {
            let mut x = row.x;
            for (text, ink) in &row.segments {
                let style = match ink {
                    Ink::Dot => id_style,
                    Ink::Faint => ctx.styles.faint,
                    Ink::Warning => ctx.styles.warning,
                };
                for ch in text.chars() {
                    put(buffer, x, row.y, ch.encode_utf8(&mut [0; 4]), style);
                    x += 1;
                }
            }
        }
    }
    for dot in dots {
        let (symbol, style) = dot_look(ctx, dot, block_peer);
        put(buffer, dot.x, dot.y, symbol, style);
    }
}

/// The centre panel's lines: the height, the last block's age and the connections.
fn centre_lines(ctx: &Ctx<'_>) -> Vec<(String, Style)> {
    let overview = ctx.app.overview.as_deref();
    let height = overview.and_then(|o| o.chain.as_ref()).map_or_else(|| "–".to_owned(), |c| format::count(c.blocks));
    // Counted from when the tip moved, as the border's colour is, so the two agree. The block's
    // own time is set by its miner and can be minutes off either way, ahead of the clock too; it
    // counts only for a tip that was already there.
    let age = overview.and_then(|o| o.last_block.as_ref().map(|b| o.new_block_at.unwrap_or(b.stats.time))).map_or_else(
        || "–".to_owned(),
        |since| format!("{} ago", super::panels::last_block_age(ctx, ctx.now.saturating_sub(since) as f64)),
    );
    let connections = overview
        .and_then(|o| o.network.as_ref())
        .map_or_else(|| "–".to_owned(), |n| format!("out {} in {}", n.connections_out, n.connections_in));
    vec![(height, ctx.styles.strong), (age, ctx.styles.faint), (connections, ctx.styles.faint)]
}

/// The dots, in id order: each at the angle before which its share of the area `sums` lies, and
/// its share of the way to the edge there, or where [`free_cell`] finds it room. Dots it finds none
/// for are left out.
fn place_dots(grid: &mut Grid, points: &BTreeMap<u64, Point>, at: Geometry, sums: &[f64]) -> Vec<Dot> {
    let mut dots = Vec::new();
    for (&id, point) in points {
        let angle = angle_at(sums, point.around);
        let radius = at.near + (reach(at, angle) - at.near) * point.distance;
        let Some((x, y, angle)) = free_cell(grid, at, angle, radius) else { continue };
        grid.block(x, y, 1, 1);
        if let Some(cell) = grid.index(x, y).and_then(|i| grid.dots.get_mut(i)) {
            *cell = true;
        }
        dots.push(Dot { id, point: *point, x, y, angle });
    }
    dots
}

/// The cell `radius` out from the centre at the angle whose sine and cosine are given.
fn cell_at(at: Geometry, (sin, cos): (f64, f64), radius: f64) -> (i32, i32) {
    (floor(at.x + radius * sin), floor((at.y - radius * cos) / 2.0))
}

/// The cell for a dot that belongs at `angle` and `radius`, and the angle it is at: the nearest
/// along its own ray that is free, as are the ones either side, in a row that isn't to stay blank.
/// Only when the whole ray is taken does the dot turn, to the rays beside it: one that turns is
/// harder to follow than one that moves nearer or farther.
fn free_cell(grid: &Grid, at: Geometry, angle: f64, radius: f64) -> Option<(i32, i32, f64)> {
    let free = |x: i32, y: i32| {
        grid.inside(x, y) && grid.open_row(y) && (x - 1..=x + 1).all(|beside| !grid.is_blocked(beside, y))
    };
    let turns = std::iter::once(0).chain((1..=TURNS).flat_map(|n| [n, -n]));
    turns.map(|n| angle + f64::from(n) * 0.9 / radius).find_map(|angle| {
        // A ray beside the dot's own can end nearer than the dot belongs: the search starts from
        // that end, and goes both ways a cell at a time to the two ends of the ray.
        let edge = reach(at, angle);
        let start = radius.clamp(at.near, edge);
        let outward = |step: f64| (step < edge - start + 1.0).then(|| (start + step).min(edge));
        let inward = |step: f64| (step < start - at.near + 1.0).then(|| (start - step).max(at.near));
        let towards = angle.sin_cos();
        let both = (1..).map(f64::from).map(|step| [outward(step), inward(step)]);
        std::iter::once(start)
            .chain(both.take_while(|pair| pair.iter().any(Option::is_some)).flatten().flatten())
            .map(|radius| cell_at(at, towards, radius))
            .find(|&(x, y)| free(x, y))
            .map(|(x, y)| (x, y, angle))
    })
}

/// The connected peers' lines in braille dots, from the centre panel's border to just short of the
/// dot; where lines share a cell, the strongest takes it alone. Returns each peer's cells, in order.
fn draw_lines(
    grid: &mut Grid,
    dots: &[Dot],
    at: Geometry,
    activity: &dyn Fn(u64) -> Activity,
) -> HashMap<u64, Vec<usize>> {
    let mut own = HashMap::new();
    let mut order: Vec<(Activity, &Dot)> = dots.iter().filter(|d| d.connected()).map(|d| (activity(d.id), d)).collect();
    order.sort_by_key(|(activity, dot)| (*activity, dot.id));
    for (level, dot) in order {
        let mut mine = Vec::new();
        let (ex, ey) = (f64::from(dot.x) + 0.5, (f64::from(dot.y) + 0.5) * 2.0);
        let (dx, dy) = (ex - at.x, ey - at.y);
        let len = dx.hypot(dy);
        let tx = if dx == 0.0 { f64::INFINITY } else { (at.half_width + 0.3) / dx.abs() };
        let ty = if dy == 0.0 { f64::INFINITY } else { (f64::from(CENTRE_HEIGHT) + 0.6) / dy.abs() };
        let (t0, t1) = (tx.min(ty), 1.0 - 1.1 / len);
        if t1.is_nan() || t1 <= t0 {
            own.insert(dot.id, mine);
            continue;
        }
        let steps = floor((len * 2.0 * (t1 - t0)).ceil()).clamp(0, 10_000) + 1;
        for s in 0..=steps {
            let t = t0 + (t1 - t0) * f64::from(s) / f64::from(steps);
            let (px, py) = (floor((at.x + dx * t) * 2.0), floor((at.y + dy * t) * 2.0));
            let (x, y) = (px.div_euclid(2), py.div_euclid(4));
            if grid.is_blocked(x, y) {
                continue;
            }
            let Some(i) = grid.index(x, y) else { continue };
            mine.push(i);
            let column = usize::try_from(px.rem_euclid(2)).unwrap_or(0);
            let row = usize::try_from(py.rem_euclid(4)).unwrap_or(0);
            let bit = BRAILLE.get(column).and_then(|c| c.get(row)).copied().unwrap_or(0);
            // A cell has one colour, so a stronger line takes it alone: the weaker lines drawn there
            // before lose their dots in it rather than take its colour. Lines go weakest first.
            let weaker = grid.activity.get(i).copied().flatten().is_some_and(|was| was < level);
            if let Some(cell) = grid.bits.get_mut(i) {
                *cell = if weaker { bit } else { *cell | bit };
            }
            if let Some(cell) = grid.activity.get_mut(i) {
                *cell = Some(cell.map_or(level, |was| was.max(level)));
            }
        }
        mine.sort_unstable();
        mine.dedup();
        own.insert(dot.id, mine);
    }
    own
}

/// A line's cell in the symbol set: its braille dots, or one middle dot in the other sets.
fn line_symbol(symbols: Symbols, bits: u8) -> char {
    match symbols {
        Symbols::Braille => char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' '),
        Symbols::Block => '·',
        Symbols::Tty => '.',
    }
}

/// The legend's rows: a symbol, its style and its name, three of each.
fn legend_items(ctx: &Ctx<'_>) -> [[(String, Style, &'static str); 3]; 3] {
    let star = &ctx.theme.star;
    let (dot, gone) = dot_symbols(ctx.symbols);
    let own = |shades: &Shades| shade_style(shades.connected);
    let line = |color| (line_symbol(ctx.symbols, LINE_SAMPLE).to_string(), fg(color));
    let [(block_line, block_style), (tx_line, tx_style), (idle_line, idle_style)] =
        [line(star.line_block), line(star.line_tx), line(star.line_idle)];
    [
        [
            (dot.to_owned(), own(&star.full), "full"),
            (dot.to_owned(), own(&star.inbound), "inbound"),
            (dot.to_owned(), own(&star.other), "other"),
        ],
        [
            (dot.to_owned(), own(&star.block), "block"),
            (dot.to_owned(), own(&star.manual), "manual"),
            (gone.to_owned(), shade_style(star.inbound.gone), "gone"),
        ],
        [(block_line, block_style, "new block"), (tx_line, tx_style, "tx"), (idle_line, idle_style, "idle")],
    ]
}

/// The legend's column widths: a symbol, a space and the longest name of each column.
fn legend_columns() -> [i32; 3] {
    [2 + 9, 2 + 7, 2 + 6]
}

/// The legend's width and height: its columns two apart, in a border with a cell of space inside.
fn legend_size() -> (i32, i32) {
    (legend_columns().iter().sum::<i32>() + 2 * 2 + 4, 3 + 2)
}

/// Where the legend goes, as column, row, width and height: the first corner with no dot, no
/// line and nothing else in it.
fn legend_place(grid: &Grid) -> Option<(i32, i32, i32, i32)> {
    let (width, height) = legend_size();
    let (right, bottom) = (grid.width - width, grid.height - height);
    [(0, bottom), (right, bottom), (0, 0), (right, 0)].into_iter().find_map(|(x, y)| {
        let free = x >= 0
            && y >= 0
            && (y..y + height).all(|j| (x..x + width).all(|i| !grid.is_blocked(i, j) && !grid.has_line(i, j)));
        free.then_some((x, y, width, height))
    })
}

/// A connected peer's dot and a disconnected peer's, in the symbol set.
fn dot_symbols(symbols: Symbols) -> (&'static str, &'static str) {
    if symbols == Symbols::Tty { ("*", "o") } else { ("●", "○") }
}

/// A dot's symbol and style: its type's shade, or the shade of a peer gone.
fn dot_look(ctx: &Ctx<'_>, dot: &Dot, block_peer: Option<u64>) -> (&'static str, Style) {
    let (connected, gone) = dot_symbols(ctx.symbols);
    match dot.point.gone {
        None => (connected, shade_style(shades(ctx, dot.point.kind).connected)),
        Some(_) if block_peer == Some(dot.id) => (gone, shade_style(ctx.theme.star.block_gone)),
        Some(_) => (gone, shade_style(shades(ctx, dot.point.kind).gone)),
    }
}

/// The order labels are placed in: the latest block's peer, then by type, then the oldest.
fn label_rank(dot: &Dot, block_peer: Option<u64>) -> (u8, u64, u64) {
    let rank = match dot.point.kind {
        _ if block_peer == Some(dot.id) => 0,
        Kind::Full => 1,
        Kind::Block => 2,
        Kind::Manual => 3,
        Kind::Inbound => 4,
        Kind::Other => 5,
    };
    (rank, dot.point.since, dot.id)
}

/// The labels, placed in passes: every connected peer's id, then the pings by the ids, then the rows
/// below them, then the disconnected peers' ids.
fn place_labels(
    grid: &mut Grid,
    dots: &[Dot],
    own_lines: &HashMap<u64, Vec<usize>>,
    info: &HashMap<u64, &PeerInfo>,
    tip: Option<u64>,
    block_peer: Option<u64>,
) -> BTreeMap<u64, Vec<Row>> {
    let mut placed = BTreeMap::new();
    let (mut connected, mut gone): (Vec<&Dot>, Vec<&Dot>) = dots.iter().partition(|dot| dot.connected());
    connected.sort_by_key(|dot| label_rank(dot, block_peer));
    for dot in &connected {
        place_id(grid, &mut placed, own_lines, dot, true);
    }
    // Only an id beside its dot on the side away from the centre grows, and where it is.
    let full: Vec<(&Dot, Vec<Row>)> = connected
        .into_iter()
        .filter(|dot| {
            let id = placed.get(&dot.id).and_then(|rows| rows.first()).map(Row::span);
            id.is_some_and(|(x, y, len)| (x, y) == (outward(dot, len), dot.y))
        })
        .filter_map(|dot| info.get(&dot.id).map(|peer| (dot, full_label(dot, peer, tip))))
        .collect();
    for count in [1, 2] {
        for (dot, rows) in &full {
            let Some(rows) = rows.get(..count) else { continue };
            let spans: Vec<Span> = rows.iter().map(Row::span).collect();
            let id = width_of(&id_line(dot));
            let more = covered(grid, &spans) - covered(grid, &[(outward(dot, id), dot.y, id)]);
            if more <= MOST_COVERED && fits(grid, own_lines, dot, &spans) {
                claim(grid, &mut placed, dot.id, rows.to_vec());
            }
        }
    }
    // The latest gone first.
    gone.sort_by_key(|dot| std::cmp::Reverse((dot.point.gone, dot.id)));
    for dot in gone {
        place_id(grid, &mut placed, own_lines, dot, false);
    }
    clear_margins(grid, own_lines, &placed);
    placed
}

/// Takes the lines out of the cell either side of each label's rows, so that the text stands clear
/// of them; but not the peer's own line, which often starts right there, below the dot.
fn clear_margins(grid: &mut Grid, own_lines: &HashMap<u64, Vec<usize>>, placed: &BTreeMap<u64, Vec<Row>>) {
    for (id, rows) in placed {
        for (start, y, len) in rows.iter().map(Row::span) {
            for k in [start - 1, start + len].map(|x| grid.index(x, y)).into_iter().flatten() {
                if own_lines.get(id).is_some_and(|cells| cells.binary_search(&k).is_ok()) {
                    continue;
                }
                if let (Some(bits), Some(activity)) = (grid.bits.get_mut(k), grid.activity.get_mut(k)) {
                    (*bits, *activity) = (0, None);
                }
            }
        }
    }
}

/// Writes a dot's id in the first place where it fits: beside the dot, the side away from the centre
/// first; then, if `stacked`, above or below it, away from the centre first, in the middle of the
/// dot's column or to either side of it.
fn place_id(
    grid: &mut Grid,
    placed: &mut BTreeMap<u64, Vec<Row>>,
    own_lines: &HashMap<u64, Vec<usize>>,
    dot: &Dot,
    stacked: bool,
) {
    let id = id_line(dot);
    let len = width_of(&id);
    // Right below either row of a label of two, or right above its second, the id would read as part
    // of it.
    let by_two_rows = |x: i32, y: i32| {
        let second =
            |x: i32, y: i32| grid.label(x, y).and_then(|owner| placed.get(&owner)).and_then(|rows| rows.get(1));
        (x..x + len).any(|x| second(x, y - 1).is_some() || second(x, y + 1).is_some_and(|second| second.y == y + 1))
    };
    let inward = if on_right(dot) { dot.x - len } else { dot.x + 1 };
    let sides = [outward(dot, len), inward];
    let away = if dot.angle.cos() >= 0.0 { -1 } else { 1 };
    // With no room in the middle at most one of the other two has any, so their order doesn't matter.
    let columns = [dot.x - len / 2, dot.x, dot.x - len + 1];
    let beside = sides.into_iter().map(|x| (x, dot.y));
    let above_or_below = [away, -away].into_iter().flat_map(|up| columns.map(|x| (x, dot.y + up)));
    let place = beside
        .chain(above_or_below.filter(|_| stacked))
        .find(|&(x, y)| fits(grid, own_lines, dot, &[(x, y, len)]) && !by_two_rows(x, y));
    if let Some((x, y)) = place {
        claim(grid, placed, dot.id, vec![Row { x, y, segments: id }]);
    }
}

/// Whether a dot is on the star's right half, where labels go on the right of their dots.
fn on_right(dot: &Dot) -> bool {
    dot.angle.sin() >= 0.0
}

/// The first column of a row of `len` cells beside a dot, on the side away from the centre.
fn outward(dot: &Dot, len: i32) -> i32 {
    if on_right(dot) { dot.x + 1 } else { dot.x - len }
}

/// A dot's id, as its label shows it.
fn id_line(dot: &Dot) -> Line {
    vec![(format!("#{}", dot.id), Ink::Dot)]
}

/// All of a connected peer's label, beside its dot on the side away from the centre: the id next to
/// the dot with the ping on its far side, and below them, for a peer that isn't inbound, the client,
/// network and transport.
fn full_label(dot: &Dot, peer: &PeerInfo, tip: Option<u64>) -> Vec<Row> {
    let (id, ping, space) = (id_line(dot), ping_line(peer, tip), vec![(" ".to_owned(), Ink::Faint)]);
    let mut lines = vec![if on_right(dot) { [id, space, ping].concat() } else { [ping, space, id].concat() }];
    if dot.point.kind != Kind::Inbound {
        let client = format!(
            "{} {} {}",
            peers::client_short(&peer.subver),
            peers::network_short(&peer.network),
            if peer.transport_protocol_type == "v2" { "v2" } else { "v1" }
        );
        lines.push(vec![(client, Ink::Faint)]);
    }
    let row = |(segments, y): (Line, i32)| Row { x: outward(dot, width_of(&segments)), y, segments };
    lines.into_iter().zip(dot.y..).map(row).collect()
}

/// A peer's last ping, and how many blocks it is behind.
fn ping_line(peer: &PeerInfo, tip: Option<u64>) -> Line {
    let ping = match peer.pingtime.filter(|seconds| seconds.is_finite() && *seconds >= 0.0) {
        // From 999.5 milliseconds on they would round to 1000.
        Some(seconds) if seconds < 0.9995 => format!("{:.0}ms", seconds * 1000.0),
        Some(seconds) => format!("{seconds:.1}s"),
        None => "–".to_owned(),
    };
    let mut line = vec![(ping, Ink::Faint)];
    let synced = u64::try_from(peer.synced_blocks).ok();
    if let (Some(tip), Some(synced)) = (tip, synced)
        && tip > synced
    {
        line.push((format!(" -{}", tip - synced), Ink::Warning));
    }
    line
}

/// How many of the cells `spans` hold a line.
fn covered(grid: &Grid, spans: &[Span]) -> usize {
    spans.iter().map(|&(start, y, len)| (start..start + len).filter(|&x| grid.has_line(x, y)).count()).sum()
}

/// Whether `dot`'s label can take the cells `spans`: inside the star's open rows, two blank cells
/// from another label on the row, a cell from any other dot, over no blocked cell or the peer's own
/// line, and, when there are two rows, with no other label right below the first, nor right above or
/// below the second.
fn fits(grid: &Grid, own_lines: &HashMap<u64, Vec<usize>>, dot: &Dot, spans: &[Span]) -> bool {
    let own = own_lines.get(&dot.id);
    let other = |x: i32, y: i32| grid.label(x, y).is_some_and(|owner| owner != dot.id);
    spans.iter().enumerate().all(|(row, &(start, y, len))| {
        if start < 0 || start + len > grid.width || !grid.open_row(y) {
            return false;
        }
        let apart = (start - 2..start + len + 2).all(|x| !other(x, y));
        let off_dots = [start - 1, start + len].iter().all(|&x| !grid.is_dot(x, y) || (x, y) == (dot.x, dot.y));
        apart
            && off_dots
            && (start..start + len).all(|x| {
                let on_own_line =
                    || grid.index(x, y).is_some_and(|k| own.is_some_and(|cells| cells.binary_search(&k).is_ok()));
                !grid.is_blocked(x, y)
                    && !on_own_line()
                    && (row == 0 || !other(x, y - 1))
                    && (spans.len() == 1 || !other(x, y + 1))
            })
    })
}

/// Writes `rows` as peer `id`'s label, over the part of it already there.
fn claim(grid: &mut Grid, placed: &mut BTreeMap<u64, Vec<Row>>, id: u64, rows: Vec<Row>) {
    for row in &rows {
        for x in row.x..row.x + row.len() {
            if let Some(cell) = grid.index(x, row.y).and_then(|k| grid.labels.get_mut(k)) {
                *cell = Some(id);
            }
        }
    }
    placed.insert(id, rows);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::collector::Collector;
    use crate::rpc::sim::SimulatedNode;
    use crate::ui::app::{App, Screen};
    use crate::ui::term::Depth;
    use crate::ui::theme::{Source, Theme};

    /// The overview after a minute of a simulated node.
    fn app() -> App {
        let start = 1_800_000_000;
        let clock = Arc::new(AtomicU64::new(start));
        let read = Arc::clone(&clock);
        let mut collector = Collector::new(SimulatedNode::new(start, Arc::new(move || read.load(Ordering::SeqCst))));
        collector.show(Screen::Overview, Duration::ZERO);
        for second in 0..60 {
            clock.fetch_add(1, Ordering::SeqCst);
            collector.step(Duration::from_secs(second), clock.load(Ordering::SeqCst));
        }
        let mut app = App { screen: Screen::Overview, ..App::default() };
        app.overview = Some(Box::new(collector.overview().clone()));
        app.now = clock.load(Ordering::SeqCst);
        app
    }

    /// The star of `app` drawn in `width` × `height` with `symbols`.
    fn star(app: &App, width: u16, height: u16, symbols: Symbols) -> Buffer {
        let theme = Theme::new(&Source::Terminal, Depth::C256, &Default::default());
        let ctx = Ctx { app, theme: &theme, styles: theme.styles(), symbols, now: app.now };
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, frame.area(), &ctx)).unwrap();
        terminal.backend().buffer().clone()
    }

    /// Whether `buffer` shows a label.
    fn labelled(buffer: &Buffer) -> bool {
        buffer.content().iter().any(|cell| cell.symbol() == "#")
    }

    /// What the kept layout was laid out for.
    fn key(app: &App) -> LayoutKey {
        app.view.star.borrow().as_ref().unwrap().key
    }

    /// Takes the labels out of the kept layout: a draw that keeps it shows none.
    fn forget_labels(app: &App) {
        app.view.star.borrow_mut().as_mut().unwrap().labels.clear();
    }

    /// Where a cyan line shares a cell with a faint one, the cell shows only the cyan line's dots, so
    /// its colour doesn't spill onto the faint line; elsewhere the faint line keeps all its dots.
    #[test]
    fn shared_cells_show_the_strongest_line() {
        let at = Geometry { half_width: 10.0, near: 15.0, ..centred(35.0, 35.0, None) };
        let sums = area(at);
        let points: BTreeMap<u64, Point> = [(1, 0.100), (2, 0.104)]
            .into_iter()
            .map(|(id, around)| (id, Point { around, distance: 1.0, kind: Kind::Full, since: 0, gone: None }))
            .collect();
        let lines = |drawn: &[u64]| {
            let mut grid = Grid::new(120, 40);
            let dots: Vec<Dot> =
                place_dots(&mut grid, &points, at, &sums).into_iter().filter(|dot| drawn.contains(&dot.id)).collect();
            draw_lines(&mut grid, &dots, at, &|id| if id == 2 { Activity::Tx } else { Activity::Idle });
            grid
        };
        let (faint, cyan, both) = (lines(&[1]), lines(&[2]), lines(&[1, 2]));
        let shared: Vec<usize> = (0..both.bits.len()).filter(|&i| faint.bits[i] != 0 && cyan.bits[i] != 0).collect();
        assert!(shared.iter().any(|&i| faint.bits[i] & !cyan.bits[i] != 0), "a faint dot to leave out");
        for i in 0..both.bits.len() {
            if cyan.bits[i] == 0 {
                assert_eq!((both.bits[i], both.activity[i]), (faint.bits[i], faint.activity[i]));
            } else {
                assert_eq!((both.bits[i], both.activity[i]), (cyan.bits[i], Some(Activity::Tx)));
            }
        }
    }

    /// A geometry with the centre at (60, 40) and the nearest circle at 10.
    fn centred(reach_x: f64, reach_y: f64, legend: Option<[f64; 4]>) -> Geometry {
        Geometry {
            x: 60.0,
            y: 40.0,
            half_width: 8.0,
            near: 10.0,
            reach_x,
            reach_up: reach_y,
            reach_down: reach_y,
            legend,
        }
    }

    /// A dot may go as far as the edge: across and up to the sides, to the corner on the diagonal;
    /// toward a legend the edge goes round, short of its box.
    #[test]
    fn reach_runs_to_the_edge() {
        use std::f64::consts::{FRAC_PI_2, PI};
        let at = centred(40.0, 30.0, None);
        assert!((reach(at, 0.0) - 30.0).abs() < 1e-9);
        assert!((reach(at, FRAC_PI_2) - 40.0).abs() < 1e-9);
        let corner = 40.0_f64.atan2(30.0);
        assert!((reach(at, PI - corner) - 50.0).abs() < 1e-9);
        // A box down and to the left: the ray at the bottom left corner stops short of it, and
        // the others keep the edge.
        let legend = Some([0.0, 40.0, 60.0, 80.0]);
        let kept = centred(40.0, 30.0, legend);
        let toward = PI + corner;
        let stop = reach(kept, toward);
        assert!(stop < reach(at, toward));
        let (x, y) = (60.0 + stop * toward.sin(), 40.0 - stop * toward.cos());
        assert!(x > 40.0 || y < 60.0, "stopped at ({x}, {y}), inside the box");
        assert!((reach(kept, 0.0) - 30.0).abs() < 1e-9);
        assert!((reach(kept, FRAC_PI_2) - 40.0).abs() < 1e-9);
    }

    /// Shares of the area turn into angles that grow with them, and the corners, with more room,
    /// take more of the area than their angle: on a square, the first sixteenth of the area ends
    /// past the first sixteenth of a turn, and the first eighth at the diagonal.
    #[test]
    fn shares_follow_the_area() {
        use std::f64::consts::{FRAC_PI_4, FRAC_PI_8};
        let sums = area(centred(30.0, 30.0, None));
        assert!(angle_at(&sums, 0.0).abs() < 1e-9);
        assert!((angle_at(&sums, 0.125) - FRAC_PI_4).abs() < 1e-3);
        assert!(angle_at(&sums, 0.0625) > FRAC_PI_8 + 0.05);
        let angles: Vec<f64> = (0..=100).map(|i| angle_at(&sums, f64::from(i) / 100.0)).collect();
        assert!(angles.windows(2).take(99).all(|pair| pair.first() < pair.get(1)));
        assert!((angle_at(&sums, 1.25) - angle_at(&sums, 0.25)).abs() < 1e-9);
    }

    /// The legend has its corner kept where it takes little of the star's area, and the star's
    /// edge goes round it, so no dot or line reaches it; in a small star it is not kept.
    #[test]
    fn legend_corner_kept_when_cheap() {
        let centre = centred(0.0, 0.0, None);
        assert!(outline(64, 22, Geometry { x: 32.0, y: 22.0, ..centre }).2.is_none());
        let (at, _, corner) = outline(88, 39, Geometry { x: 44.0, y: 39.0, ..centre });
        assert_eq!(corner, Some((0, 34, 36, 5)));
        assert!(at.legend.is_some());

        let app = app();
        let _ = star(&app, 88, 39, Symbols::Braille);
        let layout = app.view.star.borrow();
        let layout = layout.as_ref().unwrap();
        let (x, y, width, height) = layout.legend.unwrap();
        assert_eq!((x, y, width, height), (0, 34, 36, 5));
        assert!(layout.dots.iter().all(|dot| dot.x >= x + width || dot.y < y));
        for j in y..y + height {
            for i in x..x + width {
                assert!(!layout.grid.has_line(i, j), "a line at ({i}, {j})");
            }
        }
    }

    /// The first and last rows hold nothing but the legend, whether the height is odd or even and
    /// whether the star is large or small.
    #[test]
    fn first_and_last_rows_stay_blank() {
        let app = app();
        for (width, height) in [(64, 12), (64, 22), (64, 23), (88, 39), (88, 40), (120, 52), (200, 61)] {
            let buffer = star(&app, width, height, Symbols::Braille);
            let layout = app.view.star.borrow();
            let layout = layout.as_ref().unwrap();
            assert!(!layout.dots.is_empty());
            let legend = layout.legend.unwrap_or_default();
            for y in [0, i32::from(height) - 1] {
                for x in 0..i32::from(width) {
                    let in_legend =
                        x >= legend.0 && x < legend.0 + legend.2 && y >= legend.1 && y < legend.1 + legend.3;
                    let cell = &buffer[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())];
                    assert!(in_legend || cell.symbol() == " ", "{:?} at ({x}, {y}) of {width}x{height}", cell.symbol());
                }
            }
        }
    }

    /// A label may touch the legend's border, from above and from the side, and not cover it; it may
    /// take the second row and the last but one, not the first or the last.
    #[test]
    fn labels_run_up_to_the_legend_and_the_blank_rows() {
        let mut grid = Grid::new(88, 39);
        grid.block(0, 34, 36, 5);
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Inbound, since: 0, gone: None };
        let dot = Dot { id: 1, point, x: 60, y: 20, angle: 0.0 };
        let fit = |x: i32, y: i32| fits(&grid, &HashMap::new(), &dot, &[(x, y, 5)]);
        assert!(fit(10, 33) && fit(36, 35));
        assert!(!fit(10, 34) && !fit(35, 35));
        assert!(fit(50, 1) && fit(50, 37));
        assert!(!fit(50, 0) && !fit(50, 38));
    }

    /// The label of a lone dot of `kind` at (`x`, `y`) in an area of 80 by 41 with the centre in its
    /// middle and the cells `blocked` taken: its rows as column, row and text.
    fn label(kind: Kind, x: i32, y: i32, blocked: &[Cells]) -> Vec<(i32, i32, String)> {
        let mut grid = Grid::new(80, 41);
        for &(x, y, width, height) in blocked {
            grid.block(x, y, width, height);
        }
        let angle = (f64::from(x) - 40.0).atan2(2.0 * (20.0 - f64::from(y)));
        let point = Point { around: 0.0, distance: 1.0, kind, since: 0, gone: None };
        let app = app();
        let mut peer = app.overview.as_ref().unwrap().peer_list.peers().first().unwrap().clone();
        (peer.pingtime, peer.synced_blocks, peer.inbound) = (Some(0.123), 5, kind == Kind::Inbound);
        (peer.subver, peer.network) = ("/Satoshi:29.0.0/".to_owned(), "ipv4".to_owned());
        peer.transport_protocol_type = "v2".to_owned();
        let dots = [Dot { id: 7, point, x, y, angle }];
        let labels = place_labels(&mut grid, &dots, &HashMap::new(), &HashMap::from([(7, &peer)]), Some(5), None);
        let text = |row: &Row| row.segments.iter().map(|(text, _)| text.as_str()).collect::<String>();
        labels.get(&7).map_or_else(Vec::new, |label| label.iter().map(|row| (row.x, row.y, text(row))).collect())
    }

    /// `rows` as [`label`] gives them.
    fn rows(rows: &[(i32, i32, &str)]) -> Vec<(i32, i32, String)> {
        rows.iter().map(|&(x, y, text)| (x, y, text.to_owned())).collect()
    }

    /// A label goes on the side of its dot away from the centre, the id next to the dot with the ping
    /// on its far side, and the client below, ending at the dot on the left; an inbound peer has none.
    #[test]
    fn labels_grow_toward_the_side() {
        let client = "29.0 ip4 v2";
        assert_eq!(label(Kind::Full, 60, 10, &[]), rows(&[(61, 10, "#7 123ms"), (61, 11, client)]));
        assert_eq!(label(Kind::Full, 20, 10, &[]), rows(&[(12, 10, "123ms #7"), (9, 11, client)]));
        assert_eq!(label(Kind::Inbound, 60, 10, &[]), rows(&[(61, 10, "#7 123ms")]));
        assert_eq!(label(Kind::Inbound, 20, 10, &[]), rows(&[(12, 10, "123ms #7")]));
    }

    /// Without room for all of it a label keeps what fits where it is, rather than go elsewhere: the
    /// client only goes below, and the ping only by an id on the side away from the centre.
    #[test]
    fn labels_shrink_in_place() {
        assert_eq!(label(Kind::Full, 60, 10, &[(0, 11, 80, 1)]), rows(&[(61, 10, "#7 123ms")]));
        assert_eq!(label(Kind::Full, 60, 10, &[(66, 10, 1, 1)]), rows(&[(61, 10, "#7")]));
        assert_eq!(label(Kind::Full, 20, 10, &[(14, 10, 1, 1)]), rows(&[(18, 10, "#7")]));
        assert_eq!(label(Kind::Full, 60, 10, &[(61, 10, 1, 1)]), rows(&[(58, 10, "#7")]));
        assert_eq!(label(Kind::Full, 20, 10, &[(19, 10, 1, 1)]), rows(&[(21, 10, "#7")]));
    }

    /// With no room beside its dot an id goes above or below it, away from the centre first: in the
    /// middle of the dot's column, or to the side of it that is free.
    #[test]
    fn ids_go_above_or_below() {
        let sides = |y: i32| [(0, y, 40, 1), (41, y, 39, 1)];
        assert_eq!(label(Kind::Full, 40, 8, &sides(8)), rows(&[(39, 7, "#7")]));
        assert_eq!(label(Kind::Full, 40, 32, &sides(32)), rows(&[(39, 33, "#7")]));
        let [left, right] = sides(8);
        assert_eq!(label(Kind::Full, 40, 8, &[left, right, (0, 7, 40, 1)]), rows(&[(40, 7, "#7")]));
        assert_eq!(label(Kind::Full, 40, 8, &[left, right, (0, 7, 80, 1)]), rows(&[(39, 9, "#7")]));
    }

    /// Beyond the cells its id covers, a label covers a few of other peers' lines to show the ping or
    /// the client, and no more; the id has no such limit.
    #[test]
    fn labels_cover_few_line_cells() {
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let dot = Dot { id: 7, point, x: 60, y: 10, angle: std::f64::consts::FRAC_PI_2 };
        let app = app();
        let peer = app.overview.as_ref().unwrap().peer_list.peers().first().unwrap();
        // The length of each row of the label, with lines through `lines` of the cells from the id on
        // and through `below` of those on the row below.
        let lens = |lines: i32, below: i32| {
            let mut grid = Grid::new(120, 41);
            for (y, count) in [(10, lines), (11, below)] {
                for x in 61..61 + count {
                    let cell = grid.index(x, y).unwrap();
                    grid.activity[cell] = Some(Activity::Idle);
                }
            }
            let labels = place_labels(&mut grid, &[dot], &HashMap::new(), &HashMap::from([(7, peer)]), None, None);
            labels[&7].iter().map(Row::len).collect::<Vec<_>>()
        };
        let all = lens(0, 0);
        let (first, id) = (all[0], 2);
        assert_eq!(all.len(), 2);
        assert_eq!((lens(6, 0), lens(4, 2), lens(0, 4)), (all.clone(), all.clone(), all));
        assert_eq!((lens(6, 1), lens(4, 3), lens(0, 5)), (vec![first], vec![first], vec![first]));
        assert_eq!(lens(7, 0), [id]);
    }

    /// Every peer has its turn for the ping before any gets the client: one lower in the order keeps
    /// its ping where the client of one before it would go.
    #[test]
    fn pings_come_before_clients() {
        let at = |id: u64, x: i32, y: i32, angle: f64| {
            let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: id, gone: None };
            Dot { id, point, x, y, angle }
        };
        let app = app();
        let mut peer = app.overview.as_ref().unwrap().peer_list.peers().first().unwrap().clone();
        (peer.pingtime, peer.subver, peer.network) = (Some(0.123), "/Satoshi:29.0.0/".to_owned(), "ipv4".to_owned());
        let right = std::f64::consts::FRAC_PI_2;
        let dots = [at(1, 60, 10, right), at(2, 80, 11, -right)];
        let info = HashMap::from([(1, &peer), (2, &peer)]);
        let labels = place_labels(&mut Grid::new(120, 41), &dots, &HashMap::new(), &info, None, None);
        let spans = |id: u64| labels[&id].iter().map(Row::span).collect::<Vec<_>>();
        assert_eq!(spans(1), [(61, 10, 8)]);
        assert_eq!(spans(2), [(72, 11, 8), (69, 12, 11)]);
    }

    /// A disconnected peer's id goes beside its dot or nowhere.
    #[test]
    fn gone_peers_ids_stay_beside() {
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: Some(5) };
        let dot = Dot { id: 7, point, x: 60, y: 10, angle: 1.0 };
        let mut grid = Grid::new(120, 41);
        let mut place = || place_labels(&mut grid, &[dot], &HashMap::new(), &HashMap::new(), None, None);
        assert_eq!(place()[&7].iter().map(Row::span).collect::<Vec<_>>(), [(61, 10, 2)]);
        let mut grid = Grid::new(120, 41);
        grid.block(0, 10, 120, 1);
        assert!(place_labels(&mut grid, &[dot], &HashMap::new(), &HashMap::new(), None, None).is_empty());
        // It goes right below another label only when that has one row, and right above its first row.
        let beside = |other: &[Span]| {
            let row = |&(x, y, len): &Span| Row {
                x,
                y,
                segments: vec![("x".repeat(usize::try_from(len).unwrap()), Ink::Faint)],
            };
            let (mut grid, mut placed) = (Grid::new(120, 41), BTreeMap::new());
            claim(&mut grid, &mut placed, 1, other.iter().map(row).collect());
            place_id(&mut grid, &mut placed, &HashMap::new(), &dot, false);
            placed[&7][0].x
        };
        assert_eq!([beside(&[(61, 9, 1)]), beside(&[(61, 11, 1)]), beside(&[(61, 11, 1), (61, 12, 1)])], [61; 3]);
        assert_eq!(beside(&[(61, 8, 1), (61, 9, 1)]), 58);
        // Also where one row is longer than the other and alone reaches over or under the id.
        assert_eq!(beside(&[(61, 9, 14), (70, 10, 5)]), 58);
        assert_eq!(beside(&[(70, 10, 5), (61, 11, 14)]), 58);
    }

    /// Where two disconnected peers have room for one id, the latest gone gets it.
    #[test]
    fn the_latest_gone_shows_first() {
        let dot = |id: u64, gone: u64, x: i32, angle: f64| {
            let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: Some(gone) };
            Dot { id, point, x, y: 10, angle }
        };
        // Four free cells between the dots, and none on their other sides.
        for (first, second, shown) in [(5, 9, 2), (9, 5, 1)] {
            let mut grid = Grid::new(80, 41);
            grid.block(0, 10, 40, 1);
            grid.block(45, 10, 35, 1);
            let dots = [dot(1, first, 39, 1.0), dot(2, second, 45, -1.0)];
            let labels = place_labels(&mut grid, &dots, &HashMap::new(), &HashMap::new(), None, None);
            assert_eq!(labels.keys().copied().collect::<Vec<_>>(), [shown]);
        }
    }

    /// The cell either side of a label loses the lines of others and keeps the peer's own.
    #[test]
    fn labels_leave_their_own_line_whole() {
        let mut grid = Grid::new(80, 41);
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let dot = Dot { id: 7, point, x: 40, y: 10, angle: 0.0 };
        // Straight down from the dot, and another line down past the end of the id.
        let [own, other] = [40, 43].map(|x| grid.index(x, 11).unwrap());
        let beside = grid.index(43, 10).unwrap();
        for k in [own, other, beside] {
            (grid.bits[k], grid.activity[k]) = (1, Some(Activity::Idle));
        }
        let rows = |y: i32, len: usize| Row { x: 41, y, segments: vec![("x".repeat(len), Ink::Faint)] };
        let placed = BTreeMap::from([(dot.id, vec![rows(10, 2), rows(11, 2)])]);
        clear_margins(&mut grid, &HashMap::from([(7, vec![own])]), &placed);
        assert_eq!([own, other, beside].map(|k| grid.activity[k].is_some()), [true, false, false]);
        assert_eq!([own, other, beside].map(|k| grid.bits[k]), [1, 0, 0]);
    }

    /// The last ping as labels show it, with the blocks the peer is behind.
    #[test]
    fn pings_read_well() {
        let app = app();
        let mut peer = app.overview.as_ref().unwrap().peer_list.peers().first().unwrap().clone();
        peer.synced_blocks = 5;
        let mut text = |ping: Option<f64>, tip: u64| {
            peer.pingtime = ping;
            ping_line(&peer, Some(tip)).into_iter().map(|(text, _)| text).collect::<String>()
        };
        assert_eq!(
            [0.0, 0.0424, 0.9994, 0.9996, 12.34].map(|s| text(Some(s), 5)),
            ["0ms", "42ms", "999ms", "1.0s", "12.3s"]
        );
        assert_eq!([None, Some(-0.5), Some(f64::INFINITY)].map(|s| text(s, 5)), ["–"; 3]);
        assert_eq!((text(Some(0.2), 8), text(Some(0.2), 3)), ("200ms -3".to_owned(), "200ms".to_owned()));
    }

    /// A label keeps off its own line and a cell away from other dots, though it touches its own.
    #[test]
    fn labels_keep_off_their_line_and_other_dots() {
        let mut grid = Grid::new(80, 41);
        let other = grid.index(50, 20).unwrap();
        grid.dots[other] = true;
        grid.blocked[other] = true;
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let dot = Dot { id: 2, point, x: 40, y: 20, angle: 1.0 };
        let own = HashMap::from([(2, vec![grid.index(43, 21).unwrap()]), (3, vec![grid.index(43, 22).unwrap()])]);
        let fit = |x: i32, y: i32| fits(&grid, &own, &dot, &[(x, y, 5)]);
        assert!(fit(41, 20) && fit(44, 20) && !fit(45, 20) && !fit(51, 20) && fit(52, 20));
        assert!(!fit(41, 21) && !fit(39, 21) && fit(44, 21) && fit(38, 21) && fit(41, 22));
    }

    /// Nothing touches a label's second row but at the corners, nor the first from below; another
    /// label may end right above the first. On the same row two cells stay blank between labels.
    #[test]
    fn second_rows_stand_clear() {
        let mut grid = Grid::new(80, 41);
        for x in 10..15 {
            let cell = grid.index(x, 5).unwrap();
            grid.labels[cell] = Some(1);
        }
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let dot = Dot { id: 2, point, x: 40, y: 20, angle: 0.0 };
        let fit = |x: i32, y: i32| fits(&grid, &HashMap::new(), &dot, &[(x, y, 5), (x, y + 1, 5)]);
        assert!(fit(10, 6) && fit(15, 3) && fit(5, 3));
        assert!(!fit(14, 3) && !fit(6, 3));
        assert!(fit(17, 5) && !fit(16, 5) && fit(3, 5) && !fit(4, 5));
        // Rows of different lengths, the second or the first past the other.
        let fit = |first: Span, second: Span| fits(&grid, &HashMap::new(), &dot, &[first, second]);
        assert!(fit((17, 5, 5), (15, 6, 7)) && !fit((17, 5, 5), (14, 6, 8)));
        assert!(fit((15, 4, 9), (17, 5, 5)) && !fit((14, 4, 9), (17, 5, 5)));
    }

    /// A star too crowded for every dot to find a free cell still leaves the kept legend corner
    /// alone: a dot that would land in it is left out.
    #[test]
    fn crowded_dots_keep_out_of_the_legend() {
        let mut grid = Grid::new(88, 39);
        let (bx, by, centre_width) = (36, 17, 17);
        grid.block(bx, by, centre_width, CENTRE_HEIGHT);
        let centre = Geometry {
            x: f64::from(bx) + f64::from(centre_width) / 2.0,
            y: (f64::from(by) + f64::from(CENTRE_HEIGHT) / 2.0) * 2.0,
            half_width: f64::from(centre_width) / 2.0,
            near: 11.5,
            reach_x: 0.0,
            reach_up: 0.0,
            reach_down: 0.0,
            legend: None,
        };
        let (at, sums, corner) = outline(88, 39, centre);
        let (x, y, width, height) = corner.unwrap();
        grid.block(x, y, width, height);
        let points: BTreeMap<u64, Point> = (0..1000_u32)
            .map(|i| {
                let around = (f64::from(i) * 0.618_034).rem_euclid(1.0);
                let distance = ((f64::from(i % 97) + 0.5) / 97.0).sqrt();
                (u64::from(i), Point { around, distance, kind: Kind::Inbound, since: 0, gone: None })
            })
            .collect();
        let dots = place_dots(&mut grid, &points, at, &sums);
        assert!(dots.len() > 300);
        let inside: Vec<(i32, i32)> = dots
            .iter()
            .map(|dot| (dot.x, dot.y))
            .filter(|&(i, j)| i >= x && i < x + width && j >= y && j < y + height)
            .collect();
        assert!(inside.is_empty(), "dots in the legend: {inside:?}");
        let on_panel =
            |dot: &Dot| (bx..bx + centre_width).contains(&dot.x) && (by..by + CENTRE_HEIGHT).contains(&dot.y);
        assert!(!dots.iter().any(on_panel), "a dot on the centre panel");
        let cells: HashSet<(i32, i32)> = dots.iter().map(|dot| (dot.x, dot.y)).collect();
        assert_eq!(cells.len(), dots.len(), "two dots in a cell");
        assert!(dots.iter().all(|dot| dot.y > 0 && dot.y < 38), "a dot in the first or the last row");
    }

    /// Straight up and straight down, the star reaches the second row and the last but one, with the
    /// centre in the middle of an odd height and half a row below the middle of an even one.
    #[test]
    fn reach_ends_a_row_short_of_the_area() {
        for (height, y) in [(39, 39.0), (40, 41.0)] {
            let at = outline(88, height, Geometry { x: 44.0, y, ..centred(0.0, 0.0, None) }).0;
            let row = |angle: f64| floor((at.y - reach(at, angle) * angle.cos()) / 2.0);
            assert_eq!((row(0.0), row(std::f64::consts::PI)), (1, i32::from(height) - 2));
        }
    }

    /// A dot whose cell is taken goes nearer or farther and keeps its angle: outward and inward from
    /// the middle, inward from the edge, outward from the nearest circle.
    #[test]
    fn taken_dots_keep_their_angle() {
        let at = centred(50.0, 38.0, None);
        let sums = area(at);
        for around in [0.0, 0.1, 0.25, 0.4, 0.8] {
            for distance in [0.0, 0.5, 1.0] {
                let point = Point { around, distance, kind: Kind::Full, since: 0, gone: None };
                let points: BTreeMap<u64, Point> = (1..=5).map(|id| (id, point)).collect();
                let dots = place_dots(&mut Grid::new(120, 41), &points, at, &sums);
                assert_eq!(dots.len(), 5);
                let cells: HashSet<(i32, i32)> = dots.iter().map(|dot| (dot.x, dot.y)).collect();
                assert_eq!(cells.len(), 5);
                assert!(dots.iter().all(|dot| dot.angle == angle_at(&sums, around)), "{around} {distance}: {dots:?}");
            }
        }
    }

    /// Only with its whole ray taken does a dot turn, by as little as finds it a cell.
    #[test]
    fn dots_turn_when_their_ray_is_full() {
        let at = centred(50.0, 38.0, None);
        let sums = area(at);
        let point = Point { around: 0.25, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let mut grid = Grid::new(120, 41);
        // The ray runs to the right from the centre, between these two rows.
        grid.block(60, 19, 60, 2);
        let dots = place_dots(&mut grid, &BTreeMap::from([(1, point)]), at, &sums);
        let turn = dots.first().unwrap().angle - angle_at(&sums, 0.25);
        assert!(turn != 0.0 && turn.abs() < 0.1, "turned by {turn}");
        assert!([18, 21].contains(&dots.first().unwrap().y));
    }

    /// A dot that turns onto a ray ending nearer than it belongs takes the farthest free cell there,
    /// or one nearer still, down to the nearest circle.
    #[test]
    fn dots_turn_onto_shorter_rays() {
        let at = centred(50.0, 38.0, None);
        let corner = 50.0_f64.atan2(38.0);
        let radius = reach(at, corner);
        // Everything but one cell of a ray beside the corner's, next to the nearest circle.
        let angle = corner + 0.9 / radius;
        assert!(reach(at, angle) < radius);
        let (x, y) = cell_at(at, angle.sin_cos(), at.near);
        assert_ne!(cell_at(at, corner.sin_cos(), at.near), (x, y));
        let mut grid = Grid::new(120, 41);
        let taken: Vec<(i32, i32)> =
            (0..41).flat_map(|j| (0..120).map(move |i| (i, j))).filter(|&(i, j)| j != y || (i - x).abs() > 1).collect();
        for (i, j) in taken {
            grid.block(i, j, 1, 1);
        }
        assert_eq!(free_cell(&grid, at, corner, radius), Some((x, y, angle)));
        // With that one taken too there is no room anywhere.
        grid.block(x, y, 1, 1);
        assert_eq!(free_cell(&grid, at, corner, radius), None);
        // On an empty ray it takes the end.
        let mut grid = Grid::new(120, 41);
        for step in 0..400 {
            let (x, y) = cell_at(at, corner.sin_cos(), f64::from(step) / 400.0 * radius);
            grid.block(x, y, 1, 1);
        }
        let (x, y, turned) = free_cell(&grid, at, corner, radius).unwrap();
        assert_ne!(turned, corner);
        let edge = reach(at, turned);
        assert!((0..4).map(f64::from).any(|step| cell_at(at, turned.sin_cos(), edge - step) == (x, y)));
    }

    /// A dot looks for a free cell as far as both ends of its ray, also where whole cells from the
    /// place it belongs at don't end there.
    #[test]
    fn dots_reach_both_ends_of_their_ray() {
        let right = std::f64::consts::FRAC_PI_2;
        let at = Geometry { near: 10.5, ..centred(50.2, 38.0, None) };
        for (radius, taken, x) in [(50.2, 72..120, 70), (10.5, 60..109, 110)] {
            let mut grid = Grid::new(120, 41);
            for x in taken {
                grid.block(x, 0, 1, 41);
            }
            let (found, _, angle) = free_cell(&grid, at, right, radius).unwrap();
            assert_eq!((found, angle), (x, right));
        }
        // And no farther: the only free cells are past the edge.
        let at = Geometry { near: 10.5, ..centred(49.9, 38.0, None) };
        let mut grid = Grid::new(120, 41);
        grid.block(0, 0, 109, 41);
        assert_eq!(free_cell(&grid, at, right, 10.5), None);
    }

    /// In an area narrower or lower than the star's shortest reach, a dot that belongs past the area
    /// comes in along its ray, on every side alike.
    #[test]
    fn dots_past_the_area_come_in() {
        let at = Geometry { x: 13.0, y: 22.0, ..centred(13.0, 20.0, None) };
        let point = Point { around: 0.0, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        for (around, x) in [(0.25, 25), (0.75, 0)] {
            let sums = area(at);
            let points = BTreeMap::from([(1, Point { around, ..point })]);
            let dots = place_dots(&mut Grid::new(26, 22), &points, at, &sums);
            assert_eq!(dots.iter().map(|dot| dot.x).collect::<Vec<_>>(), [x]);
        }
    }

    /// The centre panel's width changes with its text, and the star stays as it is: the same legend,
    /// and every dot at the same angle, with none on the panel or close to it. At 78 by 31 the
    /// legend's corner would be kept with one width and not with the next if its cost counted the
    /// panel.
    #[test]
    fn the_centre_panel_turns_no_dot() {
        let mut app = app();
        for (width, height) in [(78, 31), (80, 22), (88, 39), (121, 40)] {
            let mut before: Option<Vec<(u64, f64)>> = None;
            let mut legends = HashSet::new();
            let mut widths = HashSet::new();
            // Widths both even and odd: an odd one has its centre half a cell off an even area's.
            for (connections, out) in [(1, 1), (10, 9), (10, 10), (100, 99), (1000, 1000), (u32::MAX, u32::MAX)] {
                let network = app.overview.as_mut().unwrap().network.as_mut().unwrap();
                (network.connections_in, network.connections_out) = (connections, out);
                let _ = star(&app, width, height, Symbols::Braille);
                let layout = app.view.star.borrow();
                let layout = layout.as_ref().unwrap();
                let ((bx, by), centre_width) = (layout.centre, layout.key.centre_width);
                let near_panel = |dot: &Dot| {
                    (bx - 2..bx + centre_width + 2).contains(&dot.x)
                        && (by - 2..by + CENTRE_HEIGHT + 2).contains(&dot.y)
                };
                assert!(!layout.dots.iter().any(near_panel), "{width}x{height}, {centre_width}");
                if connections == u32::MAX {
                    // So wide that some rays are too short for their dots, which turn.
                    continue;
                }
                let angles: Vec<(u64, f64)> = layout.dots.iter().map(|dot| (dot.id, dot.angle)).collect();
                assert!(angles.len() > 5);
                assert_eq!(before.get_or_insert_with(|| angles.clone()), &angles, "{width}x{height}, {centre_width}");
                legends.insert(layout.legend);
                widths.insert(centre_width);
            }
            assert!(widths.len() > 2);
            assert_eq!(legends.len(), 1, "{width}x{height}: {legends:?}");
        }
    }

    /// A dot that would land in the last row moves nearer, to the row above, rather than being left out.
    #[test]
    fn dots_move_off_the_last_row() {
        let at = centred(50.0, 38.5, None);
        let sums = area(at);
        let point = Point { around: 0.5, distance: 1.0, kind: Kind::Full, since: 0, gone: None };
        let mut grid = Grid::new(120, 40);
        let dots = place_dots(&mut grid, &BTreeMap::from([(1, point)]), at, &sums);
        assert_eq!(dots.iter().map(|dot| dot.y).collect::<Vec<_>>(), [38]);
    }

    /// The layout is kept while what it depends on stays the same, and laid out again when any of
    /// it changes: the size, the symbols, `--hide-addresses`, the tip, a new reading of the peers,
    /// the centre panel's width.
    #[test]
    fn layout_kept_until_its_inputs_change() {
        let mut app = app();
        assert!(labelled(&star(&app, 120, 40, Symbols::Braille)));
        forget_labels(&app);
        assert!(!labelled(&star(&app, 120, 40, Symbols::Braille)));
        let first = key(&app);

        assert!(labelled(&star(&app, 121, 40, Symbols::Braille)));
        forget_labels(&app);
        assert!(labelled(&star(&app, 120, 40, Symbols::Tty)));
        assert_eq!(key(&app), LayoutKey { symbols: Symbols::Tty, ..first });
        forget_labels(&app);

        app.hide_addresses = true;
        assert!(labelled(&star(&app, 120, 40, Symbols::Tty)));
        assert_eq!(key(&app), LayoutKey { symbols: Symbols::Tty, hide_addresses: true, ..first });
        forget_labels(&app);

        let overview = app.overview.as_mut().unwrap();
        let tip = overview.chain.as_mut().unwrap();
        tip.blocks += 1;
        let tip = Some(tip.blocks);
        assert!(labelled(&star(&app, 120, 40, Symbols::Tty)));
        assert_eq!(key(&app), LayoutKey { symbols: Symbols::Tty, hide_addresses: true, tip, ..first });
        forget_labels(&app);

        let list = Arc::make_mut(&mut app.overview.as_mut().unwrap().peer_list);
        list.update(list.peers().to_vec(), 1000.0, app.now);
        let generation = list.star().generation();
        assert!(labelled(&star(&app, 120, 40, Symbols::Tty)));
        assert_eq!(key(&app), LayoutKey { symbols: Symbols::Tty, hide_addresses: true, tip, generation, ..first });
        forget_labels(&app);

        app.overview.as_mut().unwrap().network.as_mut().unwrap().connections_out = 1000;
        assert!(labelled(&star(&app, 120, 40, Symbols::Tty)));
        assert!(key(&app).centre_width > first.centre_width);
    }

    /// A kept layout is painted for the clock of the draw: the block age counts on, the centre's
    /// border is lit for a while after a new block and then not, and the dots keep their type's
    /// shade however long their peers stay connected.
    #[test]
    fn kept_layout_follows_the_clock() {
        let mut app = app();
        let theme = Theme::new(&Source::Terminal, Depth::C256, &Default::default());
        let text = |buffer: &Buffer| buffer.content().iter().map(|cell| cell.symbol()).collect::<String>();
        app.overview.as_mut().unwrap().new_block_at = Some(app.now - 2);
        let lit = star(&app, 120, 40, Symbols::Braille);
        let first = key(&app);
        let (bx, by) = app.view.star.borrow().as_ref().unwrap().centre;
        let border = |buffer: &Buffer| buffer[(u16::try_from(bx).unwrap(), u16::try_from(by).unwrap())].fg;
        assert!(text(&lit).contains("2s ago") && app.view.ticking.get());
        assert_eq!(Some(border(&lit)), fg(theme.star.line_block).fg);

        // Drawn again from the kept layout: still lit, and asking for the next second.
        app.view.ticking.set(false);
        app.now += 1;
        let still = star(&app, 120, 40, Symbols::Braille);
        assert_eq!(key(&app), first);
        assert!(text(&still).contains("3s ago") && app.view.ticking.get());
        assert_eq!(Some(border(&still)), fg(theme.star.line_block).fg);
        app.now += 8;
        let unlit = star(&app, 120, 40, Symbols::Braille);
        assert_eq!(key(&app), first);
        assert!(text(&unlit).contains("11s ago"));
        assert_eq!(Some(border(&unlit)), fg(theme.accent.chain).fg);

        // Two days on, every connected peer's dot has the shade it had at first: its type's.
        app.now += 2 * 86_400;
        let later = star(&app, 120, 40, Symbols::Braille);
        let layout = app.view.star.borrow();
        let layout = layout.as_ref().unwrap();
        assert_eq!(layout.key.generation, first.generation);
        let shade = |buffer: &Buffer, dot: &Dot| {
            let cell = &buffer[(u16::try_from(dot.x).unwrap(), u16::try_from(dot.y).unwrap())];
            (Some(cell.fg), cell.modifier)
        };
        let connected: Vec<&Dot> = layout.dots.iter().filter(|dot| dot.connected()).collect();
        assert!(!connected.is_empty());
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: app.now };
        for dot in connected {
            let own = shade_style(shades(&ctx, dot.point.kind).connected);
            assert_eq!(shade(&unlit, dot), (own.fg, own.add_modifier));
            assert_eq!(shade(&later, dot), shade(&unlit, dot));
        }
    }

    /// Labels are painted in their colours for the draw: a connected peer's id bold in its dot's
    /// shade, a gone peer's id in its dot's shade and not bold, the ping faint, and the blocks a
    /// peer is behind the tip as a warning.
    #[test]
    fn label_colours() {
        let mut app = app();
        // Five blocks the peers haven't caught up with.
        app.overview.as_mut().unwrap().chain.as_mut().unwrap().blocks += 5;
        let theme = Theme::new(&Source::Terminal, Depth::C256, &Default::default());
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: app.now };
        let buffer = star(&app, 240, 67, Symbols::Braille);
        let layout = app.view.star.borrow();
        let layout = layout.as_ref().unwrap();
        let look = |cell: &ratatui::buffer::Cell| (Some(cell.fg), cell.modifier);
        let mut seen = [0; 4];
        for (id, placed) in &layout.labels {
            let dot = layout.dots.iter().find(|dot| dot.id == *id).unwrap();
            let (_, shade) = dot_look(&ctx, dot, layout.block_peer);
            for row in placed {
                let mut x = row.x;
                for (text, ink) in &row.segments {
                    let cell = &buffer[(u16::try_from(x).unwrap(), u16::try_from(row.y).unwrap())];
                    let expected = match ink {
                        Ink::Dot if dot.connected() => shade.add_modifier(Modifier::BOLD),
                        Ink::Dot => shade,
                        Ink::Faint => ctx.styles.faint,
                        Ink::Warning => ctx.styles.warning,
                    };
                    assert_eq!(look(cell), (expected.fg, expected.add_modifier), "#{id} {text:?}");
                    let kind = match ink {
                        Ink::Dot if dot.connected() => 0,
                        Ink::Dot => 1,
                        Ink::Faint => 2,
                        Ink::Warning => 3,
                    };
                    if let Some(count) = seen.get_mut(kind) {
                        *count += 1;
                    }
                    x += Row { x: 0, y: 0, segments: vec![(text.clone(), *ink)] }.len();
                }
            }
        }
        assert!(seen.iter().all(|&count| count > 0), "{seen:?}");
    }

    /// Connected peers of every type draw with the exact style of their legend entry at any age
    /// (a few seconds old and over a day old), and manual never shares a style with other, so a
    /// newly connected peer never reads as another type.
    #[test]
    fn dots_match_their_legend_at_any_age() {
        let mut app = app();
        let template = app.overview.as_ref().unwrap().peer_list.peers().first().unwrap().clone();
        let types = [
            (Kind::Full, "outbound-full-relay", "full"),
            (Kind::Block, "block-relay-only", "block"),
            (Kind::Manual, "manual", "manual"),
            (Kind::Inbound, "inbound", "inbound"),
            (Kind::Other, "feeler", "other"),
        ];
        let mut peers = Vec::new();
        for (i, &(_, connection_type, _)) in types.iter().enumerate() {
            for (j, age) in [5_u64, 2 * 86_400].into_iter().enumerate() {
                let mut peer = template.clone();
                peer.id = u64::try_from(i * 2 + j + 1).unwrap();
                peer.connection_type = connection_type.to_owned();
                peer.inbound = connection_type == "inbound";
                peer.conntime = app.now - age;
                peers.push(peer);
            }
        }
        let mut list = peers::PeerList::default();
        list.update(peers, 0.0, app.now);
        app.overview.as_mut().unwrap().peer_list = Arc::new(list);

        let frappe = crate::ui::theme::bundled::find("catppuccin-frappe").unwrap();
        let frappe = Source::Scheme { name: frappe.name.to_owned(), scheme: frappe.scheme };
        let themes = [
            Theme::new(&Source::Terminal, Depth::C16, &Default::default()),
            Theme::new(&frappe, Depth::Truecolor, &Default::default()),
            Theme::new(&frappe, Depth::C256, &Default::default()),
        ];
        let symbol = dot_symbols(Symbols::Braille).0;
        for theme in &themes {
            let ctx = Ctx { app: &app, theme, styles: theme.styles(), symbols: Symbols::Braille, now: app.now };
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
            terminal.draw(|frame| draw(frame, frame.area(), &ctx)).unwrap();
            let buffer = terminal.backend().buffer();
            let layout = app.view.star.borrow();
            let layout = layout.as_ref().unwrap();
            assert_eq!(layout.dots.len(), types.len() * 2);
            let (lx, ly, lw, lh) = layout.legend.unwrap();
            let cell = |x: i32, y: i32| &buffer[(u16::try_from(x).unwrap(), u16::try_from(y).unwrap())];
            let legend_style = |name: &str| {
                let needle = format!("{symbol} {name} ");
                (ly + 1..ly + lh - 1)
                    .find_map(|y| {
                        let row: String = (lx..lx + lw).map(|x| cell(x, y).symbol()).collect();
                        let before = row.split_once(&needle)?.0.chars().count();
                        Some(cell(lx + i32::try_from(before).unwrap(), y).style())
                    })
                    .unwrap()
            };
            for &(kind, _, name) in &types {
                let expected = legend_style(name);
                let matching: Vec<&Dot> = layout.dots.iter().filter(|dot| dot.point.kind == kind).collect();
                assert_eq!(matching.len(), 2, "{} {name}", theme.name);
                for dot in matching {
                    assert_eq!(cell(dot.x, dot.y).style(), expected, "{} {name} #{}", theme.name, dot.id);
                }
            }
            assert_ne!(legend_style("manual"), legend_style("other"), "{}", theme.name);
        }
    }
}
