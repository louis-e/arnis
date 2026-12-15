//! Pre-generated LODs for the Distant Horizons mod (Java only), written straight into
//! the database DH keeps in the overworld's data folder so it needn't rebuild them from
//! the regions. Tables follow DH's `sqlScripts/`, rows its `FullDataSourceV2DTO`.

mod encode;
mod existing;
mod lod;

pub use existing::from_existing;

/// Whether the world has a Distant Horizons database, made by the mod or by Arnis.
pub fn has_cache(world_dir: &Path) -> bool {
    world_dir.join("data").join(DB_NAME).is_file()
        || world_dir
            .join("dimensions/minecraft/overworld/data")
            .join(DB_NAME)
            .is_file()
}

pub(crate) use lod::RegionLod;

use fnv::{FnvHashMap, FnvHashSet};
use rusqlite::{params, Connection};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const DB_NAME: &str = "DistantHorizons.sqlite";

/// The tables as DH's update scripts leave them.
const SCHEMA: &str = "
CREATE TABLE Schema(
    SchemaVersionId INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    ScriptName TEXT NOT NULL UNIQUE,
    AppliedDateTime DATETIME NOT NULL default CURRENT_TIMESTAMP
);
CREATE TABLE Legacy_FullData_V1(
    DhSectionPos TEXT NOT NULL PRIMARY KEY,
    DataDetailLevel TINYINT NULL,
    Checksum INT NULL,
    DataVersion BIGINT NULL,
    WorldGenStep NVARCHAR(32) NULL,
    DataType NVARCHAR(48) NULL,
    BinaryDataFormatVersion TINYINT NULL,
    Data BLOB NULL,
    CreatedDateTime DATETIME NOT NULL default CURRENT_TIMESTAMP,
    LastModifiedDateTime DATETIME NOT NULL default CURRENT_TIMESTAMP,
    MigrationFailed BIT NOT NULL DEFAULT 0
);
CREATE TABLE FullData(
    DetailLevel TINYINT NOT NULL,
    PosX INT NOT NULL,
    PosZ INT NOT NULL,
    MinY INT NOT NULL,
    DataChecksum INT NOT NULL,
    Data BLOB NULL,
    ColumnGenerationStep BLOB NULL,
    ColumnWorldCompressionMode BLOB NULL,
    Mapping BLOB NULL,
    DataFormatVersion TINYINT NULL,
    CompressionMode TINYINT NULL,
    ApplyToParent BIT NULL,
    LastModifiedUnixDateTime BIGINT NOT NULL,
    CreatedUnixDateTime BIGINT NOT NULL,
    ApplyToChildren BIT NULL,
    NorthAdjData BLOB NULL,
    SouthAdjData BLOB NULL,
    EastAdjData BLOB NULL,
    WestAdjData BLOB NULL,
    Regenerate BIT NULL,
    PRIMARY KEY (DetailLevel, PosX, PosZ)
);
CREATE INDEX FullDataUpdatedIndex ON FullData (ApplyToParent) WHERE ApplyToParent = 1;
CREATE INDEX FullDataApplyToChildrenIndex ON FullData (ApplyToChildren) WHERE ApplyToChildren = 1;
CREATE INDEX FullDataRegenerateIndex ON FullData (Regenerate) WHERE Regenerate = 1;
CREATE TABLE ChunkHash(
    ChunkPosX INT NOT NULL,
    ChunkPosZ INT NOT NULL,
    ChunkHash INT NOT NULL,
    LastModifiedUnixDateTime BIGINT NOT NULL,
    CreatedUnixDateTime BIGINT NOT NULL,
    PRIMARY KEY (ChunkPosX, ChunkPosZ)
);
CREATE TABLE BeaconBeam(
    BlockPosX INT NOT NULL,
    BlockPosY INT NOT NULL,
    BlockPosZ INT NOT NULL,
    ColorR INT NOT NULL,
    ColorG INT NOT NULL,
    ColorB INT NOT NULL,
    LastModifiedUnixDateTime BIGINT NOT NULL,
    CreatedUnixDateTime BIGINT NOT NULL,
    PRIMARY KEY (BlockPosX, BlockPosY, BlockPosZ)
);
";

