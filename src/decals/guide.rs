//! Motorway guide signs: the panels over and beside a carriageway at an exit, with its
//! destinations, route marks, exit number, and an arrow or the distance to go.
//! What a panel says is planned in `element_processing::guide_signs`.

use super::draw::{colors, Canvas, TILE};
use super::font::{road_face, RoadSize};
use crate::map_item_palette::map_color_id;

/// Colours a guide sign is painted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Tint {
    White,
    Black,
    Blue,
    Green,
    Yellow,
    Orange,
    Red,
    Brown,
}

impl Tint {
    fn id(self) -> u8 {
        match self {
            Tint::White => colors::WHITE,
            Tint::Black => colors::BLACK,
            // (44, 65, 153), the blue of European motorway signs.
            Tint::Blue => map_color_id(25, 1),
            // (14, 127, 93), the blue-green of North American guide signs.
            Tint::Green => map_color_id(58, 0),
            // (250, 238, 77); the plain yellow base reads as lemon.
            Tint::Yellow => map_color_id(30, 2),
            Tint::Orange => colors::ORANGE,
            // (189, 48, 49).
            Tint::Red => map_color_id(52, 2),
            // (112, 57, 25).
            Tint::Brown => map_color_id(37, 0),
        }
    }

    /// Lettering that reads on this colour.
    pub fn ink(self) -> Tint {
        match self {
            Tint::White | Tint::Yellow | Tint::Orange => Tint::Black,
            _ => Tint::White,
        }
    }

    fn is_dark(self) -> bool {
        self.ink() == Tint::White
    }
}

/// Typographic family of a country's guide signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layout {
    /// Centred legend, route shields on top, the exit number on a tab above the panel.
    NorthAmerica,
    /// Left-aligned legend, route plates at the foot, the exit number in a box at the top.
    Europe,
    /// As Europe, with the junction number white on a black patch.
    Britain,
}

/// The side of the carriageway an exit leaves on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Side {
    Left,
    Right,
}

/// A route number as it is signed.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mark {
    /// US Interstate shield: red band over blue, white numerals.
    Interstate(String),
    /// US highway shield: white, black numerals.
    UsRoute(String),
    /// A white oval with black numerals, the plain state and provincial marker.
    Oval(String),
    /// A rectangular plate, as Europe, Britain and most of Asia number their roads.
    Plate { text: String, bg: Tint, fg: Tint },
}

impl Mark {
    fn text(&self) -> &str {
        match self {
            Mark::Interstate(t) | Mark::UsRoute(t) | Mark::Oval(t) => t,
            Mark::Plate { text, .. } => text,
        }
    }
}

/// A route mark with what is lettered above it: a cardinal direction or "TO".
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Route {
    pub mark: Mark,
    pub label: Option<String>,
}

/// One destination line; `tint` paints a patch of its own behind it, as European signs mark
/// a destination reached by another class of road.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Line {
    pub text: String,
    pub tint: Option<Tint>,
}

/// Which panel of an exit's signs this is.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    /// Ahead of the exit, with how far it is ("½ MILE", "500 m").
    Advance(String),
    /// Where the exit starts, with the arrow along it.
    Direction,
    /// In the gore where the exit leaves the carriageway.
    Gore,
    /// The exit number on its own tab above a North American panel.
    Tab,
    /// A town's name where a road enters it, its first line the name; `ended` strikes it
    /// through for traffic leaving, as the back of the sign does in much of Europe.
    Place { border: Tint, ended: bool },
}

/// A guide sign panel; its size in map tiles is measured once, when it is made.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GuidePanel {
    layout: Layout,
    tint: Tint,
    kind: Kind,
    side: Side,
    exit: Option<String>,
    routes: Vec<Route>,
    lines: Vec<Line>,
    cols: u8,
    rows: u8,
    /// Drawn for a wall that runs diagonally: see [`GuidePanel::folded`].
    folded: bool,
}

/// Most tiles a panel may span across, and down.
pub const MAX_COLS: u32 = 12;
pub const MAX_ROWS: u32 = 5;

impl GuidePanel {
    /// A panel, or None when it would say nothing or not fit `MAX_COLS` by `MAX_ROWS`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        layout: Layout,
        tint: Tint,
        kind: Kind,
        side: Side,
        exit: Option<String>,
        routes: Vec<Route>,
        lines: Vec<Line>,
    ) -> Option<GuidePanel> {
        let mut panel = GuidePanel {
            layout,
            tint,
            kind,
            side,
            exit,
            routes,
            lines,
            cols: 1,
            rows: 1,
            folded: false,
        };
        let says_something = match panel.kind {
            Kind::Tab => panel.exit.is_some(),
            Kind::Gore => true,
            Kind::Place { .. } => !panel.lines.is_empty(),
            _ => !panel.routes.is_empty() || !panel.lines.is_empty(),
        };
        if !says_something {
            return None;
        }
        let (w, h) = compose(&panel).size;
        let cols = (w as u32).div_ceil(TILE).max(1);
        let rows = (h as u32).div_ceil(TILE).max(1);
        if cols > MAX_COLS || rows > MAX_ROWS {
            return None;
        }
        panel.cols = cols as u8;
        panel.rows = rows as u8;
        Some(panel)
    }

    pub fn is_advance(&self) -> bool {
        matches!(self.kind, Kind::Advance(_))
    }

    /// The panel for a wall of blocks set corner to corner. Each block shows two faces, and
    /// the picture runs over both, so that from straight ahead it reads as one flat sign. A
    /// face at 45 degrees looks `1/√2` as wide as it is; its part is drawn that much wider.
    pub fn folded(&self) -> GuidePanel {
        let width = compose(self).size.0 as f64;
        let blocks = (width / (f64::from(TILE) * std::f64::consts::SQRT_2)).ceil();
        GuidePanel {
            cols: 2 * blocks.max(1.0) as u8,
            folded: true,
            ..self.clone()
        }
    }

    pub fn is_folded(&self) -> bool {
        self.folded
    }

    pub fn dims(&self) -> (u32, u32) {
        (self.cols as u32, self.rows as u32)
    }
}

