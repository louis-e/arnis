use std::process::Command;

#[test]
fn export_selection_round_trips_through_polygon_file() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("area.geojson");
    let second = dir.path().join("combined.geojson");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_arnis"))
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&[
        "--bbox",
        "45,-74,46,-73",
        "--export-selection",
        "area.geojson",
    ]);
    run(&[
        "--polygon-file",
        "area.geojson",
        "--polygon",
        "47,-72 47,-71 48,-72",
        "--export-selection",
        "combined.geojson",
    ]);

    let read =
        |path| serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap();
    let bbox = read(first);
    let combined = read(second);
    assert_eq!(bbox["type"], "Polygon");
    assert_eq!(
        bbox["coordinates"][0],
        serde_json::json!([
            [-74.0, 45.0],
            [-73.0, 45.0],
            [-73.0, 46.0],
            [-74.0, 46.0],
            [-74.0, 45.0]
        ])
    );
    assert_eq!(combined["type"], "MultiPolygon");
    assert_eq!(combined["coordinates"][1], bbox["coordinates"]);
    let triangle = &combined["coordinates"][0][0];
    assert_eq!(triangle[0], triangle[3]);
}