/// Recorded as applied, so DH only runs scripts newer than these.
const APPLIED_SCRIPTS: [&str; 12] = [
    "0010-sqlite-createInitialDataTables.sql",
    "0020-sqlite-createFullDataSourceV2Tables.sql",
    "0030-sqlite-changeTableJournaling.sql",
    "0031-sqlite-useSqliteWalJournaling.sql",
    "0040-sqlite-removeRenderCache.sql",
    "0050-sqlite-addApplyToParentIndex.sql",
    "0060-sqlite-createChunkHashTable.sql",
    "0070-sqlite-createBeaconBeamTable.sql",
    "0080-sqlite-addApplyToChildrenColumn.sql",
    "0090-sqlite-addAdjacentFullDataColumns.sql",
    "0100-sqlite-deleteLowDetailDataForRegen.sql",
    "0110-sqlite-addApplyToParentIndex.sql",
];

const INSERT_ROW: &str = "
INSERT INTO FullData (
    DetailLevel, PosX, PosZ, MinY, DataChecksum,
    Data, ColumnGenerationStep, ColumnWorldCompressionMode, Mapping,
    NorthAdjData, SouthAdjData, EastAdjData, WestAdjData,
    DataFormatVersion, CompressionMode, ApplyToParent, ApplyToChildren, Regenerate,
    LastModifiedUnixDateTime, CreatedUnixDateTime)
VALUES (?1, ?2, ?3, 0, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 0, 0, ?16, ?16)";

struct State {
    conn: Option<Connection>,
    error: Option<String>,
    sections: u64,
    bytes: u64,
    /// The sections written in each region, as the bits `section_bit` gives.
    written: FnvHashMap<(i32, i32), u128>,
    /// The build range `floor_y..ceiling_y` the sections were built against.
    range: Option<(i32, i32)>,
    /// Regions that could not be read, which the surroundings leave for DH to build.
    unread: Vec<(i32, i32)>,
}

/// What the world's generator makes past the area. The LOD repeats it around the area, so
/// Distant Horizons estimates none of the land in view: its rough surface takes a superflat
/// world's floor for a sea bed and floods everything up to the flat sea level at Y -63.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Surroundings {
    /// Open air, as the void generator makes.
    Void,
    /// One layer of `block` at `y` under open air, as the flat filler.
    Plane {
        y: i32,
        block: crate::block_definitions::Block,
    },
}

/// The farthest Distant Horizons draws, in blocks: 1024 chunks, four times its default.
const SURROUND_REACH: i64 = 16_384;

/// The coarsest level Distant Horizons keeps, its `ROOT_SECTION_DETAIL_LEVEL` as a data level.
const SURROUND_TOP_LEVEL: u8 = 8;

/// How far from the player Distant Horizons draws `level`, in blocks, on its finest preset
/// (EXTREME: 20 chunks a distance unit, base 2.2).
fn draw_distance(level: u8) -> i64 {
    (320.0 * 2.2f64.powi(i32::from(level) + 1)).ceil() as i64
}

/// Collects a world's LOD rows, shared across the region-save threads. Rows go into a
/// staging file that [`Self::finish`] moves into place, so DH never sees a partial one.
pub struct DhWriter {
    path: PathBuf,
    /// The overworld's data folder from 26.1 on, which the 26.1 upgrade only fills with
    /// vanilla files; DH there reads this one.
    dimensions_path: PathBuf,
    staging: PathBuf,
    /// The old database stays until this one is finished, as for a world not regenerated.
    keep_old: bool,
    created_ms: i64,
    state: Mutex<State>,
}

impl DhWriter {
    pub fn create(world_dir: &Path) -> Result<Self, BoxError> {
        Self::open(world_dir, false)
    }

    /// For LODs of an unchanged world: its old ones stay until the new ones are complete.
    pub(crate) fn create_keeping_old(world_dir: &Path) -> Result<Self, BoxError> {
        Self::open(world_dir, true)
    }

