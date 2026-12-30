use super::{Flight, CROSSOVER, END, R, WIDTH};
use std::collections::BTreeMap;

pub(super) fn ease(x: f64) -> f64 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn transform([x, y, d]: [f64; 3], [w, h, b]: [f64; 3], [pitch, yaw, roll]: [f64; 3]) -> String {
    let [(a, p), (c, q), (e, r)] = [pitch, yaw, roll].map(|v| (v.to_radians() / 2.).sin_cos());
    let [i, j, k, l] = [
        r * a * q - e * p * c,
        r * p * c + e * a * q,
        r * a * c + e * p * q,
        r * p * q - e * a * c,
    ];
    format!("{{translation:[{x:.7}f,{y:.7}f,-{d:.7}f],scale:[{w:.7}f,{h:.7}f,{b:.7}f],left_rotation:[{i:.7}f,{j:.7}f,{k:.7}f,{l:.7}f],right_rotation:[0f,0f,0f,1f]}}")
}

fn plane(x: f64, y: f64, d: f64, w: f64, h: f64, roll: f64) -> String {
    transform([x, y, d], [w, h, 1.], [0., 0., roll])
}

impl Flight {
    /// Match the logarithmic zoom's exit speed to the first derivative of the
    /// cubic dive. Vertical velocity reaches zero just above the landing block.
    pub(super) fn camera(&self, s: f64) -> ([f64; 3], f64) {
        let [x, y, z] = self.start;
        let [lx, ly, lz] = self.end;
        let eye = ly + 1.62;
        (
            [
                x + (lx - x) * ease(s),
                eye + (y - eye) * (1. - s).powi(3),
                z + (lz - z) * ease(s),
            ],
            90. - (90. - self.pitch) * ease(s * 1.257),
        )
    }

    fn altitude(&self, t: f64) -> f64 {
        // Integral of smoothstep, then constant speed.
        fn ramp(t: f64, width: f64) -> f64 {
            let u = (t / width).clamp(0., 1.);
            width * u.powi(3) * (1. - 0.5 * u) + (t - width).max(0.)
        }
        let start = 13_700_000.;
        let end = (self.start[1] - self.end[1] - 1.62) / self.scale;
        let exit = 3. / f64::from(END - CROSSOVER);
        let duration = f64::from(CROSSOVER);
        let rate = ((start / end).ln() - exit * 22.) / (duration - 52.);
        start * (-rate * ramp(t, 60.) + (rate - exit) * ramp(t - (duration - 44.), 44.)).exp()
    }

    pub(super) fn framing(&self, t: f64) -> [f64; 4] {
        let u = 1. - ease(t / 52.);
        [
            -15. * u,
            -29. * u,
            10. + ((self.yaw - 10.).rem_euclid(360.) - 180.) * ease((t - 8.) / 168.),
            -0.525 * (1. - ease((t - 4.) / 46.)),
        ]
    }

    /// The same set of spherical faces can be used along the entire approach.
    pub(super) fn visible(&self) -> Vec<[f64; 4]> {
        (0..=82)
            .step_by(2)
            .map(|t| {
                let [p, y, r, offset] = self.framing(t as f64);
                let [(a, b), (c, d), (e, f)] = [p, y, r].map(|v| v.to_radians().sin_cos());
                let (x, y) = (-offset * e, -offset * f);
                let v = b - a * y;
                [
                    x * d - v * c,
                    y * b + a,
                    v * d + x * c,
                    R / (R + self.altitude(t as f64)) - 0.065,
                ]
            })
            .collect()
    }

    /// Each item display is a camera-facing stage. During the initial bank the
    /// maps follow the rotated target on the globe, then settle on its tangent.
    pub(super) fn layers(&self, tick: i32) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if tick > CROSSOVER {
            return out;
        }
        let t = f64::from(tick);
        let altitude = self.altitude(t);
        let [pitch, yaw, roll, offset] = self.framing(t);
        let [(sp, cp), (sy, cy), (sr, cr)] = [pitch, yaw, roll].map(|v| v.to_radians().sin_cos());
        let s = R / altitude;
        if tick <= 82 {
            let depth = 8. * (1. + s);
            out.insert(
                "earth".into(),
                transform(
                    [0., offset * depth, depth],
                    [16. * s; 3],
                    [pitch, 180. + yaw, roll],
                ),
            );
            if tick <= 74 {
                let size = 1.81 * 2.12 * s / (1. + 2. * s).sqrt();
                let factor = (1. + s).powi(2) / (1. + 2. * s);
                out.insert(
                    "limb".into(),
                    plane(
                        0.,
                        1.81 * offset * factor,
                        1.81,
                        size,
                        size * (1. + offset * offset * factor).sqrt(),
                        0.,
                    ),
                );
            }
            out.insert(
                "sky".into(),
                plane(
                    0.,
                    32. * (-0.15 + 0.18 * ease(t / 58.)),
                    32.,
                    151.68,
                    90.56,
                    0.,
                ),
            );
            if tick <= 52 {
                let w = 16. * (0.763 + 0.062 * ease(t / 36.));
                out.insert(
                    "arnis".into(),
                    plane(0., 0.192, 16., w, w * 458. / 1536., 0.),
                );
            }
        }
        for (i, &width) in WIDTH.iter().enumerate().skip(1) {
            let size = width / altitude;
            if !(0.009..=29.).contains(&size) {
                continue;
            }
            // Extra depth separation for the spherical caps avoids visible
            // tile boundaries when Minecraft sorts translucent faces.
            let d = 8. * 0.72_f64.powi(i.min(3) as i32) * 0.86_f64.powi(i.saturating_sub(3) as i32);
            let origin = [
                d * s * (cr * sy + sr * sp * cy),
                d * (offset * (1. + s) + s * (sr * sy - cr * sp * cy)),
                d * (1. + s * (1. - cp * cy)),
            ];
            let matrix = if i < 3 {
                transform(
                    origin,
                    [d * 16. * s / (16. * R / width).min(20.); 3],
                    [pitch, yaw + 180., roll],
                )
            } else {
                transform(origin, [d * size, d * size, 1.], [pitch, yaw, roll])
            };
            out.insert(format!("layer{i}"), matrix);
        }
        for (name, first, last, d, side, r) in [
            ("cloud", 38, 147, 0.54, -1., 20.),
            ("haze", 78, 192, 0.32, 1., -14.),
        ] {
            if (first..=last).contains(&tick) {
                let u = (t - first as f64) / f64::from(last - first);
                let width = 4. + 3.45 * u * u;
                let x = side * (0.5 * width + 2.30) * (1. - 2. * u);
                let y = if side < 0. { 0.24 } else { -0.26 } + 0.32 * (0.5 - u);
                out.insert(
                    name.into(),
                    plane(d * x, d * y, d, width * d, 0.61 * width * d, r),
                );
            }
        }
        let q = (tick - CROSSOVER) as f64;
        if q >= -36. {
            let w = 0.315 * (16. + q * 0.106);
            let shift = q * (0.0245 + 0.0035 * (q * 0.13).tanh());
            out.insert(
                "mist".into(),
                plane(-w * shift, w * 0.001 * q, 0.315, w, w * 0.5, 16.),
            );
        }
        out
    }
}