// Measurements in pixels, 128 to the block.

/// Margin between the border and the legend.
const MARGIN: i32 = 34;
/// Inset and width of the white border line.
const BORDER_INSET: i32 = 10;
const BORDER: i32 = 6;
/// Corner radius of the panel and of its border.
const RADIUS: i32 = 26;
/// Space between the legend's rows.
const GAP: i32 = 16;
/// Height of a North American route shield on a panel.
const SHIELD_H: i32 = 118;
/// Height of a route plate.
const PLATE_H: i32 = 74;
/// Side of the diagonal arrow on a panel and on a gore sign.
const ARROW: i32 = 104;
/// The gore sign's arrow and margin, smaller: it stands by the road, not over it.
const GORE_ARROW: i32 = 88;
const GORE_MARGIN: i32 = 18;
/// A town sign's margin, the widest it grows before its name is set smaller, and its corner.
const PLACE_MARGIN: i32 = 16;
const PLACE_MAX_COLS: i32 = 5;
const PLACE_RADIUS: i32 = 14;
/// Side of the exit pictogram.
const PICTOGRAM: i32 = 84;

/// Something drawn at a place on the panel, relative to the legend's top-left corner.
enum Item {
    Text {
        x: i32,
        y: i32,
        size: RoadSize,
        text: String,
        ink: Tint,
    },
    Mark {
        x: i32,
        y: i32,
        h: i32,
        mark: Mark,
    },
    Arrow {
        x: i32,
        y: i32,
        s: i32,
        side: Side,
        ink: Tint,
    },
    /// The European exit pictogram, a road with a branch leaving it.
    ExitGlyph {
        x: i32,
        y: i32,
        s: i32,
        ink: Tint,
    },
    /// A filled patch, and a border line inside it when `line` is set.
    Patch {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        fill: Tint,
        line: Option<Tint>,
    },
}

struct Composition {
    /// Panel size, border and margin included.
    size: (i32, i32),
    items: Vec<Item>,
}

/// Height of lettering at `size`: the cap height and the space under it, but not the
/// descender room of the line, so stacked lines sit close the way signs set them.
fn text_h(size: RoadSize) -> i32 {
    match size {
        RoadSize::S40 => 34,
        RoadSize::S56 => 48,
        RoadSize::S76 => 66,
        RoadSize::S104 => 90,
    }
}

fn text_w(size: RoadSize, text: &str) -> i32 {
    road_face(size, text).width(text, 1)
}

/// Width of a route mark `h` tall.
fn mark_w(mark: &Mark, h: i32) -> i32 {
    let digits = mark.text().chars().count() as i32;
    match mark {
        Mark::Interstate(_) | Mark::UsRoute(_) => {
            if digits >= 3 {
                h * 5 / 4
            } else {
                h
            }
        }
        Mark::Oval(_) => (h * 5 / 4).max(mark_text_w(mark, h) + h / 2),
        Mark::Plate { text, .. } => text_w(plate_size(h), text) + h * 2 / 3,
    }
}

fn plate_size(h: i32) -> RoadSize {
    if h >= 100 {
        RoadSize::S76
    } else if h >= 64 {
        RoadSize::S56
    } else {
        RoadSize::S40
    }
}

/// Numeral size inside a shield `h` tall, smaller for three digits.
fn shield_size(mark: &Mark, h: i32) -> RoadSize {
    let long = mark.text().chars().count() >= 3;
    if h >= 100 && !long {
        RoadSize::S76
    } else if h >= 70 {
        RoadSize::S56
    } else {
        RoadSize::S40
    }
}

fn mark_text_w(mark: &Mark, h: i32) -> i32 {
    text_w(shield_size(mark, h), mark.text())
}

fn compose(p: &GuidePanel) -> Composition {
    match (&p.kind, p.layout) {
        (Kind::Tab, _) => compose_tab(p),
        (Kind::Gore, _) => compose_gore(p),
        (Kind::Place { .. }, _) => compose_place(p),
        (_, Layout::NorthAmerica) => compose_american(p),
        _ => compose_european(p),
    }
}

/// Lays out items placed from the legend origin into a panel with border and margin.
fn framed(w: i32, h: i32, items: Vec<Item>) -> Composition {
    framed_with(w, h, items, MARGIN)
}

/// `framed` with a margin of its own, for the small gore sign.
fn framed_with(w: i32, h: i32, mut items: Vec<Item>, margin: i32) -> Composition {
    let pad = BORDER_INSET + BORDER + margin;
    for item in &mut items {
        match item {
            Item::Text { x, y, .. }
            | Item::Mark { x, y, .. }
            | Item::Arrow { x, y, .. }
            | Item::ExitGlyph { x, y, .. }
            | Item::Patch { x, y, .. } => {
                *x += pad;
                *y += pad;
            }
        }
    }
    Composition {
        size: (w + 2 * pad, h + 2 * pad),
        items,
    }
}

/// A town's name, centred on a panel two tiles tall, in the largest lettering that keeps
/// it within five tiles; a second line, smaller, under it.
fn compose_place(p: &GuidePanel) -> Composition {
    let ink = p.tint.ink();
    let pad = BORDER_INSET + BORDER + PLACE_MARGIN;
    let tile = TILE as i32;
    let name = p.lines[0].text.as_str();
    let sub = p.lines.get(1).map(|l| l.text.as_str());
    let size = [RoadSize::S104, RoadSize::S76, RoadSize::S56]
        .into_iter()
        .find(|&s| text_w(s, name) + 2 * pad <= PLACE_MAX_COLS * tile)
        .unwrap_or(RoadSize::S40);
    let name_w = text_w(size, name);
    let sub_w = sub.map_or(0, |t| text_w(RoadSize::S40, t));
    let w = name_w.max(sub_w).max(2 * tile - 2 * pad);
    let h = text_h(size) + sub.map_or(0, |_| GAP + text_h(RoadSize::S40));
    let tall = h.max(2 * tile - 2 * pad);
    let top = (tall - h) / 2;
    let mut items = vec![Item::Text {
        x: (w - name_w) / 2,
        y: top,
        size,
        text: name.to_string(),
        ink,
    }];
    if let Some(sub) = sub {
        items.push(Item::Text {
            x: (w - sub_w) / 2,
            y: top + text_h(size) + GAP,
            size: RoadSize::S40,
            text: sub.to_string(),
            ink,
        });
    }
    framed_with(w, tall, items, PLACE_MARGIN)
}