    fn open(world_dir: &Path, keep_old: bool) -> Result<Self, BoxError> {
        let dir = world_dir.join("data");
        fs::create_dir_all(&dir)?;
        let path = dir.join(DB_NAME);
        let dimensions_path = world_dir
            .join("dimensions/minecraft/overworld/data")
            .join(DB_NAME);
        let staging = dir.join(format!("{DB_NAME}.arnis-tmp"));
        // A regenerated world must not keep LODs of the terrain it replaced.
        if !keep_old {
            remove_database(&path)?;
            remove_database(&dimensions_path)?;
        }
        remove_database(&staging)?;

        let conn = Connection::open(&staging)?;
        conn.execute_batch(
            "PRAGMA journal_mode = OFF;
             PRAGMA synchronous = OFF;
             PRAGMA locking_mode = EXCLUSIVE;",
        )?;
        conn.execute_batch(SCHEMA)?;
        for script in APPLIED_SCRIPTS {
            conn.execute(
                "INSERT INTO Schema (ScriptName) VALUES (?1)",
                [format!("sqlScripts/{script}")],
            )?;
        }
        conn.execute_batch("BEGIN")?;

        let created_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Ok(Self {
            path,
            dimensions_path,
            staging,
            keep_old,
            created_ms,
            state: Mutex::new(State {
                conn: Some(conn),
                error: None,
                sections: 0,
                bytes: 0,
                written: FnvHashMap::default(),
                range: None,
                unread: Vec::new(),
            }),
        })
    }

    /// A builder for one region's levels 0..=3, against the world's build range.
    pub(crate) fn region_lod(&self) -> RegionLod<'_> {
        self.region_lod_within(
            crate::world_editor::common::min_y(),
            crate::world_editor::common::world_max_y(),
        )
    }

    /// `region_lod` for the build range `min_y..=max_y`.
    pub(crate) fn region_lod_within(&self, min_y: i32, max_y: i32) -> RegionLod<'_> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.range.get_or_insert((min_y, max_y + 1));
        drop(state);
        RegionLod::new(self, min_y, max_y + 1)
    }

    /// Errors are latched for [`Self::finish`]: a failed LOD cache must not fail the world.
    pub(crate) fn put_section(
        &self,
        level: u8,
        x: i32,
        z: i32,
        row: &encode::Row,
        apply_to_parent: bool,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.error.is_some() {
            return;
        }
        let Some(conn) = state.conn.as_ref() else {
            return;
        };
        match insert_row(conn, (level, x, z), row, apply_to_parent, self.created_ms) {
            Ok(_) => {
                state.sections += 1;
                state.bytes += row.len() as u64;
                if level <= REGION_LEVEL {
                    let (region, bit) = section_bit(level, x, z);
                    *state.written.entry(region).or_default() |= 1 << bit;
                }
            }
            Err(e) => state.error = Some(e.to_string()),
        }
    }

    /// Writes the world's `around` into every section within reach of the area that nothing
    /// was written for, each level out to the distance Distant Horizons draws it at.
    fn write_surroundings(
        &self,
        conn: &Connection,
        state: &mut State,
        around: Surroundings,
    ) -> Result<(), BoxError> {
        let Some((floor_y, ceiling_y)) = state.range else {
            return Ok(());
        };
        let mut registry = encode::Registry::new();
        let column = match around {
            Surroundings::Void => lod::void_column(floor_y, ceiling_y).to_vec(),
            Surroundings::Plane { y, block } => {
                let item = crate::world_editor::common::PaletteItem {
                    name: block.name().to_string(),
                    properties: block.properties(),
                };
                let kind = registry.kind(&item);
                let pair = registry.pair(0, kind);
                lod::plane_column(pair, y, floor_y, ceiling_y)
            }
        };
        let area: Vec<(i32, i32)> = state.written.keys().copied().collect();
        if area.is_empty() {
            return Ok(());
        }
        let row = encode::Encoder::new().encode(
            &vec![column; encode::COLUMNS],
            &[encode::GEN_STEP_LIGHT; encode::COLUMNS],
            &registry,
        )?;
        let unread: FnvHashSet<(i32, i32)> = state.unread.iter().copied().collect();
        let mut added = (0u64, 0u64);
        for level in 0..=SURROUND_TOP_LEVEL {
            let width = 64i64 << level;
            let reach = draw_distance(level).min(SURROUND_REACH) + width;
            // The coarse sections over a region that could not be read.
            let coarse_unread: FnvHashSet<(i32, i32)> = match level.checked_sub(REGION_LEVEL) {
                Some(up) if up > 0 => unread.iter().map(|&(x, z)| (x >> up, z >> up)).collect(),
                _ => FnvHashSet::default(),
            };
            for (z, spans) in rings(&area, level, (reach + width - 1) / width) {
                for x in spans.into_iter().flat_map(|(a, b)| a..=b) {
                    let (x, z) = (x as i32, z as i32);
                    let skip = if level <= REGION_LEVEL {
                        let (region, bit) = section_bit(level, x, z);
                        state
                            .written
                            .get(&region)
                            .is_some_and(|m| m >> bit & 1 == 1)
                            || unread.contains(&region)
                    } else {
                        coarse_unread.contains(&(x, z))
                    };
                    if skip {
                        continue;
                    }
                    insert_row(conn, (level, x, z), &row, false, self.created_ms)?;
                    added = (added.0 + 1, added.1 + row.len() as u64);
                }
            }
        }
        state.sections += added.0;
        state.bytes += added.1;
        Ok(())
    }

    /// Keeps the surroundings off a region whose chunks could not be read.
    pub(crate) fn leave_region(&self, region_x: i32, region_z: i32) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.unread.push((region_x, region_z));
    }

    pub(crate) fn record_error(&self, error: String) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.error.get_or_insert(error);
    }

    /// Writes what the world holds `around` the area, commits, switches to the WAL journal DH
    /// uses, and moves the file into place for both folder layouts. Only a failure on the
    /// first fails the cache.
    pub fn finish(&self, around: Surroundings) -> Result<Summary, BoxError> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let state = &mut *guard;
        let conn = state
            .conn
            .take()
            .ok_or("the database was already finished")?;
        let sealed = match state.error.take() {
            Some(error) => {
                // Windows won't delete a file SQLite still holds open.
                drop(conn);
                Err(error.into())
            }
            None => match self.write_surroundings(&conn, state, around) {
                Ok(()) => seal(conn),
                Err(e) => {
                    drop(conn);
                    Err(e)
                }
            },
        };
        if let Err(e) = sealed {
            let _ = remove_database(&self.staging);
            return Err(e);
        }
        if self.keep_old {
            // SQLite would replay the old database's journal onto the new one.
            remove_files(&self.path, &["-wal", "-shm", "-journal"])?;
            remove_database(&self.dimensions_path)?;
        }
        fs::rename(&self.staging, &self.path)?;
        Ok(Summary {
            sections: state.sections,
            bytes: state.bytes,
            dimensions_error: place_twin(&self.path, &self.dimensions_path).err(),
            skipped_regions: 0,
            skipped_chunks: 0,
        })
    }
}

