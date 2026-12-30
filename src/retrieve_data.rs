use crate::coordinate_system::geographic::LLBBox;
use crate::osm_parser::OsmData;
use crate::progress::{emit_gui_error, emit_gui_progress_update, is_running_with_gui};
#[cfg(feature = "gui")]
use crate::telemetry::{send_log, LogLevel};
use colored::Colorize;
use rand::prelude::SliceRandom;
use reqwest::blocking::Client;
use reqwest::blocking::ClientBuilder;
use serde::Deserialize;
use serde_json::Value;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Cursor, Write};
use std::process::Command;
use std::time::Duration;

/// Extract the host portion of a URL for telemetry
fn url_host(url: &str) -> String {
    let after_scheme = url.split("://").nth(1).unwrap_or(url);
    after_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or(after_scheme)
        .to_string()
}

/// The only Overpass instance Arnis queries, unless `--overpass-url` names others.
pub const ARNIS_OVERPASS_URL: &str = "https://api.arnismc.com/overpass/api/interpreter";

/// `--overpass-url`: self-hosted instances asked, in order, in place of ours.
static OVERPASS_URLS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn set_overpass_urls(urls: Vec<String>) {
    *OVERPASS_URLS.lock().unwrap_or_else(|e| e.into_inner()) = urls;
}

/// The Overpass instances a run asks: `--overpass-url`'s, else Arnis's own.
pub fn overpass_urls() -> Vec<String> {
    let urls = OVERPASS_URLS.lock().unwrap_or_else(|e| e.into_inner());
    if urls.is_empty() {
        vec![ARNIS_OVERPASS_URL.to_string()]
    } else {
        urls.clone()
    }
}

/// Set by the app for itself, so the runs it starts are reported as the app too.
pub const APP_RUN_ENV: &str = "ARNIS_APP_RUN";

/// User agent for OSM-facing requests (Overpass, Nominatim) and the tile archives.
///
/// The build hash rides in the comment field so `Arnis/<version>` stays the
/// leading product token, and it tells an official release apart from a local
/// build when a report only carries a version number. System, CPU and app or
/// command line follow it.
pub fn osm_user_agent() -> String {
    let app = crate::progress::is_running_with_gui() || std::env::var_os(APP_RUN_ENV).is_some();
    format!(
        "Arnis/{} (+https://github.com/louis-e/arnis; build/{}; {}; {}; {})",
        env!("CARGO_PKG_VERSION"),
        env!("ARNIS_BUILD_HASH"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        if app { "app" } else { "cli" }
    )
}

/// Function to download data using reqwest
fn download_with_reqwest(
    url: &str,
    query: &str,
    timeout_secs: u64,
) -> Result<String, Box<dyn std::error::Error>> {
    // reqwest's `gzip` feature sets Accept-Encoding and decodes; setting it here disables that.
    let client: Client = ClientBuilder::new()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(osm_user_agent())
        .build()?;

    let response: Result<reqwest::blocking::Response, reqwest::Error> =
        client.get(url).query(&[("data", query)]).send();

    match response {
        Ok(resp) => {
            emit_gui_progress_update(3.0, "");
            if resp.status().is_success() {
                // reqwest says only "error decoding response body"; the cause is in its sources.
                let text = resp.text().map_err(|e| with_causes(&e))?;
                if text.is_empty() {
                    return Err("Received invalid data from server".into());
                }
                Ok(text)
            } else {
                let status = resp.status();
                let user_msg = match status.as_u16() {
                    413 => AREA_TOO_LARGE.to_string(),
                    429 => "Rate limited. Try again later.".to_string(),
                    403 => "Server overloaded. Try again.".to_string(),
                    500 | 502 | 503 | 504 => "Server unavailable. Try again.".to_string(),
                    _ => format!("Response code: {}", status.as_u16()),
                };
                eprintln!("{}", format!("Error! {user_msg}").red().bold());
                Err(user_msg.into())
            }
        }
        Err(e) => {
            if e.is_timeout() {
                let msg = "Request timed out. Try again!";
                eprintln!("{}", format!("Error! {msg}").red().bold());
                Err(msg.into())
            } else if e.is_connect() {
                let msg = "No internet connection.";
                eprintln!("{}", format!("Error! {msg}").red().bold());
                Err(msg.into())
            } else {
                let short: String = e.to_string().chars().take(52).collect();
                eprintln!("{}", format!("Error! {short}").red().bold());
                Err(short.into())
            }
        }
    }
}

/// `e` and the errors under it, as "outer: inner: innermost".
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        out.push_str(": ");
        out.push_str(&s.to_string());
        source = s.source();
    }
    out
}

