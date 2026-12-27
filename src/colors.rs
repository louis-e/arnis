pub type RGBTuple = (u8, u8, u8);

pub fn color_text_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    let trimmed = text.trim();

    if let Some(rgb) = full_hex_color_to_rgb_tuple(trimmed) {
        return Some(rgb);
    }

    if let Some(rgb) = short_hex_color_to_rgb_tuple(trimmed) {
        return Some(rgb);
    }

    if let Some(rgb) = bare_hex_color_to_rgb_tuple(trimmed) {
        return Some(rgb);
    }

    if let Some(rgb) = color_name_to_rgb_tuple(trimmed) {
        return Some(rgb);
    }

    None
}

/// The plain word a colour name comes under where its pure colour is too vivid for a building.
fn vivid_family(text: &str) -> Option<&'static str> {
    let (l, a, b) = oklab_components(&color_name_to_rgb_tuple(text)?);
    let chroma = a.hypot(b);
    let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    let warm = !(60.0..345.0).contains(&hue);
    let cool = (165.0..345.0).contains(&hue);
    let pale = (l >= 0.86 && chroma < 0.2) || (warm && l >= 0.7 && chroma < 0.18);
    if pale || (chroma < 0.135 && !(cool && l < 0.7 && chroma >= 0.085)) {
        return None;
    }
    Some(match hue {
        h if !(42.0..345.0).contains(&h) => "red",
        h if h < 75.0 && l < 0.6 => "brown",
        h if h < 75.0 => "orange",
        h if h < 115.0 => "yellow",
        h if h < 165.0 => "green",
        _ => "blue",
    })
}

/// Green and blue as walls are painted, muted.
pub const GREEN_PAINT: RGBTuple = (104, 114, 58);
pub const BLUE_PAINT: RGBTuple = (102, 100, 138);

/// Whether a colour tag is a word, not a hex value.
pub fn is_colour_word(text: &str) -> bool {
    color_name_to_rgb_tuple(text.trim()).is_some()
}

/// A wall's colour tag: a plain word is the paint it names on a building, all else as written.
pub fn wall_colour_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    Some(match normalized_name(text).as_str() {
        "yellow" | "gold" | "goldenrod" => (224, 214, 170),
        "orange" => (152, 94, 68),
        "red" | "maroon" | "darkred" => (146, 68, 54),
        "brown" => (146, 96, 64),
        "green" | "olive" => GREEN_PAINT,
        "blue" | "purple" | "violet" | "cyan" | "aqua" | "turquoise" => BLUE_PAINT,
        "beige" => (207, 197, 176),
        "cream" => (232, 221, 182),
        _ => {
            return match vivid_family(text) {
                Some(word) => wall_colour_to_rgb_tuple(word),
                None => color_text_to_rgb_tuple(text),
            }
        }
    })
}

/// A roof's colour tag, likewise: clay, slate, patina. Grey and white are roof tones as they are.
pub fn roof_colour_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    Some(match normalized_name(text).as_str() {
        "red" => (143, 61, 46),
        "orange" => (152, 94, 68),
        "brown" => (112, 64, 46),
        "yellow" => (250, 225, 150),
        "blue" => (80, 86, 98),
        "green" | "olive" | "cyan" | "aqua" => (82, 163, 133),
        "black" => (34, 31, 36),
        _ => {
            return match vivid_family(text) {
                Some(word) => roof_colour_to_rgb_tuple(word),
                None => color_text_to_rgb_tuple(text),
            }
        }
    })
}

fn full_hex_color_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    if text.len() != 7
        || !text.starts_with("#")
        || !text.chars().skip(1).all(|c: char| c.is_ascii_hexdigit())
    {
        return None;
    }
    let r: u8 = u8::from_str_radix(&text[1..3], 16).unwrap();
    let g: u8 = u8::from_str_radix(&text[3..5], 16).unwrap();
    let b: u8 = u8::from_str_radix(&text[5..7], 16).unwrap();
    Some((r, g, b))
}

fn short_hex_color_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    if text.len() != 4
        || !text.starts_with("#")
        || !text.chars().skip(1).all(|c: char| c.is_ascii_hexdigit())
    {
        return None;
    }
    let r: u8 = u8::from_str_radix(&text[1..2], 16).unwrap();
    let r: u8 = r | (r << 4);
    let g: u8 = u8::from_str_radix(&text[2..3], 16).unwrap();
    let g: u8 = g | (g << 4);
    let b: u8 = u8::from_str_radix(&text[3..4], 16).unwrap();
    let b: u8 = b | (b << 4);
    Some((r, g, b))
}

