//! Render from the inside out. Each texture contains the centre of its sharper
//! successor, so a change of map scale never paints a hard rectangle on screen.
use super::{camera::ease, surface::Surface, Flight, R, WIDTH};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    ImageEncoder, RgbImage, RgbaImage,
};
use rayon::prelude::*;
use reqwest::blocking::Client;
use std::{
    f64::consts::{PI, TAU},
    io::{Cursor, Read},
    time::{Duration, Instant},
};

const EDGE: f64 = PI * R;
type Color = [f64; 3];

fn smooth(a: f64, b: f64, v: f64) -> f64 {
    ease((v - a) / (b - a))
}
fn mix(a: Color, b: Color, t: f64) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn mercator(lat: f64) -> f64 {
    lat.clamp(-PI / 2., PI / 2.).tan().asinh()
}

fn spans(left: f64, right: f64, size: u32) -> Vec<(f64, f64, u32)> {
    let split = |x: f64| {
        ((x - left) * size as f64 / (right - left))
            .round()
            .clamp(1., (size - 1) as f64) as u32
    };
    if left < -EDGE {
        let w = split(-EDGE);
        vec![(left + 2. * EDGE, EDGE, w), (-EDGE, right, size - w)]
    } else if right > EDGE {
        let w = split(EDGE);
        vec![(left, EDGE, w), (-EDGE, right - 2. * EDGE, size - w)]
    } else {
        vec![(left, right, size)]
    }
}

/// Sentinel-2 cloudless 2016, attributed in the generated pack. A missing
/// scale, a WMS exception page or no connectivity all leave the globe usable.
fn download(
    client: &Client,
    deadline: Instant,
    x: f64,
    y: f64,
    h: f64,
    size: u32,
) -> Option<RgbImage> {
    let mut image = RgbImage::new(size, size);
    let mut offset = 0;
    for (a, c, width) in spans(x - h, x + h, size) {
        let (b, d) = (y - h, y + h);
        let url=format!("https://tiles.maps.eox.at/wms?service=WMS&version=1.1.1&request=GetMap&layers=s2cloudless_3857&styles=&srs=EPSG:3857&bbox={a:.4},{b:.4},{c:.4},{d:.4}&width={width}&height={size}&format=image/jpeg");
        let mut bytes = Vec::new();
        {
            let _slot = crate::net::request_permit_within(
                deadline.checked_duration_since(Instant::now())?,
            )?;
            let limit = deadline
                .checked_duration_since(Instant::now())?
                .min(Duration::from_secs(5));
            client
                .get(url)
                .timeout(limit)
                .send()
                .ok()?
                .error_for_status()
                .ok()?
                .take(8 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .ok()?;
        }
        let reader = image::ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::Jpeg);
        if reader.into_dimensions().ok()? != (width, size) {
            return None;
        }
        let part = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .ok()?
            .into_rgb8();
        image::imageops::replace(&mut image, &part, offset, 0);
        offset += i64::from(width);
    }
    Some(image)
}

pub(super) struct Maps {
    lon: f64,
    lat: f64,
    tiles: [Option<RgbImage>; 9],
}

impl Maps {
    pub fn fetch(lat: f64, lon: f64) -> Self {
        let mut maps = Self {
            lat: lat.to_radians(),
            lon: ((lon + 180.).rem_euclid(360.) - 180.).to_radians(),
            tiles: Default::default(),
        };
        if crate::net::offline_mode() || lat.abs() > 85.05 {
            return maps;
        }
        let Ok(client) = Client::builder()
            .user_agent(concat!(
                "Arnis/",
                env!("CARGO_PKG_VERSION"),
                " (github.com/louis-e/arnis)"
            ))
            .connect_timeout(Duration::from_secs(3))
            .build()
        else {
            return maps;
        };
        let deadline = Instant::now() + Duration::from_secs(18);
        let y = R * mercator(maps.lat);
        let mut failures = 0;
        for (i, tile) in maps.tiles.iter_mut().enumerate().skip(1) {
            let h = WIDTH[i] / (2. * maps.lat.cos());
            if y.abs() + h >= EDGE {
                continue;
            }
            if failures >= 2 || Instant::now() >= deadline {
                break;
            }
            *tile = download(
                &client,
                deadline,
                R * maps.lon,
                y,
                h,
                if i <= 6 { 1280 } else { 896 },
            );
            if tile.is_none() {
                failures += 1;
            } else {
                failures = 0;
            }
        }
        maps
    }