/// Function to download data using `curl`
fn download_with_curl(url: &str, query: &str) -> io::Result<String> {
    let output: std::process::Output = Command::new("curl").args(curl_args(url, query)).output()?;

    if !output.status.success() {
        Err(io::Error::other("Curl command failed"))
    } else {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

fn curl_args(url: &str, query: &str) -> Vec<String> {
    vec![
        "-s".to_string(), // Add silent mode to suppress output
        // Overpass sends ~7x less over the wire, and rejects requests advertising no encoding.
        "--compressed".to_string(),
        "-A".to_string(),
        osm_user_agent(),
        format!("{url}?data={query}"),
    ]
}

/// Function to download data using `wget`
///
/// `--compression=auto` needs wget >= 1.19.2 built with zlib, so a failure is retried
/// uncompressed rather than taken as the download having failed.
fn download_with_wget(url: &str, query: &str) -> io::Result<String> {
    let mut output: std::process::Output = Command::new("wget")
        .args(wget_args(url, query, true))
        .output()?;

    if !output.status.success() {
        output = Command::new("wget")
            .args(wget_args(url, query, false))
            .output()?;
    }

    if !output.status.success() {
        Err(io::Error::other("Wget command failed"))
    } else {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

fn wget_args(url: &str, query: &str, compressed: bool) -> Vec<String> {
    let mut args = vec!["-qO-".to_string()]; // Use `-qO-` to output the result directly to stdout
    if compressed {
        args.push("--compression=auto".to_string());
    }
    args.push(format!("--user-agent={}", osm_user_agent()));
    args.push(format!("{url}?data={query}"));
    args
}

/// Whether an Overpass `remark` means the result is cut short.
///
/// Overpass streams its output, so a query that runs out of time or memory
/// *after* printing has started still closes the JSON and appends a `remark`.
/// That response parses like any other, and the elements it does contain are
/// real - the ones it never got to are simply absent. Without this test a
/// half-finished continent looks exactly like a finished one.
fn remark_means_truncated(remark: &str) -> bool {
    let remark = remark.to_ascii_lowercase();
    remark.contains("runtime error")
        || remark.contains("timed out")
        || remark.contains("out of memory")
}

/// Why a downloaded Overpass body could not be used.
#[derive(Debug)]
enum ResponseError {
    /// Not valid Overpass JSON (usually a body cut off mid-token).
    Malformed(String),
    /// Valid JSON, but the server said it stopped early.
    Truncated(String),
}

impl ResponseError {
    fn message(&self) -> &str {
        match self {
            ResponseError::Malformed(m) | ResponseError::Truncated(m) => m,
        }
    }
}

/// Parses an Overpass body and rejects the ones that only look complete.
///
/// The element count is deliberately not consulted. A query that dies before
/// printing anything reports the same remark over an empty list, and that is the
/// worst case rather than a milder one: nothing distinguishes it from a bbox with
/// nothing mapped in it, so it would otherwise pass as "continue without OSM data"
/// and produce a world with no buildings and no roads at all.
fn parse_overpass_response(body: &str) -> Result<OsmData, ResponseError> {
    let mut deserializer = serde_json::Deserializer::from_reader(Cursor::new(body.as_bytes()));
    let data = OsmData::deserialize(&mut deserializer)
        .map_err(|e| ResponseError::Malformed(format!("Malformed response: {e}")))?;

    if let Some(remark) = data.remark.as_deref() {
        if remark_means_truncated(remark) {
            return Err(ResponseError::Truncated(format!(
                "Server stopped early: {remark}"
            )));
        }
    }

    Ok(data)
}

/// File extensions (case-insensitive) that select the raw OSM XML path instead of
/// Arnis's own JSON dump.
const OSM_XML_EXTENSIONS: &[&str] = &["osm", "xml"];

/// Loads OSM data from a local file. `.osm`/`.xml` files are parsed as raw OSM XML (offline,
/// avoiding Overpass size limits) and their `<bounds>` element, if present, is returned so the
/// caller can auto-derive the bounding box. Any other extension is read as Overpass JSON
/// (`{"elements":[...]}`), whose `bounds` are returned when `--save-json-file` wrote them.
pub fn fetch_data_from_file(
    file: &str,
) -> Result<(OsmData, Option<LLBBox>), Box<dyn std::error::Error>> {
    println!("{} Loading data from file...", "[1/7]".bold());
    emit_gui_progress_update(1.0, "Loading data from file...");

    let is_xml = std::path::Path::new(file)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            OSM_XML_EXTENSIONS
                .iter()
                .any(|x| ext.eq_ignore_ascii_case(x))
        })
        .unwrap_or(false);

    let f: File = File::open(file)?;
    let reader: BufReader<File> = BufReader::new(f);

    if is_xml {
        crate::osm_parser::parse_osm_xml(reader)
    } else {
        let mut deserializer = serde_json::Deserializer::from_reader(reader);
        let data: OsmData = OsmData::deserialize(&mut deserializer)?;
        let bounds = data.saved_bounds();
        Ok((data, bounds))
    }
}

/// Coarse bucket for an archive miss, plus how the request failed when the error says. Only
/// these are reported: the error text can name a tile, which locates the user to a few kilometres.
#[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
fn fallback_reason(e: &str) -> String {
    const BUCKETS: [(&str, &str); 32] = [
        ("has no data for this area", "no_data_for_area"),
        ("that area needs", "area_too_large"),
        ("index unreachable", "index_unreachable"),
        ("bad archive index", "bad_index"),
        ("unusable name", "bad_index"),
        ("archive is zoom", "zoom_mismatch"),
        ("has cell zoom", "zoom_mismatch"),
        ("expected 206", "range_http"),
        ("range request to", "network"),
        ("could not be read", "network"),
        ("--offline", "offline"),
        ("PMTiles", "bad_archive"),
        ("root directory", "bad_archive"),
        ("leaf directory", "bad_archive"),
        ("directory claims", "bad_archive"),
        ("directory varint", "bad_archive"),
        ("holds tile type", "bad_archive"),
        ("uses brotli", "bad_archive"),
        ("offset overflows", "bad_archive"),
        ("overflows the archive", "bad_archive"),
        (" claims ", "bad_archive"),
        ("not an Arnis tile payload", "tile_decode"),
        ("truncated tile", "tile_decode"),
        ("truncated string", "tile_decode"),
        ("implausible", "tile_decode"),
        ("is not readable", "tile_decode"),
        ("expands past", "tile_decode"),
        ("varint overflow", "tile_decode"),
        ("delta overflows", "tile_decode"),
        ("overflows tile", "tile_decode"),
        ("tile coordinate out of range", "tile_decode"),
        ("tile id out of range", "tile_decode"),
    ];
    let bucket = BUCKETS
        .iter()
        .find(|(needle, _)| e.contains(needle))
        .map(|(_, bucket)| *bucket)
        .unwrap_or("other");
    match crate::net::kind_in_text(e) {
        Some(kind) => format!("{bucket}/{kind}"),
        None => bucket.to_string(),
    }
}

/// Says a Region Download failed and the run goes on with the default source.
pub fn warn_region_download_fallback(e: &str) {
    eprintln!(
        "{}",
        format!("Warning: Region Download unavailable ({e}); falling back to the default source.")
            .yellow()
            .bold()
    );
    let notice = region_download_fallback_notice(e);
    #[cfg(feature = "gui")]
    send_log(LogLevel::Warning, &notice);
    // The window shows it as a notice; `--progress json` carries it as a `phase`, which a job
    // forwards from its pieces.
    emit_gui_progress_update(crate::progress::MESSAGE_ONLY, &notice);
}

/// The status message for a Region Download fallback; the window picks it out by this prefix.
pub const REGION_DOWNLOAD_FALLBACK: &str = "region_download_fallback:";

fn region_download_fallback_notice(e: &str) -> String {
    format!("{REGION_DOWNLOAD_FALLBACK} {}", fallback_reason(e))
}

/// What a run shows for a box too large to fetch; the GUI's status line holds 35 characters.
pub const AREA_TOO_LARGE: &str = "Area too large, try a smaller one.";

/// The OSM source for a run: the tile archive, falling back to Overpass.
///
/// Both front-ends go through here; deciding separately is how the GUI kept querying Overpass
/// after the CLI had moved to the archive.
#[allow(clippy::too_many_arguments)]
pub fn fetch_osm_data(
    bbox: LLBBox,
    scale: f64,
    debug: bool,
    download_method: &str,
    save_file: Option<&str>,
    tiles_url: &str,
    use_tile_archive: bool,
    pbf: Option<&crate::osm_pbf::Source>,
) -> Result<OsmData, Box<dyn std::error::Error>> {
    if let Some(src) = pbf {
        match crate::osm_pbf::fetch_data_from_pbf(src, bbox) {
            Ok(mut data) => {
                if let Some(path) = save_file {
                    save_osm_json(&mut data, &bbox, path)?;
                }
                return Ok(data);
            }
            Err(e) if crate::osm_pbf::fallback_allowed(src, crate::net::offline()) => {
                crate::net::note_uncached("OpenStreetMap extract (.pbf)");
                warn_region_download_fallback(&e);
            }
            Err(e) => return Err(e.into()),
        }
    }
    if use_tile_archive && !tiles_url.is_empty() {
        // Overpass turns away what the archive does for size, after a long wait.
        if let Err(e) = crate::osm_tiles::check_size(&bbox, scale) {
            eprintln!("{}", format!("Error! {e}.").red().bold());
            return Err(AREA_TOO_LARGE.into());
        }
        // A miss is a coverage gap or a network problem, and Overpass still has the data.
        match crate::osm_tiles::fetch_data_from_tiles(bbox, tiles_url, scale) {
            Ok(mut data) => {
                if let Some(path) = save_file {
                    save_osm_json(&mut data, &bbox, path)?;
                }
                return Ok(data);
            }
            Err(e) => {
                eprintln!(
                    "{}",
                    format!("Warning: Tile archive unavailable ({e}); falling back to Overpass.")
                        .yellow()
                        .bold()
                );
                #[cfg(feature = "gui")]
                send_log(
                    LogLevel::Warning,
                    &format!("tile_archive_fallback: {}", fallback_reason(&e)),
                );
            }
        }
    }
    crate::net::note_uncached("OpenStreetMap data from Overpass (its answers are never cached)");
    fetch_data_from_overpass(bbox, debug, download_method, save_file)
}

/// Saves the data as Overpass JSON with the requested area, for `--file` to read back.
fn save_osm_json(
    data: &mut OsmData,
    bbox: &LLBBox,
    path: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    data.set_saved_bounds(bbox);
    let mut writer = BufWriter::new(File::create(path)?);
    serde_json::to_writer(&mut writer, data)?;
    writer.flush()?;
    println!("OSM data saved to: {path}");
    Ok(())
}

fn overpass_query(bbox: &LLBBox) -> String {
    // Generate Overpass API query for bounding box, selecting what the tile archive carries.
    // Ocean/coastal elements are excluded because ESA WorldCover satellite data
    // handles ocean detection more reliably at 10m resolution (LC_WATER class).
    // Retain surveyed canal areas even in tidal reaches where the satellite
    // resolution leaves piers on dry land. Match osm_pbf::wanted and the tile baker.
    format!(
        r#"[out:json][timeout:360][bbox:{},{},{},{}];
    (
        nwr["building"];
        nwr["building:part"];
        relation["type"="building"];
        relation["route"="piste"];
        relation["piste:type"];
        nwr["highway"];
        nwr["landuse"];
        nwr["natural"];
        nwr["leisure"];
        nwr["water"];
        nwr["waterway"];
        nwr["amenity"];
        nwr["tourism"];
        nwr["bridge"];
        nwr["railway"];
        node["public_transport"~"^(stop_position|station)$"][~"^(train|tram|subway|light_rail)$"~"^yes$"];
        nwr["roller_coaster"];
        nwr["aerialway"];
        nwr["attraction"];
        nwr["barrier"];
        nwr["entrance"];
        nwr["door"];
        nwr["power"];
        nwr["historic"];
        nwr["emergency"];
        nwr["advertising"];
        nwr["man_made"];
        nwr["aeroway"];
        nwr["shop"];
        nwr["office"];
        nwr["xmas:feature"];
        node["raceway"];
        node["playground"~"^(swing|slide)$"];
        node[~"^traffic_sign(:forward|:backward)?$"~"city_limit|DE:31[01]"];
        node["place"~"^(city|town|borough|suburb|village|quarter|neighbourhood|hamlet)$"];
        way[~"."~"."];
    )->.candidates;
    nwr.candidates["tidal"="yes"]->.tidal;
    nwr.tidal["natural"="water"]["water"="canal"]["area"!="no"][!"waterway"]->.canals;
    (
        nwr.candidates["landuse"="salt_pond"];
        nwr.candidates["natural"~"^(coastline|bay|strait)$"];
        nwr.candidates["water"~"^(bay|ocean|sea)$"];
        (.tidal; - (
            way.canals(if:is_closed() && count_members() >= 4);
            rel.canals["type"="multipolygon"];
        ););
        nwr.candidates["waterway"="tidal_channel"];
        nwr.candidates["place"~"^(ocean|sea|bay|strait|sound|fjord)$"];
    )->.excluded;
    (.candidates; - .excluded;)->.wanted;
    (
        way(r.wanted);
    )->.members;
    (
        node(w.members);
        node(w.wanted);
    )->.waynodes;
    .wanted out body;
    .members out body;
    .waynodes out skel qt;"#,
        bbox.min().lat(),
        bbox.min().lng(),
        bbox.max().lat(),
        bbox.max().lng(),
    )
}

/// Main function to fetch data
pub fn fetch_data_from_overpass(
    bbox: LLBBox,
    debug: bool,
    download_method: &str,
    save_file: Option<&str>,
) -> Result<OsmData, Box<dyn std::error::Error>> {
    println!("{} Fetching data...", "[1/7]".bold());
    emit_gui_progress_update(1.0, "Downloading data...");
    crate::net::ensure_online("OpenStreetMap data (Overpass)")?;

    // Arnis's own instance, and only that one. Data comes from the tile archive now; this is
    // the fallback. The public instances are deliberately gone: arnis was blocked from
    // overpass-api.de for using more than its share (#1347), and failing over to the small
    // volunteer instances would only move the problem onto someone else. A self-hosted
    // instance given with --overpass-url takes its place.
    let arnis_api_servers = overpass_urls();
    let api_servers: Vec<&str> = vec![];
    let fallback_api_servers: Vec<&str> = vec![];

    let query = overpass_query(&bbox);

    {
        // Fetch data from Overpass API.
        // Strategy:
        // 1) 50% chance: probe one random official server first.
        // 2) If the probe does not succeed, run the normal path: arnis API once,
        //    then shuffled official, then shuffled fallback servers.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum ServerKind {
            Primary,
            Fallback,
        }

        let mut rng = rand::rng();
        let mut request_plan: Vec<(&str, ServerKind)> = Vec::new();
        let probed_server: Option<&str> = None;

        request_plan.extend(
            arnis_api_servers
                .iter()
                .map(|url| (url.as_str(), ServerKind::Primary)),
        );

        let mut shuffled_primary_servers = api_servers.clone();
        shuffled_primary_servers.shuffle(&mut rng);
        if let Some(probed_server) = probed_server {
            shuffled_primary_servers.retain(|&url| url != probed_server);
        }
        request_plan.extend(
            shuffled_primary_servers
                .into_iter()
                .map(|url| (url, ServerKind::Primary)),
        );

        let mut shuffled_fallback_servers = fallback_api_servers.clone();
        shuffled_fallback_servers.shuffle(&mut rng);
        request_plan.extend(
            shuffled_fallback_servers
                .into_iter()
                .map(|url| (url, ServerKind::Fallback)),
        );

        let first_fallback_index = request_plan
            .iter()
            .position(|(_, kind)| *kind == ServerKind::Fallback)
            .unwrap_or(request_plan.len());

        let total = request_plan.len();
        let mut last_error: Option<Box<dyn std::error::Error>> = None;
        let mut attempted_hosts: Vec<String> = Vec::new();
        // A truncation is only evidence about the *area* when it is what every
        // answering server did. Counted separately from hosts that never answered,
        // so an unreachable network is not reported as an oversized bbox.
        let mut answered = 0usize;
        let mut truncated = 0usize;
        // Two servers agreeing is enough: a size-driven timeout repeats everywhere,
        // while a merely overloaded instance deserves one second opinion. Without
        // this the user waits out all six timeouts (~30 min) for a foregone answer.
        const TRUNCATIONS_BEFORE_GIVING_UP: usize = 2;
        let mut data: OsmData = 'server_loop: {
            for (i, (url, kind)) in request_plan.iter().enumerate() {
                let timeout_secs = if url.contains("private.coffee") {
                    120
                } else {
                    360
                };
                println!("Downloading from {url} with method {download_method}...");
                let result = match download_method {
                    "requests" => download_with_reqwest(url, &query, timeout_secs),
                    "curl" => download_with_curl(url, &query).map_err(|e| e.into()),
                    "wget" => download_with_wget(url, &query).map_err(|e| e.into()),
                    _ => download_with_reqwest(url, &query, timeout_secs), // Default to requests
                };

                // A body that arrived is not yet an answer: parse it here so a
                // truncated result falls through to the next server instead of
                // silently becoming a world with most of its areas missing.
                let result = result.and_then(|body| {
                    answered += 1;
                    match parse_overpass_response(&body) {
                        Ok(data) => Ok(data),
                        Err(e) => {
                            if matches!(e, ResponseError::Truncated(_)) {
                                truncated += 1;
                            }
                            // Keep the rejected body when one was asked for; it is
                            // the only record of what the server actually sent.
                            if let Some(save_file) = save_file {
                                if let Ok(mut file) = File::create(save_file) {
                                    let _ = file.write_all(body.as_bytes());
                                }
                            }
                            eprintln!("{}", format!("Error! {}", e.message()).red().bold());
                            Err(e.message().to_string().into())
                        }
                    }
                });

                match result {
                    Ok(response) => break 'server_loop response,
                    Err(error) => {
                        if download_method != "requests" {
                            eprintln!("Request failed: {error}");
                        }
                        attempted_hosts.push(url_host(url));
                        last_error = Some(error);

                        if truncated >= TRUNCATIONS_BEFORE_GIVING_UP {
                            break;
                        }

                        if i + 1 < total {
                            let delay_secs = if *kind == ServerKind::Fallback { 5 } else { 3 };
                            println!("Retrying in {delay_secs}s (attempt {}/{total})...", i + 1);
                            std::thread::sleep(Duration::from_secs(delay_secs));
                            if i + 1 == first_fallback_index {
                                println!("Primary servers exhausted, trying fallback servers...");
                            }
                        }
                    }
                }
            }
            // All servers exhausted
            #[cfg(feature = "gui")]
            {
                let err_summary = last_error
                    .as_ref()
                    .map(|e| e.to_string().chars().take(120).collect::<String>())
                    .unwrap_or_else(|| "unknown".to_string());
                send_log(
                    LogLevel::Error,
                    &format!(
                        "Overpass fetch failed on all {} providers ({}); last error: {}",
                        attempted_hosts.len(),
                        attempted_hosts.join(", "),
                        err_summary,
                    ),
                );
            }
            // Only blame the bbox when truncation is what every answering server did.
            // If some hosts simply never replied, the size is not the established cause.
            if truncated > 0 && truncated == answered {
                eprintln!(
                    "{}",
                    "Error! The area is too large for the OpenStreetMap API: the servers \
                     that answered all stopped early. Try using a smaller area."
                        .red()
                        .bold()
                );
                emit_gui_error("Try using a smaller area.");
                // Same exit as the out-of-memory case below: the CLI unwraps this
                // Result, so returning Err here would replace the advice with a panic.
                if !is_running_with_gui() {
                    std::process::exit(1);
                }
                return Err("Data fetch failed".into());
            } else if truncated > 0 {
                eprintln!(
                    "{}",
                    format!(
                        "Error! {truncated} of {answered} answering server(s) returned partial \
                         data and the rest could not be reached. Try again, or use a smaller area."
                    )
                    .red()
                    .bold()
                );
            }
            return Err(last_error.unwrap_or_else(|| "All servers failed".into()));
        };

        if let Some(save_file) = save_file {
            save_osm_json(&mut data, &bbox, save_file)?;
        }

        if data.is_empty() {
            // Every remark that means the server gave up was already rejected by
            // parse_overpass_response, which failed over to the next host. Reaching
            // here with no elements means the bbox genuinely has nothing mapped in
            // it, which is allowed: Arnis can still generate nature/terrain from
            // elevation + land-cover data, and unmapped natural areas are common.
            if let Some(remark) = data.remark.as_deref() {
                eprintln!(
                    "{}",
                    format!("Warning: API returned: {remark}. Continuing without OSM data.")
                        .yellow()
                        .bold()
                );
            } else {
                eprintln!(
                    "{}",
                    "Warning: OSM API returned no data for this area. Continuing with terrain/nature only."
                        .yellow()
                        .bold()
                );
            }

            if debug {
                println!("Additional debug information: {data:?}");
            }
        }

        emit_gui_progress_update(5.0, "");

        Ok(data)
    }
}