/// "EXIT 14E" on one line, one tile tall.
fn compose_tab(p: &GuidePanel) -> Composition {
    let ink = p.tint.ink();
    let number = p.exit.clone().unwrap_or_default();
    let word_w = text_w(RoadSize::S56, "EXIT");
    let space = 22;
    let num_w = text_w(RoadSize::S76, &number);
    let h = text_h(RoadSize::S76);
    let items = vec![
        Item::Text {
            x: 0,
            y: h - text_h(RoadSize::S56),
            size: RoadSize::S56,
            text: "EXIT".to_string(),
            ink,
        },
        Item::Text {
            x: word_w + space,
            y: 0,
            size: RoadSize::S76,
            text: number,
            ink,
        },
    ];
    // A tab is one tile tall whatever its lettering, so the frame is thinner.
    let w = word_w + space + num_w;
    let pad_x = BORDER_INSET + BORDER + 22;
    let total_h = TILE as i32;
    let top = (total_h - h) / 2;
    let items = items
        .into_iter()
        .map(|item| match item {
            Item::Text {
                x,
                y,
                size,
                text,
                ink,
            } => Item::Text {
                x: x + pad_x,
                y: y + top,
                size,
                text,
                ink,
            },
            other => other,
        })
        .collect();
    Composition {
        size: (w + 2 * pad_x, total_h),
        items,
    }
}

/// The sign in the gore: "EXIT" over the number and an arrow (North America), or the exit
/// pictogram, the number and an arrow.
fn compose_gore(p: &GuidePanel) -> Composition {
    let ink = p.tint.ink();
    let mut items = Vec::new();
    let arrow = |x: i32, y: i32| Item::Arrow {
        x,
        y,
        s: GORE_ARROW,
        side: p.side,
        ink,
    };
    match p.layout {
        Layout::NorthAmerica => {
            let word = RoadSize::S56;
            let word_w = text_w(word, "EXIT");
            match &p.exit {
                Some(number) => {
                    let num_w = text_w(RoadSize::S104, number);
                    let row_h = text_h(RoadSize::S104).max(GORE_ARROW);
                    let row_w = num_w + GAP * 2 + GORE_ARROW;
                    let w = row_w.max(word_w);
                    let top = text_h(word) + GAP * 2;
                    items.push(Item::Text {
                        x: (w - word_w) / 2,
                        y: 0,
                        size: word,
                        text: "EXIT".to_string(),
                        ink,
                    });
                    let x0 = (w - row_w) / 2;
                    let (num_x, arrow_x) = match p.side {
                        Side::Right => (x0, x0 + num_w + GAP * 2),
                        Side::Left => (x0 + GORE_ARROW + GAP * 2, x0),
                    };
                    items.push(Item::Text {
                        x: num_x,
                        y: top + (row_h - text_h(RoadSize::S104)) / 2,
                        size: RoadSize::S104,
                        text: number.clone(),
                        ink,
                    });
                    items.push(arrow(arrow_x, top + (row_h - GORE_ARROW) / 2));
                    framed_with(w, top + row_h, items, GORE_MARGIN)
                }
                None => {
                    let size = RoadSize::S76;
                    let word_w = text_w(size, "EXIT");
                    let row_h = text_h(size).max(GORE_ARROW);
                    let w = word_w + GAP * 2 + GORE_ARROW;
                    let (word_x, arrow_x) = match p.side {
                        Side::Right => (0, word_w + GAP * 2),
                        Side::Left => (GORE_ARROW + GAP * 2, 0),
                    };
                    items.push(Item::Text {
                        x: word_x,
                        y: (row_h - text_h(size)) / 2,
                        size,
                        text: "EXIT".to_string(),
                        ink,
                    });
                    items.push(arrow(arrow_x, (row_h - GORE_ARROW) / 2));
                    framed_with(w, row_h, items, GORE_MARGIN)
                }
            }
        }
        Layout::Europe | Layout::Britain => {
            let number = p.exit.clone().unwrap_or_default();
            let num_w = if number.is_empty() {
                0
            } else {
                text_w(RoadSize::S104, &number) + GAP * 2
            };
            let row_h = text_h(RoadSize::S104).max(GORE_ARROW).max(PICTOGRAM);
            let w = PICTOGRAM + GAP * 2 + num_w + GORE_ARROW;
            // Pictogram, then the number, then the arrow on the exit's side.
            let mut x = 0;
            let arrow_first = p.side == Side::Left;
            if arrow_first {
                items.push(arrow(0, (row_h - GORE_ARROW) / 2));
                x += GORE_ARROW + GAP * 2;
            }
            items.push(Item::ExitGlyph {
                x,
                y: (row_h - PICTOGRAM) / 2,
                s: PICTOGRAM,
                ink,
            });
            x += PICTOGRAM + GAP * 2;
            if !number.is_empty() {
                items.push(Item::Text {
                    x,
                    y: (row_h - text_h(RoadSize::S104)) / 2,
                    size: RoadSize::S104,
                    text: number,
                    ink,
                });
                x += num_w;
            }
            if !arrow_first {
                items.push(arrow(x, (row_h - GORE_ARROW) / 2));
            }
            framed_with(w, row_h, items, GORE_MARGIN)
        }
    }
}

