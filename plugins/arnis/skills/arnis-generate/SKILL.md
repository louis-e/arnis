---
name: arnis-generate
description: Generate real-world Minecraft Java/Bedrock, Luanti, or Hytale worlds with the Arnis CLI from a bounding box, polygon, or local OSM file. Use when the user asks to generate a hometown, city, terrain, Moon/Mars map, One World merge, winter/caves/interiors, or any Arnis world-generation run.
---

# Arnis world generation

Arnis is a Rust CLI (optional Tauri GUI) that builds playable worlds from OpenStreetMap and elevation data. Official downloads: [arnismc.com](https://arnismc.com) or [github.com/louis-e/arnis](https://github.com/louis-e/arnis). Do not use third-party download sites.

Flag names and defaults below are taken from `src/args.rs`. When unsure, run `arnis --help` or `arnis --capabilities` (prints a JSON array of every long flag and exits). Broader explanations live in the [Command Line Usage](https://github.com/louis-e/arnis/wiki/Command-Line-Usage) wiki; prefer the binary/`src/args.rs` if they disagree.

## How the binary behaves

- Any CLI arguments → headless generation (no window).
- No arguments and the `gui` feature is enabled → GUI.
- Headless build: `cargo run --release --no-default-features -- …`
- GUI build: `cargo run --release`
- Nix: `nix run github:louis-e/arnis -- --output-dir=… --bbox="…"`

## Minimal Java run

`--output-dir` is required for Java (and for `--one-world`). Arnis creates a new `Arnis World N` folder inside it unless One World is used.

```sh
arnis --bbox="min_lat,min_lng,max_lat,max_lng" --output-dir="/path/to/.minecraft/saves"
```

`--bbox` is required unless `--file` supplies a local OSM/Overpass JSON file whose bounds can be used. Below `--scale` 0.3, and for `--body moon|mars`, OSM objects are skipped and `--bbox` is always required (`--file` is ignored there).

## Area and input

| Flag | Notes |
| --- | --- |
| `--bbox` | `min_lat,min_lng,max_lat,max_lng` |
| `--polygon` | `"lat,lng lat,lng …"`; repeatable; conflicts with `--bbox` |
| `--polygon-file` | GeoJSON Polygon/MultiPolygon file; holes excluded; conflicts with `--bbox` |
| `--file` | Local `.osm`/`.xml` or Overpass JSON instead of download |
| `--save-json-file` | Save this run's OSM (Overpass JSON) for later `--file` use |
| `--spawn-lat` / `--spawn-lng` | Both required; must lie inside the area |

## Output formats

| Flag | Default output location if `--output-dir` omitted |
| --- | --- |
| (none) | Java world — `--output-dir` **required** |
| `--bedrock` | Desktop (`.mcworld`) |
| `--luanti` | Luanti worlds folder (`map.sqlite`) |
| `--hytale` | Hytale saves folder (experimental) |

`--path` is a deprecated alias of `--output-dir`.

## Size, placement, body

| Flag | Default | Notes |
| --- | --- | --- |
| `--scale` | `1.0` | Blocks per metre. Below `0.3`, buildings/roads are skipped. Ignored for moon/mars (fixed low scale). |
| `--height-multiplier` | `1.0` | Terrain relief only; buildings/trees keep size |
| `--ground-level` | `-62` | Base Y |
| `--rotation` | `0` | Degrees, −90…90; not with `--one-world` |
| `--align-to-streets` | off | Auto-rotate from the map instead of `--rotation` |
| `--projection` | `local` | `local` or `web_mercator` |
| `--body` | `earth` | `earth`, `moon`, or `mars`. Moon/Mars use NASA elevation only; object options are ignored. |

## Generation modes and common extras

| Flag | Default | Notes |
| --- | --- | --- |
| `--mode` | `geo-terrain` | `geo-terrain`, `geo-only` (flat), `terrain-only` (no buildings/roads/Overture), `blueprint` (building outlines) |
| `--winter` | off | Snow, ice, snowy biomes |
| `--post-apocalyptic` | off | Ruined buildings/roads |
| `--interior` | off | Furnished interiors |
| `--fillground` | off | Fill under surface with stone/ores |
| `--caves` | off | Vanilla-style caves; implies `--fillground` |
| `--cave-biomes` | | `name=percent` pairs: `lush`, `dripstone`, `deepdark`, `mushroom`, `ice`, `amethyst`, `volcanic`, `coral` |
| `--overture` | on | Extra building footprints; disable with `--overture false` |
| `--no-3d` | | Turns off external 3D models and bundled props (`use_3d` in code) |
| `--legacy-trees` | off | Procedural trees instead of schematic pack |
| `--max-tree-size` | `giant` | `small`, `medium`, `big`, `tall`, `giant` |
| `--canopy-height` | on | Meta/WRI canopy map; `--canopy-height false` to disable |
| `--fields` | `classic` | `classic`, `smallholding`, `patchwork`, `prairie` |
| `--signage` | `basic` | Java: `none`, `basic`, `full` |
| `--gamemode` | `creative` | `survival`, `creative`, `spectator` |
| `--map-item` | on | `--map-item false` to disable |
| `--map-preview` | off | Top-down PNG (Java/Bedrock) |

On/off flags that default to **on** take an explicit value to turn off (`--overture false`, `--map-item false`). Writing the bare flag means `true`.

Terrain is on by default. The old `--terrain` flag is a no-op; use `--mode geo-only` for flat ground.

Build height: areas that need more vertical room get an extended pack automatically. Use `--vanilla-height` to keep Y −64…319 and compress tall terrain. `--disable-height-limit` exists but is hidden; prefer the automatic behaviour unless you know you need it.

## One World

```sh
arnis --one-world --output-dir="/path/to/.minecraft/saves" --world-name="My City" --bbox="…"
```

- `--output-dir` is the **saves folder**, not a world folder.
- First run locks scale, ground level, terrain mode, and build height; rotation must stay `0`.
- Default `--world-name` is `Arnis One World`.

## LiDAR (opt-in downloads)

`--lidar` enables open airborne laser/aerial sources where published. Off by default (large downloads). Related flags: `--garden-detail`, `--measured-trees`, `--measured-heights`, `--measured-roofs` (on when LiDAR runs), `--lidar-max-mb` (default `1000`). Skipped for One World pieces and areas over 16 km² or past the MB cap.

## Facades and Mapillary

- `--building-facades`: bundled preset photos by building type (Java 1.21.4+); turns Mapillary facades off for that run.
- `--mapillary-token` or `MAPILLARY_TOKEN`: enables Mapillary facades by default; `--mapillary-facades false` keeps the token but skips work.
- `--mapillary-facade-mode`: `photos` (Java 1.21.4+) or `blocks`.
- `--mapillary-probe`: coverage check only, then exit.

## Gameplay extras (mostly Java data packs)

Examples from `src/args.rs`: `--traffic-lights`, `--discoveries`, `--pause-menu`, `--zombie-outbreak`, `--disasters`, `--moving-vehicles`, `--pedestrians`, `--body-gravity` (moon/mars). Check `--help` for edition/version gates before recommending them.

## Data / debug

| Flag | Notes |
| --- | --- |
| `--osm-tiles-url` | Default Arnis OSM tile archive |
| `--no-tile-archive` | Query Overpass directly |
| `--downloader` | `requests` (default), `curl`, or `wget` |
| `--debug` | Extra logs and debug files |
| `--progress` | JSON progress lines on stdout |
| `--offline` | Use cache only (`ARNIS_OFFLINE`) |
| `--threads`, `--ram-budget-mb`, `--max-downloads` | Parallelism / resource caps |

## Example commands

Bedrock, half scale:

```sh
arnis --bedrock --scale 0.5 --bbox="48.133,11.565,48.143,11.585"
```

Snowy Java survival with caves:

```sh
arnis --output-dir="/path/to/.minecraft/saves" --bbox="47.26,11.38,47.28,11.41" --winter --caves --gamemode survival
```

Moon crater:

```sh
arnis --body moon --output-dir="/path/to/.minecraft/saves" --bbox="8.6,-21.1,10.6,-19.1"
```

## Agent checklist

1. Confirm the user wants a **new** world vs `--one-world` / `--file` replay.
2. Pick edition (`Java` default, or `--bedrock` / `--luanti` / `--hytale`).
3. Obtain a real bbox (or polygon / local OSM file). Do not invent precise coordinates when the user named a place — look them up or ask.
4. Set `--output-dir` correctly for the edition.
5. Prefer small bboxes for first tests; large areas are slow and heavy on downloads.
6. After failures, re-read stderr and re-check flags with `--help` or `--capabilities`.