pub struct Summary {
    pub sections: u64,
    pub bytes: u64,
    /// Why the copy for Minecraft 26.1+ is missing, if it is.
    pub dimensions_error: Option<std::io::Error>,
    /// Region files and chunks that could not be read, from a world on disk.
    pub skipped_regions: u64,
    pub skipped_chunks: u64,
}

/// A hard link costs no space and is what Minecraft's own 26.1 upgrade uses; a copy is
/// the fallback where the file system has none.
fn place_twin(path: &Path, twin: &Path) -> std::io::Result<()> {
    if let Some(dir) = twin.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::hard_link(path, twin).or_else(|_| fs::copy(path, twin).map(|_| ()))
}

/// A run that fails before [`DhWriter::finish`] leaves no staging file behind.
impl Drop for DhWriter {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|p| p.into_inner());
        if let Some(conn) = state.conn.take() {
            drop(conn);
            let _ = remove_database(&self.staging);
        }
    }
}

/// The level whose sections are whole regions, the coarsest the area writes itself.
const REGION_LEVEL: u8 = lod::TOP_LEVEL as u8;

/// The region a section of `level` (at most `REGION_LEVEL`) lies in, and its bit in that
/// region's mask: 64 bits for level 0, then 16 for level 1, 4 for level 2 and 1 for level 3.
fn section_bit(level: u8, x: i32, z: i32) -> ((i32, i32), u32) {
    let shift = REGION_LEVEL - level;
    let side = 1i32 << shift;
    let first = [0, 64, 80, 84][usize::from(level)];
    let local = (z & (side - 1)) * side + (x & (side - 1));
    ((x >> shift, z >> shift), first + local as u32)
}

/// The sections at `level` within `cells` of a written region, as merged spans of x per row
/// z, so areas far apart each get their own ring.
fn rings(
    regions: &[(i32, i32)],
    level: u8,
    cells: i64,
) -> std::collections::BTreeMap<i64, Vec<(i64, i64)>> {
    use std::collections::BTreeMap;
    // The sections of `level` along one axis of region `r`, inclusive.
    let covered = |r: i32| {
        let r = i64::from(r);
        match level.checked_sub(REGION_LEVEL) {
            Some(up) => (r >> up, r >> up),
            None => {
                let down = REGION_LEVEL - level;
                (r << down, ((r + 1) << down) - 1)
            }
        }
    };
    let mut rows: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for &(rx, rz) in regions {
        let ((x0, x1), (z0, z1)) = (covered(rx), covered(rz));
        for z in z0..=z1 {
            rows.entry(z).or_default().push((x0 - cells, x1 + cells));
        }
    }
    rows.values_mut().for_each(merge_spans);
    let mut out: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for (&z, spans) in &rows {
        for dz in -cells..=cells {
            out.entry(z + dz).or_default().extend_from_slice(spans);
        }
    }
    out.values_mut().for_each(merge_spans);
    out
}

