use std::fs;
use std::path::Path;
use std::process::Command;

fn main() {
    emit_build_hash();
    pack_assets();

    #[cfg(feature = "gui")]
    tauri_build::build()
}

/// Exposes the commit the binary was built from as `ARNIS_BUILD_HASH`, so a
/// custom build is distinguishable from an official release. Falls back to
/// "unknown" when git is unavailable, e.g. building from a source tarball.
fn emit_build_hash() {
    let hash = match git(&["rev-parse", "--short=7", "HEAD"]) {
        Some(hash) => {
            // Untracked files are ignored so stray local files don't mark an
            // otherwise pristine checkout as modified.
            let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
                .is_some_and(|status| !status.is_empty());
            if dirty {
                format!("{hash}-dirty")
            } else {
                hash
            }
        }
        None => "unknown".to_string(),
    };

    println!("cargo:rustc-env=ARNIS_BUILD_HASH={hash}");

    // Rebuild when the checked-out commit or the staged tree changes.
    for path in [".git/HEAD", ".git/index"] {
        if std::path::Path::new(path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

/// zstd level of the packed assets. Build scripts compile without optimisation, so a higher
/// level would cost seconds for a few kilobytes.
const PACK_LEVEL: i32 = 9;

/// Packs the embedded assets that compress well into `OUT_DIR`, for the code to include
/// from there and unpack on first use: the region template and the JSON of the vehicle
/// models, some 8 MB that pack into about 0.4 MB.
fn pack_assets() {
    let out_dir = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let out = Path::new(&out_dir);

    let template = "assets/minecraft/region.template";
    println!("cargo:rerun-if-changed={template}");
    pack(Path::new(template), &out.join("region.template.zst"));

    let models = Path::new("assets/vehicles/out");
    println!("cargo:rerun-if-changed={}", models.display());
    let packed = out.join("vehicles");
    fs::create_dir_all(&packed).expect("create the packed vehicle folder");
    for entry in fs::read_dir(models).expect("read assets/vehicles/out") {
        let path = entry.expect("read assets/vehicles/out").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".json") {
            pack(&path, &packed.join(format!("{name}.zst")));
        }
    }
}

/// Writes `src` compressed to `dst`.
fn pack(src: &Path, dst: &Path) {
    let raw = fs::read(src).unwrap_or_else(|e| panic!("read {}: {e}", src.display()));
    let packed = zstd::encode_all(&raw[..], PACK_LEVEL)
        .unwrap_or_else(|e| panic!("pack {}: {e}", src.display()));
    fs::write(dst, packed).unwrap_or_else(|e| panic!("write {}: {e}", dst.display()));
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
}