/// Fetches a short area name using Nominatim for the given lat/lon
pub fn fetch_area_name(lat: f64, lon: f64) -> Result<Option<String>, Box<dyn std::error::Error>> {
    // A name is optional, so offline it is simply absent rather than a miss.
    if crate::net::offline() {
        return Ok(None);
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent(osm_user_agent())
        .build()?;

    let url = format!("https://nominatim.openstreetmap.org/reverse?format=jsonv2&lat={lat}&lon={lon}&addressdetails=1");

    let resp = client.get(&url).send()?;

    if !resp.status().is_success() {
        return Ok(None);
    }

    let json: Value = resp.json()?;

    if let Some(address) = json.get("address") {
        let fields = ["city", "town", "village", "county", "borough", "suburb"];
        for field in fields.iter() {
            if let Some(name) = address.get(*field).and_then(|v| v.as_str()) {
                let mut name_str = name.to_string();

                // Remove "City of " prefix
                if name_str.to_lowercase().starts_with("city of ") {
                    name_str = name_str[name_str.find(" of ").unwrap() + 4..].to_string();
                }

                return Ok(Some(name_str));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[test]
    fn saved_osm_data_reads_back_the_same() {
        let json = r#"{"elements":[
            {"type":"node","id":1,"lat":54.6,"lon":9.9,"tags":{"amenity":"bench"}},
            {"type":"node","id":2,"lat":54.61,"lon":9.91},
            {"type":"way","id":3,"nodes":[1,2],"tags":{"highway":"footway"}},
            {"type":"relation","id":4,"members":[{"type":"way","ref":3,"role":"outer"}],
             "tags":{"type":"multipolygon","natural":"wood"}}
        ]}"#;
        let mut data: OsmData = serde_json::from_str(json).unwrap();
        let bbox = LLBBox::new(54.602, 9.902, 54.608, 9.908).unwrap();
        let path = std::env::temp_dir().join(format!("arnis-save-{}.json", std::process::id()));
        let path = path.to_str().unwrap();
        save_osm_json(&mut data, &bbox, path).unwrap();
        let (back, bounds) = fetch_data_from_file(path).unwrap();
        let _ = std::fs::remove_file(path);

        let saved = serde_json::to_value(&data).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), saved);
        assert_eq!(bounds, Some(bbox));
        assert!(saved["elements"][1].get("tags").is_none());
        assert!(saved["elements"][0].get("members").is_none());
        assert!(saved.get("remark").is_none());
    }
}

