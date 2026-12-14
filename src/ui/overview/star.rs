//! The overview's star of peers: the node in a small panel at the centre, each peer a dot around
//! it with a line to it, as many labels as fit, and a legend in a free corner.
//!
//! - A dot keeps its angle while the peer stays; its distance follows the last ping, fastest
//!   nearest. A dot that would land on another moves aside along its circle.
//! - Dots take the connection type's colour, paler for younger connections. A peer gone in the
//!   last ten minutes is a hollow dot without a line.
//! - Lines are orange to the peer of the latest block, cyan to peers that sent new transactions
//!   since the last reading, faint otherwise, and stop at the centre panel and short of the dot.
//! - Labels go by importance: the latest block's peer, outbound full relay, block relay, manual,
//!   inbound, the rest, the oldest connection first. Every connected peer first gets its id beside
//!   its dot where it fits; then ids grow, by the same order, into the ping and, for outbound
//!   peers, the client, network and transport, all starting in the id's column. Disconnected peers
//!   keep their id where room is left. A label may cover other peers' lines, never a dot, the
//!   centre, the legend, another label or its own line, and keeps two blank cells from another
//!   label on its row.
//! - The legend takes the first corner with no dot and no line in it: bottom left, bottom right,
//!   top left, top right; with none free it is left out.
//!
//! Positions are worked out in units where a cell is one wide and two tall, so circles stay round.

use std::collections::{BTreeMap, HashMap, HashSet};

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
/// How many times a dot moves aside before it takes its place anyway.
const NUDGES: u32 = 40;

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
struct Dot<'a> {
    /// The peer's id.
    id: u64,
    /// Its place on the star.
    point: &'a Point,
    /// The column.
    x: i32,
    /// The row.
    y: i32,
    /// The angle it landed at, in radians clockwise from the top.
    angle: f64,
}

impl Dot<'_> {
    /// Whether the peer is still connected.
    fn connected(&self) -> bool {
        self.point.gone.is_none()
    }
}

/// A run of text with one style.
type Segment = (String, Style);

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

/// A label placed.
#[derive(Clone, Debug)]
struct Placed {
    /// Its lines.
    rows: Vec<Row>,
    /// Which side of the dot it is on, if beside it rather than above or below.
    right: Option<bool>,
}

/// Where the centre and the circles are, in units where a cell is one wide and two tall.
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
    /// The radius of the farthest.
    far: f64,
}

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

/// Draws the star into `area`, with the centre panel's three lines.
pub(super) fn draw(frame: &mut Frame<'_>, area: Rect, ctx: &Ctx<'_>) {
    let Some(overview) = ctx.app.overview.as_deref() else { return };
    let centre = centre_lines(ctx);
    let centre_width = centre.iter().map(|(text, _)| text.chars().count()).max().unwrap_or(0) + 4;
    let centre_width = i32::try_from(centre_width).unwrap_or(i32::MAX);
    if centre_width + 4 > i32::from(area.width) || CENTRE_HEIGHT + 2 > i32::from(area.height) {
        return;
    }
    let mut grid = Grid::new(area.width, area.height);
    let (cx, cy) = (f64::from(area.width) / 2.0, f64::from(area.height) / 2.0);
    let bx = floor(cx - f64::from(centre_width) / 2.0 + 0.5);
    let by = floor(cy - f64::from(CENTRE_HEIGHT) / 2.0 + 0.5);
    grid.block(bx, by, centre_width, CENTRE_HEIGHT);
    let near = (f64::from(centre_width) / 2.0).max(f64::from(CENTRE_HEIGHT)) + 3.0;
    let far = (f64::from(area.height) - 2.2).min(f64::from(area.width) / 2.0 - 13.0).max(near + 2.0);
    let geometry = Geometry {
        x: f64::from(bx) + f64::from(centre_width) / 2.0,
        y: (f64::from(by) + f64::from(CENTRE_HEIGHT) / 2.0) * 2.0,
        half_width: f64::from(centre_width) / 2.0,
        near,
        far,
    };
    let star = overview.peer_list.star();
    let block_peer = star.block_peer();
    let dots = place_dots(&mut grid, star.points(), geometry);
    let activity = |id: u64| {
        if block_peer == Some(id) {
            Activity::Block
        } else if star.sent_tx(id) {
            Activity::Tx
        } else {
            Activity::Idle
        }
    };
    let own_lines = draw_lines(&mut grid, &dots, geometry, &activity);
    let legend = legend_place(&grid);
    if let Some((x, y, width, height)) = legend {
        grid.block(x, y, width, height);
    }
    let info: HashMap<u64, &PeerInfo> = overview.peer_list.peers().iter().map(|p| (p.id, p)).collect();
    let tip = overview.chain.as_ref().map(|c| c.blocks);
    let labels = place_labels(ctx, &mut grid, &dots, &own_lines, &info, tip, block_peer);

    // Paint: lines, the centre panel, the legend, the labels, and the dots last.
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
    for placed in labels.values() {
        for row in &placed.rows {
            let len = row.len();
            for i in [-1, len] {
                let (x, y) = (row.x + i, row.y);
                if grid.inside(x, y) && !grid.is_dot(x, y) && grid.label(x, y).is_none() && !grid.is_blocked(x, y) {
                    put(buffer, x, y, " ", ctx.styles.base);
                }
            }
            let mut x = row.x;
            for (text, style) in &row.segments {
                for ch in text.chars() {
                    put(buffer, x, row.y, ch.encode_utf8(&mut [0; 4]), *style);
                    x += 1;
                }
            }
        }
    }
    for dot in &dots {
        let (symbol, style) = dot_look(ctx, dot, block_peer);
        put(buffer, dot.x, dot.y, symbol, style);
    }
}