/// Sorts inclusive spans and joins those that overlap or touch.
fn merge_spans(spans: &mut Vec<(i64, i64)>) {
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(spans.len());
    for &(a, b) in spans.iter() {
        match merged.last_mut() {
            Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    *spans = merged;
}

fn insert_row(
    conn: &Connection,
    (level, x, z): (u8, i32, i32),
    row: &encode::Row,
    apply_to_parent: bool,
    created_ms: i64,
) -> rusqlite::Result<usize> {
    conn.prepare_cached(INSERT_ROW)?.execute(params![
        level,
        x,
        z,
        row.checksum,
        row.data,
        row.gen_steps,
        row.compression_modes,
        row.mapping,
        row.north,
        row.south,
        row.east,
        row.west,
        encode::DATA_FORMAT_VERSION,
        encode::COMPRESSION_MODE,
        apply_to_parent,
        created_ms,
    ])
}

fn seal(conn: Connection) -> Result<(), BoxError> {
    conn.execute_batch("COMMIT")?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(format!("could not switch the database to WAL (got {mode})").into());
    }
    conn.close().map_err(|(_, e)| e)?;
    Ok(())
}

/// Removes a database and the journal files SQLite may have left beside it.
fn remove_database(path: &Path) -> std::io::Result<()> {
    remove_files(path, &["", "-wal", "-shm", "-journal"])
}

fn remove_files(path: &Path, suffixes: &[&str]) -> std::io::Result<()> {
    for suffix in suffixes {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns_of(conn: &Connection, table: &str) -> Vec<String> {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |r| r.get(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn finish_leaves_a_database_dh_opens_as_current() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        let row = encode::Encoder::new()
            .encode(
                &vec![Vec::new(); encode::COLUMNS],
                &[0; encode::COLUMNS],
                &encode::Registry::new(),
            )
            .unwrap();
        writer.put_section(0, -3, 7, &row, false);
        let summary = writer.finish(Surroundings::Void).unwrap();
        assert_eq!(summary.sections, 1);
        assert!(summary.dimensions_error.is_none());

        let data = dir.path().join("data");
        assert!(data.join(DB_NAME).is_file());
        let twin = dir
            .path()
            .join("dimensions/minecraft/overworld/data")
            .join(DB_NAME);
        assert_eq!(
            fs::read(&twin).unwrap(),
            fs::read(data.join(DB_NAME)).unwrap()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let ino = |p: &Path| fs::metadata(p).unwrap().ino();
            assert_eq!(
                ino(&twin),
                ino(&data.join(DB_NAME)),
                "hard-linked, not copied"
            );
        }
        for leftover in [
            format!("{DB_NAME}.arnis-tmp"),
            format!("{DB_NAME}-wal"),
            format!("{DB_NAME}-shm"),
        ] {
            assert!(!data.join(&leftover).exists(), "{leftover} left behind");
        }

        let conn = Connection::open(data.join(DB_NAME)).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");

        let scripts: Vec<String> = conn
            .prepare("SELECT ScriptName FROM Schema ORDER BY SchemaVersionId")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(scripts.len(), 12);
        assert_eq!(
            scripts[0],
            "sqlScripts/0010-sqlite-createInitialDataTables.sql"
        );
        assert_eq!(
            scripts[11],
            "sqlScripts/0110-sqlite-addApplyToParentIndex.sql"
        );

        // Every column DH's repository selects or upserts.
        let columns = columns_of(&conn, "FullData");
        for name in [
            "DetailLevel",
            "PosX",
            "PosZ",
            "MinY",
            "DataChecksum",
            "Data",
            "ColumnGenerationStep",
            "ColumnWorldCompressionMode",
            "Mapping",
            "NorthAdjData",
            "SouthAdjData",
            "EastAdjData",
            "WestAdjData",
            "DataFormatVersion",
            "CompressionMode",
            "ApplyToParent",
            "ApplyToChildren",
            "Regenerate",
            "LastModifiedUnixDateTime",
            "CreatedUnixDateTime",
        ] {
            assert!(columns.iter().any(|c| c == name), "FullData lacks {name}");
        }
        assert!(columns_of(&conn, "Legacy_FullData_V1").contains(&"MigrationFailed".to_string()));
        assert!(!columns_of(&conn, "ChunkHash").is_empty());
        assert!(!columns_of(&conn, "BeaconBeam").is_empty());

        let (level, x, z, version, mode, apply): (u8, i32, i32, u8, u8, bool) = conn
            .query_row(
                "SELECT DetailLevel, PosX, PosZ, DataFormatVersion, CompressionMode, ApplyToParent FROM FullData",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .unwrap();
        assert_eq!((level, x, z, version, mode, apply), (0, -3, 7, 2, 4, false));
    }

    /// One region of open air in Morton order, as a void world's area-less region.
    fn void_region(writer: &DhWriter) {
        let mut lod = writer.region_lod_within(-64, 319);
        for column in 0..256usize {
            let (sx, sz) = crate::world_editor::java::morton_16(column);
            for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                lod.ingest_void_chunk(sx * 2 + dx, sz * 2 + dz);
            }
            lod.end_column(column);
        }
        lod.finish();
    }

    /// Level, x, z, ApplyToParent, data, generation steps and mapping of a row.
    type DbRow = (u8, i32, i32, bool, Vec<u8>, Vec<u8>, Vec<u8>);

    fn rows(dir: &Path) -> Vec<DbRow> {
        let conn = Connection::open(dir.join("data").join(DB_NAME)).unwrap();
        let mut stmt = conn
            .prepare("SELECT DetailLevel, PosX, PosZ, ApplyToParent, Data, ColumnGenerationStep, Mapping FROM FullData")
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        rows
    }

    /// The first column of a row's data, as (block, bottom, height) runs top-down.
    fn first_column(data: &[u8], mapping: &[u8]) -> Vec<(String, u16, u16)> {
        let names = encode::tests::read_mapping(&encode::tests::decompress(mapping));
        let mut columns = vec![Vec::new(); encode::COLUMNS];
        encode::tests::read_columns(&encode::tests::decompress(data), &mut columns, 1..63, 1..63);
        columns[encode::index(1, 1)]
            .iter()
            .map(|&(id, height, bottom, _)| (names[id as usize].clone(), bottom, height))
            .collect()
    }

    #[test]
    fn the_world_past_the_area_is_written_at_every_level() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        void_region(&writer);
        let summary = writer.finish(Surroundings::Void).unwrap();
        let rows = rows(dir.path());
        assert_eq!(summary.sections as usize, rows.len());

        // The region's own 85 sections, and only its top one asks DH to propagate.
        let inside =
            |r: &DbRow| r.0 <= 3 && (0..8 >> r.0).contains(&r.1) && (0..8 >> r.0).contains(&r.2);
        assert_eq!(rows.iter().filter(|r| inside(r)).count(), 85);
        assert!(rows.iter().all(|r| r.3 == (r.0 == 3 && inside(r))));

        // Each level reaches as far past the region as DH draws it on its finest preset.
        for level in 0..=SURROUND_TOP_LEVEL {
            let width = 64i64 << level;
            let reach = draw_distance(level).min(SURROUND_REACH) + width;
            let cells = (reach + width - 1) / width;
            let span = -cells..=((7 >> level) + cells);
            let at_level: Vec<_> = rows.iter().filter(|r| r.0 == level).collect();
            let side = span.clone().count();
            assert_eq!(at_level.len(), side * side, "level {level}");
            assert!(at_level
                .iter()
                .all(|r| span.contains(&i64::from(r.1)) && span.contains(&i64::from(r.2))));
        }
        assert_eq!(draw_distance(0), 704);
        assert!(rows.iter().any(|r| r.0 == 0 && r.1 == -12));

        // Every column is open air from the floor to the ceiling, and complete.
        for r in &rows {
            let steps = encode::tests::decompress(&r.5);
            assert!(steps.iter().all(|&s| s == encode::GEN_STEP_LIGHT));
            assert_eq!(
                first_column(&r.4, &r.6),
                [("minecraft:plains_DH-BSW_AIR".to_string(), 0, 384)]
            );
        }
    }

    #[test]
    fn a_flat_world_is_surrounded_by_its_plane() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        void_region(&writer);
        let plane = Surroundings::Plane {
            y: -56,
            block: crate::block_definitions::GRASS_BLOCK,
        };
        writer.finish(plane).unwrap();
        let rows = rows(dir.path());
        let past = rows.iter().find(|r| r.0 == 5).unwrap();
        assert_eq!(
            first_column(&past.4, &past.6),
            [
                ("minecraft:plains_DH-BSW_AIR".to_string(), 9, 375),
                (
                    "minecraft:plains_DH-BSW_minecraft:grass_block".to_string(),
                    8,
                    1
                ),
            ]
        );
    }

    #[test]
    fn areas_far_apart_each_get_their_own_ring() {
        let spans = rings(&[(0, 0), (1_000, 0)], 3, 2);
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[&0], [(-2, 2), (998, 1_002)]);
        assert_eq!(rings(&[(0, 0), (3, 0)], 3, 2)[&-2], [(-2, 5)]);
        // A region is 8 sections wide at level 0, and shares one with its neighbour at level 4.
        let fine = rings(&[(0, 0)], 0, 2);
        assert_eq!((fine.len(), &fine[&9]), (12, &vec![(-2, 9)]));
        assert_eq!(rings(&[(0, 0), (1, 0)], 4, 1)[&0], [(-1, 1)]);
    }

    #[test]
    fn each_section_of_a_region_has_its_own_bit() {
        let mut bits = std::collections::HashSet::new();
        for level in 0..=REGION_LEVEL {
            let side = 8 >> level;
            for x in 0..side {
                for z in 0..side {
                    let (region, bit) = section_bit(level, x - side, z + side);
                    assert_eq!(region, (-1, 1));
                    assert!(bit < 85 && bits.insert(bit));
                }
            }
        }
        assert_eq!(bits.len(), 85);
        assert_eq!(section_bit(0, 9, -1), ((1, -1), 57));
    }

    #[test]
    fn a_region_that_could_not_be_read_is_left_to_dh() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        void_region(&writer);
        writer.leave_region(1, 0);
        writer.finish(Surroundings::Void).unwrap();
        let rows = rows(dir.path());
        // Nothing at levels 0 to 3 over region (1, 0), nor at the coarser sections over it.
        assert!(!rows.iter().any(|r| r.0 <= 3
            && (8 >> r.0..16 >> r.0).contains(&r.1)
            && (0..8 >> r.0).contains(&r.2)));
        assert!(!rows.iter().any(|r| r.0 == 4 && (r.1, r.2) == (0, 0)));
        assert!(rows.iter().any(|r| r.0 == 0 && (r.1, r.2) == (-1, 0)));
    }

    #[test]
    fn nothing_is_written_around_a_world_without_sections() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        drop(writer.region_lod_within(-64, 319));
        assert_eq!(writer.finish(Surroundings::Void).unwrap().sections, 0);
    }

    #[test]
    fn regenerating_replaces_the_old_database() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join(DB_NAME), b"stale").unwrap();
        fs::write(data.join(format!("{DB_NAME}-wal")), b"stale").unwrap();
        let twin_dir = dir.path().join("dimensions/minecraft/overworld/data");
        fs::create_dir_all(&twin_dir).unwrap();
        fs::write(twin_dir.join(DB_NAME), b"stale").unwrap();

        let writer = DhWriter::create(dir.path()).unwrap();
        assert!(!data.join(DB_NAME).exists());
        assert!(!data.join(format!("{DB_NAME}-wal")).exists());
        assert!(!twin_dir.join(DB_NAME).exists());
        writer.finish(Surroundings::Void).unwrap();
        let conn = Connection::open(data.join(DB_NAME)).unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM FullData", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn a_latched_error_discards_the_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let writer = DhWriter::create(dir.path()).unwrap();
        writer.record_error("disk on fire".to_string());
        assert!(writer.finish(Surroundings::Void).is_err());
        let data = dir.path().join("data");
        assert!(!data.join(DB_NAME).exists());
        assert!(!data.join(format!("{DB_NAME}.arnis-tmp")).exists());
    }

    #[test]
    fn an_unfinished_writer_cleans_up_when_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("data").join(format!("{DB_NAME}.arnis-tmp"));
        let writer = DhWriter::create(dir.path()).unwrap();
        assert!(staging.exists());
        drop(writer);
        assert!(!staging.exists());
    }
}
