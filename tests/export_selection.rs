use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

fn export(dir: &Path, args: &[&str], name: &str) -> Result<Value, String> {
    let output = Command::new(env!("CARGO_BIN_EXE_arnis"))
        .current_dir(dir)
        .env("ARNIS_CACHE_ROOT", dir.join("cache"))
        .env("ARNIS_NO_UPDATE_CHECK", "1")
        .arg("--offline")
        .args(args)
        .args(["--export-selection", name])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap())
}

#[test]
fn export_selection_round_trips_through_polygon_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let bbox = export(dir, &["--bbox", "45,-74,46,-73"], "area.geojson").unwrap();
    assert_eq!(bbox["type"], "Polygon");
    assert_eq!(
        bbox["coordinates"][0],
        json!([
            [-74.0, 45.0],
            [-73.0, 45.0],
            [-73.0, 46.0],
            [-74.0, 46.0],
            [-74.0, 45.0]
        ])
    );
    let combined = export(
        dir,
        &[
            "--polygon-file",
            "area.geojson",
            "--polygon",
            "47,-72 47,-71 48,-72",
        ],
        "combined.geojson",
    )
    .unwrap();
    assert_eq!(combined["type"], "MultiPolygon");
    assert_eq!(combined["coordinates"][1], bbox["coordinates"]);
    let triangle = &combined["coordinates"][0][0];
    assert_eq!(triangle[0], triangle[3]);
    let again = export(
        dir,
        &["--polygon-file", "combined.geojson"],
        "again.geojson",
    )
    .unwrap();
    assert_eq!(again, combined);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
}

#[test]
fn holes_survive_and_the_source_and_existing_files_are_protected() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let polygon = json!({"type": "Polygon", "coordinates": [
        [[1.0,1.0],[4.0,1.0],[4.0,4.0],[1.0,4.0],[1.0,1.0]],
        [[2.0,2.0],[2.0,3.0],[3.0,3.0],[3.0,2.0],[2.0,2.0]]
    ]});
    let source = json!({"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": "Courtyard"}, "geometry": polygon}
    ]})
    .to_string();
    fs::write(dir.join("source.geojson"), &source).unwrap();
    let args = ["--polygon-file", "source.geojson"];
    assert_eq!(export(dir, &args, "shape.geojson").unwrap(), polygon);
    let combined = export(
        dir,
        &[
            "--polygon-file",
            "shape.geojson",
            "--polygon",
            "5,5 5,6 6,5",
        ],
        "combined.geojson",
    )
    .unwrap();
    assert_eq!(combined["coordinates"][1], polygon["coordinates"]);
    let again = export(dir, &["--polygon-file", "combined.geojson"], "copy.geojson").unwrap();
    assert_eq!(again, combined);
    for name in ["./source.geojson", "shape.geojson"] {
        let err = export(dir, &args, name).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
    }
    assert_eq!(
        fs::read_to_string(dir.join("source.geojson")).unwrap(),
        source
    );
    assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
}

#[test]
fn invalid_selections_leave_no_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for args in [
        &[][..],
        &["--bbox", "0,-100,1,100"],
        &["--polygon", "1,1 2,2 3,3"],
    ] {
        assert!(export(dir, args, "out.geojson").is_err());
    }
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    // Exactly half the globe is still a valid selection.
    let half = export(dir, &["--bbox", "-1,-90,1,90"], "half.geojson").unwrap();
    assert_eq!(
        export(dir, &["--polygon-file", "half.geojson"], "copy.geojson").unwrap(),
        half
    );
}