/// Six hex digits without their `#`, or eight with an opaque alpha at either end, as mappers write them.
fn bare_hex_color_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let front = digits.len() == 8 && digits[..2].eq_ignore_ascii_case("ff");
    let back = digits.len() == 8 && digits[6..].eq_ignore_ascii_case("ff");
    // With its sign the alpha is at the back, as in CSS; bare, at the front.
    let rgb = match (digits.len(), text.starts_with('#')) {
        (6, false) => digits,
        (8, true) if back => &digits[..6],
        (8, _) if front => &digits[2..],
        (8, _) if back => &digits[..6],
        _ => return None,
    };
    full_hex_color_to_rgb_tuple(&format!("#{rgb}"))
}

fn normalized_name(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect()
}

// https://wiki.openstreetmap.org/wiki/Key:colour
// https://wiki.openstreetmap.org/wiki/Key:roof:colour
fn color_name_to_rgb_tuple(text: &str) -> Option<RGBTuple> {
    Some(match normalized_name(text).as_str() {
        "aqua" | "cyan" => (0, 255, 255),
        "beige" => (187, 173, 142),
        "black" => (0, 0, 0),
        "blue" => (0, 0, 255),
        "brown" => (128, 64, 0),
        "darkgray" | "darkgrey" => (96, 96, 96),
        "darkbrown" => (90, 50, 20),
        "darkred" => (139, 0, 0),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "firebrick" => (178, 34, 34),
        "fuchsia" | "magenta" => (255, 0, 255),
        "gold" => (255, 215, 0),
        "gray" | "grey" => (128, 128, 128),
        "green" => (0, 128, 0),
        "ivory" => (255, 255, 240),
        "khaki" => (240, 230, 140),
        "lightblue" => (173, 216, 230),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "lightgreen" => (144, 238, 144),
        "lightyellow" => (255, 255, 224),
        "lime" => (0, 255, 0),
        "limestone" => (246, 240, 208),
        "maroon" => (128, 0, 0),
        "navy" => (0, 0, 128),
        "olive" => (128, 128, 0),
        "orange" => (255, 128, 0),
        "pink" => (255, 192, 203),
        "purple" => (128, 0, 128),
        "red" => (255, 0, 0),
        "salmon" => (250, 128, 114),
        "sandstone" => (215, 188, 138),
        "silver" => (192, 192, 192),
        "tan" => (210, 180, 140),
        "teal" => (0, 128, 128),
        "white" => (255, 255, 255),
        "yellow" => (255, 255, 0),
        // The remaining CSS names, and cream.
        "aliceblue" => (240, 248, 255),
        "antiquewhite" => (250, 235, 215),
        "aquamarine" => (127, 255, 212),
        "azure" => (240, 255, 255),
        "bisque" => (255, 228, 196),
        "blanchedalmond" => (255, 235, 205),
        "blueviolet" => (138, 43, 226),
        "burlywood" => (222, 184, 135),
        "cadetblue" => (95, 158, 160),
        "chartreuse" => (127, 255, 0),
        "chocolate" => (210, 105, 30),
        "coral" => (255, 127, 80),
        "cornflowerblue" => (100, 149, 237),
        "cornsilk" => (255, 248, 220),
        "cream" => (255, 253, 208),
        "crimson" => (220, 20, 60),
        "darkblue" => (0, 0, 139),
        "darkcyan" => (0, 139, 139),
        "darkgoldenrod" => (184, 134, 11),
        "darkgreen" => (0, 100, 0),
        "darkkhaki" => (189, 183, 107),
        "darkmagenta" => (139, 0, 139),
        "darkolivegreen" => (85, 107, 47),
        "darkorange" => (255, 140, 0),
        "darkorchid" => (153, 50, 204),
        "darksalmon" => (233, 150, 122),
        "darkseagreen" => (143, 188, 143),
        "darkslateblue" => (72, 61, 139),
        "darkslategray" | "darkslategrey" => (47, 79, 79),
        "darkturquoise" => (0, 206, 209),
        "darkviolet" => (148, 0, 211),
        "deeppink" => (255, 20, 147),
        "deepskyblue" => (0, 191, 255),
        "dodgerblue" => (30, 144, 255),
        "floralwhite" => (255, 250, 240),
        "forestgreen" => (34, 139, 34),
        "gainsboro" => (220, 220, 220),
        "ghostwhite" => (248, 248, 255),
        "goldenrod" => (218, 165, 32),
        "greenyellow" => (173, 255, 47),
        "honeydew" => (240, 255, 240),
        "hotpink" => (255, 105, 180),
        "indianred" => (205, 92, 92),
        "indigo" => (75, 0, 130),
        "lavender" => (230, 230, 250),
        "lavenderblush" => (255, 240, 245),
        "lawngreen" => (124, 252, 0),
        "lemonchiffon" => (255, 250, 205),
        "lightcoral" => (240, 128, 128),
        "lightcyan" => (224, 255, 255),
        "lightgoldenrodyellow" => (250, 250, 210),
        "lightpink" => (255, 182, 193),
        "lightsalmon" => (255, 160, 122),
        "lightseagreen" => (32, 178, 170),
        "lightskyblue" => (135, 206, 250),
        "lightslategray" | "lightslategrey" => (119, 136, 153),
        "lightsteelblue" => (176, 196, 222),
        "limegreen" => (50, 205, 50),
        "linen" => (250, 240, 230),
        "mediumaquamarine" => (102, 205, 170),
        "mediumblue" => (0, 0, 205),
        "mediumorchid" => (186, 85, 211),
        "mediumpurple" => (147, 112, 219),
        "mediumseagreen" => (60, 179, 113),
        "mediumslateblue" => (123, 104, 238),
        "mediumspringgreen" => (0, 250, 154),
        "mediumturquoise" => (72, 209, 204),
        "mediumvioletred" => (199, 21, 133),
        "midnightblue" => (25, 25, 112),
        "mintcream" => (245, 255, 250),
        "mistyrose" => (255, 228, 225),
        "moccasin" => (255, 228, 181),
        "navajowhite" => (255, 222, 173),
        "oldlace" => (253, 245, 230),
        "olivedrab" => (107, 142, 35),
        "orangered" => (255, 69, 0),
        "orchid" => (218, 112, 214),
        "palegoldenrod" => (238, 232, 170),
        "palegreen" => (152, 251, 152),
        "paleturquoise" => (175, 238, 238),
        "palevioletred" => (219, 112, 147),
        "papayawhip" => (255, 239, 213),
        "peachpuff" => (255, 218, 185),
        "peru" => (205, 133, 63),
        "plum" => (221, 160, 221),
        "powderblue" => (176, 224, 230),
        "rebeccapurple" => (102, 51, 153),
        "rosybrown" => (188, 143, 143),
        "royalblue" => (65, 105, 225),
        "saddlebrown" => (139, 69, 19),
        "sandybrown" => (244, 164, 96),
        "seagreen" => (46, 139, 87),
        "seashell" => (255, 245, 238),
        "sienna" => (160, 82, 45),
        "skyblue" => (135, 206, 235),
        "slateblue" => (106, 90, 205),
        "slategray" | "slategrey" => (112, 128, 144),
        "snow" => (255, 250, 250),
        "springgreen" => (0, 255, 127),
        "steelblue" => (70, 130, 180),
        "thistle" => (216, 191, 216),
        "tomato" => (255, 99, 71),
        "turquoise" => (64, 224, 208),
        "violet" => (238, 130, 238),
        "wheat" => (245, 222, 179),
        "whitesmoke" => (245, 245, 245),
        "yellowgreen" => (154, 205, 50),
        _ => {
            return None;
        }
    })
}

