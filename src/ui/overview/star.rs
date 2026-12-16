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
//! - Dots take the connection type's colour, paler for younger connections. A peer gone in the
//!   last minute is a hollow dot without a line.
//! - Lines are orange to the peer of the latest block, cyan to peers that sent new transactions
//!   since the last reading, faint otherwise, and stop at the centre panel and short of the dot.
//!   Where lines share a cell, it shows only the strongest one's dots, as a cell has one colour.
//! - Labels go by importance: the latest block's peer, outbound full relay, block relay, manual,
//!   inbound, the rest, the oldest connection first. Every connected peer first gets its id beside
//!   its dot where it fits; then ids grow, by the same order, into the ping and, for outbound
//!   peers, the client, network and transport, all starting in the id's column. Disconnected peers
//!   keep their id where room is left. A label may cover other peers' lines, never a dot, the
//!   centre, the legend, another label or its own line, and keeps two blank cells from another
//!   label on its row.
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

/// The ages, in seconds, at which a connection's dot gets a step stronger: ten minutes, an hour, a
/// day.
const AGE_STEPS: [u64; 3] = [600, 3600, 86_400];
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
/// takes the theme and the clock of the draw.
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
    segments: Vec<Segment>,
}

impl Row {
    /// How many cells it takes.
    fn len(&self) -> i32 {
        let chars: usize = self.segments.iter().map(|(text, _)| text.chars().count()).sum();
        i32::try_from(chars).unwrap_or(i32::MAX)
    }
}

/// A peer's label texts: the id, then the ping and the client where the peer is known.
type Texts = (Vec<Segment>, Option<(Vec<Segment>, Vec<Segment>)>);