/// North American advance and exit direction panels: shields with their directions on top,
/// the destinations centred under them, then the distance, or the arrow beside them.
fn compose_american(p: &GuidePanel) -> Composition {
    let ink = p.tint.ink();
    let line_size = RoadSize::S76;
    let label_size = RoadSize::S40;

    // The shield row: each shield with its label above, "TO" shields after a gap.
    let shield_cells: Vec<(i32, &Route)> = p
        .routes
        .iter()
        .map(|r| {
            let label_w = r.label.as_deref().map_or(0, |l| text_w(label_size, l));
            (mark_w(&r.mark, SHIELD_H).max(label_w), r)
        })
        .collect();
    let shields_w: i32 = shield_cells.iter().map(|(w, _)| *w).sum::<i32>()
        + GAP * 3 * (shield_cells.len() as i32 - 1).max(0);
    let labelled = p.routes.iter().any(|r| r.label.is_some());
    let shields_h = if p.routes.is_empty() {
        0
    } else {
        SHIELD_H + if labelled { text_h(label_size) + 10 } else { 0 }
    };

    let lines_w = p
        .lines
        .iter()
        .map(|l| text_w(line_size, &l.text))
        .max()
        .unwrap_or(0);
    let line_pitch = text_h(line_size) + 20;
    let lines_h = if p.lines.is_empty() {
        0
    } else {
        line_pitch * p.lines.len() as i32 - 20
    };
    let footer = match &p.kind {
        Kind::Advance(distance) => Some(distance.to_uppercase()),
        _ => None,
    };
    let footer_size = RoadSize::S56;
    let footer_w = footer.as_deref().map_or(0, |f| text_w(footer_size, f));
    let footer_h = footer.as_ref().map_or(0, |_| text_h(footer_size));
    let arrow_side = matches!(p.kind, Kind::Direction);

    let block_w = shields_w.max(lines_w).max(footer_w);
    let mut rows = Vec::new();
    if shields_h > 0 {
        rows.push(shields_h);
    }
    if lines_h > 0 {
        rows.push(lines_h);
    }
    if footer_h > 0 {
        rows.push(footer_h);
    }
    let block_h = rows.iter().sum::<i32>() + GAP * 2 * (rows.len() as i32 - 1).max(0);
    let (w, block_x) = if arrow_side {
        let w = block_w + GAP * 3 + ARROW;
        let block_x = if p.side == Side::Left {
            ARROW + GAP * 3
        } else {
            0
        };
        (w, block_x)
    } else {
        (block_w, 0)
    };
    let h = block_h.max(if arrow_side { ARROW } else { 0 });
    let mut items = Vec::new();
    let mut y = (h - block_h) / 2;
    if shields_h > 0 {
        let mut x = block_x + (block_w - shields_w) / 2;
        for (cell_w, route) in &shield_cells {
            let mw = mark_w(&route.mark, SHIELD_H);
            let mut sy = y;
            if let Some(label) = &route.label {
                let lw = text_w(label_size, label);
                items.push(Item::Text {
                    x: x + (cell_w - lw) / 2,
                    y,
                    size: label_size,
                    text: label.clone(),
                    ink,
                });
            }
            if labelled {
                sy += text_h(label_size) + 10;
            }
            items.push(Item::Mark {
                x: x + (cell_w - mw) / 2,
                y: sy,
                h: SHIELD_H,
                mark: route.mark.clone(),
            });
            x += cell_w + GAP * 3;
        }
        y += shields_h + GAP * 2;
    }
    if lines_h > 0 {
        for line in &p.lines {
            let lw = text_w(line_size, &line.text);
            items.push(Item::Text {
                x: block_x + (block_w - lw) / 2,
                y,
                size: line_size,
                text: line.text.clone(),
                ink,
            });
            y += line_pitch;
        }
        y += GAP * 2 - 20;
    }
    if let Some(footer) = footer {
        items.push(Item::Text {
            x: block_x + (block_w - footer_w) / 2,
            y,
            size: footer_size,
            text: footer,
            ink,
        });
    }
    if arrow_side {
        let ax = if p.side == Side::Left { 0 } else { w - ARROW };
        items.push(Item::Arrow {
            x: ax,
            y: (h - ARROW) / 2,
            s: ARROW,
            side: p.side,
            ink,
        });
    }
    framed(w, h, items)
}