#[cfg(test)]
mod user_agent_tests {
    use super::*;

    #[test]
    fn osm_user_agent_carries_version_and_build_hash() {
        let agent = osm_user_agent();
        assert!(agent.starts_with(concat!(
            "Arnis/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/louis-e/arnis; build/"
        )));
        let platform = format!("; {}; {}; ", std::env::consts::OS, std::env::consts::ARCH);
        assert!(agent.contains(&platform), "{agent}");
        assert!(
            agent.ends_with("; cli)") || agent.ends_with("; app)"),
            "{agent}"
        );

        let hash = env!("ARNIS_BUILD_HASH");
        assert!(!hash.is_empty());
        // Only ASCII, and short enough that no server's header limit is in play.
        assert!(agent.is_ascii());
        assert!(agent.len() < 200);
    }
}

#[cfg(test)]
mod compression_tests {
    use super::*;

    #[test]
    fn curl_asks_for_a_compressed_body() {
        let args = curl_args("https://example.org/api", "[out:json];");
        assert!(args.contains(&"--compressed".to_string()));
        assert!(args
            .last()
            .unwrap()
            .starts_with("https://example.org/api?data="));
    }

    // The retry exists because the flag is not universally available; both shapes must stay
    // valid downloads, differing only in that one flag.
    #[test]
    fn wget_drops_only_the_compression_flag_on_retry() {
        let with = wget_args("https://example.org/api", "[out:json];", true);
        let without = wget_args("https://example.org/api", "[out:json];", false);
        assert!(with.contains(&"--compression=auto".to_string()));
        assert!(!without.contains(&"--compression=auto".to_string()));
        assert_eq!(with.len(), without.len() + 1);
        assert_eq!(with[0], "-qO-");
        assert_eq!(with.last(), without.last());
    }
}

