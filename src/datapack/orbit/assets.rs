//! Vanilla item models. Use a globe and two curved caps at planetary scales,
//! tangent planes for the regional views and small quads for the drifting fog.
use super::{Flight, R, WIDTH};
use serde_json::{json, Value};
use std::f64::consts::TAU;

type Files = Vec<(String, Vec<u8>)>;

fn grid(nx: usize, ny: usize) -> Vec<Value> {
    // Minecraft sorts translucent quads by their centres. One enormous,
    // off-axis cloud would cut diagonally into the image underneath.
    let mut elements = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let x = (16 * i / nx) as i32;
            let y = (16 * j / ny) as i32;
            let u = x + 16 / nx as i32;
            let v = y + 16 / ny as i32;
            elements.push(
                json!({"from":[x,y,8],"to":[u,v,8],"shade":false,"light_emission":15,
                "faces":{"north":{"texture":"#t","uv":[16-u,16-v,16-x,16-y]}}}),
            );
        }
    }
    elements
}

fn sphere(i: usize, views: &[[f64; 4]]) -> Vec<Value> {
    let globe = i == 0;
    let n = [120, 34, 18][i];
    let step = if globe { TAU } else { WIDTH[i] / R } / n as f64;
    let radius = if globe {
        8.
    } else {
        (16. * R / WIDTH[i]).min(20.)
    };
    let rows = if globe { n / 2 } else { n };
    let centre = if globe { 8. } else { 8. - radius };
    let z = centre + radius * (step / 2.).cos();
    // A very small overlap covers the gaps between neighbouring tangent faces.
    let h = radius * (step / 2.).sin() * 1.007;
    let mut parts = Vec::new();
    for row in 0..rows {
        let lat = (rows as f64 / 2. - row as f64 - 0.5) * step;
        let w = radius * (lat.abs() - step / 2.).max(0.).cos() * (step / 2.).tan() * 1.008;
        let columns = if globe { n / 4..n * 7 / 8 } else { 0..n };
        for col in columns {
            let lon = (col as f64 + 0.5 - n as f64 / 2.) * step;
            if globe {
                let (x, y, z) = (lat.cos() * lon.sin(), lat.sin(), lat.cos() * lon.cos());
                if !views
                    .iter()
                    .any(|[a, b, c, threshold]| x * a + y * b + z * c > *threshold)
                {
                    continue;
                }
            }
            // The globe image spans the visible 225 degrees of longitude.
            let u = |k: i32| {
                let s = k as f64 / n as f64;
                16. * if globe { (s - 0.25) / 0.625 } else { s }
            };
            let v = |k: i32| 16. * k as f64 / rows as f64;
            parts.push(
                json!({"from":[8.-w,8.-h,z],"to":[8.+w,8.+h,z],"shade":false,"light_emission":15,
                "rotation":{"origin":[8,8,centre],"x":-lat.to_degrees(),"y":lon.to_degrees(),"z":0},
                "faces":{"south":{"texture":"#t","uv":[u(col),v(row),u(col+1),v(row+1)]}}}),
            );
        }
    }
    parts
}

fn item(files: &mut Files, name: &str, png: Vec<u8>, elements: Vec<Value>, translucent: bool) {
    let key = format!("arnis:item/orbit/{name}");
    let texture = if translucent {
        json!({"sprite":key,"force_translucent":true})
    } else {
        json!(key)
    };
    let model = json!({"gui_light":"front","ambientocclusion":false,"elements":elements,"textures":{"t":texture,"particle":key}});
    let item = json!({"model":{"type":"minecraft:model","model":key}});
    let root = "ov104/assets/arnis";
    files.push((format!("{root}/textures/item/orbit/{name}.png"), png));
    files.push((
        format!("{root}/models/item/orbit/{name}.json"),
        model.to_string().into_bytes(),
    ));
    files.push((
        format!("{root}/items/orbit/{name}.json"),
        item.to_string().into_bytes(),
    ));
}

pub(super) fn pack(flight: &Flight, textures: Vec<Vec<u8>>) -> Files {
    let mut files = Vec::new();
    let views = flight.visible();
    for (i, png) in textures.into_iter().enumerate() {
        let name = if i == 0 {
            "earth".into()
        } else {
            format!("layer{i}")
        };
        let shape = if i < 3 { sphere(i, &views) } else { grid(1, 1) };
        item(&mut files, &name, png, shape, i != 0);
    }
    macro_rules! texture {
        ($name:literal) => {
            include_bytes!(concat!("../../../assets/minecraft/orbit/", $name, ".png")).to_vec()
        };
    }
    item(&mut files, "sky", texture!("sky"), grid(1, 1), false);
    item(
        &mut files,
        "arnis",
        include_bytes!("../../gui/images/logo.png").to_vec(),
        grid(1, 1),
        true,
    );
    item(&mut files, "limb", texture!("limb"), grid(1, 1), true);
    item(&mut files, "cloud", texture!("cloud"), grid(8, 4), true);
    item(&mut files, "haze", texture!("haze"), grid(8, 4), true);
    item(&mut files, "mist", texture!("mist"), grid(16, 8), true);

    // A title fades out *after* the renderer composites water and glass.
    let font = json!({"providers":[{"type":"bitmap","file":"arnis:font/diffusion.png",
        "height":920,"ascent":456,"chars":["\u{e012}"]}]});
    files.push((
        "ov104/assets/arnis/font/diffusion.json".into(),
        font.to_string().into_bytes(),
    ));
    files.push((
        // Keep one resource overlay below format 65 for legacy pack readers.
        "ov46/assets/arnis/textures/font/diffusion.png".into(),
        texture!("diffusion"),
    ));
    files.push((
        "arnis-orbit-credits.txt".into(),
        include_bytes!("../../../assets/minecraft/orbit/CREDITS.txt").to_vec(),
    ));
    files
}
