//! Which country a place lies in, from Natural Earth's 1:110m borders (`assets/borders`).
//! Borders are coarse, a few kilometres off at most, which is enough to pick a style.

use once_cell::sync::Lazy;

struct Country {
    code: String,
    /// Outer rings as (longitude, latitude) in degrees.
    rings: Vec<Vec<(f64, f64)>>,
    /// Bounding box of all rings: min lon, min lat, max lon, max lat.
    bbox: (f64, f64, f64, f64),
}

static COUNTRIES: Lazy<Vec<Country>> = Lazy::new(|| {
    parse(include_bytes!("../assets/borders/countries_110m.bin")).unwrap_or_else(|e| {
        eprintln!("Warning: the bundled country borders do not read ({e})");
        Vec::new()
    })
});

fn parse(bytes: &[u8]) -> Result<Vec<Country>, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = bytes.get(at..at + n).ok_or("truncated")?;
        at += n;
        Ok(s)
    };
    if take(4)? != b"CTRY" {
        return Err("bad magic".to_string());
    }
    let u16_at = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]) as usize;
    let count = u16_at(take(2)?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let code = String::from_utf8(take(2)?.to_vec()).map_err(|e| e.to_string())?;
        let ring_count = u16_at(take(2)?);
        let mut rings = Vec::with_capacity(ring_count);
        let mut bbox = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for _ in 0..ring_count {
            let points = u16_at(take(2)?);
            let raw = take(points * 4)?;
            let ring: Vec<(f64, f64)> = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| {
                    let lon = i16::from_le_bytes([c[0], c[1]]) as f64 / 100.0;
                    let lat = i16::from_le_bytes([c[2], c[3]]) as f64 / 100.0;
                    (lon, lat)
                })
                .collect();
            for &(lon, lat) in &ring {
                bbox = (
                    bbox.0.min(lon),
                    bbox.1.min(lat),
                    bbox.2.max(lon),
                    bbox.3.max(lat),
                );
            }
            rings.push(ring);
        }
        out.push(Country { code, rings, bbox });
    }
    Ok(out)
}

/// Even-odd point in ring.
fn inside(ring: &[(f64, f64)], lon: f64, lat: f64) -> bool {
    let mut hit = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            hit = !hit;
        }
        j = i;
    }
    hit
}

/// Farthest a place off every border (a coast, or a country too small for the 1:110m map)
/// is still given the nearest country, in degrees.
const NEAREST_REACH: f64 = 1.5;

/// ISO 3166-1 alpha-2 code of the country at a place, or of the nearest one within
/// `NEAREST_REACH` degrees; None out at sea.
pub fn country_at(lat: f64, lon: f64) -> Option<&'static str> {
    let countries: &'static [Country] = &COUNTRIES;
    for c in countries {
        let (x0, y0, x1, y1) = c.bbox;
        if lon < x0 || lon > x1 || lat < y0 || lat > y1 {
            continue;
        }
        if c.rings.iter().any(|r| r.len() >= 3 && inside(r, lon, lat)) {
            return Some(&c.code);
        }
    }
    // Off every outline: the country with the nearest border point, east-west distances
    // shrunk with the latitude.
    let k = lat.to_radians().cos().max(0.1);
    countries
        .iter()
        .flat_map(|c| {
            c.rings
                .iter()
                .flatten()
                .map(move |&(x, y)| (((x - lon) * k).hypot(y - lat), c))
        })
        .filter(|(d, _)| *d <= NEAREST_REACH)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c.code.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_countries_round_the_world() {
        let cases = [
            ((52.52, 13.40), "DE"),
            ((48.85, 2.35), "FR"),
            ((41.90, 12.50), "IT"),
            ((46.95, 7.45), "CH"),
            ((48.21, 16.37), "AT"),
            ((52.37, 4.90), "NL"),
            ((50.85, 4.35), "BE"),
            ((40.42, -3.70), "ES"),
            ((38.72, -9.14), "PT"),
            ((51.51, -0.13), "GB"),
            ((53.35, -6.26), "IE"),
            ((52.23, 21.01), "PL"),
            ((50.08, 14.44), "CZ"),
            ((59.33, 18.07), "SE"),
            ((55.68, 12.57), "DK"),
            ((55.75, 37.62), "RU"),
            ((41.01, 28.98), "TR"),
            ((40.71, -74.0), "US"),
            ((34.05, -118.24), "US"),
            ((43.65, -79.38), "CA"),
            ((19.43, -99.13), "MX"),
            ((-23.55, -46.63), "BR"),
            ((35.68, 139.69), "JP"),
            ((39.90, 116.40), "CN"),
            ((37.57, 126.98), "KR"),
            ((-33.87, 151.21), "AU"),
            ((-36.85, 174.76), "NZ"),
            ((-26.20, 28.05), "ZA"),
            ((28.61, 77.21), "IN"),
            ((25.20, 55.27), "AE"),
        ];
        for ((lat, lon), want) in cases {
            assert_eq!(country_at(lat, lon), Some(want), "{lat}, {lon}");
        }
    }

    #[test]
    fn coasts_get_the_nearest_country_and_the_open_sea_none() {
        // Singapore is too small for the 1:110m map; Malaysia lies next to it.
        assert!(country_at(1.29, 103.85).is_some());
        // The middle of the Atlantic.
        assert_eq!(country_at(30.0, -40.0), None);
    }
}