/// European and British panels: the exit number and distance boxed at the top, the arrow in
/// the corner on the exit's side, the destinations left-aligned, the route plates at the foot.
fn compose_european(p: &GuidePanel) -> Composition {
    let ink = p.tint.ink();
    let line_size = RoadSize::S76;
    let box_size = RoadSize::S56;
    let box_pad = 16;
    let mut items = Vec::new();

    // Top row: exit number box and distance box on the left, the arrow on the exit's side.
    let mut top_boxes: Vec<(i32, Item, Vec<Item>)> = Vec::new();
    let box_h = text_h(box_size) + 2 * box_pad;
    if let Some(number) = &p.exit {
        let (fill, line, text_ink) = match p.layout {
            Layout::Britain => (Tint::Black, None, Tint::White),
            _ => (p.tint, Some(ink), ink),
        };
        let glyph = if p.layout == Layout::Britain {
            0
        } else {
            text_h(box_size) + box_pad
        };
        let tw = text_w(box_size, number);
        let bw = glyph + tw + 2 * box_pad + 8;
        let mut inner = Vec::new();
        if glyph > 0 {
            inner.push(Item::ExitGlyph {
                x: box_pad + 4,
                y: box_pad,
                s: text_h(box_size),
                ink: text_ink,
            });
        }
        inner.push(Item::Text {
            x: box_pad + 4 + glyph,
            y: box_pad,
            size: box_size,
            text: number.clone(),
            ink: text_ink,
        });
        top_boxes.push((
            bw,
            Item::Patch {
                x: 0,
                y: 0,
                w: bw,
                h: box_h,
                fill,
                line,
            },
            inner,
        ));
    }
    if let Kind::Advance(distance) = &p.kind {
        let tw = text_w(box_size, distance);
        let bw = tw + 2 * box_pad + 8;
        top_boxes.push((
            bw,
            Item::Patch {
                x: 0,
                y: 0,
                w: bw,
                h: box_h,
                fill: p.tint,
                line: Some(ink),
            },
            vec![Item::Text {
                x: box_pad + 4,
                y: box_pad,
                size: box_size,
                text: distance.clone(),
                ink,
            }],
        ));
    }
    let arrow = matches!(p.kind, Kind::Direction);
    let boxes_w: i32 = top_boxes.iter().map(|(w, _, _)| *w).sum::<i32>()
        + GAP * (top_boxes.len() as i32 - 1).max(0);
    let top_h = if top_boxes.is_empty() && !arrow {
        0
    } else if arrow {
        box_h.max(ARROW)
    } else {
        box_h
    };
    let top_w = boxes_w + if arrow { GAP * 3 + ARROW } else { 0 };

    // Destination lines; a line on a patch of its own colour is indented by the patch.
    let line_pitch = text_h(line_size) + 26;
    let patch_pad = 12;
    let lines_w = p
        .lines
        .iter()
        .map(|l| text_w(line_size, &l.text) + if l.tint.is_some() { 2 * patch_pad } else { 0 })
        .max()
        .unwrap_or(0);
    let lines_h = if p.lines.is_empty() {
        0
    } else {
        line_pitch * p.lines.len() as i32 - 26
    };

    // Route plates in a row at the foot.
    let plates_w: i32 = p
        .routes
        .iter()
        .map(|r| mark_w(&r.mark, PLATE_H))
        .sum::<i32>()
        + GAP * (p.routes.len() as i32 - 1).max(0);
    let plates_h = if p.routes.is_empty() { 0 } else { PLATE_H };

    let w = top_w.max(lines_w).max(plates_w);
    let parts: Vec<i32> = [top_h, lines_h, plates_h]
        .into_iter()
        .filter(|&h| h > 0)
        .collect();
    let h = parts.iter().sum::<i32>() + GAP * 2 * (parts.len() as i32 - 1).max(0);

    let mut y = 0;
    if top_h > 0 {
        // Boxes start on the side away from the arrow.
        let mut x = if arrow && p.side == Side::Left {
            ARROW + GAP * 3
        } else {
            0
        };
        for (bw, patch, inner) in top_boxes {
            if let Item::Patch {
                w: pw,
                h: ph,
                fill,
                line,
                ..
            } = patch
            {
                items.push(Item::Patch {
                    x,
                    y: y + (top_h - ph) / 2,
                    w: pw,
                    h: ph,
                    fill,
                    line,
                });
            }
            for item in inner {
                items.push(shift(item, x, y + (top_h - box_h) / 2));
            }
            x += bw + GAP;
        }
        if arrow {
            let ax = if p.side == Side::Left { 0 } else { w - ARROW };
            items.push(Item::Arrow {
                x: ax,
                y: y + (top_h - ARROW) / 2,
                s: ARROW,
                side: p.side,
                ink,
            });
        }
        y += top_h + GAP * 2;
    }
    for line in &p.lines {
        let lw = text_w(line_size, &line.text);
        match line.tint {
            Some(tint) => {
                items.push(Item::Patch {
                    x: 0,
                    y: y - patch_pad,
                    w: lw + 2 * patch_pad,
                    h: text_h(line_size) + 2 * patch_pad,
                    fill: tint,
                    line: None,
                });
                items.push(Item::Text {
                    x: patch_pad,
                    y,
                    size: line_size,
                    text: line.text.clone(),
                    ink: tint.ink(),
                });
            }
            None => items.push(Item::Text {
                x: 0,
                y,
                size: line_size,
                text: line.text.clone(),
                ink,
            }),
        }
        y += line_pitch;
    }
    if lines_h > 0 {
        y += GAP * 2 - 26;
    }
    if plates_h > 0 {
        let mut x = 0;
        for route in &p.routes {
            items.push(Item::Mark {
                x,
                y,
                h: PLATE_H,
                mark: route.mark.clone(),
            });
            x += mark_w(&route.mark, PLATE_H) + GAP;
        }
    }
    framed(w, h, items)
}

fn shift(item: Item, dx: i32, dy: i32) -> Item {
    match item {
        Item::Text {
            x,
            y,
            size,
            text,
            ink,
        } => Item::Text {
            x: x + dx,
            y: y + dy,
            size,
            text,
            ink,
        },
        Item::Mark { x, y, h, mark } => Item::Mark {
            x: x + dx,
            y: y + dy,
            h,
            mark,
        },
        Item::Arrow { x, y, s, side, ink } => Item::Arrow {
            x: x + dx,
            y: y + dy,
            s,
            side,
            ink,
        },
        Item::ExitGlyph { x, y, s, ink } => Item::ExitGlyph {
            x: x + dx,
            y: y + dy,
            s,
            ink,
        },
        Item::Patch {
            x,
            y,
            w,
            h,
            fill,
            line,
        } => Item::Patch {
            x: x + dx,
            y: y + dy,
            w,
            h,
            fill,
            line,
        },
    }
}

/// Paints `panel` over the whole canvas, its legend centred in the tiles it was measured to.
pub fn render(canvas: &mut Canvas, panel: &GuidePanel) {
    if !panel.folded {
        return paint(canvas, panel);
    }
    // Painted as it is seen, then stretched over the faces.
    let seen = (f64::from(canvas.w) * std::f64::consts::FRAC_1_SQRT_2).round() as u32;
    let mut flat = Canvas::with_size(seen, canvas.h);
    paint(&mut flat, panel);
    for x in 0..canvas.w {
        let from = (x * seen / canvas.w) as i32;
        for y in 0..canvas.h as i32 {
            canvas.set(x as i32, y, flat.get(from, y));
        }
    }
}

fn paint(canvas: &mut Canvas, panel: &GuidePanel) {
    let comp = compose(panel);
    let (cw, ch) = (canvas.w as i32, canvas.h as i32);
    let bg = panel.tint.id();
    let (radius, line, ended) = match panel.kind {
        Kind::Place { border, ended } => (PLACE_RADIUS, border.id(), ended),
        _ => (RADIUS, panel.tint.ink().id(), false),
    };
    canvas.rounded_rect(0, 0, cw, ch, radius, bg);
    let inset = BORDER_INSET;
    canvas.stroke_rounded_rect(
        inset,
        inset,
        cw - 2 * inset,
        ch - 2 * inset,
        radius - inset / 2,
        BORDER,
        line,
    );
    // The panel is whole tiles; the legend sits centred in the slack.
    let dx = (cw - comp.size.0) / 2;
    let dy = (ch - comp.size.1) / 2;
    for item in comp.items {
        draw(canvas, shift(item, dx, dy));
    }
    if ended {
        // The red bar from the lower left corner to the upper right, over the name.
        let m = inset + BORDER + 8;
        canvas.line(m, ch - m, cw - m, m, 14, Tint::Red.id());
    }
}