    pub fn render(
        &self,
        flight: &Flight,
        surface: &Surface,
        rotation: f64,
    ) -> Result<Vec<Vec<u8>>, String> {
        let decode = |bytes: &[u8]| image::load_from_memory(bytes).map_err(|e| e.to_string());
        let globe = Globe {
            day: decode(include_bytes!("../../../assets/minecraft/orbit/globe.jpg"))?.into_rgb8(),
            night: decode(include_bytes!("../../gui/images/globe/earth-night.jpg"))?.into_rgb8(),
            clouds: decode(include_bytes!("../../../assets/minecraft/orbit/cover.jpg"))?
                .into_luma8(),
            centre: self.lat.sin_cos(),
            lon: self.lon,
            merc: mercator(self.lat),
            rotation: (-rotation).to_radians().sin_cos(),
        };
        let mut textures = Vec::new();
        let mut child = None;
        for n in (0..WIDTH.len()).rev() {
            let (w, h) = match n {
                0 => (1280, 1024),
                1..=2 => (896, 896),
                3..=6 => (640, 640),
                7..=9 => (832, 832),
                _ => (1024, 1024),
            };
            let tile = self
                .tiles
                .iter()
                .enumerate()
                .take(n + 1)
                .rev()
                .find_map(|(i, m)| m.as_ref().map(|img| (i, img)));
            let mut canvas = RgbaImage::new(w, h);
            canvas
                .as_mut()
                .par_chunks_exact_mut(w as usize * 4)
                .enumerate()
                .for_each(|(j, row)| {
                    let y = (j as f64 + 0.5) / h as f64 - 0.5;
                    for (i, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let x = (i as f64 + 0.5) / w as f64 - 0.5;
                        let (lon, lat, step) = if n == 0 {
                            (1.25 * PI * x + PI / 8., -PI * y, PI / h as f64)
                        } else {
                            (x * WIDTH[n] / R, -y * WIDTH[n] / R, WIDTH[n] / R / w as f64)
                        };
                        let mut color = globe.light(lon, lat, n, tile);
                        if n >= 7 {
                            let side = WIDTH[n] * flight.scale;
                            let px = (flight.start[0] + x * side).floor() as i32;
                            let pz = (flight.start[2] + y * side).floor() as i32;
                            if let Some((rgb, weight)) = surface.sample(px, pz) {
                                let amount = if rgb[2] > rgb[0].saturating_mul(2) {
                                    0.6
                                } else {
                                    0.94
                                };
                                color = mix(color, rgb.map(f64::from), weight * amount);
                            }
                        }
                        if let Some(ref next) = child {
                            let scale = R / WIDTH[n + 1];
                            color = nest(
                                color,
                                next,
                                0.5 + lon * scale,
                                0.5 - lat * scale,
                                step * scale / 4.,
                            );
                        }
                        let alpha = if n == 0 {
                            1.
                        } else {
                            smooth(0.485, 0.182, x.abs()) * smooth(0.482, 0.171, y.abs())
                        };
                        pixel[..3].copy_from_slice(&color.map(|c| c.round() as u8));
                        pixel[3] = (255. * alpha).round() as u8;
                    }
                });
            let mut png = Vec::new();
            PngEncoder::new_with_quality(&mut png, CompressionType::Fast, FilterType::Sub)
                .write_image(&canvas, w, h, image::ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
            textures.push(png);
            child = Some(canvas);
        }
        textures.reverse();
        Ok(textures)
    }
}

fn index(x: f64, size: u32) -> u32 {
    ((x * size as f64) as u32).min(size - 1)
}
fn sample(img: &RgbImage, u: f64, v: f64) -> Color {
    img.get_pixel(index(u, img.width()), index(v, img.height()))
        .0
        .map(f64::from)
}

fn nest(base: Color, child: &RgbaImage, u: f64, v: f64, h: f64) -> Color {
    if !(0.0..1.).contains(&u) || !(0.0..1.).contains(&v) {
        return base;
    }
    let mut sum = [0.; 4];
    for (x, y) in [
        (u - h, v - h),
        (u + h, v - h),
        (u - h, v + h),
        (u + h, v + h),
    ] {
        let p = child.get_pixel(index(x, child.width()), index(y, child.height()));
        for (s, c) in sum.iter_mut().zip(p.0) {
            *s += c as f64 * 0.25;
        }
    }
    mix(base, [sum[0], sum[1], sum[2]], sum[3] / 255.)
}

struct Globe {
    day: RgbImage,
    night: RgbImage,
    clouds: image::GrayImage,
    centre: (f64, f64),
    lon: f64,
    merc: f64,
    rotation: (f64, f64),
}

impl Globe {
    fn light(&self, x: f64, y: f64, n: usize, tile: Option<(usize, &RgbImage)>) -> Color {
        let (s, c) = self.centre;
        let (sr, cr) = self.rotation;
        let (a, h, d) = (y.cos() * x.sin(), y.sin(), y.cos() * x.cos());
        // Rotate the tangent plane back to true north. The sunlight stays
        // fixed in camera space, even for a polar or rotated selection.
        let (east, north) = (a * cr + h * sr, h * cr - a * sr);
        let lat = (north * c + d * s).clamp(-1., 1.).asin();
        let delta = east.atan2(d * c - north * s);
        let u = ((delta + self.lon) / TAU + 0.5).rem_euclid(1.);
        let v = 0.5 - lat / PI;
        let m = mercator(lat);
        let mut land = sample(&self.day, u, v);
        if let Some((i, img)) = tile {
            let k = R * c / WIDTH[i];
            let (dx, dy) = (delta * k, (self.merc - m) * k);
            let weight = smooth(0.5, 0.35, dx.abs().max(dy.abs()));
            if weight > 0. {
                let color = sample(img, dx + 0.5, dy + 0.5);
                if color.iter().any(|&v| v > 4.) {
                    land = mix(land, color, weight * smooth(0.45, 2.6, i as f64));
                }
            }
        }
        let urban = smooth(3., 8., n as f64);
        let [r, g, b] = land;
        let sea = smooth(3., 30., b - r) * smooth(116., 51., r) * (1. - urban);
        let mean = 0.28 * r + 0.60 * g + 0.12 * b;
        let mut rgb = mix(land, [mean; 3], 0.06).map(|v| v * (1.10 - 0.046 * urban));
        let glint = (-19. * ((a + 0.31).powi(2) + (h - 0.015).powi(2))).exp() * sea;
        rgb = mix(
            rgb,
            [7. + 40. * glint, 40. + 44. * glint, 77. + 44. * glint],
            sea * 0.72,
        );
        if n <= 3 {
            let coverage = |u, v| {
                self.clouds
                    .get_pixel(
                        index(u, self.clouds.width()),
                        index(v, self.clouds.height()),
                    )
                    .0[0] as f64
                    / 255.
            };
            let fade = smooth(0.018, 0.22, a.hypot(h));
            let shadow = 1. - 0.29 * fade * coverage(u + 0.00047, v + 0.00022);
            rgb = mix(
                rgb.map(|v| v * shadow),
                [241., 243., 244.],
                fade * (1.1 * coverage(u, v)).min(1.),
            );
        }
        let [r, g, b] = rgb;
        let mu = 0.804 * d - 0.583 * a + 0.10 * h;
        let level = 0.23 + 0.86 * mu.max(0.).sqrt();
        let edge = (0.73 - 0.70 * d - 0.31 * a + 0.12 * h)
            .clamp(0., 1.)
            .powi(2);
        let haze = (0.125 + 0.19 * (1. - mu.clamp(0., 1.))) * (1. - urban) + edge * 0.37;
        let warm = smooth(0.25, 0., mu);
        let lit = mix(
            [
                level * r * (1. + 0.14 * warm),
                level * g,
                level * b * (1. - 0.18 * warm),
            ],
            [76., 144., 211.],
            haze,
        );
        if mu >= 0.115 {
            return lit;
        }
        let lights = sample(&self.night, u, 0.5 - m / TAU);
        let glow = ((lights.iter().sum::<f64>() / 3. - 17.) / 118.)
            .clamp(0., 1.)
            .powf(1.25);
        mix(
            [
                2. + r * 0.02 + 183. * glow,
                3. + g * 0.023 + 129. * glow,
                6. + b * 0.032 + 63. * glow,
            ],
            lit,
            smooth(-0.079, 0.115, mu),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_date_line_crossings_keep_the_full_pixel_width() {
        for center in [-EDGE, EDGE - 100., -EDGE + 200.] {
            let tiles = spans(center - 300., center + 300., 896);
            assert_eq!(tiles.len(), 2);
            assert_eq!(tiles.iter().map(|t| t.2).sum::<u32>(), 896);
            assert_eq!(tiles[0].1, EDGE);
            assert_eq!(tiles[1].0, -EDGE);
            for (a, b, w) in tiles {
                assert!(a >= -EDGE && a < b && b <= EDGE && w > 0);
            }
        }
    }

    #[test]
    fn polar_targets_use_the_bundled_artwork() {
        for lat in [-90., 90.] {
            let maps = Maps::fetch(lat, 181.);
            assert!(maps.tiles.iter().all(Option::is_none));
            assert!(maps.lon.abs() <= PI && mercator(maps.lat).is_finite());
        }
    }
}