/// The centre panel's lines: the height, the last block's age and the connections.
fn centre_lines(ctx: &Ctx<'_>) -> Vec<Segment> {
    let overview = ctx.app.overview.as_deref();
    let height = overview.and_then(|o| o.chain.as_ref()).map_or_else(|| "–".to_owned(), |c| format::count(c.blocks));
    // Counted from when the tip moved, as the border's colour is, so the two agree. The block's
    // own time is set by its miner and can be minutes off either way, ahead of the clock too; it
    // counts only for a tip that was already there.
    let age = overview.and_then(|o| o.last_block.as_ref().map(|b| o.new_block_at.unwrap_or(b.stats.time))).map_or_else(
        || "–".to_owned(),
        |since| format!("{} ago", super::last_block_age(ctx, ctx.now.saturating_sub(since) as f64)),
    );
    let connections = overview
        .and_then(|o| o.network.as_ref())
        .map_or_else(|| "–".to_owned(), |n| format!("out {} in {}", n.connections_out, n.connections_in));
    vec![(height, ctx.styles.strong), (age, ctx.styles.faint), (connections, ctx.styles.faint)]
}

/// The dots: each at its angle and distance, moved aside along its circle while the cell or one
/// beside it is taken. Dots that fall outside are left out.
fn place_dots<'a>(grid: &mut Grid, points: &'a BTreeMap<u64, Point>, at: Geometry) -> Vec<Dot<'a>> {
    let mut dots = Vec::new();
    for (&id, point) in points {
        let start = point.angle * std::f64::consts::TAU;
        let (mut angle, mut radius) = (start, at.near + (at.far - at.near) * point.distance);
        let mut tries = 0;
        let (x, y) = loop {
            let x = floor(at.x + radius * angle.sin());
            let y = floor((at.y - radius * angle.cos()) / 2.0);
            let taken = grid.is_blocked(x, y) || grid.is_blocked(x - 1, y) || grid.is_blocked(x + 1, y);
            if !taken || tries > NUDGES {
                break (x, y);
            }
            tries += 1;
            let sign = if tries % 2 == 1 { 1.0 } else { -1.0 };
            angle = start + f64::from(tries.div_ceil(2)) * sign * (0.9 / radius);
            if tries % 10 == 0 {
                radius += 1.0;
            }
        };
        if !grid.inside(x, y) {
            continue;
        }
        grid.block(x, y, 1, 1);
        if let Some(cell) = grid.index(x, y).and_then(|i| grid.dots.get_mut(i)) {
            *cell = true;
        }
        dots.push(Dot { id, point, x, y, angle });
    }
    dots
}