fn draw(canvas: &mut Canvas, item: Item) {
    match item {
        Item::Text {
            x,
            y,
            size,
            text,
            ink,
        } => {
            let font = road_face(size, &text);
            font.draw(canvas, x, y - font.cap_top(), &text, ink.id(), 1);
        }
        Item::Mark { x, y, h, mark } => draw_mark(canvas, x, y, h, &mark),
        Item::Arrow { x, y, s, side, ink } => diagonal_arrow(canvas, x, y, s, side, ink.id()),
        Item::ExitGlyph { x, y, s, ink } => exit_glyph(canvas, x, y, s, ink.id()),
        Item::Patch {
            x,
            y,
            w,
            h,
            fill,
            line,
        } => {
            let r = (h / 6).max(4);
            canvas.rounded_rect(x, y, w, h, r, fill.id());
            if let Some(line) = line {
                canvas.stroke_rounded_rect(x, y, w, h, r, 4, line.id());
            }
        }
    }
}

/// Text centred in the box (x, y, w, h), on the height of its capitals.
#[allow(clippy::too_many_arguments)]
fn centred_text(
    canvas: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    size: RoadSize,
    text: &str,
    ink: u8,
) {
    let font = road_face(size, text);
    let tw = font.width(text, 1);
    let ty = y + (h - font.cap_height()) / 2 - font.cap_top();
    font.draw(canvas, x + (w - tw) / 2, ty, text, ink, 1);
}

/// Points of a shield outline in a 0..1 box, scaled to (x, y, w, h).
fn scaled(points: &[(f32, f32)], x: i32, y: i32, w: i32, h: i32, inset: f32) -> Vec<(f32, f32)> {
    points
        .iter()
        .map(|&(px, py)| {
            let px = 0.5 + (px - 0.5) * (1.0 - inset);
            let py = 0.52 + (py - 0.52) * (1.0 - inset);
            (x as f32 + px * w as f32, y as f32 + py * h as f32)
        })
        .collect()
}

const INTERSTATE: [(f32, f32); 9] = [
    (0.02, 0.06),
    (0.5, 0.0),
    (0.98, 0.06),
    (1.0, 0.3),
    (0.92, 0.62),
    (0.74, 0.86),
    (0.5, 1.0),
    (0.26, 0.86),
    (0.08, 0.62),
];

const US_ROUTE: [(f32, f32); 10] = [
    (0.1, 0.0),
    (0.9, 0.0),
    (1.0, 0.14),
    (0.98, 0.42),
    (0.88, 0.7),
    (0.66, 0.9),
    (0.5, 1.0),
    (0.34, 0.9),
    (0.12, 0.7),
    (0.02, 0.42),
];

fn draw_mark(canvas: &mut Canvas, x: i32, y: i32, h: i32, mark: &Mark) {
    let w = mark_w(mark, h);
    let size = shield_size(mark, h);
    match mark {
        Mark::Interstate(text) => {
            let outline = scaled(&INTERSTATE, x, y, w, h, 0.0);
            canvas.polygon(&outline, colors::WHITE);
            canvas.polygon(&scaled(&INTERSTATE, x, y, w, h, 0.1), Tint::Blue.id());
            // The red band across the top, clipped to the shield.
            let band = h * 27 / 100;
            for py in y..y + band {
                for px in x..x + w {
                    if canvas.get(px, py) == Tint::Blue.id() {
                        canvas.set(px, py, Tint::Red.id());
                    }
                }
            }
            centred_text(
                canvas,
                x,
                y + band,
                w,
                h - band - h / 8,
                size,
                text,
                colors::WHITE,
            );
        }
        Mark::UsRoute(text) => {
            canvas.polygon(&scaled(&US_ROUTE, x, y, w, h, 0.0), colors::BLACK);
            canvas.polygon(&scaled(&US_ROUTE, x, y, w, h, 0.09), colors::WHITE);
            centred_text(canvas, x, y, w, h * 9 / 10, size, text, colors::BLACK);
        }
        Mark::Oval(text) => {
            let (cx, cy) = (x + w / 2, y + h / 2);
            let (rx, ry) = (w as f32 / 2.0, h as f32 / 2.0 * 0.86);
            let ellipse = |r: f32, id: u8, canvas: &mut Canvas| {
                for py in y..y + h {
                    for px in x..x + w {
                        let dx = (px - cx) as f32 / (rx * r);
                        let dy = (py - cy) as f32 / (ry * r);
                        if dx * dx + dy * dy <= 1.0 {
                            canvas.set(px, py, id);
                        }
                    }
                }
            };
            ellipse(1.0, colors::BLACK, canvas);
            ellipse(0.92, colors::WHITE, canvas);
            centred_text(canvas, x, y, w, h, size, text, colors::BLACK);
        }
        Mark::Plate { text, bg, fg } => {
            let r = (h / 7).max(4);
            let edge = if bg.is_dark() {
                Tint::White
            } else {
                Tint::Black
            };
            canvas.rounded_rect(x, y, w, h, r, edge.id());
            canvas.rounded_rect(x + 4, y + 4, w - 8, h - 8, (r - 3).max(2), bg.id());
            centred_text(canvas, x, y, w, h, plate_size(h), text, fg.id());
        }
    }
}