#[cfg(test)]
mod partial_response_tests {
    use super::*;

    // Overpass streams its output, so a query that dies mid-print still closes the
    // JSON and appends a remark. The elements that made it are valid, which is what
    // makes this dangerous: a 21,000 km² request that lost most of its nodes parses
    // fine and generates a world with the areas silently missing (issue #1257).
    #[test]
    fn a_timed_out_response_with_elements_is_rejected() {
        let body = r#"{
            "version": 0.6,
            "elements": [{"type":"node","id":1,"lat":1.0,"lon":2.0}],
            "remark": "runtime error: Query timed out in \"print\" at line 5 after 360 seconds."
        }"#;
        let err = parse_overpass_response(body).expect_err("partial data must not be accepted");
        assert!(matches!(err, ResponseError::Truncated(_)));
    }

    #[test]
    fn an_out_of_memory_response_with_elements_is_rejected() {
        let body = r#"{
            "elements": [{"type":"way","id":7,"nodes":[1,2,1]}],
            "remark": "runtime error: Query run out of memory in \"query\" at line 3."
        }"#;
        assert!(matches!(
            parse_overpass_response(body),
            Err(ResponseError::Truncated(_))
        ));
    }

    // A body cut off mid-token is not JSON at all; it must fail over to the next
    // server rather than take the whole run down.
    #[test]
    fn a_body_cut_mid_token_is_malformed() {
        let body = r#"{"elements":[{"type":"node","id":1,"lat":1.0,"lon":-8"#;
        assert!(matches!(
            parse_overpass_response(body),
            Err(ResponseError::Malformed(_))
        ));
    }

    // The worst case, not a milder one: a query that dies before printing anything
    // reports the same remark over an empty list. Accepting it looks exactly like a
    // bbox with nothing mapped in it, and the caller would carry on and build a world
    // with no buildings AND no roads.
    #[test]
    fn an_empty_response_that_stopped_early_is_rejected() {
        // The inner quotes stay JSON-escaped so these parse as real Overpass bodies;
        // an unescaped one would be rejected as malformed and prove nothing.
        for remark in [
            r#"runtime error: Query timed out in \"query\" at line 3 after 360 seconds."#,
            r#"runtime error: Query run out of memory in \"query\" at line 3."#,
        ] {
            let body = format!(r#"{{"elements":[],"remark":"{remark}"}}"#);
            assert!(
                matches!(
                    parse_overpass_response(&body),
                    Err(ResponseError::Truncated(_))
                ),
                "empty + {remark} must not pass as an empty area"
            );
        }
    }

    // The one empty case that is genuinely fine: no remark at all. Arnis can still
    // build terrain and nature, so this must keep working.
    #[test]
    fn an_empty_response_with_no_remark_is_accepted() {
        let data = parse_overpass_response(r#"{"elements":[]}"#)
            .expect("an unmapped bbox is not a failure");
        assert!(data.is_empty());
    }

    // A remark that is not an error must not be mistaken for one, whether or not
    // the response carried elements.
    #[test]
    fn a_benign_remark_is_accepted_either_way() {
        let with = r#"{"elements":[{"type":"node","id":1,"lat":1.0,"lon":2.0}],"remark":"Please note the data is from OpenStreetMap"}"#;
        let without = r#"{"elements":[],"remark":"Please note the data is from OpenStreetMap"}"#;
        assert!(parse_overpass_response(with).is_ok());
        assert!(parse_overpass_response(without).is_ok());
    }

    #[test]
    fn a_complete_response_is_accepted() {
        let body = r#"{"elements":[{"type":"node","id":1,"lat":1.0,"lon":2.0}]}"#;
        let data = parse_overpass_response(body).expect("a clean response must be accepted");
        assert!(!data.is_empty());
    }

    #[test]
    fn only_error_remarks_count_as_truncation() {
        assert!(remark_means_truncated(
            "runtime error: Query timed out in \"print\""
        ));
        assert!(remark_means_truncated("Query run out of memory"));
        assert!(!remark_means_truncated(
            "Please note the data is from OpenStreetMap"
        ));
    }
}

#[cfg(test)]
mod fetch_from_file_tests {
    use super::*;

    // A `.osm` file must route to the raw-XML parser, which surfaces the document's <bounds>
    // element; the JSON path returns None, so a Some result here proves the extension routing.
    #[test]
    fn osm_extension_routes_to_xml_parser_and_returns_bounds() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sample.osm");
        let (data, bounds) = fetch_data_from_file(path).expect("fixture .osm should load");

        // Exactly the fixture's <bounds minlat=.. minlon=.. maxlat=.. maxlon=..> element.
        assert_eq!(
            bounds,
            Some(LLBBox::new(54.63, 9.93, 54.632, 9.933).unwrap())
        );

        // The fixture's 8 nodes + 2 ways were parsed. Element internals are private to
        // osm_parser (exact-count / tag assertions live in its osm_xml_tests), so the parse
        // is asserted here through the public surface.
        assert!(!data.is_empty());

        // The returned box is the explicit <bounds>, not the node-coordinate extent: the 8
        // nodes span a strictly smaller box, so this confirms <bounds> was surfaced instead of
        // the OsmData::bounds() fallback.
        assert_eq!(
            data.bounds(),
            Some(LLBBox::new(54.6302, 9.9302, 54.6318, 9.9325).unwrap())
        );
    }

    // Any non-.osm/.xml extension is read as JSON, which has no bounds unless saved with them.
    // Paired with the .osm case above, this proves routing keys off the extension.
    #[test]
    fn json_extension_keeps_json_path_and_has_no_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dump.json");
        std::fs::write(
            &path,
            r#"{"elements":[{"type":"node","id":1,"lat":1.0,"lon":2.0}],"remark":null}"#,
        )
        .unwrap();

        let (data, bounds) =
            fetch_data_from_file(path.to_str().unwrap()).expect("JSON dump should load");
        assert!(bounds.is_none());
        assert!(!data.is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overpass_tidal_exception_is_limited_to_canal_areas() {
        let query = overpass_query(&LLBBox::new(45.43, 12.33, 45.44, 12.34).unwrap());
        assert!(query.contains(r#"nwr.candidates["tidal"="yes"]->.tidal;"#));
        assert!(query.contains(
            r#"nwr.tidal["natural"="water"]["water"="canal"]["area"!="no"][!"waterway"]->.canals;"#
        ));
        assert!(query.contains("(.tidal; - ("));
        assert!(query.contains("way.canals(if:is_closed() && count_members() >= 4);"));
        assert!(query.contains(r#"rel.canals["type"="multipolygon"];"#));
        assert!(query.contains(r#"nwr.candidates["waterway"="tidal_channel"];"#));
    }

    #[test]
    fn overpass_url_replaces_the_arnis_instance() {
        assert_eq!(overpass_urls(), [ARNIS_OVERPASS_URL]);
        set_overpass_urls(vec!["http://a/api".into(), "http://b/api".into()]);
        let got = overpass_urls();
        set_overpass_urls(Vec::new());
        assert_eq!(got, ["http://a/api", "http://b/api"]);
        assert_eq!(overpass_urls(), [ARNIS_OVERPASS_URL]);
    }

    #[test]
    fn error_causes_are_spelled_out() {
        #[derive(Debug)]
        struct Body(std::io::Error);
        impl std::fmt::Display for Body {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("error decoding response body")
            }
        }
        impl std::error::Error for Body {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let cut = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "connection closed");
        assert_eq!(
            with_causes(&Body(cut)),
            "error decoding response body: connection closed"
        );
    }

    #[test]
    fn fallback_reasons_bucket_real_errors() {
        for (err, want) in [
            (
                "the tile archive has no data for this area",
                "no_data_for_area",
            ),
            (
                "that area needs 9001 tiles, past the 4096 cap",
                "area_too_large",
            ),
            (
                "that area needs 31000 km², past the 25000 km² the archive serves at this world scale",
                "area_too_large",
            ),
            (
                "tile archive index unreachable: connection refused",
                "index_unreachable",
            ),
            ("bad archive index: expected value", "bad_index"),
            (
                "archive is zoom 12 but this build reads zoom 13",
                "zoom_mismatch",
            ),
            (
                "HTTP 403 Forbidden fetching range from https://x/y (expected 206)",
                "range_http/http_403",
            ),
            (
                "tile archive index unreachable [http_403]: HTTP status client error (403 Forbidden) for url (https://x/archives.json)",
                "index_unreachable/http_403",
            ),
            (
                "tile archive index unreachable [timeout]: error sending request for url (https://x/archives.json)",
                "index_unreachable/timeout",
            ),
            (
                "range request to https://x/europe.pmtiles failed [reset]: error sending request",
                "network/reset",
            ),
            (
                "range body from https://x/europe.pmtiles could not be read [body]: error decoding response body",
                "network/body",
            ),
            ("tile 13/1/2 is not readable: truncated tile", "tile_decode"),
            (
                "tile 13/1/2 is not readable: Unknown frame descriptor",
                "tile_decode",
            ),
            ("tile delta overflows", "tile_decode"),
            ("PMTiles header is 0 bytes, expected 127", "bad_archive"),
            ("root directory length 0 is out of range", "bad_archive"),
            (
                "leaf directory decode failed: corrupt deflate stream",
                "bad_archive",
            ),
            (
                "tile 13/1/2 claims 99999999 bytes, past the 4194304 cap",
                "bad_archive",
            ),
            (
                "archive index has cell zoom 14 above zoom 13",
                "zoom_mismatch",
            ),
            (
                "--offline: OSM tile archive index is not in the cache",
                "offline",
            ),
            ("something nobody predicted", "other"),
            ("x.osm.pbf: No such file or directory (os error 2)", "other"),
        ] {
            assert_eq!(fallback_reason(err), want, "for {err:?}");
        }
    }

    #[test]
    fn region_download_fallback_notice_has_the_window_prefix() {
        let n = region_download_fallback_notice("http://127.0.0.1:9/x.osm.pbf: HTTP 503");
        assert_eq!(n, "region_download_fallback: other/http_503");
    }

    // A bucket must never carry the tile coordinates the error text holds.
    #[test]
    fn fallback_reasons_are_coordinate_free() {
        let e = "tile 13/4359/2842 expands past the size cap";
        assert!(!fallback_reason(e).contains("4359"));
        let bracketed = "tile [13/4359/2842] could not be read: HTTP 4359 or so";
        assert_eq!(fallback_reason(bracketed), "network");
    }
}