/// The connected peers' lines in braille dots, from the centre panel's border to just short of the
/// dot; where lines cross, the stronger colours the cell. Returns each peer's cells.
fn draw_lines(
    grid: &mut Grid,
    dots: &[Dot<'_>],
    at: Geometry,
    activity: &dyn Fn(u64) -> Activity,
) -> HashMap<u64, HashSet<usize>> {
    let mut own = HashMap::new();
    let mut order: Vec<(Activity, &Dot<'_>)> =
        dots.iter().filter(|d| d.connected()).map(|d| (activity(d.id), d)).collect();
    order.sort_by_key(|(activity, dot)| (*activity, dot.id));
    for (level, dot) in order {
        let mut mine = HashSet::new();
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
            mine.insert(i);
            let column = usize::try_from(px.rem_euclid(2)).unwrap_or(0);
            let row = usize::try_from(py.rem_euclid(4)).unwrap_or(0);
            let bit = BRAILLE.get(column).and_then(|c| c.get(row)).copied().unwrap_or(0);
            if let Some(cell) = grid.bits.get_mut(i) {
                *cell |= bit;
            }
            if let Some(cell) = grid.activity.get_mut(i) {
                *cell = Some(cell.map_or(level, |was| was.max(level)));
            }
        }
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

/// Where the legend goes, as column, row, width and height: the first corner with no dot, no
/// line and nothing else in it.
fn legend_place(grid: &Grid) -> Option<(i32, i32, i32, i32)> {
    let width = legend_columns().iter().sum::<i32>() + 2 * 2 + 4;
    let height = 3 + 2;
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
fn dot_look(ctx: &Ctx<'_>, dot: &Dot<'_>, block_peer: Option<u64>) -> (&'static str, Style) {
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
fn label_rank(dot: &Dot<'_>, block_peer: Option<u64>) -> (u8, u64, u64) {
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
    ctx: &Ctx<'_>,
    grid: &mut Grid,
    dots: &[Dot<'_>],
    own_lines: &HashMap<u64, HashSet<usize>>,
    info: &HashMap<u64, &PeerInfo>,
    tip: Option<u64>,
    block_peer: Option<u64>,
) -> BTreeMap<u64, Placed> {
    let mut placed: BTreeMap<u64, Placed> = BTreeMap::new();
    let mut candidates: Vec<&Dot<'_>> = dots.iter().filter(|d| d.connected()).collect();
    candidates.sort_by_key(|d| label_rank(d, block_peer));
    let id_segments = |dot: &Dot<'_>| -> Vec<Segment> {
        let (_, style) = dot_look(ctx, dot, block_peer);
        let style = if dot.connected() { style.add_modifier(Modifier::BOLD) } else { style };
        vec![(format!("#{}", dot.id), style)]
    };
    let variants = |dot: &Dot<'_>, right: bool, lines: usize| -> Vec<Vec<Row>> {
        let id = id_segments(dot);
        let id_len = Row { x: 0, y: 0, segments: id.clone() }.len();
        let x = if right { dot.x + 1 } else { dot.x - id_len };
        let row = |segments: Vec<Segment>, y: i32| Row { x, y, segments };
        let base = row(id, dot.y);
        let Some(peer) = info.get(&dot.id) else { return vec![vec![base]] };
        if lines == 0 {
            return vec![vec![base]];
        }
        let ping = ping_segments(ctx, peer, tip);
        if lines == 1 {
            return vec![vec![base.clone(), row(ping.clone(), dot.y + 1)], vec![row(ping, dot.y - 1), base]];
        }
        let client = vec![(
            format!(
                "{} {} {}",
                peers::client_short(&peer.subver),
                peers::network_short(&peer.network),
                if peer.transport_protocol_type == "v2" { "v2" } else { "v1" }
            ),
            ctx.styles.faint,
        )];
        vec![
            vec![base.clone(), row(ping.clone(), dot.y + 1), row(client.clone(), dot.y + 2)],
            vec![row(client, dot.y - 2), row(ping, dot.y - 1), base],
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
    let mut gone: Vec<&Dot<'_>> = dots.iter().filter(|d| !d.connected()).collect();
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
fn ping_segments(ctx: &Ctx<'_>, peer: &PeerInfo, tip: Option<u64>) -> Vec<Segment> {
    let ping = match peer.pingtime {
        Some(seconds) if seconds < 1.0 => format!("{:.0}ms", seconds * 1000.0),
        Some(seconds) => format!("{seconds:.1}s"),
        None => "–".to_owned(),
    };
    let mut segments = vec![(format!("{} {ping}", if peer.inbound { "in" } else { "out" }), ctx.styles.faint)];
    let synced = u64::try_from(peer.synced_blocks).ok();
    if let (Some(tip), Some(synced)) = (tip, synced)
        && tip > synced
    {
        segments.push((format!(" -{}", tip - synced), ctx.styles.warning));
    }
    segments
}

/// Whether `rows` can be `dot`'s label: inside the star, two blank cells from another label on the
/// row, a cell from any other dot, over no blocked cell or the peer's own line, and with the rows
/// above and below free of other labels when it has more than one line.
fn fits(grid: &Grid, own_lines: &HashMap<u64, HashSet<usize>>, dot: &Dot<'_>, rows: &[Row]) -> bool {
    let own = own_lines.get(&dot.id);
    let several = rows.len() > 1;
    rows.iter().all(|row| {
        let len = row.len();
        if row.x < 0 || row.x + len > grid.width || row.y < 0 || row.y >= grid.height {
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
            let on_own_line = grid.index(x, y).is_some_and(|k| own.is_some_and(|cells| cells.contains(&k)));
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
