//! The extras' share of the world resource pack: the logo at the top of the pause menu
//! dialog, drawn as one glyph of a bitmap font.

use super::dialogs::BANNER_KEY;
#[cfg(test)]
use crate::mapillary::displays::RESOURCEPACK_FORMAT;
use crate::mapillary::displays::{install_world_pack, is_arnis_pack, PACK_MARKER};
use serde_json::json;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const BANNER_PNG: &[u8] = include_bytes!("../../assets/minecraft/menu_banner.png");
const GLYPH: char = '\u{e000}';
/// Rendered height in GUI pixels; the image is 256 by 76.
const GLYPH_HEIGHT: u32 = 40;

/// The font `BANNER_FONT` names, and the texture its provider reads.
const FONT_PATH: &str = "assets/arnis/font/banner.json";
const TEXTURE_PATH: &str = "assets/arnis/textures/font/banner.png";
const LANG_PATH: &str = "assets/arnis/lang/en_us.json";

/// Adds the banner to `<world>/resources.zip`: into the pack Arnis already wrote there, or
/// into a new one. A pack the user put there is left alone, and the menu shows no banner.
#[cfg(test)]
pub fn install_banner(world: &Path) -> Result<(), String> {
    install(world, true, &[], RESOURCEPACK_FORMAT)
}

/// Adds the banner (if `banner`) and `files` to `<world>/resources.zip`, into the pack
/// Arnis already wrote there or into a new one, replacing what it held under those names.
/// A pack the user put there is left alone: without the banner the menu just looks plain,
/// but files left out are an error. A new pack declares `pack_format` and up.
pub fn install(
    world: &Path,
    banner: bool,
    files: &[&(String, Vec<u8>)],
    pack_format: u32,
) -> Result<(), String> {
    let path = world.join("resources.zip");
    if path.exists() && !is_arnis_pack(&path) {
        if files.is_empty() {
            return Ok(());
        }
        return Err("the world already has a resources.zip of its own".into());
    }
    let staged = path.with_extension("zip.tmp");
    let written = write_pack(&path, &staged, banner, files, pack_format);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    install_world_pack(&path, &staged)
}