/// A label placed.
#[derive(Clone, Debug)]
struct Placed {
    /// Its lines.
    rows: Vec<Row>,
    /// Which side of the dot it is on, if beside it rather than above or below.
    right: Option<bool>,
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

/// How strong a connection's dot is after `age` seconds: 0 to 3.
fn age_step(age: u64) -> usize {
    AGE_STEPS.iter().filter(|&&step| age >= step).count()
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
/// block age, the centre's border and the dots' shades follow the clock.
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
    /// The labels, by peer.
    labels: BTreeMap<u64, Placed>,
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
    let geometry = Geometry { half_width: centre.half_width, near: centre.near, ..outlined };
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
            put(buffer, x, y, &symbol, line_style(activity));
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
    for (id, placed) in labels {
        // The id takes its dot's shade for the dot's age now, bold while connected.
        let dot = dots.binary_search_by_key(id, |dot| dot.id).ok().and_then(|i| dots.get(i));
        let id_style = dot.map_or(ctx.styles.faint, |dot| {
            let (_, style) = dot_look(ctx, dot, block_peer);
            if dot.connected() { style.add_modifier(Modifier::BOLD) } else { style }
        });
        for row in &placed.rows {
            let len = row.len();
            for i in [-1, len] {
                let (x, y) = (row.x + i, row.y);
                if grid.inside(x, y) && !grid.is_dot(x, y) && grid.label(x, y).is_none() && !grid.is_blocked(x, y) {
                    put(buffer, x, y, " ", ctx.styles.base);
                }
            }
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
/// its share of the way to the edge there, or in the free cell nearest to that. Dots that fall
/// outside the area, and those with no free cell within reach, are left out.
fn place_dots(grid: &mut Grid, points: &BTreeMap<u64, Point>, at: Geometry, sums: &[f64]) -> Vec<Dot> {
    let mut dots = Vec::new();
    for (&id, point) in points {
        let angle = angle_at(sums, point.around);
        let radius = at.near + (reach(at, angle) - at.near) * point.distance;
        let (x, y) = cell_at(at, angle, radius);
        if !grid.inside(x, y) {
            continue;
        }
        let Some((x, y, angle)) = free_cell(grid, at, angle, radius) else { continue };
        grid.block(x, y, 1, 1);
        if let Some(cell) = grid.index(x, y).and_then(|i| grid.dots.get_mut(i)) {
            *cell = true;
        }
        dots.push(Dot { id, point: *point, x, y, angle });
    }
    dots
}

/// The cell `radius` out from the centre at `angle`.
fn cell_at(at: Geometry, angle: f64, radius: f64) -> (i32, i32) {
    (floor(at.x + radius * angle.sin()), floor((at.y - radius * angle.cos()) / 2.0))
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
        let edge = reach(at, angle);
        let steps = (0..).map(f64::from).take_while(|step| *step <= edge - at.near);
        steps
            .flat_map(|step| [radius + step, radius - step])
            .filter(|radius| (at.near..=edge).contains(radius))
            .map(|radius| cell_at(at, angle, radius))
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
fn line_symbol(symbols: Symbols, bits: u8) -> String {
    match symbols {
        Symbols::Braille => char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ').to_string(),
        Symbols::Block => "·".to_owned(),
        Symbols::Tty => ".".to_owned(),
    }
}

/// The legend's rows: a symbol, its style and its name, three of each.
fn legend_items(ctx: &Ctx<'_>) -> [[(String, Style, &'static str); 3]; 3] {
    let star = &ctx.theme.star;
    let (dot, gone) = dot_symbols(ctx.symbols);
    let oldest = |shades: &Shades| shade_style(shades.at(3));
    let line = |color| (line_symbol(ctx.symbols, LINE_SAMPLE), fg(color));
    let [(block_line, block_style), (tx_line, tx_style), (idle_line, idle_style)] =
        [line(star.line_block), line(star.line_tx), line(star.line_idle)];
    [
        [
            (dot.to_owned(), oldest(&star.full), "full"),
            (dot.to_owned(), oldest(&star.inbound), "inbound"),
            (dot.to_owned(), oldest(&star.other), "other"),
        ],
        [
            (dot.to_owned(), oldest(&star.block), "block"),
            (dot.to_owned(), oldest(&star.manual), "manual"),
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

/// A dot's symbol and style: its type's shade for its age, or the shade of a peer gone.
fn dot_look(ctx: &Ctx<'_>, dot: &Dot, block_peer: Option<u64>) -> (&'static str, Style) {
    let (connected, gone) = dot_symbols(ctx.symbols);
    match dot.point.gone {
        None => {
            (connected, shade_style(shades(ctx, dot.point.kind).at(age_step(ctx.now.saturating_sub(dot.point.since)))))
        }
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

/// The labels, placed in three passes: every connected peer's id, then the ids grown into more
/// lines, then the disconnected peers' ids.
fn place_labels(
    grid: &mut Grid,
    dots: &[Dot],
    own_lines: &HashMap<u64, Vec<usize>>,
    info: &HashMap<u64, &PeerInfo>,
    tip: Option<u64>,
    block_peer: Option<u64>,
) -> BTreeMap<u64, Placed> {
    let mut placed: BTreeMap<u64, Placed> = BTreeMap::new();
    let mut candidates: Vec<&Dot> = dots.iter().filter(|d| d.connected()).collect();
    candidates.sort_by_key(|d| label_rank(d, block_peer));
    // Each peer's texts, made once for all the places tried: the id, then the ping and the client
    // where the peer is known.
    let texts: HashMap<u64, Texts> = dots
        .iter()
        .map(|dot| {
            let more = info.get(&dot.id).map(|peer| {
                let client = format!(
                    "{} {} {}",
                    peers::client_short(&peer.subver),
                    peers::network_short(&peer.network),
                    if peer.transport_protocol_type == "v2" { "v2" } else { "v1" }
                );
                (ping_segments(peer, tip), vec![(client, Ink::Faint)])
            });
            (dot.id, (vec![(format!("#{}", dot.id), Ink::Dot)], more))
        })
        .collect();
    let id_segments = |dot: &Dot| texts.get(&dot.id).map(|(id, _)| id.clone()).unwrap_or_default();
    let variants = |dot: &Dot, right: bool, lines: usize| -> Vec<Vec<Row>> {
        let Some((id, more)) = texts.get(&dot.id) else { return Vec::new() };
        let id_len = Row { x: 0, y: 0, segments: id.clone() }.len();
        let x = if right { dot.x + 1 } else { dot.x - id_len };
        let row = |segments: Vec<Segment>, y: i32| Row { x, y, segments };
        let base = row(id.clone(), dot.y);
        let Some((ping, client)) = more.as_ref().filter(|_| lines > 0) else { return vec![vec![base]] };
        if lines == 1 {
            return vec![vec![base.clone(), row(ping.clone(), dot.y + 1)], vec![row(ping.clone(), dot.y - 1), base]];
        }
        vec![
            vec![base.clone(), row(ping.clone(), dot.y + 1), row(client.clone(), dot.y + 2)],
            vec![row(client.clone(), dot.y - 2), row(ping.clone(), dot.y - 1), base],
        ]
    };
    // Pass 1: ids beside the dots, on the outer side first; else just above or below.
    for dot in &candidates {
        let outward = dot.angle.sin() >= 0.0;
        let mut done = false;
        for right in [outward, !outward] {
            if let Some(rows) = variants(dot, right, 0).into_iter().next()
                && fits(grid, own_lines, dot, &rows)
            {
                claim(grid, &mut placed, dot.id, rows, Some(right));
                done = true;
                break;
            }
        }
        if !done {
            for dy in [-1, 1] {
                let id = id_segments(dot);
                let len = Row { x: 0, y: 0, segments: id.clone() }.len();
                let rows = vec![Row { x: dot.x - len / 2, y: dot.y + dy, segments: id }];
                if fits(grid, own_lines, dot, &rows) {
                    claim(grid, &mut placed, dot.id, rows, None);
                    break;
                }
            }
        }
    }
    // Pass 2: ids grow, outbound peers to three lines, inbound to two.
    for dot in &candidates {
        let Some(right) = placed.get(&dot.id).and_then(|p| p.right) else { continue };
        let levels: &[usize] = if dot.point.kind == Kind::Inbound { &[1] } else { &[2, 1] };
        'grown: for &lines in levels {
            for side in [right, !right] {
                for rows in variants(dot, side, lines) {
                    if fits(grid, own_lines, dot, &rows) {
                        claim(grid, &mut placed, dot.id, rows, Some(side));
                        break 'grown;
                    }
                }
            }
        }
    }
    // Pass 3: the disconnected peers' ids, the latest gone first.
    let mut gone: Vec<&Dot> = dots.iter().filter(|d| !d.connected()).collect();
    gone.sort_by_key(|d| std::cmp::Reverse((d.point.gone, d.id)));
    for dot in gone {
        let outward = dot.angle.sin() >= 0.0;
        for right in [outward, !outward] {
            if let Some(rows) = variants(dot, right, 0).into_iter().next()
                && fits(grid, own_lines, dot, &rows)
            {
                claim(grid, &mut placed, dot.id, rows, Some(right));
                break;
            }
        }
    }
    placed
}

/// A label's second line: `out` or `in`, the last ping, and how many blocks the peer is behind.
fn ping_segments(peer: &PeerInfo, tip: Option<u64>) -> Vec<Segment> {
    let ping = match peer.pingtime {
        Some(seconds) if seconds < 1.0 => format!("{:.0}ms", seconds * 1000.0),
        Some(seconds) => format!("{seconds:.1}s"),
        None => "–".to_owned(),
    };
    let mut segments = vec![(format!("{} {ping}", if peer.inbound { "in" } else { "out" }), Ink::Faint)];
    let synced = u64::try_from(peer.synced_blocks).ok();
    if let (Some(tip), Some(synced)) = (tip, synced)
        && tip > synced
    {
        segments.push((format!(" -{}", tip - synced), Ink::Warning));
    }
    segments
}

/// Whether `rows` can be `dot`'s label: inside the star's open rows, two blank cells from another
/// label on the row, a cell from any other dot, over no blocked cell or the peer's own line, and
/// with the rows above and below free of other labels when it has more than one line.
fn fits(grid: &Grid, own_lines: &HashMap<u64, Vec<usize>>, dot: &Dot, rows: &[Row]) -> bool {
    let own = own_lines.get(&dot.id);
    let several = rows.len() > 1;
    rows.iter().all(|row| {
        let len = row.len();
        if row.x < 0 || row.x + len > grid.width || !grid.open_row(row.y) {
            return false;
        }
        (-2..=len + 1).all(|i| {
            let (x, y) = (row.x + i, row.y);
            if grid.label(x, y).is_some_and(|owner| owner != dot.id) {
                return false;
            }
            if i < -1 || i > len {
                return true;
            }
            if grid.is_dot(x, y) && (x, y) != (dot.x, dot.y) {
                return false;
            }
            let on_own_line =
                grid.index(x, y).is_some_and(|k| own.is_some_and(|cells| cells.binary_search(&k).is_ok()));
            if (0..len).contains(&i) && ((grid.is_blocked(x, y) && !grid.is_dot(x, y)) || on_own_line) {
                return false;
            }
            !several || [-1, 1].iter().all(|dy| grid.label(x, y + dy).is_none_or(|owner| owner == dot.id))
        })
    })
}

/// Places `rows` as peer `id`'s label, in place of the one it had.
fn claim(grid: &mut Grid, placed: &mut BTreeMap<u64, Placed>, id: u64, rows: Vec<Row>, right: Option<bool>) {
    let mut mark = |rows: &[Row], owner: Option<u64>| {
        for row in rows {
            for i in 0..row.len() {
                if let Some(cell) = grid.index(row.x + i, row.y).and_then(|k| grid.labels.get_mut(k)) {
                    *cell = owner;
                }
            }
        }
    };
    if let Some(old) = placed.get(&id) {
        mark(&old.rows, None);
    }
    mark(&rows, Some(id));
    placed.insert(id, Placed { rows, right });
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
        let fit = |x: i32, y: i32| {
            fits(&grid, &HashMap::new(), &dot, &[Row { x, y, segments: vec![("#1234".to_owned(), Ink::Dot)] }])
        };
        assert!(fit(10, 33) && fit(36, 35));
        assert!(!fit(10, 34) && !fit(35, 35));
        assert!(fit(50, 1) && fit(50, 37));
        assert!(!fit(50, 0) && !fit(50, 38));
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

    /// The centre panel's width changes with its text, and the star stays as it is: the same legend,
    /// and every dot at the same angle, with none on the panel or close to it. At 78 by 31 the legend's corner would
    /// be kept with one width and not with the next if its cost counted the panel.
    #[test]
    fn the_centre_panel_turns_no_dot() {
        let mut app = app();
        for (width, height) in [(78, 31), (80, 22), (88, 39), (121, 40)] {
            let mut before: Option<Vec<(u64, f64)>> = None;
            let mut legends = HashSet::new();
            let mut widths = HashSet::new();
            for connections in [1, 10, 100, 1000, u32::MAX] {
                let network = app.overview.as_mut().unwrap().network.as_mut().unwrap();
                (network.connections_in, network.connections_out) = (connections, connections);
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
    /// border is lit for a while after a new block and then not, and the dots take the shade of
    /// their connection's age.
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

        // Two days on, every connected peer's dot is at its strongest shade.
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
        assert!(connected.iter().any(|dot| shade(&unlit, dot) != shade(&later, dot)));
        let ctx = Ctx { app: &app, theme: &theme, styles: theme.styles(), symbols: Symbols::Braille, now: app.now };
        for dot in connected {
            let strongest = shade_style(shades(&ctx, dot.point.kind).at(3));
            assert_eq!(shade(&later, dot), (strongest.fg, strongest.add_modifier));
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
            for row in &placed.rows {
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
}
