//! Renderers for generated signage. One tile is 128 px = 1 m at scale 1, so the plate sizes
//! here are chosen to match real signs.

use super::draw::{colors::*, darker, Canvas, TILE};
use super::font::{fit_text, road_face, Font, FontSize, RoadSize, TextLayout};
use super::region::{BladeStyle, SignRegion};
use super::registry::{
    PisteColour, PisteMark, PisteSymbol, ShieldStyle, SpeedStyle, TextStyle, TrafficSign,
};

/// Deterministic small hash for picking a scheme from a string.
fn str_hash(s: &str) -> u32 {
    s.bytes().fold(0x811C_9DC5u32, |h, b| {
        (h ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

/// Suffix abbreviations applied when a name does not fit its plate.
const ABBREVIATIONS: &[(&str, &str)] = &[
    ("straße", "str."),
    ("Straße", "Str."),
    ("strasse", "str."),
    ("Strasse", "Str."),
    ("straat", "str."),
    ("Straat", "Str."),
    ("gasse", "g."),
    ("Gasse", "G."),
    ("platz", "pl."),
    ("Platz", "Pl."),
    ("Boulevard", "Blvd"),
    ("boulevard", "blvd"),
    ("Avenue", "Ave"),
    ("avenue", "ave"),
    ("Avenida", "Av."),
    ("Street", "St"),
    ("street", "st"),
    ("Road", "Rd"),
    ("Drive", "Dr"),
    ("Lane", "Ln"),
    ("Place", "Pl"),
    ("Court", "Ct"),
    ("Square", "Sq"),
    ("Terrace", "Ter"),
    ("Crescent", "Cres"),
    ("Highway", "Hwy"),
    ("Parkway", "Pkwy"),
    ("Gardens", "Gdns"),
    ("Chaussee", "Ch."),
    ("Promenade", "Prom."),
    ("Bulevar", "Bul."),
    ("Bulevardul", "Bd."),
    ("Calle", "C/"),
    ("Carrer", "C/"),
];

/// Shortens a name by abbreviating known suffixes/words. Returns None if nothing applied.
pub fn abbreviate(name: &str) -> Option<String> {
    let mut out = name.to_string();
    let mut changed = false;
    for (long, short) in ABBREVIATIONS {
        // Word-level or suffix-level replacement, whichever occurs.
        let words: Vec<String> = out
            .split(' ')
            .map(|w| {
                if w == *long {
                    changed = true;
                    (*short).to_string()
                } else if w.ends_with(long) && w.len() > long.len() {
                    changed = true;
                    format!("{}{}", &w[..w.len() - long.len()], short)
                } else {
                    w.to_string()
                }
            })
            .collect();
        out = words.join(" ");
    }
    changed.then_some(out)
}

/// Fits `text` (abbreviating if needed) into a box; None when even the shortest form fails.
fn fit_or_abbreviate(
    text: &str,
    max_w: i32,
    max_h: i32,
    largest: FontSize,
    wrap: bool,
) -> Option<TextLayout> {
    if let Some(l) = fit_text(text, max_w, max_h, largest, wrap) {
        return Some(l);
    }
    let short = abbreviate(text);
    if let Some(short) = &short {
        if let Some(l) = fit_text(short, max_w, max_h, largest, wrap) {
            return Some(l);
        }
    }
    if wrap {
        for candidate in short.as_deref().into_iter().chain([text]) {
            if let Some(l) = fit_truncated_two_lines(candidate, max_w, max_h, largest) {
                return Some(l);
            }
        }
    }
    // Last resort: truncate with an ellipsis so the plate is never blank.
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 3 {
        chars.truncate(chars.len() - 2);
        let s: String = chars.iter().collect::<String>().trim_end().to_string() + "…";
        if let Some(l) = fit_text(&s, max_w, max_h, largest, false) {
            return Some(l);
        }
    }
    None
}

/// Fewest letters of a cut word on either line, so neither is an orphan.
const MIN_CARRIED: usize = 3;

/// True if a line may end right before `chars[i]`.
fn breaks_before(chars: &[char], i: usize) -> bool {
    chars[i].is_whitespace() || matches!(chars[i - 1], '-' | '/')
}

/// Fills two lines and truncates only the second one with an ellipsis.
fn fit_truncated_two_lines(
    text: &str,
    max_w: i32,
    max_h: i32,
    largest: FontSize,
) -> Option<TextLayout> {
    let chars: Vec<char> = text.trim().chars().collect();
    if chars.len() < 2 {
        return None;
    }

    // A taller plate can fit a bigger typeface but fewer letters per line.
    // Prefer a complete name, then the longest visible prefix, then size.
    let mut best = None;
    let mut visible = 0;
    for &size in FontSize::ALL.iter().rev() {
        if size > largest {
            continue;
        }
        let font = Font::get(size);
        if font.line_height() * 2 > max_h {
            continue;
        }

        let mut first_end = 0;
        for end in 1..chars.len() {
            let candidate: String = chars[..end].iter().collect();
            if font.width(&candidate, 1) > max_w {
                break;
            }
            first_end = end;
        }
        if first_end == 0 {
            continue;
        }
        // Break at the last space, '-' or '/' that fits, else cut the word with a hyphen.
        let (line1, mut rest_start) =
            if let Some(i) = (1..=first_end).rev().find(|&i| breaks_before(&chars, i)) {
                let line1: String = chars[..i].iter().collect();
                (line1.trim_end().to_string(), i)
            } else {
                let word_end = chars[first_end..]
                    .iter()
                    .position(|&c| c.is_whitespace() || matches!(c, '-' | '/'))
                    .map_or(chars.len(), |p| first_end + p);
                let last_cut = first_end.min(word_end.saturating_sub(MIN_CARRIED));
                let cut = (MIN_CARRIED..=last_cut).rev().find(|&i| {
                    let line1: String = chars[..i].iter().collect();
                    font.width(&(line1 + "-"), 1) <= max_w
                });
                let Some(cut) = cut else {
                    continue;
                };
                (chars[..cut].iter().collect::<String>() + "-", cut)
            };
        while rest_start < chars.len() && chars[rest_start].is_whitespace() {
            rest_start += 1;
        }
        if rest_start >= chars.len() {
            continue;
        }

        // A different word break may allow the complete remainder to fit.
        let remainder: String = chars[rest_start..].iter().collect();
        if font.width(&remainder, 1) <= max_w {
            return Some(TextLayout {
                size,
                scale: 1,
                lines: vec![line1, remainder],
            });
        }

        let mut second_end = rest_start;
        for end in rest_start + 1..=chars.len() {
            let mut candidate: String = chars[rest_start..end]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string();
            candidate.push('…');
            if font.width(&candidate, 1) > max_w {
                break;
            }
            second_end = end;
        }
        if second_end == rest_start || second_end <= visible {
            continue;
        }
        let mut line2 = chars[rest_start..second_end]
            .iter()
            .collect::<String>()
            .trim_end()
            .to_string();
        line2.push('…');
        visible = second_end;
        best = Some(TextLayout {
            size,
            scale: 1,
            lines: vec![line1, line2],
        });
    }
    best
}

/// A compass point may precede the street or follow its type. Require a
/// separate name so that "North Street" keeps its name.
fn compact_street_direction(text: &str) -> Option<String> {
    const DIRECTIONS: &[(&str, &str)] = &[
        ("North", "N"),
        ("Northeast", "NE"),
        ("East", "E"),
        ("Southeast", "SE"),
        ("South", "S"),
        ("Southwest", "SW"),
        ("West", "W"),
        ("Northwest", "NW"),
    ];
    let direction = |word: &str| {
        DIRECTIONS
            .iter()
            .find_map(|&(long, short)| word.eq_ignore_ascii_case(long).then_some(short))
    };
    let mut words: Vec<_> = text.split_whitespace().collect();
    if words.len() < 3 {
        return None;
    }
    let last = words.len() - 1;
    let kind = if let Some(short) = direction(words[0]) {
        words[0] = short;
        last
    } else {
        words[last] = direction(words[last])?;
        last - 1
    };
    let word = words[kind].trim_end_matches('.');
    words[kind] = ABBREVIATIONS.iter().find_map(|&(long, short)| {
        (word.eq_ignore_ascii_case(long) || word.eq_ignore_ascii_case(short)).then_some(short)
    })?;
    Some(words.join(" "))
}

fn fit_street_name(region: SignRegion, text: &str, w: i32, h: i32) -> Option<TextLayout> {
    let layout = fit_or_abbreviate(text, w, h, FontSize::S28, true)?;
    // Keep an already readable name. Replace a clipped one only if the
    // complete directional form fits, using the same font and margins.
    if !matches!(region, SignRegion::NorthAmerica | SignRegion::Canada)
        || !layout.lines.last()?.ends_with('…')
    {
        return Some(layout);
    }
    compact_street_direction(text)
        .and_then(|short| fit_text(&short, w, h, FontSize::S28, true))
        .or(Some(layout))
}

/// Draws a text sign of the given style spanning the whole canvas.
pub fn text_sign(canvas: &mut Canvas, style: TextStyle, text: &str) {
    let w = canvas.w as i32;
    let cx = w / 2;
    match style {
        TextStyle::Fascia => {
            // Scheme by name so a chain looks the same on every branch.
            let schemes: [(u8, u8, u8); 6] = [
                (NEAR_BLACK, WHITE, GRAY),
                (DARK_RED, WHITE, GOLD),
                (DARK_BLUE, WHITE, LIGHT_GRAY),
                (SIGN_GREEN, GOLD, GOLD),
                (WHITE, BLACK, DARK_GRAY),
                (DARK_GRAY, GOLD, GOLD),
            ];
            let (plate, fg, border) = schemes[(str_hash(text) % 6) as usize];
            // Tall enough for two lines at 28 px.
            let (y0, h) = (24, 80);
            canvas.rounded_rect(4, y0, w - 8, h, 6, plate);
            canvas.stroke_rounded_rect(4, y0, w - 8, h, 6, 2, border);
            if let Some(layout) = fit_or_abbreviate(text, w - 24, h - 12, FontSize::S44, true) {
                layout.draw_centered(canvas, cx, y0 + h / 2, fg);
            }
        }
        TextStyle::StreetName(region) => {
            let (plate, fg, border) = match region.blade_style() {
                BladeStyle::Blue => (BLUE, WHITE, WHITE),
                BladeStyle::Green => (SIGN_GREEN, WHITE, WHITE),
                BladeStyle::White => (WHITE, BLACK, BLACK),
            };
            // Four pixels of bare slab on every edge. The extra height lets
            // a two-line name keep its 18 px lettering.
            let (y0, h) = (68, 56);
            canvas.rounded_rect(4, y0, w - 8, h, 4, plate);
            canvas.stroke_rounded_rect(4, y0, w - 8, h, 4, 3, border);
            if let Some(layout) = fit_street_name(region, text, w - 20, h - 8) {
                layout.draw_centered(canvas, cx, y0 + h / 2, fg);
            }
        }
        TextStyle::HouseNumber => {
            let font = Font::get(FontSize::S28);
            let (layout, tw) = if font.width(text, 1) <= 80 {
                (
                    TextLayout {
                        size: FontSize::S28,
                        scale: 1,
                        lines: vec![text.to_string()],
                    },
                    font.width(text, 1),
                )
            } else {
                let f = Font::get(FontSize::S18);
                (
                    TextLayout {
                        size: FontSize::S18,
                        scale: 1,
                        lines: vec![text.to_string()],
                    },
                    f.width(text, 1),
                )
            };
            let pw = (tw + 22).max(40).min(w - 4);
            let ph = 40;
            canvas.rounded_rect(cx - pw / 2, 44, pw, ph, 3, WHITE);
            canvas.stroke_rounded_rect(cx - pw / 2, 44, pw, ph, 3, 2, BLACK);
            layout.draw_centered(canvas, cx, 44 + ph / 2, BLACK);
        }
        TextStyle::StationBoard => {
            let (y0, h) = (36, 56);
            canvas.rounded_rect(2, y0, w - 4, h, 4, DARK_BLUE);
            canvas.stroke_rounded_rect(2, y0, w - 4, h, 4, 3, WHITE);
            if let Some(layout) = fit_or_abbreviate(text, w - 30, h - 14, FontSize::S44, false) {
                layout.draw_centered(canvas, cx, y0 + h / 2, WHITE);
            }
        }
        TextStyle::StopName => {
            let (y0, h) = (46, 36);
            canvas.rounded_rect(0, y0, w, h, 3, WHITE);
            canvas.stroke_rounded_rect(0, y0, w, h, 3, 2, DARK_GRAY);
            // Two lines of the smallest font need 30 px. Keep them inside the existing
            // 36 px plate and use its width before truncating long stop names. Glyphs
            // overhang their advance by up to 1 px, so w - 6 keeps them off the border.
            if let Some(layout) = fit_or_abbreviate(text, w - 6, h - 4, FontSize::S28, true) {
                layout.draw_centered(canvas, cx, y0 + h / 2, BLACK);
            }
        }
        TextStyle::Plaque => {
            let (y0, h) = (28, 72);
            canvas.rounded_rect(8, y0, w - 16, h, 4, LIGHT_GRAY);
            canvas.stroke_rounded_rect(8, y0, w - 16, h, 4, 3, GRAY);
            if let Some(layout) = fit_or_abbreviate(text, w - 28, h - 14, FontSize::S18, true) {
                layout.draw_centered(canvas, cx, y0 + h / 2, NEAR_BLACK);
            }
        }
    }
}

/// A pedestrian in mid-stride. Separate the arms from the torso and leave
/// daylight between the legs so the silhouette survives at street distance.
fn pedestrian(canvas: &mut Canvas, y: i32) {
    canvas.disc(60, y + 6, 6, BLACK);
    canvas.line(63, y + 20, 67, y + 34, 11, BLACK);
    for &(x1, y1, x2, y2) in &[
        (62, 18, 54, 28),
        (54, 28, 46, 32),
        (65, 18, 76, 24),
        (76, 24, 78, 35),
    ] {
        canvas.line(x1, y + y1, x2, y + y2, 5, BLACK);
    }
    for &(x1, y1, x2, y2) in &[
        (66, 34, 56, 43),
        (56, 43, 51, 56),
        (68, 34, 73, 46),
        (73, 46, 82, 55),
    ] {
        canvas.line(x1, y + y1, x2, y + y2, 7, BLACK);
    }
}

/// Centre the visible capitals and digits, excluding the font's descenders.
fn legend(canvas: &mut Canvas, font: &Font, y: i32, text: &str, color: u8) {
    font.draw_centered(
        canvas,
        64,
        y - font.cap_top() - font.cap_height() / 2,
        text,
        color,
        1,
    );
}

fn arrow_right(canvas: &mut Canvas, x0: i32, x1: i32, cy: i32, shaft: i32, head: i32, id: u8) {
    canvas.fill_rect(x0, cy - shaft / 2, x1 - head - x0, shaft, id);
    canvas.polygon(
        &[
            ((x1 - head) as f32, (cy - head) as f32),
            (x1 as f32, cy as f32 + 0.5),
            ((x1 - head) as f32, (cy + head + 1) as f32),
        ],
        id,
    );
}

fn bicycle(canvas: &mut Canvas, cx: i32, cy: i32, r: i32, id: u8) {
    let ring_r = r * 22 / 40;
    let ring_w = (r / 12).max(2);
    canvas.ring(cx - r + ring_r, cy + r / 3, ring_r, ring_r - ring_w, id);
    canvas.ring(cx + r - ring_r, cy + r / 3, ring_r, ring_r - ring_w, id);
    let lw = (r / 10).max(2);
    let (ax, ay) = (cx - r + ring_r, cy + r / 3);
    let (bx, by) = (cx + r - ring_r, cy + r / 3);
    let (px, py) = (cx - r / 8, cy + r / 3);
    let (tx, ty) = (cx - r / 4, cy - r / 2);
    let (hx, hy) = (cx + r / 2, cy - r / 2);
    canvas.line(ax, ay, tx, ty, lw, id);
    canvas.line(tx, ty, hx, hy, lw, id);
    canvas.line(hx, hy, bx, by, lw, id);
    canvas.line(tx, ty, px, py, lw, id);
    canvas.line(px, py, hx, hy, lw, id);
    canvas.line(hx, hy, hx + r / 8, hy - r / 6, lw, id);
    canvas.line(tx - r / 6, ty - r / 10, tx + r / 8, ty - r / 10, lw, id);
}

/// One-tile traffic sign.
pub fn traffic_sign(canvas: &mut Canvas, sign: TrafficSign) {
    let (cx, cy) = (64, 64);
    match sign {
        TrafficSign::Stop => {
            let rot = std::f32::consts::PI / 8.0;
            canvas.regular_polygon(cx, cy, 65.0, 8, rot, DARK_RED);
            canvas.regular_polygon(cx, cy, 63.0, 8, rot, WHITE);
            canvas.regular_polygon(cx, cy, 58.0, 8, rot, RED);
            legend(canvas, road_face(RoadSize::S40, "STOP"), cy, "STOP", WHITE);
        }
        TrafficSign::GiveWay => {
            canvas.polygon(&[(1.0, 12.0), (127.0, 12.0), (64.0, 122.0)], WHITE);
            canvas.polygon(&[(5.0, 14.0), (123.0, 14.0), (64.0, 118.0)], RED);
            canvas.polygon(&[(27.0, 27.0), (101.0, 27.0), (64.0, 92.0)], WHITE);
        }
        TrafficSign::NoEntry => {
            canvas.disc(cx, cy, 60, WHITE);
            canvas.disc(cx, cy, 57, RED);
            canvas.rounded_rect(19, cy - 11, 90, 22, 2, WHITE);
        }
        TrafficSign::PriorityRoad => {
            canvas.regular_polygon(cx, cy, 62.0, 4, 0.0, BLACK);
            canvas.regular_polygon(cx, cy, 59.0, 4, 0.0, WHITE);
            canvas.regular_polygon(cx, cy, 47.0, 4, 0.0, BLACK);
            canvas.regular_polygon(cx, cy, 44.0, 4, 0.0, YELLOW);
        }
        TrafficSign::Crossing => {
            canvas.rounded_rect(5, 5, 118, 118, 8, WHITE);
            canvas.rounded_rect(9, 9, 110, 110, 5, BLUE);
            canvas.polygon(&[(64.0, 15.0), (116.0, 111.0), (12.0, 111.0)], WHITE);
            pedestrian(canvas, 39);
            // The stripes spread towards the viewer.
            for i in -2..=2 {
                let x = 64.0 + i as f32 * 14.0;
                let near = 64.0 + i as f32 * 17.0;
                canvas.polygon(
                    &[
                        (x - 4.0, 101.0),
                        (x + 4.0, 101.0),
                        (near + 6.0, 108.0),
                        (near - 6.0, 108.0),
                    ],
                    BLACK,
                );
            }
        }
        TrafficSign::PedestrianWarning => {
            canvas.regular_polygon(cx, cy, 63.0, 4, 0.0, YELLOW);
            canvas.regular_polygon(cx, cy, 59.0, 4, 0.0, BLACK);
            canvas.regular_polygon(cx, cy, 54.0, 4, 0.0, YELLOW);
            pedestrian(canvas, 32);
        }
        TrafficSign::OneWay => {
            canvas.rounded_rect(4, 40, 120, 48, 4, BLUE);
            canvas.stroke_rounded_rect(4, 40, 120, 48, 4, 2, WHITE);
            arrow_right(canvas, 18, 112, 64, 12, 20, WHITE);
        }
        TrafficSign::NoParking => {
            canvas.disc(cx, cy, 58, RED);
            canvas.disc(cx, cy, 48, BLUE);
            canvas.line(28, 28, 100, 100, 12, RED);
        }
        TrafficSign::DeadEnd => {
            canvas.rounded_rect(12, 12, 104, 104, 4, BLUE);
            canvas.stroke_rounded_rect(12, 12, 104, 104, 4, 2, WHITE);
            canvas.fill_rect(56, 40, 16, 68, WHITE);
            canvas.fill_rect(30, 28, 68, 14, RED);
        }
        TrafficSign::LevelCrossing => {
            // Saint Andrew's cross: white boards edged in red. Both reds go down first so
            // the white centres join where the boards cross.
            let board = |half_len: f32, half_w: f32, flip: f32| -> Vec<(f32, f32)> {
                let (s, c) = (0.62f32.sin() * flip, 0.62f32.cos());
                [
                    (-half_len, -half_w),
                    (half_len, -half_w),
                    (half_len, half_w),
                    (-half_len, half_w),
                ]
                .iter()
                .map(|(x, y)| (64.0 + x * c - y * s, 64.0 + x * s + y * c))
                .collect()
            };
            for flip in [1.0f32, -1.0] {
                canvas.polygon(&board(58.0, 11.0, flip), RED);
            }
            for flip in [1.0f32, -1.0] {
                canvas.polygon(&board(53.0, 6.0, flip), WHITE);
            }
        }
        TrafficSign::HighVoltage => {
            canvas.polygon(&[(64.0, 8.0), (122.0, 116.0), (6.0, 116.0)], BLACK);
            canvas.polygon(&[(64.0, 20.0), (112.0, 110.0), (16.0, 110.0)], YELLOW);
            canvas.polygon(
                &[
                    (70.0, 44.0),
                    (52.0, 76.0),
                    (64.0, 76.0),
                    (56.0, 102.0),
                    (80.0, 66.0),
                    (68.0, 66.0),
                    (78.0, 44.0),
                ],
                BLACK,
            );
        }
        TrafficSign::Bicycle => {
            canvas.disc(cx, cy, 58, WHITE);
            canvas.disc(cx, cy, 54, BLUE);
            bicycle(canvas, cx, cy, 40, WHITE);
        }
        TrafficSign::Motorway => {
            canvas.rounded_rect(12, 12, 104, 104, 4, BLUE);
            canvas.stroke_rounded_rect(12, 12, 104, 104, 4, 2, WHITE);
            canvas.fill_rect(44, 30, 10, 74, WHITE);
            canvas.fill_rect(74, 30, 10, 74, WHITE);
            canvas.polygon(
                &[(30.0, 58.0), (98.0, 58.0), (92.0, 68.0), (36.0, 68.0)],
                WHITE,
            );
        }
        TrafficSign::MotorwayEnd => {
            traffic_sign(canvas, TrafficSign::Motorway);
            canvas.line(24, 104, 104, 24, 10, RED);
        }
    }
}

/// Speed limit sign: red-ringed disc, US "SPEED LIMIT" plate or Canadian "MAXIMUM" plate.
pub fn speed_limit(canvas: &mut Canvas, value: u16, mph: bool, style: SpeedStyle) {
    let text = value.to_string();
    let size = if text.len() > 2 {
        RoadSize::S40
    } else {
        RoadSize::S56
    };
    let digits = road_face(size, &text);
    let small = Font::get(FontSize::S12);
    match style {
        SpeedStyle::UsPlate | SpeedStyle::CaPlate => {
            canvas.rounded_rect(14, 3, 100, 122, 8, WHITE);
            canvas.stroke_rounded_rect(18, 7, 92, 114, 5, 3, BLACK);
            if style == SpeedStyle::CaPlate {
                legend(canvas, small, 24, "MAXIMUM", BLACK);
                legend(canvas, digits, 64, &text, BLACK);
                legend(canvas, small, 103, "km/h", BLACK);
            } else {
                let font = Font::get(FontSize::S18);
                legend(canvas, font, 25, "SPEED", BLACK);
                legend(canvas, font, 44, "LIMIT", BLACK);
                legend(canvas, digits, 84, &text, BLACK);
            }
        }
        SpeedStyle::Disc => {
            canvas.disc(64, 64, 61, WHITE);
            canvas.disc(64, 64, 58, RED);
            canvas.disc(64, 64, 45, WHITE);
            legend(canvas, digits, if mph { 58 } else { 64 }, &text, BLACK);
            if mph {
                legend(canvas, small, 88, "mph", BLACK);
            }
        }
    }
}

/// Route number shield.
pub fn route_shield(canvas: &mut Canvas, style: ShieldStyle, text: &str) {
    let (cx, cy) = (64, 64);
    let fit = |max_w: i32, max_h: i32| fit_text(text, max_w, max_h, FontSize::S44, false);
    match style {
        ShieldStyle::Blue | ShieldStyle::Yellow | ShieldStyle::Green | ShieldStyle::WhitePlate => {
            let (plate, fg, border) = match style {
                ShieldStyle::Blue => (BLUE, WHITE, WHITE),
                ShieldStyle::Yellow => (YELLOW, BLACK, BLACK),
                ShieldStyle::WhitePlate => (WHITE, BLACK, BLACK),
                // UK primary routes print the number in yellow on green.
                _ => (SIGN_GREEN, YELLOW, WHITE),
            };
            let (w, h) = (110, 64);
            canvas.rounded_rect(cx - w / 2, cy - h / 2, w, h, 6, plate);
            canvas.stroke_rounded_rect(cx - w / 2, cy - h / 2, w, h, 6, 3, border);
            if let Some(l) = fit(w - 16, h - 12) {
                l.draw_centered(canvas, cx, cy, fg);
            }
        }
        ShieldStyle::Interstate => {
            let shield = [
                (14.0, 20.0),
                (114.0, 20.0),
                (110.0, 60.0),
                (96.0, 96.0),
                (64.0, 116.0),
                (32.0, 96.0),
                (18.0, 60.0),
            ];
            canvas.polygon(&shield, WHITE);
            let inner: Vec<(f32, f32)> = shield
                .iter()
                .map(|(x, y)| (64.0 + (x - 64.0) * 0.92, 66.0 + (y - 66.0) * 0.92))
                .collect();
            canvas.polygon(&inner, BLUE);
            canvas.polygon(
                &[(19.0, 24.0), (109.0, 24.0), (107.0, 44.0), (21.0, 44.0)],
                RED,
            );
            if let Some(l) = fit(76, 44) {
                l.draw_centered(canvas, cx, 76, WHITE);
            }
        }
        ShieldStyle::White => {
            let shield = [
                (24.0, 16.0),
                (104.0, 16.0),
                (112.0, 30.0),
                (104.0, 92.0),
                (64.0, 116.0),
                (24.0, 92.0),
                (16.0, 30.0),
            ];
            canvas.polygon(&shield, BLACK);
            let inner: Vec<(f32, f32)> = shield
                .iter()
                .map(|(x, y)| (64.0 + (x - 64.0) * 0.9, 66.0 + (y - 66.0) * 0.9))
                .collect();
            canvas.polygon(&inner, WHITE);
            if let Some(l) = fit(72, 56) {
                l.draw_centered(canvas, cx, cy, BLACK);
            }
        }
    }
}

/// Board at the top of a ski run, two tiles wide: rating and number, then the name.
pub fn piste_board(canvas: &mut Canvas, mark: PisteMark, number: &str, name: &str) {
    let (w, h) = (canvas.w as i32, canvas.h as i32);
    let (plate, fg, border) = match mark {
        PisteMark::Plate(colour) => {
            let plate = piste_colour(colour);
            let fg = if matches!(colour, PisteColour::Yellow | PisteColour::Orange) {
                NEAR_BLACK
            } else {
                WHITE
            };
            (plate, fg, WHITE)
        }
        PisteMark::Symbol(_) => (WHITE, NEAR_BLACK, NEAR_BLACK),
    };
    canvas.rounded_rect(4, 4, w - 8, h - 8, 10, plate);
    canvas.stroke_rounded_rect(4, 4, w - 8, h - 8, 10, 4, border);
    // The rating sits in the left square, the name takes the rest.
    let badge = !number.is_empty() || matches!(mark, PisteMark::Symbol(_));
    let text_x0 = if badge { h } else { 14 };
    if let PisteMark::Symbol(symbol) = mark {
        piste_symbol(canvas, symbol, h / 2, h / 2);
        if !number.is_empty() {
            let ink = if matches!(symbol, PisteSymbol::OrangeOval) {
                NEAR_BLACK
            } else {
                WHITE
            };
            if let Some(l) = fit_text(number, 40, 30, FontSize::S28, false) {
                l.draw_centered(canvas, h / 2, h / 2, ink);
            }
        }
    } else if !number.is_empty() {
        if let Some(l) = fit_text(number, h - 28, h - 28, FontSize::S64, false) {
            l.draw_centered(canvas, h / 2, h / 2, fg);
        }
        canvas.fill_rect(h - 2, 18, 4, h - 36, fg);
    }
    if !name.is_empty() {
        let (x0, x1) = (text_x0 + 8, w - 16);
        if let Some(l) = fit_or_abbreviate(name, x1 - x0, h - 28, FontSize::S44, true) {
            l.draw_centered(canvas, (x0 + x1) / 2, h / 2, fg);
        }
    }
}

/// Round marker along a ski run: its number on a disc in the run's colour.
pub fn piste_marker(canvas: &mut Canvas, colour: PisteColour, number: &str) {
    let c = TILE as i32 / 2;
    let fg = if matches!(colour, PisteColour::Yellow | PisteColour::Orange) {
        NEAR_BLACK
    } else {
        WHITE
    };
    canvas.disc(c, c, 60, WHITE);
    canvas.disc(c, c, 54, piste_colour(colour));
    if let Some(l) = fit_text(number, 84, 70, FontSize::S64, false) {
        l.draw_centered(canvas, c, c, fg);
    }
}

/// Map colour of a ski run's rating.
fn piste_colour(colour: PisteColour) -> u8 {
    match colour {
        PisteColour::Green => SIGN_GREEN,
        PisteColour::Blue => BLUE,
        PisteColour::Red => BRIGHT_RED,
        PisteColour::Black => NEAR_BLACK,
        PisteColour::Orange => ORANGE,
        PisteColour::Yellow => YELLOW,
    }
}

/// A North American trail rating symbol centred on (cx, cy).
fn piste_symbol(canvas: &mut Canvas, symbol: PisteSymbol, cx: i32, cy: i32) {
    let r = 36;
    let diamond = |canvas: &mut Canvas, x: i32, r: i32| {
        let (x, y, r) = (x as f32, cy as f32, r as f32);
        canvas.polygon(
            &[(x, y - r), (x + r, y), (x, y + r), (x - r, y)],
            NEAR_BLACK,
        );
    };
    match symbol {
        PisteSymbol::GreenCircle => canvas.disc(cx, cy, r, SIGN_GREEN),
        PisteSymbol::BlueSquare => canvas.fill_rect(cx - 30, cy - 30, 60, 60, BLUE),
        PisteSymbol::BlackDiamond => diamond(canvas, cx, r + 4),
        PisteSymbol::DoubleBlackDiamond => {
            diamond(canvas, cx - 18, 24);
            diamond(canvas, cx + 18, 24);
        }
        PisteSymbol::OrangeOval => canvas.rounded_rect(cx - 40, cy - 26, 80, 52, 26, ORANGE),
    }
}

/// Fills a tile with a solid pictogram-style plate for asset-less fallbacks (unused icons).
#[allow(dead_code)]
pub fn blank_plate(canvas: &mut Canvas, color: u8) {
    canvas.rounded_rect(6, 6, TILE as i32 - 12, TILE as i32 - 12, 22, color);
    canvas.stroke_rounded_rect(
        6,
        6,
        TILE as i32 - 12,
        TILE as i32 - 12,
        22,
        3,
        darker(color),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_item_palette::TRANSPARENT;

    fn inked(c: &Canvas) -> usize {
        (0..c.h as i32)
            .flat_map(|y| (0..c.w as i32).map(move |x| (x, y)))
            .filter(|&(x, y)| c.get(x, y) != TRANSPARENT)
            .count()
    }

    #[test]
    fn piste_boards_show_the_rating_then_the_name() {
        let board = |mark, number: &str, name: &str| {
            let mut c = Canvas::new(2, 1);
            piste_board(&mut c, mark, number, name);
            c
        };
        let blue = board(PisteMark::Plate(PisteColour::Blue), "21", "Streif");
        assert_eq!(blue.get(64, 10), BLUE);
        // The number is printed in white on the left square, the name on the rest.
        let white = |c: &Canvas, x0: i32, x1: i32| {
            (x0..x1)
                .flat_map(|x| (20..108).map(move |y| (x, y)))
                .filter(|&(x, y)| c.get(x, y) == WHITE)
                .count()
        };
        assert!(white(&blue, 20, 108) > 100 && white(&blue, 140, 240) > 100);
        let symbol = board(
            PisteMark::Symbol(PisteSymbol::BlueSquare),
            "",
            "Lower Ripsaw",
        );
        assert_eq!(symbol.get(64, 64), BLUE);
        assert_eq!(symbol.get(200, 10), WHITE);
        assert!(
            inked(&board(
                PisteMark::Plate(PisteColour::Yellow),
                "",
                "Skiroute"
            )) > 0
        );
    }

    #[test]
    fn abbreviation_shortens_common_suffixes() {
        assert_eq!(abbreviate("Hauptstraße").as_deref(), Some("Hauptstr."));
        assert_eq!(abbreviate("Main Street").as_deref(), Some("Main St"));
        assert_eq!(abbreviate("Rue de Rivoli"), None);
    }

    #[test]
    fn truncated_first_line_keeps_a_word_that_ends_at_the_edge() {
        // The first line is exactly as wide as "Alte Reichenbacher", so the space after it
        // no longer fits; the word must stay on the line.
        let max_w = Font::get(FontSize::S12).width("Alte Reichenbacher", 1);
        let layout = fit_truncated_two_lines(
            "Alte Reichenbacher Straße Nordwestlicher Abschnitt",
            max_w,
            32,
            FontSize::S12,
        )
        .unwrap();
        assert_eq!(layout.lines[0], "Alte Reichenbacher");
        assert!(layout.lines[1].ends_with('…'));
    }

    #[test]
    fn long_words_break_at_hyphens_and_slashes() {
        let blade = |name| fit_truncated_two_lines(name, 128 - 20, 56 - 8, FontSize::S28).unwrap();
        assert_eq!(
            blade("Aaron-Bernstein-Platz").lines,
            ["Aaron-", "Bernstein-Platz"]
        );
        assert_eq!(
            blade("Georgenstraße/Am Kupfergraben").lines[0],
            "Georgenstraße/"
        );
    }

    #[test]
    fn a_word_cut_mid_way_carries_no_orphan() {
        let blade = |name| fit_truncated_two_lines(name, 128 - 20, 56 - 8, FontSize::S12);
        assert_eq!(
            blade("Bethaniendamm").unwrap().lines,
            ["Bethaniend-", "amm"]
        );
        assert_eq!(
            blade("Friedrichsbrücke").unwrap().lines,
            ["Friedrichsbrü-", "cke"]
        );
        // Too short to cut without one; left to the one-line ellipsis.
        let max_w = Font::get(FontSize::S12).width("Mitt", 1);
        assert!(fit_truncated_two_lines("Mitte", max_w, 32, FontSize::S12).is_none());
    }

    #[test]
    fn two_line_fallback_tries_the_abbreviation_first() {
        // The balanced split of the short form is too wide, but the greedy one fits.
        let layout = fit_or_abbreviate(
            "Avenue de la Porte Chaumont",
            128 - 20,
            56 - 8,
            FontSize::S28,
            true,
        )
        .unwrap();
        assert_eq!(layout.lines, ["Ave de la Porte", "Chaumont"]);
    }

    #[test]
    fn a_short_two_line_street_name_uses_the_extra_height() {
        let layout =
            fit_or_abbreviate("Market Street", 128 - 20, 56 - 8, FontSize::S28, true).unwrap();
        assert_eq!(layout.size, FontSize::S18);
        assert_eq!(layout.lines, ["Market", "Street"]);
    }

    #[test]
    fn a_direction_can_save_a_clipped_street_name() {
        let name = "Southeast Hawthorne Boulevard";
        let fit = |region, name| fit_street_name(region, name, 108, 48).unwrap();
        let hawthorne = fit(SignRegion::NorthAmerica, name);
        assert_eq!(hawthorne.lines, ["SE Hawthorne", "Blvd"]);
        assert!(hawthorne.width() <= 108 && hawthorne.height() <= 48);
        let trailing = fit(SignRegion::Canada, "Morningstar Parkway Northwest");
        assert_eq!(trailing.lines.join(" "), "Morningstar Pkwy NW");
        let fits = fit(SignRegion::Canada, "Hawthorne Boulevard Northwest");
        assert_eq!(fits.lines.join(" "), "Hawthorne Blvd Northwest");

        // The same green background doesn't imply the same naming convention.
        let original = fit_or_abbreviate(name, 108, 48, FontSize::S28, true).unwrap();
        assert!(original.lines[1].ends_with('…'));
        assert_eq!(fit(SignRegion::Oceania, name).lines, original.lines);
        assert_eq!(fit(SignRegion::Europe, name).lines, original.lines);
    }

    #[test]
    fn street_directions_preserve_readable_names_and_require_whole_words() {
        let short = fit_street_name(SignRegion::NorthAmerica, "West Elm Street", 108, 48).unwrap();
        assert_eq!(short.lines.join(" "), "West Elm Street");
        for name in [
            "North Street",
            "Westchester Main Road",
            "Old North Road",
            "South Park",
            "North Lake View",
        ] {
            assert_eq!(compact_street_direction(name), None, "{name}");
        }
        for (name, expected) in [
            ("SOUTHEAST Hawthorne BLVD", "SE Hawthorne Blvd"),
            ("Northeast 42nd Avenue", "NE 42nd Ave"),
            ("St. Charles Street Southwest", "St. Charles St SW"),
            ("West Lake Shore Drive", "W Lake Shore Dr"),
        ] {
            assert_eq!(compact_street_direction(name).as_deref(), Some(expected));
        }
        let long = "Southwest Extraordinary Industrial Promenade";
        let original = fit_or_abbreviate(long, 108, 48, FontSize::S28, true).unwrap();
        assert_eq!(
            fit_street_name(SignRegion::NorthAmerica, long, 108, 48)
                .unwrap()
                .lines,
            original.lines
        );
    }

    #[test]
    fn street_blade_keeps_margins_transparent() {
        let mut c = Canvas::new(1, 1);
        text_sign(
            &mut c,
            TextStyle::StreetName(SignRegion::Germanic),
            "Hauptstraße",
        );
        // Art stays inside the lower half of the tile, where the slab is.
        assert_eq!(c.get(64, 4), TRANSPARENT);
        assert_eq!(c.get(64, 60), TRANSPARENT);
        assert_eq!(c.get(64, 124), TRANSPARENT);
        assert_eq!(c.get(64, 68), WHITE);
        assert_eq!(c.get(64, 123), WHITE);
        assert!(inked(&c) > 6000);
    }

    #[test]
    fn stop_name_uses_two_lines_without_truncating_when_it_fits() {
        let name = "Zwickau, Zentralhaltestelle";
        let layout = fit_or_abbreviate(name, 128 - 6, 36 - 4, FontSize::S28, true).unwrap();

        assert_eq!(layout.lines.len(), 2);
        assert_eq!(layout.lines.join(" "), name);
    }

    #[test]
    fn stop_and_street_names_truncate_on_the_second_line() {
        let name = "Alte Reichenbacher Str.";
        for (max_w, max_h) in [(128 - 6, 36 - 4), (128 - 20, 56 - 8)] {
            let layout = fit_or_abbreviate(name, max_w, max_h, FontSize::S28, true).unwrap();

            assert_eq!(layout.lines.len(), 2);
            assert!(!layout.lines[0].contains('…'));
            assert!(layout.lines[1].ends_with('…'));
            let visible = format!(
                "{} {}",
                layout.lines[0],
                layout.lines[1].trim_end_matches('…')
            );
            assert!(name.starts_with(&visible));
        }
    }

    #[test]
    fn stop_name_text_stays_off_the_border() {
        let mut plate = Canvas::new(1, 1);
        plate.rounded_rect(0, 46, 128, 36, 3, WHITE);
        plate.stroke_rounded_rect(0, 46, 128, 36, 3, 2, DARK_GRAY);
        // J and f overhang their advance, so a line of them is filled up to the edge.
        let filled = (1..40).map(|n| format!("J{}", "f".repeat(n)));
        let names = [
            "Varian-Fry-Straße/Potsdamer Platz",
            "Friedrichstraße/Reinhardtstraße",
            "Mollstraße/Otto-Braun-Straße",
        ];
        for name in names.into_iter().map(String::from).chain(filled) {
            let mut c = Canvas::new(1, 1);
            text_sign(&mut c, TextStyle::StopName, &name);
            for x in [0, 1, 126, 127] {
                for y in 46..82 {
                    assert_eq!(c.get(x, y), plate.get(x, y), "{name:?} at ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn every_traffic_sign_and_marking_draws_something() {
        for sign in [
            TrafficSign::Stop,
            TrafficSign::GiveWay,
            TrafficSign::NoEntry,
            TrafficSign::PriorityRoad,
            TrafficSign::Crossing,
            TrafficSign::PedestrianWarning,
            TrafficSign::OneWay,
            TrafficSign::NoParking,
            TrafficSign::DeadEnd,
            TrafficSign::LevelCrossing,
            TrafficSign::HighVoltage,
            TrafficSign::Bicycle,
            TrafficSign::Motorway,
            TrafficSign::MotorwayEnd,
        ] {
            let mut c = Canvas::new(1, 1);
            traffic_sign(&mut c, sign);
            assert!(inked(&c) > 1500, "{sign:?}");
        }
    }

    #[test]
    fn speed_and_shields_render() {
        let mut c = Canvas::new(1, 1);
        speed_limit(&mut c, 30, false, SpeedStyle::Disc);
        assert_eq!(c.get(64, 10), RED);
        assert!(inked(&c) > 8000);
        let mut c = Canvas::new(1, 1);
        speed_limit(&mut c, 45, true, SpeedStyle::UsPlate);
        assert_eq!(c.get(64, 7), BLACK);
        assert_eq!(c.get(64, 11), WHITE);
        let mut c = Canvas::new(1, 1);
        speed_limit(&mut c, 50, false, SpeedStyle::CaPlate);
        assert!(inked(&c) > 6000);
        for style in [
            ShieldStyle::Blue,
            ShieldStyle::Yellow,
            ShieldStyle::Green,
            ShieldStyle::Interstate,
            ShieldStyle::White,
            ShieldStyle::WhitePlate,
        ] {
            let mut c = Canvas::new(1, 1);
            route_shield(&mut c, style, "A 9");
            assert!(inked(&c) > 3000, "{style:?}");
        }
    }

    #[test]
    fn long_names_still_render_on_a_fascia() {
        let mut c = Canvas::new(2, 1);
        text_sign(
            &mut c,
            TextStyle::Fascia,
            "Bäckerei und Konditorei Müller-Lüdenscheidt GmbH & Co. KG",
        );
        assert!(inked(&c) > 5000);
    }
}