fn write_pack(
    existing: &Path,
    staged: &Path,
    banner: bool,
    files: &[&(String, Vec<u8>)],
    pack_format: u32,
) -> Result<(), String> {
    let replaced: std::collections::HashSet<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    let err = |e: zip::result::ZipError| e.to_string();
    let file = File::create(staged).map_err(|e| format!("create {}: {e}", staged.display()))?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    // Every path the new pack holds, so pack.mcmeta declares the overlays it keeps too.
    let mut paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();

    if existing.exists() {
        // The facade pack can be hundreds of megabytes: its entries are copied compressed.
        let source = File::open(existing).map_err(|e| e.to_string())?;
        let mut old = ZipArchive::new(source).map_err(err)?;
        for i in 0..old.len() {
            let entry = old.by_index_raw(i).map_err(err)?;
            if entry.name().is_ok_and(|n| {
                (banner && [FONT_PATH, TEXTURE_PATH, LANG_PATH].contains(&n.as_ref()))
                    || replaced.contains(n.as_ref())
                    || n == "pack.mcmeta"
            }) {
                continue;
            }
            paths.extend(entry.name().ok().map(|n| n.into_owned()));
            zip.raw_copy_file(entry).map_err(err)?;
        }
    } else {
        zip.start_file(PACK_MARKER, deflated).map_err(err)?;
        zip.write_all(b"arnis world pack\n")
            .map_err(|e| e.to_string())?;
    }
    zip.start_file("pack.mcmeta", deflated).map_err(err)?;
    zip.write_all(mcmeta(pack_format, &paths).to_string().as_bytes())
        .map_err(|e| e.to_string())?;

    let font = json!({
        "providers": [{
            "type": "bitmap",
            "file": "arnis:font/banner.png",
            "height": GLYPH_HEIGHT,
            "ascent": GLYPH_HEIGHT,
            "chars": [GLYPH.to_string()],
        }]
    });
    // Four empty lines above the glyph give its 40 pixels the room of five text lines.
    let lang = json!({ BANNER_KEY: format!("\n\n\n\n{GLYPH}") });
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let banner_files = [
        (FONT_PATH, font.to_string().into_bytes(), deflated),
        (TEXTURE_PATH, BANNER_PNG.to_vec(), stored),
        (LANG_PATH, lang.to_string().into_bytes(), deflated),
    ];
    for (path, bytes, opts) in banner_files.iter().filter(|_| banner) {
        zip.start_file(*path, *opts).map_err(err)?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    for (path, bytes) in files {
        // PNGs are compressed already.
        let opts = if path.ends_with(".png") {
            stored
        } else {
            deflated
        };
        zip.start_file(path.as_str(), opts).map_err(err)?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    let mut out = zip.finish().map_err(err)?;
    out.flush().map_err(|e| e.to_string())
}

/// pack.mcmeta from `pack_format` up, with each `ov<format>/` folder in `paths` as an overlay.
fn mcmeta(pack_format: u32, paths: &[String]) -> serde_json::Value {
    let mut overlays: Vec<(u32, &str)> = paths
        .iter()
        .filter_map(|path| {
            let dir = path.split('/').next()?;
            Some((dir.strip_prefix("ov")?.parse().ok()?, dir))
        })
        .collect();
    overlays.sort_unstable();
    overlays.dedup();
    let mut meta = json!({
        "pack": {
            "pack_format": pack_format,
            "supported_formats": [pack_format, 999],
            "min_format": pack_format,
            "max_format": [999, 0],
            "description": "Arnis",
        }
    });
    if !overlays.is_empty() {
        // Each names `formats` too, which 1.21.9+ asks of an overlay that reaches below 65.
        let entries: Vec<serde_json::Value> = overlays
            .iter()
            .map(|&(min, dir)| {
                json!({
                    "formats": [min, 999],
                    "min_format": min,
                    "max_format": [999, 0],
                    "directory": dir,
                })
            })
            .collect();
        meta["overlays"] = json!({ "entries": entries });
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn names(path: &Path) -> Vec<String> {
        let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned())
            .collect()
    }

    #[test]
    fn a_world_without_a_pack_gets_one_with_the_banner() {
        let dir = tempfile::tempdir().unwrap();
        install_banner(dir.path()).unwrap();
        let pack = dir.path().join("resources.zip");
        assert!(is_arnis_pack(&pack));
        let names = names(&pack);
        for want in ["pack.mcmeta", FONT_PATH, TEXTURE_PATH, LANG_PATH] {
            assert!(names.iter().any(|n| n == want), "{want}");
        }
        let mut zip = ZipArchive::new(File::open(&pack).unwrap()).unwrap();
        let mut font = String::new();
        zip.by_name(FONT_PATH)
            .unwrap()
            .read_to_string(&mut font)
            .unwrap();
        assert!(font.contains("arnis:font/banner.png"), "{font}");
    }

    #[test]
    fn an_arnis_pack_keeps_its_files_and_the_banner_is_not_added_twice() {
        let dir = tempfile::tempdir().unwrap();
        install_banner(dir.path()).unwrap();
        install_banner(dir.path()).unwrap();
        let names = names(&dir.path().join("resources.zip"));
        assert_eq!(names.iter().filter(|n| *n == FONT_PATH).count(), 1);
        assert_eq!(names.iter().filter(|n| *n == "pack.mcmeta").count(), 1);
    }

    #[test]
    fn overlay_folders_are_declared_and_an_older_pack_mcmeta_replaced() {
        let dir = tempfile::tempdir().unwrap();
        install_banner(dir.path()).unwrap();
        let files = [
            (
                "assets/arnis/models/item/vehicle/a.json".to_string(),
                b"{}".to_vec(),
            ),
            (
                "ov63/assets/arnis/models/item/vehicle/a.json".to_string(),
                b"{}".to_vec(),
            ),
        ];
        install(dir.path(), false, &files.iter().collect::<Vec<_>>(), 34).unwrap();
        let pack = dir.path().join("resources.zip");
        let names = names(&pack);
        assert_eq!(names.iter().filter(|n| *n == "pack.mcmeta").count(), 1);
        let mut zip = ZipArchive::new(File::open(&pack).unwrap()).unwrap();
        let mut text = String::new();
        zip.by_name("pack.mcmeta")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let meta: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(meta["pack"]["pack_format"], 34);
        assert_eq!(
            meta["pack"]["supported_formats"],
            serde_json::json!([34, 999])
        );
        let entry = &meta["overlays"]["entries"][0];
        assert_eq!(entry["directory"], "ov63");
        assert_eq!(entry["formats"], serde_json::json!([63, 999]));
        assert_eq!(entry["min_format"], 63);
        assert!(names.iter().any(|n| n == FONT_PATH), "the banner stays");
        // A later run with no overlay files of its own still declares the ones it keeps.
        install_banner(dir.path()).unwrap();
        let mut zip = ZipArchive::new(File::open(&pack).unwrap()).unwrap();
        let mut text = String::new();
        zip.by_name("pack.mcmeta")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        let meta: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            meta["overlays"]["entries"][0]["directory"], "ov63",
            "{text}"
        );
        // Without overlay folders there is no overlays section.
        assert!(mcmeta(46, &[]).get("overlays").is_none());
    }

    #[test]
    fn a_pack_the_user_made_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("resources.zip");
        let mut zip = ZipWriter::new(File::create(&pack).unwrap());
        zip.start_file("pack.mcmeta", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"{}").unwrap();
        zip.finish().unwrap();
        install_banner(dir.path()).unwrap();
        assert_eq!(names(&pack), vec!["pack.mcmeta".to_string()]);
        // Models it cannot carry are reported, not dropped without a word.
        let models = [(
            "assets/arnis/items/vehicle/x.json".to_string(),
            b"{}".to_vec(),
        )];
        let models: Vec<_> = models.iter().collect();
        assert!(install(dir.path(), false, &models, RESOURCEPACK_FORMAT).is_err());
        assert_eq!(names(&pack), vec!["pack.mcmeta".to_string()]);
    }
}