/// A broad arrow pointing up and away to `side`, filling an `s`-sided square.
fn diagonal_arrow(canvas: &mut Canvas, x: i32, y: i32, s: i32, side: Side, ink: u8) {
    let s = s as f32;
    // Up and to the right, then mirrored for a left exit.
    let pts = [
        (0.0, 0.84),
        (0.56, 0.28),
        (0.36, 0.28),
        (0.36, 0.06),
        (0.94, 0.06),
        (0.94, 0.64),
        (0.72, 0.64),
        (0.72, 0.44),
        (0.16, 1.0),
    ];
    let pts: Vec<(f32, f32)> = pts
        .iter()
        .map(|&(px, py)| {
            let px = if side == Side::Left { 1.0 - px } else { px };
            (x as f32 + px * s, y as f32 + py * s)
        })
        .collect();
    canvas.polygon(&pts, ink);
}

/// The exit pictogram: a road running up with a branch leaving it up and to the right.
fn exit_glyph(canvas: &mut Canvas, x: i32, y: i32, s: i32, ink: u8) {
    let f = s as f32;
    let stem = (f * 0.16).round() as i32;
    let sx = x + (f * 0.24).round() as i32;
    canvas.fill_rect(sx, y + (f * 0.1) as i32, stem, s - (f * 0.1) as i32, ink);
    // The stem's own arrowhead.
    canvas.polygon(
        &[
            (sx as f32 - f * 0.12, y as f32 + f * 0.22),
            (sx as f32 + stem as f32 / 2.0, y as f32),
            (sx as f32 + stem as f32 + f * 0.12, y as f32 + f * 0.22),
        ],
        ink,
    );
    // The branch, leaving the stem halfway up.
    let bx0 = sx + stem / 2;
    let by0 = y + (f * 0.72) as i32;
    let bx1 = x + (f * 0.86) as i32;
    let by1 = y + (f * 0.28) as i32;
    canvas.line(bx0, by0, bx1, by1, stem, ink);
    canvas.polygon(
        &[
            (bx1 as f32 - f * 0.2, by1 as f32 - f * 0.06),
            (x as f32 + f, y as f32 + f * 0.12),
            (bx1 as f32 + f * 0.06, by1 as f32 + f * 0.2),
        ],
        ink,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_item_palette::TRANSPARENT;

    fn american(kind: Kind, lines: &[&str]) -> GuidePanel {
        GuidePanel::new(
            Layout::NorthAmerica,
            Tint::Green,
            kind,
            Side::Right,
            Some("14E".to_string()),
            vec![
                Route {
                    mark: Mark::UsRoute("19".to_string()),
                    label: Some("NORTH".to_string()),
                },
                Route {
                    mark: Mark::Interstate("275".to_string()),
                    label: Some("NORTH".to_string()),
                },
            ],
            lines
                .iter()
                .map(|t| Line {
                    text: t.to_string(),
                    tint: None,
                })
                .collect(),
        )
        .unwrap()
    }

    fn painted(panel: &GuidePanel) -> Canvas {
        let (c, r) = panel.dims();
        let mut canvas = Canvas::new(c, r);
        render(&mut canvas, panel);
        canvas
    }

    #[test]
    fn a_folded_panel_reads_flat_from_straight_ahead() {
        let flat = american(Kind::Direction, &["United States of America"]);
        let folded = flat.folded();
        assert!(folded.is_folded() && !flat.is_folded());
        let (cols, rows) = folded.dims();
        assert_eq!((cols % 2, rows), (0, flat.dims().1));
        // Seen at 45 degrees it is as wide as the legend needs, and under two faces wider.
        let seen = f64::from(cols) * std::f64::consts::FRAC_1_SQRT_2;
        let needs = compose(&flat).size.0 as f64 / f64::from(TILE);
        assert!(seen >= needs && seen < needs + 1.42, "{seen} for {needs}");
        // Squeezed back to that width it is the flat panel, on a canvas of its size.
        let wide = painted(&folded);
        let width = (f64::from(wide.w) * std::f64::consts::FRAC_1_SQRT_2).round() as u32;
        let mut straight = Canvas::with_size(width, wide.h);
        paint(&mut straight, &flat);
        let same = (0..width)
            .flat_map(|x| (0..wide.h).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let from = (x * wide.w).div_ceil(width);
                wide.get(from as i32, y as i32) == straight.get(x as i32, y as i32)
            })
            .count();
        assert_eq!(same as u32, width * wide.h);
    }

    #[test]
    fn a_panel_says_something_or_is_not_made() {
        assert!(GuidePanel::new(
            Layout::Europe,
            Tint::Blue,
            Kind::Direction,
            Side::Right,
            Some("2".to_string()),
            Vec::new(),
            Vec::new()
        )
        .is_none());
        assert!(GuidePanel::new(
            Layout::NorthAmerica,
            Tint::Green,
            Kind::Tab,
            Side::Right,
            None,
            Vec::new(),
            Vec::new()
        )
        .is_none());
        // A gore sign needs nothing but its arrow.
        assert!(GuidePanel::new(
            Layout::NorthAmerica,
            Tint::Green,
            Kind::Gore,
            Side::Right,
            None,
            Vec::new(),
            Vec::new()
        )
        .is_some());
    }

    #[test]
    fn panels_grow_with_their_legend() {
        let short = american(Kind::Direction, &["Tampa"]);
        let long = american(
            Kind::Direction,
            &["Sunshine Skyway", "St Petersburg", "Bradenton"],
        );
        let (sc, sr) = short.dims();
        let (lc, lr) = long.dims();
        assert!(
            lc >= sc && lr > sr,
            "{:?} vs {:?}",
            short.dims(),
            long.dims()
        );
        assert!(lc <= MAX_COLS && lr <= MAX_ROWS);
        // A legend too long for any gantry is refused.
        let huge = GuidePanel::new(
            Layout::Europe,
            Tint::Blue,
            Kind::Direction,
            Side::Right,
            None,
            Vec::new(),
            (0..9)
                .map(|i| Line {
                    text: format!("A very long destination name {i}"),
                    tint: None,
                })
                .collect(),
        );
        assert!(huge.is_none());
    }

    #[test]
    fn the_panel_fills_its_tiles_in_its_colour_with_a_white_border() {
        let panel = american(
            Kind::Advance("½ Mile".to_string()),
            &["Port Manatee", "Tampa"],
        );
        let canvas = painted(&panel);
        let green = Tint::Green.id();
        let (w, h) = (canvas.w as i32, canvas.h as i32);
        // Rounded corners stay clear, so the board behind shows there.
        assert_eq!(canvas.get(0, 0), TRANSPARENT);
        assert_eq!(canvas.get(4, h / 2), green);
        assert_eq!(canvas.get(BORDER_INSET + 2, h / 2), colors::WHITE);
        let greens = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| canvas.get(x, y) == green)
            .count();
        assert!(greens * 2 > (w * h) as usize, "mostly green");
        // Both shields are there: the Interstate's red band and the US shield's black edge.
        let has = |id: u8| (0..h).any(|y| (0..w).any(|x| canvas.get(x, y) == id));
        assert!(has(Tint::Red.id()) && has(Tint::Blue.id()) && has(colors::BLACK));
    }

    #[test]
    fn arrows_point_to_the_side_the_exit_leaves_on() {
        let mut right = Canvas::with_size(100, 100);
        diagonal_arrow(&mut right, 0, 0, 100, Side::Right, colors::WHITE);
        let mut left = Canvas::with_size(100, 100);
        diagonal_arrow(&mut left, 0, 0, 100, Side::Left, colors::WHITE);
        // The head is at the top on the exit's side, the tail at the bottom on the other.
        assert_eq!(right.get(90, 10), colors::WHITE);
        assert_eq!(right.get(10, 10), TRANSPARENT);
        assert_eq!(left.get(10, 10), colors::WHITE);
        assert_eq!(left.get(90, 10), TRANSPARENT);
    }

    #[test]
    fn european_panels_box_the_distance_and_patch_other_roads() {
        let panel = GuidePanel::new(
            Layout::Europe,
            Tint::Blue,
            Kind::Advance("600 m".to_string()),
            Side::Right,
            Some("2".to_string()),
            vec![Route {
                mark: Mark::Plate {
                    text: "N 271".to_string(),
                    bg: Tint::Yellow,
                    fg: Tint::Black,
                },
                label: None,
            }],
            vec![
                Line {
                    text: "Gennep".to_string(),
                    tint: None,
                },
                Line {
                    text: "Nieuw-Bergen".to_string(),
                    tint: Some(Tint::Yellow),
                },
            ],
        )
        .unwrap();
        let canvas = painted(&panel);
        let (w, h) = (canvas.w as i32, canvas.h as i32);
        let yellow = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .filter(|&(x, y)| canvas.get(x, y) == Tint::Yellow.id())
            .count();
        assert!(
            yellow > 2000,
            "the plate and the patch are yellow: {yellow}"
        );
    }

    #[test]
    fn tabs_are_one_tile_tall() {
        let tab = GuidePanel::new(
            Layout::NorthAmerica,
            Tint::Green,
            Kind::Tab,
            Side::Right,
            Some("88A".to_string()),
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        assert_eq!(tab.dims().1, 1);
        assert!(tab.dims().0 >= 2);
    }

    /// Writes every kind of panel as PNG to $ARNIS_GUIDE_PREVIEW, for looking at.
    #[test]
    #[ignore]
    fn preview_panels() {
        let Ok(dir) = std::env::var("ARNIS_GUIDE_PREVIEW") else {
            return;
        };
        let europe = |kind: Kind, layout: Layout, tint: Tint, side: Side| {
            GuidePanel::new(
                layout,
                tint,
                kind,
                side,
                Some("224".to_string()),
                vec![
                    Route {
                        mark: Mark::Plate {
                            text: "A-7".to_string(),
                            bg: Tint::Blue,
                            fg: Tint::White,
                        },
                        label: None,
                    },
                    Route {
                        mark: Mark::Plate {
                            text: "E-15".to_string(),
                            bg: Tint::Green,
                            fg: Tint::White,
                        },
                        label: None,
                    },
                ],
                vec![
                    Line {
                        text: "Elx/Elche".to_string(),
                        tint: None,
                    },
                    Line {
                        text: "Murcia".to_string(),
                        tint: None,
                    },
                    Line {
                        text: "Aeropuerto".to_string(),
                        tint: Some(Tint::White),
                    },
                ],
            )
            .unwrap()
        };
        let panels = vec![
            (
                "us_advance",
                american(
                    Kind::Advance("½ Mile".to_string()),
                    &["Sunshine Skyway", "St Petersburg"],
                ),
            ),
            (
                "us_direction",
                american(Kind::Direction, &["Port Manatee", "Tampa"]),
            ),
            (
                "us_gore",
                GuidePanel::new(
                    Layout::NorthAmerica,
                    Tint::Green,
                    Kind::Gore,
                    Side::Right,
                    Some("14E".into()),
                    vec![],
                    vec![],
                )
                .unwrap(),
            ),
            (
                "us_tab",
                GuidePanel::new(
                    Layout::NorthAmerica,
                    Tint::Green,
                    Kind::Tab,
                    Side::Right,
                    Some("14E".into()),
                    vec![],
                    vec![],
                )
                .unwrap(),
            ),
            (
                "eu_advance",
                europe(
                    Kind::Advance("500 m".into()),
                    Layout::Europe,
                    Tint::Blue,
                    Side::Right,
                ),
            ),
            (
                "eu_direction",
                europe(Kind::Direction, Layout::Europe, Tint::Blue, Side::Right),
            ),
            (
                "it_direction_left",
                europe(Kind::Direction, Layout::Europe, Tint::Green, Side::Left),
            ),
            (
                "uk_direction",
                europe(Kind::Direction, Layout::Britain, Tint::Blue, Side::Left),
            ),
            (
                "eu_gore",
                GuidePanel::new(
                    Layout::Europe,
                    Tint::Blue,
                    Kind::Gore,
                    Side::Right,
                    Some("23".into()),
                    vec![],
                    vec![],
                )
                .unwrap(),
            ),
        ];
        for (name, panel) in panels {
            painted(&panel)
                .to_rgba()
                .save(format!("{dir}/{name}.png"))
                .unwrap();
        }
    }
}