/// Squared distance between two colors already in Oklab. Callers that compare one color
/// against a whole palette convert it once and use this.
#[inline]
pub fn oklab_distance_lab(a: (f32, f32, f32), b: (f32, f32, f32)) -> f32 {
    let dl = a.0 - b.0;
    let da = a.1 - b.1;
    let db = a.2 - b.2;
    dl * dl + da * da + db * db
}

/// Squared perceptual distance (Oklab) between two sRGB colors.
#[cfg(test)]
pub fn oklab_distance(from: &RGBTuple, to: &RGBTuple) -> f32 {
    let a = rgb_to_oklab(from.0, from.1, from.2);
    let b = rgb_to_oklab(to.0, to.1, to.2);
    let dl = a.0 - b.0;
    let da = a.1 - b.1;
    let db = a.2 - b.2;
    dl * dl + da * da + db * db
}

/// Oklab components (L, a, b) of an sRGB color, for callers that need to
/// weight the axes differently (e.g. hue-faithful tag-colour matching).
pub fn oklab_components(color: &RGBTuple) -> (f32, f32, f32) {
    rgb_to_oklab(color.0, color.1, color.2)
}

#[inline]
fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB to Oklab; callers comparing many colors against one input convert once and use
/// `oklab_distance_lab`.
#[inline]
pub fn rgb_to_oklab(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let r = srgb_to_linear(r);
    let g = srgb_to_linear(g);
    let b = srgb_to_linear(b);
    let l = 0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b;
    let m = 0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b;
    let s = 0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_7 * b;
    let l = l.cbrt();
    let m = m.cbrt();
    let s = s.cbrt();
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spellings found in building tags: names past the basic ones, hex without its sign, alpha at an end.
    #[test]
    fn colour_tags_parse_as_mappers_write_them() {
        for (text, rgb) in [
            ("cream", (255, 253, 208)),
            ("Moccasin", (255, 228, 181)),
            ("peach_puff", (255, 218, 185)),
            ("dark salmon", (233, 150, 122)),
            ("darkgreen", (0, 100, 0)),
            ("slategrey", (112, 128, 144)),
            ("737564", (0x73, 0x75, 0x64)),
            ("ffcdc4bc", (0xcd, 0xc4, 0xbc)),
            ("#cdc4bcff", (0xcd, 0xc4, 0xbc)),
            ("#C67D5B", (0xc6, 0x7d, 0x5b)),
            ("#fff", (255, 255, 255)),
            ("#ffcc00ff", (255, 204, 0)),
            ("ffffcc00", (255, 204, 0)),
            ("brown", (128, 64, 0)),
            ("orange", (255, 128, 0)),
        ] {
            assert_eq!(color_text_to_rgb_tuple(text), Some(rgb), "{text}");
        }
        for text in [
            "",
            "#",
            "gr\u{fc}n",
            "yes",
            "rot orange",
            "12345",
            "#12345",
            "80cdc4bc",
            "1234567",
        ] {
            assert_eq!(color_text_to_rgb_tuple(text), None, "{text}");
        }
        // The table's own values stand where a CSS name differs.
        assert_eq!(color_text_to_rgb_tuple("beige"), Some((187, 173, 142)));
    }

    #[test]
    fn building_colour_words_are_muted_and_hex_is_not() {
        for word in ["yellow", "Orange", "red", "brown", "green", "blue"] {
            let (r, g, b) = wall_colour_to_rgb_tuple(word).unwrap();
            let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
            assert!(hi < 225 && lo > 40, "{word}: {r} {g} {b}");
        }
        for (name, word) in [
            ("dodgerblue", "blue"),
            ("navy", "blue"),
            ("LimeGreen", "green"),
            ("crimson", "red"),
        ] {
            assert_eq!(
                wall_colour_to_rgb_tuple(name),
                wall_colour_to_rgb_tuple(word)
            );
            assert_eq!(
                roof_colour_to_rgb_tuple(name),
                roof_colour_to_rgb_tuple(word)
            );
        }
        for text in [
            "#ffff00", "#1e90ff", "ff0000", "white", "grey", "sienna", "nonsense",
        ] {
            let as_written = color_text_to_rgb_tuple(text);
            assert_eq!(wall_colour_to_rgb_tuple(text), as_written, "{text}");
            assert_eq!(roof_colour_to_rgb_tuple(text), as_written, "{text}");
        }
    }

    #[test]
    fn oklab_identical_colors_zero_distance() {
        let c = (128, 64, 200);
        assert!(oklab_distance(&c, &c) < 1e-6);
    }

    #[test]
    fn oklab_prefers_perceptual_neighbor() {
        // Iron-brown target color.
        let target = (139, 90, 60);
        // Both pure red and a brown shade are 90 away in raw RGB.
        let red = (229, 0, 0);
        let brown = (115, 70, 40);
        let d_red = oklab_distance(&target, &red);
        let d_brown = oklab_distance(&target, &brown);
        assert!(
            d_brown < d_red,
            "expected brown closer than red in Oklab, got brown={d_brown} red={d_red}"
        );
    }
}
