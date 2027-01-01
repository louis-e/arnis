//! Bedrock Edition .mcworld format world saving.
//!
//! This module handles saving worlds in the Bedrock Edition format,
//! producing .mcworld files that can be imported into Minecraft Bedrock.

use super::bedrock_entities;
use super::common::{BlockStorage, ChunkToModify, SectionToModify, WorldToModify};
use super::WorldMetadata;
use crate::bedrock_block_map::{
    is_waterlogged, potted_plant, to_bedrock_block_with_properties, BedrockBlock,
    BedrockBlockStateValue, BLOCK_STATE_VERSION,
};
use crate::block_definitions::{Block, AIR};
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::LLBBox;
use crate::decals::render::{render, PreviewRaster};
use crate::decals::DecalKey;
use crate::element_processing::signage::SignageContext;
use crate::ground::Ground;
use crate::map_renderer::PreviewAccumulator;
use crate::progress::emit_gui_progress_update;
use crate::world_utils::{check_disk_space, estimated_world_bytes, WorldSizeOptions};

use byteorder::{LittleEndian, WriteBytesExt};
use fastnbt::Value;
use fnv::FnvHashMap;
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use rusty_leveldb::bulk::{install_tables, level_for_size, BulkTable, TableWriter};
use rusty_leveldb::compressor::NoneCompressor;
use rusty_leveldb::env::{Env, FileLock, Logger, RandomAccess};
use rusty_leveldb::{Compressor, CompressorList, Options, PosixDiskEnv};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap as StdHashMap;
use std::fs::{self, File};
use std::io::{Read as IoRead, Write as IoWrite};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use zip::write::SimpleFileOptions;
use zip::CompressionMethod;
use zip::ZipWriter;

/// Error type for Bedrock world saving operations
#[derive(Debug)]
pub enum BedrockSaveError {
    Io(std::io::Error),
    Zip(zip::result::ZipError),
    Serialization(serde_json::Error),
    Database(rusty_leveldb::Status),
    Nbt(String),
}

impl BedrockSaveError {
    /// The cause in a few words, for the GUI's one-line status.
    pub fn reason(&self) -> &'static str {
        use std::io::ErrorKind;
        let kind = match self {
            BedrockSaveError::Io(e) | BedrockSaveError::Zip(zip::result::ZipError::Io(e)) => {
                Some(e.kind())
            }
            BedrockSaveError::Database(s)
                if s.code == rusty_leveldb::StatusCode::PermissionDenied =>
            {
                Some(ErrorKind::PermissionDenied)
            }
            // rusty-leveldb keeps only the message of other io errors.
            BedrockSaveError::Database(s)
                if s.err.contains("os error 28") || s.err.contains("os error 112") =>
            {
                Some(ErrorKind::StorageFull)
            }
            _ => None,
        };
        match (kind, self) {
            (Some(ErrorKind::PermissionDenied), _) => "access denied",
            (Some(ErrorKind::StorageFull), _) => "disk is full",
            (Some(ErrorKind::AlreadyExists), _) => "folder in the way",
            (_, BedrockSaveError::Database(_)) => "LevelDB error",
            (_, BedrockSaveError::Io(_) | BedrockSaveError::Zip(_)) => "file error",
            (_, BedrockSaveError::Serialization(_) | BedrockSaveError::Nbt(_)) => "encoding error",
        }
    }
}

impl std::fmt::Display for BedrockSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BedrockSaveError::Io(err) => {
                write!(f, "I/O error while writing Bedrock world: {err}")
            }
            BedrockSaveError::Zip(err) => {
                write!(f, "Failed to package Bedrock world archive: {err}")
            }
            BedrockSaveError::Serialization(err) => {
                write!(f, "Failed to serialize Bedrock metadata: {err}")
            }
            BedrockSaveError::Database(status) => {
                write!(f, "LevelDB error: {status}")
            }
            BedrockSaveError::Nbt(err) => {
                write!(f, "NBT serialization error: {err}")
            }
        }
    }
}

impl std::error::Error for BedrockSaveError {}

impl From<std::io::Error> for BedrockSaveError {
    fn from(err: std::io::Error) -> Self {
        BedrockSaveError::Io(err)
    }
}

impl From<zip::result::ZipError> for BedrockSaveError {
    fn from(err: zip::result::ZipError) -> Self {
        BedrockSaveError::Zip(err)
    }
}

impl From<serde_json::Error> for BedrockSaveError {
    fn from(err: serde_json::Error) -> Self {
        BedrockSaveError::Serialization(err)
    }
}

impl From<rusty_leveldb::Status> for BedrockSaveError {
    fn from(status: rusty_leveldb::Status) -> Self {
        BedrockSaveError::Database(status)
    }
}

/// Zlib level of the database's blocks.
const BEDROCK_COMPRESSION_LEVEL: u32 = 6;

/// The chunk format of 1.21.120 and later.
const CHUNK_VERSION: u8 = 42;

/// The version the world claims and needs: 1.21.120, the first with chunk format 42.
const SAVED_WITH_VERSION: [i32; 5] = [1, 21, 120, 0, 0];
const SAVED_WITH_INVENTORY_VERSION: &str = "1.21.120";
const SAVED_WITH_PROTOCOL: i32 = 859;

/// The id LevelDB stores with each block compressed as a zlib stream; old worlds hold these.
const ZLIB_COMPRESSOR_ID: u8 = 2;

/// The id of raw deflate, which the game writes and so do we.
const RAW_DEFLATE_COMPRESSOR_ID: u8 = 4;

/// One of Bedrock's two block compressors: deflate, with or without the zlib header.
///
/// The compressor state is built on the first block and kept between blocks: building it,
/// tables and all, costs more than compressing a small block does, and the zlib variant,
/// which only reads, never needs one.
struct DeflateCompressor {
    zlib_header: bool,
    state: RefCell<Option<flate2::Compress>>,
}

impl DeflateCompressor {
    fn new(zlib_header: bool) -> Self {
        Self {
            zlib_header,
            state: RefCell::new(None),
        }
    }
}

fn compression_error(e: impl std::fmt::Display) -> rusty_leveldb::Status {
    rusty_leveldb::Status::new(rusty_leveldb::StatusCode::CompressionError, &e.to_string())
}

impl Compressor for DeflateCompressor {
    fn encode(&self, block: Vec<u8>) -> rusty_leveldb::Result<Vec<u8>> {
        let mut state = self.state.borrow_mut();
        let state = state.get_or_insert_with(|| {
            let level = flate2::Compression::new(BEDROCK_COMPRESSION_LEVEL);
            flate2::Compress::new(level, self.zlib_header)
        });
        state.reset();
        // Blocks of chunk data compress to a fraction; one that does not grows the buffer.
        let mut out = Vec::with_capacity(block.len() / 4 + 64);
        loop {
            let consumed = state.total_in() as usize;
            let before = out.len();
            let status = state
                .compress_vec(&block[consumed..], &mut out, flate2::FlushCompress::Finish)
                .map_err(compression_error)?;
            if status == flate2::Status::StreamEnd {
                return Ok(out);
            }
            if out.len() == out.capacity() {
                out.reserve(out.capacity().max(4096));
            } else if out.len() == before && state.total_in() as usize == consumed {
                return Err(compression_error("deflate stopped making progress"));
            }
        }
    }

    fn decode(&self, block: Vec<u8>) -> rusty_leveldb::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(block.len() * 4);
        let read = if self.zlib_header {
            flate2::read::ZlibDecoder::new(&block[..]).read_to_end(&mut out)
        } else {
            flate2::read::DeflateDecoder::new(&block[..]).read_to_end(&mut out)
        };
        read.map_err(compression_error)?;
        Ok(out)
    }
}

/// LevelDB options for a Bedrock world: the game's block compressors, and file access
/// that waits out a virus scanner. They are not `Send`; each thread builds its own.
fn bedrock_db_options() -> Options {
    let mut compressors = CompressorList::new();
    compressors.set_with_id(0, NoneCompressor);
    compressors.set_with_id(ZLIB_COMPRESSOR_ID, DeflateCompressor::new(true));
    compressors.set_with_id(RAW_DEFLATE_COMPRESSOR_ID, DeflateCompressor::new(false));
    Options {
        compressor_list: Rc::new(compressors),
        compressor: RAW_DEFLATE_COMPRESSOR_ID,
        env: Rc::new(Box::new(MonotonicDiskEnv::new())),
        ..Options::default()
    }
}

/// Tries at a file that a virus scanner or sync client holds for a moment, about 1.5 s in all.
const TRANSIENT_ATTEMPTS: u32 = 10;

/// Whether an error is such a hold. Only Windows refuses a file another process has open.
fn is_transient_io_error(e: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Runs `op` again while `transient` calls its error a passing hold.
fn retry_while<T, E>(
    mut op: impl FnMut() -> Result<T, E>,
    transient: impl Fn(&E) -> bool,
) -> Result<T, E> {
    let mut delay = std::time::Duration::from_millis(10);
    let mut attempt = 1;
    loop {
        match op() {
            Err(e) if attempt < TRANSIENT_ATTEMPTS && transient(&e) => {
                std::thread::sleep(delay);
                delay = (delay * 2).min(std::time::Duration::from_millis(250));
                attempt += 1;
            }
            result => return result,
        }
    }
}

fn retry_transient<T>(op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    retry_while(op, is_transient_io_error)
}

/// An io error as rusty-leveldb reports it, naming the operation and the file.
fn leveldb_status(method: &str, path: &Path, e: std::io::Error) -> rusty_leveldb::Status {
    let mut status = rusty_leveldb::Status::from(e);
    status.err = format!("{method}: {}: {}", status.err, path.display());
    status
}

/// The stock disk env with retries on file opens, renames and deletes, and a monotonic
/// clock, since rusty-leveldb's compaction stats overflow when the wall clock steps back.
/// Nothing compacts while a world is saved any more, but the databases the tests open do.
struct MonotonicDiskEnv {
    inner: PosixDiskEnv,
    epoch: Instant,
}

impl MonotonicDiskEnv {
    fn new() -> Self {
        Self {
            inner: PosixDiskEnv::new(),
            epoch: Instant::now(),
        }
    }
}

impl Env for MonotonicDiskEnv {
    fn open_sequential_file(&self, p: &Path) -> rusty_leveldb::Result<Box<dyn std::io::Read>> {
        retry_transient(|| File::open(p))
            .map(|f| Box::new(f) as Box<dyn std::io::Read>)
            .map_err(|e| leveldb_status("open (seq)", p, e))
    }
    fn open_random_access_file(&self, p: &Path) -> rusty_leveldb::Result<Box<dyn RandomAccess>> {
        retry_transient(|| File::open(p))
            .map(|f| Box::new(f) as Box<dyn RandomAccess>)
            .map_err(|e| leveldb_status("open (randomaccess)", p, e))
    }
    fn open_writable_file(&self, p: &Path) -> rusty_leveldb::Result<Box<dyn IoWrite>> {
        retry_transient(|| {
            fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(p)
        })
        .map(|f| Box::new(f) as Box<dyn IoWrite>)
        .map_err(|e| leveldb_status("open (write)", p, e))
    }
    fn open_appendable_file(&self, p: &Path) -> rusty_leveldb::Result<Box<dyn IoWrite>> {
        retry_transient(|| fs::OpenOptions::new().create(true).append(true).open(p))
            .map(|f| Box::new(f) as Box<dyn IoWrite>)
            .map_err(|e| leveldb_status("open (append)", p, e))
    }
    fn exists(&self, p: &Path) -> rusty_leveldb::Result<bool> {
        self.inner.exists(p)
    }
    fn children(&self, p: &Path) -> rusty_leveldb::Result<Vec<PathBuf>> {
        self.inner.children(p)
    }
    fn size_of(&self, p: &Path) -> rusty_leveldb::Result<usize> {
        self.inner.size_of(p)
    }
    fn delete(&self, p: &Path) -> rusty_leveldb::Result<()> {
        retry_transient(|| fs::remove_file(p)).map_err(|e| leveldb_status("delete", p, e))
    }
    fn mkdir(&self, p: &Path) -> rusty_leveldb::Result<()> {
        self.inner.mkdir(p)
    }
    fn rmdir(&self, p: &Path) -> rusty_leveldb::Result<()> {
        self.inner.rmdir(p)
    }
    fn rename(&self, from: &Path, to: &Path) -> rusty_leveldb::Result<()> {
        retry_transient(|| fs::rename(from, to)).map_err(|e| leveldb_status("rename", from, e))
    }
    fn lock(&self, p: &Path) -> rusty_leveldb::Result<FileLock> {
        // Creating the lock file can meet the same holds; a held lock is LockError.
        retry_while(
            || self.inner.lock(p),
            |e| {
                cfg!(windows)
                    && matches!(
                        e.code,
                        rusty_leveldb::StatusCode::PermissionDenied
                            | rusty_leveldb::StatusCode::IOError
                    )
            },
        )
    }
    fn unlock(&self, l: FileLock) -> rusty_leveldb::Result<()> {
        self.inner.unlock(l)
    }
    fn new_logger(&self, p: &Path) -> rusty_leveldb::Result<Logger> {
        self.inner.new_logger(p)
    }
    fn micros(&self) -> u64 {
        // Offset by one so the first reading is never 0, like a wall clock's.
        self.epoch.elapsed().as_micros() as u64 + 1
    }
    fn sleep_for(&self, micros: u32) {
        self.inner.sleep_for(micros)
    }
}

/// Marks the staging directory as ours. Never packaged, `package_mcworld` names its files.
const STAGING_MARKER: &str = ".arnis-staging";

/// A private staging folder untouched this long belongs to a run that died.
const STALE_STAGING_SECS: u64 = 24 * 60 * 60;

/// The folder a world is assembled in before it is packaged. Removed when dropped.
struct Staging {
    dir: PathBuf,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "Warning: could not remove the Bedrock staging folder '{}': {e}",
                    self.dir.display()
                );
            }
        }
    }
}

/// The local cache, which no sync client watches and which is never a RAM disk.
fn private_staging_root() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("arnis-test-bedrock-staging"));
    }
    dirs::cache_dir().map(|dir| dir.join("arnis").join("bedrock-staging"))
}

/// Removes the staging folders of runs that died, i.e. untouched for a day.
fn remove_stale_staging(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let max_age = std::time::Duration::from_secs(STALE_STAGING_SECS);
    for entry in entries.flatten() {
        let path = entry.path();
        let last_write = [path.clone(), path.join("db")]
            .iter()
            .filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
            .max();
        let stale = last_write
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if stale && path.join(STAGING_MARKER).is_file() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// A LevelDB (key, value) record, and all records for one chunk.
type DbRecord = (Vec<u8>, Vec<u8>);
type ChunkRecords = Vec<DbRecord>;

/// The potted plants of a section by section index.
type PottedPlants = Vec<(usize, BedrockBlock)>;

/// A section in Bedrock's terms: its blocks, the water of waterlogged cells, its pots.
struct BedrockSection {
    palette: Vec<BedrockBlock>,
    indices: Box<[u16; 4096]>,
    water: Option<Box<[bool; 4096]>>,
    pots: PottedPlants,
}

/// Prepares one of the folders a world can be staged in.
type PrepareStaging = fn(&BedrockWriter) -> Result<Staging, BedrockSaveError>;

/// Metadata for Bedrock worlds
#[derive(Serialize)]
struct BedrockMetadata {
    #[serde(flatten)]
    world: WorldMetadata,
    format: &'static str,
    chunk_count: usize,
}

/// Bedrock block state for NBT serialization
#[derive(Serialize)]
struct BedrockBlockState {
    name: String,
    states: BTreeMap<String, Value>,
    version: i32,
}

/// A run of sorted records, split into size-limited, non-overlapping tables.
struct TableRun<'a> {
    path: &'a Path,
    next: &'a AtomicU64,
    sequence: u64,
    limit: usize,
    opts: Options,
    writer: Option<TableWriter>,
    tables: Vec<BulkTable>,
}

impl<'a> TableRun<'a> {
    fn new(path: &'a Path, next: &'a AtomicU64, sequence: u64, limit: usize) -> Self {
        Self {
            path,
            next,
            sequence,
            limit,
            opts: bedrock_db_options(),
            writer: None,
            tables: Vec::new(),
        }
    }

    fn add(&mut self, key: &[u8], value: &[u8]) -> Result<(), BedrockSaveError> {
        let table = match self.writer.as_mut() {
            Some(table) => table,
            None => {
                let number = self.next.fetch_add(1, Ordering::Relaxed);
                self.writer.insert(TableWriter::create(
                    &self.opts,
                    self.path,
                    number,
                    self.sequence,
                )?)
            }
        };
        table.add(key, value)?;
        self.sequence += 1;
        if table.size_estimate() >= self.limit {
            self.close()?;
        }
        Ok(())
    }

    fn close(&mut self) -> Result<(), BedrockSaveError> {
        if let Some(table) = self.writer.take() {
            self.tables.extend(table.finish()?);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<BulkTable>, BedrockSaveError> {
        self.close()?;
        Ok(self.tables)
    }
}

/// Writer for Bedrock Edition worlds
pub struct BedrockWriter {
    mcworld_path: PathBuf,
    /// World position of the ground grid's first cell; the area's corner when unset.
    ground_origin: Option<(i32, i32)>,
    /// Latitude of the area's centre, which picks temperate biome variants.
    center_lat: f64,
    level_name: String,
    spawn_point: Option<(i32, i32)>,
    ground: Option<Arc<Ground>>,
    extend_build_height: bool,
    projection: String,
    scale: f64,
    rotation: f64,
    game_mode: crate::args::GameMode,
    world_time: i64,
    start_with_map: bool,
    mob_spawning: crate::args::MobSpawning,
    size_options: WorldSizeOptions,
    addon: Option<crate::bedrock_addon::Addon>,
    /// The id of the arnismc.com map in the frame at spawn.
    branding_map_id: Option<i32>,
    signage: Option<Arc<SignageContext>>,
    preview: Option<Arc<PreviewAccumulator>>,
}

impl BedrockWriter {
    /// Creates a new BedrockWriter
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        output_path: PathBuf,
        level_name: String,
        spawn_point: Option<(i32, i32)>,
        ground: Option<Arc<Ground>>,
        extend_build_height: bool,
        projection: String,
        scale: f64,
        game_mode: crate::args::GameMode,
        world_time: i64,
        start_with_map: bool,
    ) -> Self {
        let mcworld_path = if output_path.extension().is_some_and(|ext| ext == "mcworld") {
            output_path
        } else {
            append_mcworld_extension(&output_path)
        };

        Self {
            mcworld_path,
            ground_origin: None,
            center_lat: 0.0,
            level_name,
            spawn_point,
            ground,
            extend_build_height,
            projection,
            scale,
            rotation: 0.0,
            game_mode,
            world_time,
            start_with_map,
            mob_spawning: crate::args::MobSpawning::Off,
            size_options: WorldSizeOptions::default(),
            addon: None,
            branding_map_id: None,
            signage: None,
            preview: None,
        }
    }

    /// The arnismc.com map a frame of the world holds, to write its image.
    pub fn with_branding_map(mut self, id: Option<i32>) -> Self {
        self.branding_map_id = id;
        self
    }

    pub fn with_signage(
        mut self,
        signage: Option<Arc<SignageContext>>,
        preview: Option<Arc<PreviewAccumulator>>,
    ) -> Self {
        self.signage = signage;
        self.preview = preview;
        self
    }

    /// Packs to ship inside the world, as the moving vehicles.
    pub fn with_addon(mut self, addon: Option<crate::bedrock_addon::Addon>) -> Self {
        self.addon = addon;
        self
    }

    /// Where the ground grid starts, which the biomes and the spawn height read it from.
    pub fn with_ground_origin(mut self, origin: (i32, i32)) -> Self {
        self.ground_origin = Some(origin);
        self
    }

    /// What spawns on its own, which also picks the difficulty.
    pub fn with_mob_spawning(mut self, mobs: crate::args::MobSpawning) -> Self {
        self.mob_spawning = mobs;
        self
    }

    /// Clockwise degrees the world is turned against the map, for metadata.json.
    pub fn with_rotation(mut self, rotation: f64) -> Self {
        self.rotation = rotation;
        self
    }

    /// The run's options, which size the world for the staging check.
    pub fn with_size_options(mut self, options: WorldSizeOptions) -> Self {
        self.size_options = options;
        self
    }

    /// Writes the world to disk and returns the archive it went to.
    pub fn write_world(
        &mut self,
        world: &WorldToModify,
        xzbbox: &XZBBox,
        llbbox: &LLBBox,
    ) -> Result<PathBuf, BedrockSaveError> {
        self.ground_origin
            .get_or_insert((xzbbox.min_x(), xzbbox.min_z()));
        self.center_lat = (llbbox.min().lat() + llbbox.max().lat()) * 0.5;
        self.remove_legacy_staging();
        let staging = self.stage_world(world, xzbbox, llbbox)?;

        emit_gui_progress_update(98.0, "Saving Bedrock world...");
        let archive = self.package_mcworld(&staging.dir)?;

        emit_gui_progress_update(99.0, "Saving Bedrock world...");
        drop(staging);
        Ok(archive)
    }

    /// Assembles the world in the private staging folder, or beside the archive if that fails
    /// or the cache drive is short of room.
    fn stage_world(
        &self,
        world: &WorldToModify,
        xzbbox: &XZBBox,
        llbbox: &LLBBox,
    ) -> Result<Staging, BedrockSaveError> {
        let candidates: [(PrepareStaging, bool); 2] = [
            (Self::private_staging, self.private_staging_fits(xzbbox)),
            (Self::staging_beside_archive, true),
        ];
        // The first failure is reported: the fallback's own trouble rarely explains it.
        let mut failure = None;
        for (prepare, _) in candidates.into_iter().filter(|&(_, usable)| usable) {
            let staging = match prepare(self) {
                Ok(staging) => staging,
                Err(e) => {
                    eprintln!("Warning: could not create a Bedrock staging folder: {e}");
                    failure.get_or_insert(e);
                    continue;
                }
            };
            match self.write_staging(&staging.dir, world, xzbbox, llbbox) {
                Ok(()) => return Ok(staging),
                // Only the disk can fail differently somewhere else.
                Err(e @ (BedrockSaveError::Io(_) | BedrockSaveError::Database(_))) => {
                    eprintln!(
                        "Warning: staging the Bedrock world in '{}' failed: {e}",
                        staging.dir.display()
                    );
                    failure.get_or_insert(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(failure.expect("at least one staging candidate"))
    }

    fn write_staging(
        &self,
        dir: &Path,
        world: &WorldToModify,
        xzbbox: &XZBBox,
        llbbox: &LLBBox,
    ) -> Result<(), BedrockSaveError> {
        fs::write(dir.join("levelname.txt"), &self.level_name)?;

        emit_gui_progress_update(91.0, "Saving Bedrock world...");
        self.write_level_dat(dir, xzbbox)?;

        emit_gui_progress_update(92.0, "Saving Bedrock world...");
        self.write_chunks_to_db(dir, world)?;

        emit_gui_progress_update(97.0, "Saving Bedrock world...");
        self.write_metadata(dir, world, xzbbox, llbbox)
    }

    /// Whether the cache drive, which the run's own disk check never measured, takes this world.
    fn private_staging_fits(&self, xzbbox: &XZBBox) -> bool {
        let Some(root) = private_staging_root() else {
            return true;
        };
        let km2 = xzbbox.bounding_rect().total_blocks() as f64 / 1e6;
        let options = WorldSizeOptions {
            tall: self.extend_build_height,
            ..self.size_options
        };
        let bound = estimated_world_bytes(km2, super::WorldFormat::BedrockMcWorld, options);
        check_disk_space(&root, bound).is_ok()
    }

    /// A fresh folder in the local cache, away from a Desktop that OneDrive syncs.
    fn private_staging(&self) -> Result<Staging, BedrockSaveError> {
        let root = private_staging_root().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no cache directory")
        })?;
        fs::create_dir_all(&root)?;
        remove_stale_staging(&root);
        let dir = root.join(format!("world-{}", crate::world_utils::unique_suffix()));
        fs::create_dir(&dir)?;
        let staging = Staging { dir };
        fs::write(staging.dir.join(STAGING_MARKER), b"")?;
        Ok(staging)
    }

    /// `<name>.mcworld.staging`, never the bare name, which unpacking the archive creates.
    fn staging_beside_archive(&self) -> Result<Staging, BedrockSaveError> {
        let dir = self.beside_archive_staging_dir();
        if dir.exists() {
            if !is_arnis_staging_dir(&dir) {
                return Err(BedrockSaveError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "'{}' already exists and was not created by Arnis. \
                         Rename or move it, or choose a different Bedrock save path.",
                        dir.display()
                    ),
                )));
            }
            fs::remove_dir_all(&dir)?;
        }
        fs::create_dir_all(&dir)?;
        let staging = Staging { dir };
        fs::write(staging.dir.join(STAGING_MARKER), b"")?;
        Ok(staging)
    }

    fn beside_archive_staging_dir(&self) -> PathBuf {
        let mut staging = self.mcworld_path.clone().into_os_string();
        staging.push(".staging");
        PathBuf::from(staging)
    }

    /// Removes marked staging folders earlier runs left beside the archive.
    fn remove_legacy_staging(&self) {
        for dir in [
            self.mcworld_path.with_extension(""),
            self.beside_archive_staging_dir(),
        ] {
            if dir.join(STAGING_MARKER).is_file() {
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }

    fn write_level_dat(&self, dir: &Path, xzbbox: &XZBBox) -> Result<(), BedrockSaveError> {
        // Create a complete level.dat for Bedrock with all required fields
        // The format is: 8 bytes header + NBT data
        // Header: version (4 bytes LE) + length (4 bytes LE)

        // Use custom spawn point if provided, otherwise center of bbox
        let (spawn_x, spawn_z) = self.spawn_point.unwrap_or_else(|| xzbbox.center_spawn());

        // Calculate spawn Y from ground elevation data, or default to 64
        let spawn_y = self
            .ground
            .as_ref()
            .map(|ground| {
                // Ground elevation data is indexed from the ground grid's origin
                let (origin_x, origin_z) = self
                    .ground_origin
                    .unwrap_or((xzbbox.min_x(), xzbbox.min_z()));
                let rel_x = spawn_x - origin_x;
                let rel_z = spawn_z - origin_z;
                let coord = crate::coordinate_system::cartesian::XZPoint::new(rel_x, rel_z);
                ground.level(coord) + 3 // Add 3 blocks above ground for safety
            })
            .unwrap_or(64);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        let mobs = self.mob_spawning;

        // Build complete level.dat NBT structure
        let level_dat = BedrockLevelDat {
            // Version information - critical for Bedrock to recognize the world
            storage_version: 10,
            network_version: SAVED_WITH_PROTOCOL,
            world_version: 1,
            inventory_version: SAVED_WITH_INVENTORY_VERSION.to_string(),
            last_opened_with_version: SAVED_WITH_VERSION.to_vec(),
            minimum_compatible_client_version: SAVED_WITH_VERSION.to_vec(),

            // World identity
            level_name: self.level_name.clone(),
            random_seed: crate::world_utils::new_level_seed(),

            // Spawn location (Y derived from terrain elevation)
            spawn_x,
            spawn_y,
            spawn_z,

            // World generation - Flat/Void world
            generator: 2, // Flat
            flat_world_layers: r#"{"biome_id":1,"encoding_version":6,"preset_id":"TheVoid","world_version":"version.post_1_18"}"#.to_string(),
            spawn_mobs: mobs.spawns(),

            // Game settings
            game_type: self.game_mode.bedrock_game_type(),
            difficulty: mobs.bedrock_difficulty(),
            force_game_type: false,

            // Time
            last_played: now,
            time: self.world_time,
            current_tick: 0,

            // Cheats and commands
            commands_enabled: true,
            cheats_enabled: true,
            command_blocks_enabled: true,
            command_block_output: true,

            // Multiplayer
            multiplayer_game: true,
            multiplayer_game_intent: true,
            lan_broadcast: true,
            lan_broadcast_intent: true,
            xbl_broadcast_intent: 3,
            platform_broadcast_intent: 3,
            platform: 2,

            // Game rules
            do_daylight_cycle: true,
            do_weather_cycle: true,
            do_mob_spawning: mobs.spawns(),
            do_mob_loot: true,
            do_tile_drops: true,
            do_entity_drops: true,
            do_fire_tick: true,
            // Off with monsters, so creepers and endermen leave the city standing.
            mob_griefing: !mobs.monsters(),
            natural_regeneration: true,
            pvp: true,
            keep_inventory: false,
            send_command_feedback: true,
            show_coordinates: false,
            show_death_messages: true,
            tnt_explodes: true,
            respawn_blocks_explode: true,
            projectiles_can_break_blocks: true,

            // Damage settings
            drowning_damage: true,
            fall_damage: true,
            fire_damage: true,
            freeze_damage: true,

            // Weather
            rain_level: 0.0,
            rain_time: 100000,
            lightning_level: 0.0,
            lightning_time: 100000,

            // Misc settings
            nether_scale: 8,
            spawn_radius: 0,
            random_tick_speed: 1,
            function_command_limit: 10000,
            max_command_chain_length: 65535,
            server_chunk_tick_range: 4,
            limited_world_depth: 16,
            limited_world_width: 16,
            limited_world_origin_x: spawn_x,
            limited_world_origin_y: 64,
            limited_world_origin_z: spawn_z,
            world_start_count: 0xFFFFFFFE_u64 as i64, // Special value for new worlds

            // Boolean flags
            bonus_chest_enabled: false,
            bonus_chest_spawned: false,
            has_been_loaded_in_creative: true,
            has_locked_behavior_pack: false,
            has_locked_resource_pack: false,
            immutable_world: false,
            is_from_locked_template: false,
            is_from_world_template: false,
            is_single_use_world: false,
            is_world_template_option_locked: false,
            texture_packs_required: false,
            use_msa_gamertags_only: false,
            center_maps_to_origin: false,
            confirmed_platform_locked_content: false,
            education_features_enabled: false,
            start_with_map_enabled: self.start_with_map,
            requires_copied_pack_removal_check: false,
            spawn_v1_villagers: false,
            is_hardcore: false,
            is_created_in_editor: false,
            is_exported_from_editor: false,
            is_random_seed_allowed: false,
            has_uncomplete_world_file_on_disk: false,
            player_has_died: false,
            do_insomnia: true,
            do_immediate_respawn: false,
            do_limited_crafting: false,
            recipes_unlock: true,
            show_tags: true,
            show_recipe_messages: true,
            show_border_effect: true,
            show_days_played: false,
            // 26.30 replaced it with playerwaypoints and migrates it.
            locator_bar: true,
            tnt_explosion_drop_decay: true,
            // The tall pack needs no experiment since Custom Biomes left it in 1.21.110.
            experiments: BedrockExperiments {
                experiments_ever_used: false,
                saved_with_toggled_experiments: false,
            },

            // Editor
            editor_world_type: 0,
            edu_offer: 0,

            // Override
            biome_override: "".to_string(),
            prid: "".to_string(),

            // Player sleeping
            players_sleeping_percentage: 100,

            // Permissions
            permissions_level: 0,
            player_permissions_level: 1,

            // Daylight cycle
            daylight_cycle: 0,
        };

        let nbt_bytes = nbtx::to_le_bytes(&level_dat)
            .map_err(|e| BedrockSaveError::Nbt(format!("level.dat: {e}")))?;

        // Write with header
        let mut file = File::create(dir.join("level.dat"))?;
        // Storage version: 10 (current Bedrock format)
        file.write_u32::<LittleEndian>(10)?;
        // Length of NBT data
        file.write_u32::<LittleEndian>(nbt_bytes.len() as u32)?;
        file.write_all(&nbt_bytes)?;

        Ok(())
    }

    /// Writes every chunk into a new LevelDB under `dir/db`.
    ///
    /// The database is bulk loaded: LevelDB keeps its tables sorted by key, so the chunks
    /// are put in key order, cut into runs, and each run is encoded, compressed and written
    /// as tables of its own on a worker thread. Nothing goes through a write-ahead log, a
    /// memtable or a compaction, and only the chunk a thread is encoding is held encoded.
    fn write_chunks_to_db(
        &self,
        dir: &Path,
        world: &WorldToModify,
    ) -> Result<(), BedrockSaveError> {
        let db_path = dir.join("db");
        retry_transient(|| fs::create_dir_all(&db_path))?;

        let chunks = sorted_chunks(world);

        let progress = SaveProgress::new(chunks.len());
        let chunks_per_run = chunks_per_run(chunks.len(), rayon::current_num_threads());
        let tables = self.write_tables(
            &db_path,
            &chunks,
            chunks_per_run,
            MAX_TABLE_BYTES,
            &progress,
        )?;

        let total_bytes: u64 = tables.iter().map(|table| table.size() as u64).sum();
        install_tables(
            &bedrock_db_options(),
            &db_path,
            level_for_size(total_bytes),
            tables,
        )?;
        progress
            .bar
            .finish_with_message("Chunks written to LevelDB");
        Ok(())
    }

    /// Writes `chunks`, which are in key order, as tables under `db_path`, a run of
    /// `chunks_per_run` to a worker. A table is closed once it holds `max_table_bytes`.
    fn write_tables(
        &self,
        db_path: &Path,
        chunks: &[(i32, i32, &ChunkToModify)],
        chunks_per_run: usize,
        max_table_bytes: usize,
        progress: &SaveProgress,
    ) -> Result<Vec<BulkTable>, BedrockSaveError> {
        let next_table = AtomicU64::new(1);
        // A table's key range cannot straddle the maps. All map keys start with
        // "map_", which as a little-endian chunk X is outside the playable world.
        // Leave that interval free until we know which frames survived placement.
        let split = chunks.partition_point(|&(x, _, _)| x.to_le_bytes() < *b"map_");
        let (left, right) = chunks.split_at(split);
        let runs = left
            .par_chunks(chunks_per_run)
            .chain(right.par_chunks(chunks_per_run))
            .enumerate()
            .map(|(run, chunks)| {
                let first_sequence = (run * chunks_per_run * SEQUENCES_PER_CHUNK) as u64 + 1;
                let mut out = TableRun::new(db_path, &next_table, first_sequence, max_table_bytes);
                let mut used = BTreeSet::new();
                for &(x, z, chunk) in chunks {
                    let mut records = self.encode_chunk_records(x, z, chunk, &mut used)?;
                    records.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                    for (key, value) in records {
                        out.add(&key, &value)?;
                    }
                    progress.chunk_done();
                }
                Ok((out.finish()?, used))
            })
            .collect::<Result<Vec<_>, BedrockSaveError>>()?;
        let first_map_sequence = (runs.len() * chunks_per_run * SEQUENCES_PER_CHUNK) as u64 + 1;
        let mut tables = Vec::new();
        let mut used = BTreeSet::new();
        for (run, ids) in runs {
            tables.extend(run);
            used.extend(ids);
        }
        let mut maps = TableRun::new(db_path, &next_table, first_map_sequence, max_table_bytes);
        self.write_maps(&mut maps, &used)?;
        tables.extend(maps.finish()?);
        Ok(tables)
    }

    /// LevelDB sorts decimal map ids as bytes. Sort references, never images:
    /// the full set of raw RGBA tiles could take nearly two gigabytes.
    fn write_maps(
        &self,
        out: &mut TableRun<'_>,
        used: &BTreeSet<i32>,
    ) -> Result<(), BedrockSaveError> {
        let mut tiles = Vec::new();
        if let Some(id) = self.branding_map_id {
            tiles.push((id, None));
        }
        if let Some(ctx) = &self.signage {
            for (key, entry) in ctx.registry.iter() {
                for row in 0..entry.rows {
                    for col in 0..entry.cols {
                        let id = entry.tile_id(col, row);
                        if used.contains(&id) {
                            tiles.push((id, Some((key, col, row))));
                        }
                    }
                }
            }
        }
        tiles.sort_by_cached_key(|(id, _)| id.to_string());
        let mut panel = None;
        for (id, tile) in tiles {
            let rgba = if let Some((key, col, row)) = tile {
                if panel.as_ref().map(|(k, _)| *k) != Some(key) {
                    let raster = match (key, &self.preview) {
                        (DecalKey::LocalMap { .. }, Some(p)) => Some(PreviewRaster {
                            img: p.render_image(),
                            min_x: p.min_x(),
                            min_z: p.min_z(),
                            step: p.step(),
                        }),
                        _ => None,
                    };
                    panel = Some((key, render(key, raster.as_ref())));
                }
                panel.as_ref().unwrap().1.tile_rgba(col, row)
            } else {
                match crate::map_item::branding_map_rgba() {
                    Ok(rgba) => rgba,
                    Err(e) => {
                        eprintln!("Warning: Failed to create arnismc.com map: {e}");
                        continue;
                    }
                }
            };
            let (key, map) = bedrock_entities::map_record(id, rgba);
            let value =
                nbtx::to_le_bytes(&map).map_err(|e| BedrockSaveError::Nbt(format!("map: {e}")))?;
            out.add(&key, &value)?;
        }
        Ok(())
    }

    /// Encodes every LevelDB record for one chunk: version, Data3D, subchunks, then entities.
    fn encode_chunk_records(
        &self,
        abs_chunk_x: i32,
        abs_chunk_z: i32,
        chunk: &ChunkToModify,
        used_maps: &mut BTreeSet<i32>,
    ) -> Result<ChunkRecords, BedrockSaveError> {
        let chunk_pos = (abs_chunk_x, abs_chunk_z);
        let mut records: ChunkRecords = Vec::with_capacity(chunk.sections.len() + 4);

        // Chunk format 42, current since 1.21.120.
        records.push((
            build_chunk_key_bytes(chunk_pos, KeyTypeTag::Version, None),
            vec![CHUNK_VERSION],
        ));
        // Fully generated, so the game neither populates nor regenerates the chunk.
        records.push((
            build_chunk_key_bytes(chunk_pos, KeyTypeTag::FinalizedState, None),
            2i32.to_le_bytes().to_vec(),
        ));
        // Data3D (heightmap + biomes), required for a valid chunk.
        records.push((
            build_chunk_key_bytes(chunk_pos, KeyTypeTag::Data3D, None),
            self.create_data3d(abs_chunk_x, abs_chunk_z, chunk),
        ));
        // Frames are blocks. Preserve walls and other solid blocks, even when
        // another element was placed after the sign.
        let (bottom, top) = self.section_span();
        // Only frames are written here, so an entity that does not read back is passed over.
        let mut frames: Vec<_> = chunk
            .entities
            .iter()
            .filter_map(|e| e.decode().ok())
            .filter_map(|e| bedrock_entities::item_frame(&e))
            .filter(|((x, y, z), _, _)| {
                x >> 4 == abs_chunk_x
                    && z >> 4 == abs_chunk_z
                    && (bottom..=top).contains(&(y >> 4))
                    && chunk
                        .get_block((x & 15) as u8, *y, (z & 15) as u8)
                        .is_none_or(|b| b == AIR || super::is_passable_cover(b.name()))
            })
            .collect();
        // The spawn display is added last. Give it first claim on its cell
        // without changing the order of the other frames or saving a losing map.
        if let Some(id) = self.branding_map_id {
            if let Some(i) = frames
                .iter()
                .position(|(_, _, frame)| bedrock_entities::frame_map_id(frame) == Some(id))
            {
                frames[..=i].rotate_right(1);
            }
        }
        let mut frame_cells = std::collections::HashSet::new();
        frames.retain(|(pos, _, _)| frame_cells.insert(*pos));
        let mut overrides: StdHashMap<i8, StdHashMap<usize, BedrockBlock>> = StdHashMap::new();
        for ((x, y, z), block, entity) in &frames {
            if let Some(id) = bedrock_entities::frame_map_id(entity) {
                used_maps.insert(id);
            }
            let index =
                (y.rem_euclid(16) * 256 + z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize;
            overrides
                .entry((y >> 4) as i8)
                .or_default()
                .insert(index, block.clone());
        }

        // Subchunks.
        let mut pots = Vec::new();
        for (section_y, section) in chunk.sections.iter() {
            let (bytes, section_pots) =
                self.encode_subchunk(section, section_y, overrides.get(&section_y))?;
            pots.extend(section_pots.into_iter().map(|(index, plant)| {
                let (x, z) = ((index % 16) as i32, (index / 16 % 16) as i32);
                let y = i32::from(section_y) * 16 + (index / 256) as i32;
                ((abs_chunk_x * 16 + x, y, abs_chunk_z * 16 + z), plant)
            }));
            records.push((
                build_chunk_key_bytes(chunk_pos, KeyTypeTag::SubChunkPrefix, Some(section_y)),
                bytes,
            ));
        }

        // A frame at y=16n can be the only block in the next subchunk.
        for (&y, cells) in &overrides {
            if chunk.sections.get(y).is_none() {
                let (bytes, _) =
                    self.encode_subchunk(&SectionToModify::default(), y, Some(cells))?;
                records.push((
                    build_chunk_key_bytes(chunk_pos, KeyTypeTag::SubChunkPrefix, Some(y)),
                    bytes,
                ));
            }
        }

        // No entity record: the Java entities other than frames have no Bedrock form.
        let mut block_entities = Vec::new();
        if let Some(Value::List(list)) = chunk.other.get("block_entities") {
            for be in dedup_compound_list(list) {
                let Value::Compound(be) = be else { continue };
                let block = get_entity_coords(&be)
                    .and_then(|(x, y, z)| chunk.get_block((x & 15) as u8, y, (z & 15) as u8));
                block_entities.extend(bedrock_entities::block_entity(&be, block));
            }
        }
        block_entities.extend(frames.into_iter().map(|(_, _, be)| be));
        block_entities.extend(
            pots.into_iter()
                .map(|(pos, plant)| bedrock_entities::flower_pot(pos, &plant)),
        );
        if !block_entities.is_empty() {
            // Concatenated compounds, no list around them.
            let mut data: Vec<u8> = Vec::new();
            for compound in &mut block_entities {
                strip_empty_lists(compound);
                let bytes = nbtx::to_le_bytes(&*compound)
                    .map_err(|e| BedrockSaveError::Nbt(format!("block entity compound: {e}")))?;
                data.extend_from_slice(&bytes);
            }
            records.push((
                build_chunk_key_bytes(chunk_pos, KeyTypeTag::BlockEntity, None),
                data,
            ));
        }

        Ok(records)
    }

    /// A heightmap, then one biome storage per subchunk of the dimension from the bottom.
    fn create_data3d(&self, abs_chunk_x: i32, abs_chunk_z: i32, chunk: &ChunkToModify) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(512 + 64);
        for height in column_heights(chunk) {
            buffer.extend_from_slice(&height.to_le_bytes());
        }

        let origin = self.ground_origin.unwrap_or_default();
        let names = crate::biome::chunk_biome_names(
            abs_chunk_x,
            abs_chunk_z,
            self.ground.as_deref(),
            self.center_lat,
            origin,
        );
        // Biomes do not change with height, so the rest say "same as below".
        write_biome_storage(&mut buffer, &names.map(bedrock_biome_id));
        let (min_section, max_section) = self.section_span();
        buffer.extend(std::iter::repeat_n(
            0xFF,
            (max_section - min_section) as usize,
        ));
        buffer
    }

    /// The lowest and highest subchunk of the overworld, with the tall pack's bounds.
    fn section_span(&self) -> (i32, i32) {
        if self.extend_build_height {
            (-32, 31)
        } else {
            (-4, 19)
        }
    }

    /// Encode a section into Bedrock subchunk format
    fn encode_subchunk(
        &self,
        section: &SectionToModify,
        y_index: i8,
        overrides: Option<&StdHashMap<usize, BedrockBlock>>,
    ) -> Result<(Vec<u8>, PottedPlants), BedrockSaveError> {
        let mut buffer = Vec::with_capacity(1024);
        let section = self.build_palette_and_indices(section, overrides);

        // Format 9, one or two storage layers, then the Y index.
        buffer.extend_from_slice(&[
            9,
            if section.water.is_some() { 2 } else { 1 },
            y_index as u8,
        ]);

        write_block_storage(&mut buffer, &section.palette, |i| {
            u32::from(section.indices[i])
        })?;
        // Water in the second layer, as Bedrock keeps a waterlogged block's water.
        if let Some(water) = &section.water {
            let palette = [
                BedrockBlock::simple("air"),
                BedrockBlock::with_states(
                    "water",
                    vec![("liquid_depth", BedrockBlockStateValue::Int(0))],
                ),
            ];
            write_block_storage(&mut buffer, &palette, |i| u32::from(water[i]))?;
        }

        Ok((buffer, section.pots))
    }

    /// Converts a section to Bedrock's XZY order: internal index y*256 + z*16 + x, Bedrock
    /// index x*256 + z*16 + y.
    fn build_palette_and_indices(
        &self,
        section: &SectionToModify,
        overrides: Option<&StdHashMap<usize, BedrockBlock>>,
    ) -> BedrockSection {
        let mut palette: Vec<BedrockBlock> = Vec::new();
        let mut palette_map: StdHashMap<BedrockBlock, u16> = StdHashMap::new();
        let mut indices = Box::new([0u16; 4096]);
        let mut water = Box::new([false; 4096]);
        let mut pots = Vec::new();

        // Air comes first, as the game writes it.
        palette_slot(&mut palette, &mut palette_map, BedrockBlock::simple("air"));

        // One block throughout, e.g. stone underground or the sky: converted once.
        if let BlockStorage::Uniform(block) = section.storage {
            if section.properties.is_empty() && overrides.is_none() && potted_plant(block).is_none()
            {
                let idx = palette_slot(
                    &mut palette,
                    &mut palette_map,
                    to_bedrock_block_with_properties(block, None),
                );
                let wet = is_waterlogged(block, None);
                return BedrockSection {
                    palette,
                    indices: Box::new([idx; 4096]),
                    water: wet.then(|| Box::new([true; 4096])),
                    pots,
                };
            }
        }

        // Identical property compounds share one Arc, so its address stands for the compound.
        let mut converted: FnvHashMap<(Block, usize), (u16, bool, bool)> = FnvHashMap::default();
        converted.insert((AIR, 0), (0, false, false));
        // Most cells repeat the one before them, which saves the lookup.
        let mut last = ((AIR, 0usize), (0u16, false, false));
        // Few cells carry properties, and asking the map about each of the 4096 is a hash
        // apiece, so the ones that do are marked first.
        let mut has_properties = [false; 4096];
        for &index in section.properties.keys() {
            if let Some(cell) = has_properties.get_mut(index) {
                *cell = true;
            }
        }
        for x in 0..16usize {
            for z in 0..16usize {
                for y in 0..16usize {
                    let internal_idx = y * 256 + z * 16 + x;
                    let bedrock_idx = x * 256 + z * 16 + y;
                    if let Some(frame) = overrides.and_then(|o| o.get(&internal_idx)) {
                        indices[bedrock_idx] =
                            palette_slot(&mut palette, &mut palette_map, frame.clone());
                        continue;
                    }
                    let block = section.get_block_at_index(internal_idx);
                    let properties = if has_properties[internal_idx] {
                        section.properties.get(&internal_idx)
                    } else {
                        None
                    };
                    let key = (block, properties.map_or(0, |p| Arc::as_ptr(p) as usize));
                    if key != last.0 {
                        let entry = *converted.entry(key).or_insert_with(|| {
                            let properties = properties.map(|p| p.as_ref());
                            let bedrock_block = to_bedrock_block_with_properties(block, properties);
                            (
                                palette_slot(&mut palette, &mut palette_map, bedrock_block),
                                is_waterlogged(block, properties),
                                potted_plant(block).is_some(),
                            )
                        });
                        last = (key, entry);
                    }
                    let (idx, wet, potted) = last.1;
                    indices[bedrock_idx] = idx;
                    water[bedrock_idx] = wet;
                    if potted {
                        pots.extend(potted_plant(block).map(|plant| (internal_idx, plant)));
                    }
                }
            }
        }

        let any_water = water.iter().any(|&w| w);
        BedrockSection {
            palette,
            indices,
            water: any_water.then_some(water),
            pots,
        }
    }

    fn write_metadata(
        &self,
        dir: &Path,
        world: &WorldToModify,
        xzbbox: &XZBBox,
        llbbox: &LLBBox,
    ) -> Result<(), BedrockSaveError> {
        let chunk_count = world
            .regions
            .values()
            .map(|region| region.chunks.len())
            .sum();

        let metadata = BedrockMetadata {
            world: WorldMetadata {
                min_mc_x: xzbbox.min_x(),
                max_mc_x: xzbbox.max_x(),
                min_mc_z: xzbbox.min_z(),
                max_mc_z: xzbbox.max_z(),
                min_geo_lat: llbbox.min().lat(),
                max_geo_lat: llbbox.max().lat(),
                min_geo_lon: llbbox.min().lng(),
                max_geo_lon: llbbox.max().lng(),
                projection: self.projection.clone(),
                scale: self.scale,
                rotation: self.rotation,
            },
            format: "bedrock-mcworld",
            chunk_count,
        };

        let metadata_bytes = serde_json::to_vec_pretty(&metadata)?;
        let metadata_path = dir.join("metadata.json");
        let mut file = File::create(metadata_path)?;
        file.write_all(&metadata_bytes)?;
        Ok(())
    }

    /// Packages the staging folder beside the archive and renames it into place, so a
    /// failure leaves the previous archive of the same name as it was. Returns where it went.
    fn package_mcworld(&self, dir: &Path) -> Result<PathBuf, BedrockSaveError> {
        let mut part = self.mcworld_path.clone().into_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        let result = self
            .write_mcworld_archive(dir, &part)
            .and_then(|()| place_archive(&part, &self.mcworld_path));
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    fn write_mcworld_archive(&self, dir: &Path, archive: &Path) -> Result<(), BedrockSaveError> {
        let file = File::create(archive)?;
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        // Add top-level files
        for file_name in ["levelname.txt", "metadata.json", "level.dat"] {
            let path = dir.join(file_name);
            if path.exists() {
                writer.start_file(file_name, options)?;
                let contents = retry_transient(|| fs::read(&path))?;
                writer.write_all(&contents)?;
            }
        }

        // Add world_icon.jpeg from embedded assets
        const WORLD_ICON: &[u8] = include_bytes!("../../assets/minecraft/world_icon.jpeg");
        writer.start_file("world_icon.jpeg", options)?;
        writer.write_all(WORLD_ICON)?;

        let mut behavior_packs: Vec<&str> = Vec::new();
        if self.extend_build_height {
            const BP_MANIFEST: &[u8] =
                include_bytes!("../../assets/minecraft/bp_tall/manifest.json");
            const BP_OVERWORLD: &[u8] =
                include_bytes!("../../assets/minecraft/bp_tall/dimensions/overworld.json");
            // Must match header.uuid in bp_tall/manifest.json.
            const BP_HEADER_UUID: &str = "a7f3b2e0-8c4d-4e92-9b1a-3d7f5c8e4a61";

            writer.add_directory("behavior_packs/", options)?;
            writer.add_directory("behavior_packs/arnis_tall/", options)?;
            writer.add_directory("behavior_packs/arnis_tall/dimensions/", options)?;

            writer.start_file("behavior_packs/arnis_tall/manifest.json", options)?;
            writer.write_all(BP_MANIFEST)?;

            writer.start_file(
                "behavior_packs/arnis_tall/dimensions/overworld.json",
                options,
            )?;
            writer.write_all(BP_OVERWORLD)?;
            behavior_packs.push(BP_HEADER_UUID);
        }

        let mut resource_packs: Vec<&str> = Vec::new();
        if let Some(addon) = &self.addon {
            // Folders get entries of their own, as the tall pack's do.
            let mut folders: BTreeSet<String> = BTreeSet::new();
            for (root, pack) in [
                ("behavior_packs", &addon.behavior),
                ("resource_packs", &addon.resources),
            ] {
                for (path, _) in &pack.files {
                    let full = format!("{root}/{}/{path}", pack.folder);
                    let mut end = 0;
                    while let Some(slash) = full[end..].find('/') {
                        end += slash + 1;
                        folders.insert(full[..end].to_string());
                    }
                }
            }
            if self.extend_build_height {
                folders.remove("behavior_packs/");
            }
            for folder in &folders {
                writer.add_directory(folder.as_str(), options)?;
            }
            for (root, pack) in [
                ("behavior_packs", &addon.behavior),
                ("resource_packs", &addon.resources),
            ] {
                for (path, bytes) in &pack.files {
                    writer.start_file(format!("{root}/{}/{path}", pack.folder), options)?;
                    writer.write_all(bytes)?;
                }
            }
            behavior_packs.push(&addon.behavior.id);
            resource_packs.push(&addon.resources.id);
        }
        for (file, ids) in [
            ("world_behavior_packs.json", &behavior_packs),
            ("world_resource_packs.json", &resource_packs),
        ] {
            if ids.is_empty() {
                continue;
            }
            let list: Vec<String> = ids
                .iter()
                .map(|id| format!(r#"{{"pack_id":"{id}","version":[1,0,0]}}"#))
                .collect();
            writer.start_file(file, options)?;
            writer.write_all(format!("[{}]", list.join(",")).as_bytes())?;
        }

        // Add db directory and its contents
        let db_path = dir.join("db");
        if db_path.is_dir() {
            // A table's blocks are deflated already; a second pass costs time and gains nothing.
            let is_table = |path: &Path| path.extension().is_some_and(|ext| ext == "ldb");
            add_directory_to_zip(&mut writer, &db_path, "db", options, &is_table)?;
        }

        writer.finish()?.sync_all()?;
        Ok(())
    }
}

/// Renames the finished archive `part` to `archive`, replacing an earlier one. When that one
/// is what stops it, it is kept and the world goes to the first free "<name> (n).mcworld";
/// any other failure, such as `part` itself being held, fails the save as before.
fn place_archive(part: &Path, archive: &Path) -> Result<PathBuf, BedrockSaveError> {
    // A lasting obstruction is not worth the retries.
    if !archive_in_the_way(archive) {
        match retry_transient(|| fs::rename(part, archive)) {
            Ok(()) => return Ok(archive.to_path_buf()),
            Err(e) if !archive_in_the_way(archive) => return Err(e.into()),
            Err(_) => {}
        }
    }
    Ok(move_to_free_name(part, archive)?)
}

/// Whether the earlier archive at `path` is what a rename over it fails on: a folder, or on
/// Windows a read-only file or one another program holds without sharing its deletion.
fn archive_in_the_way(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.is_dir() || held_or_read_only(path, &meta),
        Err(_) => false,
    }
}

#[cfg(windows)]
fn held_or_read_only(path: &Path, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    // Shares everything itself, so it fails only on another handle that shares no deletion.
    const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    meta.permissions().readonly()
        || fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(SHARE_ALL)
            .open(path)
            .is_err()
}

/// Elsewhere a rename replaces a held or read-only file.
#[cfg(not(windows))]
fn held_or_read_only(_path: &Path, _meta: &fs::Metadata) -> bool {
    false
}

/// Moves `part` to the first "<name> (n).mcworld" beside `archive`, from 2. Each name is
/// claimed by creating it first, so two runs never take the same one.
fn move_to_free_name(part: &Path, archive: &Path) -> std::io::Result<PathBuf> {
    let stem = archive.file_stem().unwrap_or(archive.as_os_str());
    for n in 2..1000 {
        let mut name = stem.to_os_string();
        name.push(format!(" ({n}).mcworld"));
        let free = archive.with_file_name(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&free)
        {
            Ok(claim) => drop(claim),
            Err(_) if fs::symlink_metadata(&free).is_ok() => continue,
            Err(e) => return Err(e),
        }
        return match retry_transient(|| fs::rename(part, &free)) {
            Ok(()) => Ok(free),
            Err(e) => {
                let _ = fs::remove_file(&free);
                Err(e)
            }
        };
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free archive name beside it",
    ))
}

/// Appends the extension rather than replacing it, level names can contain dots.
fn append_mcworld_extension(dir: &std::path::Path) -> PathBuf {
    let mut name = dir.as_os_str().to_os_string();
    name.push(".mcworld");
    PathBuf::from(name)
}

/// Whether a directory is empty or ours. Only the marker counts, real worlds hold the same files.
fn is_arnis_staging_dir(dir: &std::path::Path) -> bool {
    if dir.join(STAGING_MARKER).is_file() {
        return true;
    }
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none())
}

fn add_directory_to_zip(
    writer: &mut ZipWriter<File>,
    dir_path: &std::path::Path,
    zip_prefix: &str,
    options: SimpleFileOptions,
    stored: &dyn Fn(&Path) -> bool,
) -> Result<(), BedrockSaveError> {
    // Add directory entry
    writer.add_directory(format!("{}/", zip_prefix), options)?;

    // Add all files in directory
    for entry in fs::read_dir(dir_path)? {
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown");
        let zip_path = format!("{}/{}", zip_prefix, name);

        if path.is_file() {
            let options = if stored(&path) {
                options.compression_method(CompressionMethod::Stored)
            } else {
                options
            };
            writer.start_file(&zip_path, options)?;
            let contents = retry_transient(|| fs::read(&path))?;
            writer.write_all(&contents)?;
        } else if path.is_dir() {
            add_directory_to_zip(writer, &path, &zip_path, options, stored)?;
        }
    }

    Ok(())
}

/// One above the highest block of each column, x fastest, 0 when empty, as Chunker writes it.
fn column_heights(chunk: &ChunkToModify) -> [i16; 256] {
    let mut heights = [0i16; 256];
    let mut found = [false; 256];
    let mut open = 256;
    let sections: Vec<_> = chunk.sections.iter().collect();
    for (section_y, section) in sections.into_iter().rev() {
        if matches!(section.storage, BlockStorage::Uniform(AIR)) {
            continue;
        }
        for column in 0..256usize {
            if found[column] {
                continue;
            }
            let (x, z) = ((column % 16) as u8, (column / 16) as u8);
            if let Some(y) = (0..16u8)
                .rev()
                .find(|&y| section.get_block(x, y, z).is_some())
            {
                heights[column] = (i32::from(section_y) * 16 + i32::from(y) + 1) as i16;
                found[column] = true;
                open -= 1;
            }
        }
        if open == 0 {
            break;
        }
    }
    heights
}

/// One subchunk's biomes from the chunk's 4x4 column grid, in the runtime form the game writes.
fn write_biome_storage(buffer: &mut Vec<u8>, ids: &[i32; 16]) {
    let mut palette: Vec<i32> = Vec::with_capacity(4);
    let mut grid = [0u32; 16];
    for (cell, id) in ids.iter().enumerate() {
        grid[cell] = match palette.iter().position(|p| p == id) {
            Some(i) => i as u32,
            None => {
                palette.push(*id);
                palette.len() as u32 - 1
            }
        };
    }
    if palette.len() == 1 {
        buffer.push(1);
        buffer.extend_from_slice(&palette[0].to_le_bytes());
        return;
    }
    let bits = bedrock_bits_per_block(palette.len() as u32);
    buffer.push((bits << 1) | 1);
    // XZY order; the grid cell is (z / 4) * 4 + x / 4.
    write_packed_indices(buffer, bits, |i| grid[(i >> 4 & 15) / 4 * 4 + (i >> 8) / 4]);
    buffer.extend_from_slice(&(palette.len() as i32).to_le_bytes());
    for id in palette {
        buffer.extend_from_slice(&id.to_le_bytes());
    }
}

/// Bedrock's numeric id of a Java biome; plains for one this table lacks.
fn bedrock_biome_id(java: &str) -> i32 {
    match java.trim_start_matches("minecraft:") {
        "ocean" => 0,
        "desert" => 2,
        "windswept_hills" => 3,
        "forest" => 4,
        "taiga" => 5,
        "swamp" => 6,
        "river" => 7,
        "frozen_river" => 11,
        "snowy_plains" => 12,
        "mushroom_fields" => 14,
        "beach" => 16,
        "jungle" => 21,
        "sparse_jungle" => 23,
        "deep_ocean" => 24,
        "stony_shore" => 25,
        "snowy_beach" => 26,
        "birch_forest" => 27,
        "dark_forest" => 29,
        "snowy_taiga" => 30,
        "old_growth_pine_taiga" => 32,
        "windswept_forest" => 34,
        "savanna" => 35,
        "savanna_plateau" => 36,
        "badlands" => 37,
        "wooded_badlands" => 38,
        "warm_ocean" => 40,
        "lukewarm_ocean" => 42,
        "deep_lukewarm_ocean" => 43,
        "cold_ocean" => 44,
        "deep_cold_ocean" => 45,
        "frozen_ocean" => 46,
        "deep_frozen_ocean" => 47,
        "bamboo_jungle" => 48,
        "sunflower_plains" => 129,
        "windswept_gravelly_hills" => 131,
        "flower_forest" => 132,
        "ice_spikes" => 140,
        "old_growth_birch_forest" => 155,
        "old_growth_spruce_taiga" => 160,
        "windswept_savanna" => 163,
        "eroded_badlands" => 165,
        "jagged_peaks" => 182,
        "frozen_peaks" => 183,
        "snowy_slopes" => 184,
        "grove" => 185,
        "meadow" => 186,
        "lush_caves" => 187,
        "dripstone_caves" => 188,
        "stony_peaks" => 189,
        "deep_dark" => 190,
        "mangrove_swamp" => 191,
        "cherry_grove" => 192,
        "pale_garden" => 193,
        _ => 1,
    }
}

/// One block storage layer: the packed indices, then the palette as NBT states.
fn write_block_storage(
    buffer: &mut Vec<u8>,
    palette: &[BedrockBlock],
    index: impl Fn(usize) -> u32,
) -> Result<(), BedrockSaveError> {
    let bits_per_block = bedrock_bits_per_block(palette.len() as u32);
    buffer.push(bits_per_block << 1);
    write_packed_indices(buffer, bits_per_block, index);
    buffer.extend_from_slice(&(palette.len() as u32).to_le_bytes());
    for block in palette {
        let state = BedrockBlockState {
            name: block.name.clone(),
            states: block
                .states
                .iter()
                .map(|(k, v)| (k.clone(), Value::from(v)))
                .collect(),
            version: BLOCK_STATE_VERSION,
        };
        let nbt_bytes = nbtx::to_le_bytes(&state).map_err(|e| {
            BedrockSaveError::Nbt(format!("block palette state ({}): {e}", state.name))
        })?;
        buffer.extend_from_slice(&nbt_bytes);
    }
    Ok(())
}

/// The palette index of `block`, adding it when new.
fn palette_slot(
    palette: &mut Vec<BedrockBlock>,
    palette_map: &mut StdHashMap<BedrockBlock, u16>,
    block: BedrockBlock,
) -> u16 {
    if let Some(&idx) = palette_map.get(&block) {
        return idx;
    }
    let idx = palette.len() as u16;
    palette_map.insert(block.clone(), idx);
    palette.push(block);
    idx
}

/// Packs 4096 palette indices into words, `32 / bits` to a word and none split across two.
fn write_packed_indices(buffer: &mut Vec<u8>, bits_per_block: u8, index: impl Fn(usize) -> u32) {
    let blocks_per_word = 32 / usize::from(bits_per_block);
    let mask = (1u32 << bits_per_block) - 1;
    buffer.reserve(4096usize.div_ceil(blocks_per_word) * 4);
    for word_start in (0..4096).step_by(blocks_per_word) {
        let mut word = 0u32;
        for (slot, i) in (word_start..(word_start + blocks_per_word).min(4096)).enumerate() {
            word |= (index(i) & mask) << (u32::from(bits_per_block) * slot as u32);
        }
        buffer.extend_from_slice(&word.to_le_bytes());
    }
}

/// Calculate bits per block using valid Bedrock values: {1, 2, 3, 4, 5, 6, 8, 16}
#[inline]
fn bedrock_bits_per_block(palette_count: u32) -> u8 {
    const VALID_BITS: [u8; 8] = [1, 2, 3, 4, 5, 6, 8, 16];
    for &bits in &VALID_BITS {
        if palette_count <= (1u32 << bits) {
            return bits;
        }
    }
    16 // Maximum
}

/// The record types of a chunk that we write, by the tag byte of their key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum KeyTypeTag {
    /// Heightmap and biomes.
    Data3D = 43,
    /// The chunk format.
    Version = 44,
    /// One subchunk; its index follows the tag.
    SubChunkPrefix = 47,
    /// Concatenated block entity compounds.
    BlockEntity = 49,
    /// How far the chunk is generated.
    FinalizedState = 54,
}

/// What every key of a chunk starts with: its position, little-endian.
fn chunk_key_prefix(chunk_x: i32, chunk_z: i32) -> [u8; 8] {
    let mut prefix = [0u8; 8];
    prefix[..4].copy_from_slice(&chunk_x.to_le_bytes());
    prefix[4..].copy_from_slice(&chunk_z.to_le_bytes());
    prefix
}

/// The key of an overworld chunk's record. Other dimensions put their id after the position.
fn build_chunk_key_bytes(
    (chunk_x, chunk_z): (i32, i32),
    key_type: KeyTypeTag,
    y_index: Option<i8>,
) -> Vec<u8> {
    let mut buffer = Vec::with_capacity(10);
    buffer.extend_from_slice(&chunk_key_prefix(chunk_x, chunk_z));
    buffer.push(key_type as u8);
    if let Some(y) = y_index {
        buffer.push(y as u8);
    }
    buffer
}

/// Every chunk of the world with its position, in the order of their keys: bytewise, the
/// position little-endian. LevelDB keeps its tables in that order.
fn sorted_chunks(world: &WorldToModify) -> Vec<(i32, i32, &ChunkToModify)> {
    let mut chunks: Vec<(i32, i32, &ChunkToModify)> = world
        .regions
        .iter()
        .flat_map(|((region_x, region_z), region)| {
            region
                .chunks
                .iter()
                .map(move |((local_x, local_z), chunk)| {
                    (region_x * 32 + local_x, region_z * 32 + local_z, chunk)
                })
        })
        .collect();
    chunks.sort_unstable_by_key(|&(x, z, _)| chunk_key_prefix(x, z));
    chunks
}

/// Sequence numbers set aside per chunk, more than the records one can have: a subchunk for
/// each of the 256 section indices and four others.
const SEQUENCES_PER_CHUNK: usize = 512;

/// Size at which a table is closed and the next one begun, as LevelDB's own tables are.
const MAX_TABLE_BYTES: usize = 2 << 20;

/// Most chunks a worker writes in one go, about a table's worth in a dense city.
const MAX_CHUNKS_PER_RUN: usize = 1024;

/// Fewest, so that a small world does not end up as hundreds of tiny tables.
const MIN_CHUNKS_PER_RUN: usize = 128;

/// Chunks per run: a few runs per thread, so the threads stay busy to the end.
fn chunks_per_run(chunks: usize, threads: usize) -> usize {
    (chunks / (threads.max(1) * 4)).clamp(MIN_CHUNKS_PER_RUN, MAX_CHUNKS_PER_RUN)
}

/// Progress of the chunk writers, which report from several threads.
struct SaveProgress {
    bar: ProgressBar,
    total: usize,
    done: AtomicUsize,
}

impl SaveProgress {
    fn new(total: usize) -> Self {
        let bar = ProgressBar::new(total as u64);
        bar.set_style(
            ProgressStyle::default_bar()
                .template("{spinner:.green} [{elapsed_precise}] [{bar:45.white/black}] {pos}/{len} chunks ({eta})")
                .unwrap()
                .progress_chars("█▓░"),
        );
        Self {
            bar,
            total,
            done: AtomicUsize::new(0),
        }
    }

    fn chunk_done(&self) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        self.bar.inc(1);
        crate::progress_json::CHUNKS_WRITTEN.fetch_add(1, Ordering::Relaxed);
        // GUI progress spans 92%..97% for chunk writing, a step every half percent of it.
        // Two threads may emit out of order; the emitter never lets the bar move back.
        let step = (self.total / 200).max(1);
        if done.is_multiple_of(step) || done == self.total {
            emit_gui_progress_update(92.0 + done as f64 / self.total as f64 * 5.0, "");
        }
    }
}

/// Leaves out the compound's empty lists, at any depth. nbtx writes an empty list
/// without its element type and length, which leaves every tag after it
/// unreadable. Bedrock reads a missing list as an empty one.
fn strip_empty_lists(compound: &mut StdHashMap<String, Value>) {
    // False for a list that is or holds an empty list. One inside a list can't be left
    // out without shifting the others, so the whole outer list goes.
    fn keep(value: &mut Value) -> bool {
        match value {
            Value::Compound(compound) => {
                strip_empty_lists(compound);
                true
            }
            Value::List(items) => !items.is_empty() && items.iter_mut().all(keep),
            _ => true,
        }
    }
    compound.retain(|_, value| keep(value));
}

fn dedup_compound_list(values: &[Value]) -> Vec<Value> {
    let mut coord_index: StdHashMap<(i32, i32, i32), usize> = StdHashMap::new();
    let mut deduped: Vec<Value> = Vec::with_capacity(values.len());

    for value in values {
        if let Value::Compound(map) = value {
            if let Some(coords) = get_entity_coords(map) {
                if let Some(idx) = coord_index.get(&coords).copied() {
                    deduped[idx] = value.clone();
                    continue;
                } else {
                    coord_index.insert(coords, deduped.len());
                }
            }
        }
        deduped.push(value.clone());
    }

    deduped
}

fn get_entity_coords(entity: &StdHashMap<String, Value>) -> Option<(i32, i32, i32)> {
    if let Some(Value::List(pos)) = entity.get("Pos") {
        if pos.len() == 3 {
            if let (Some(x), Some(y), Some(z)) = (
                bedrock_entities::int(&pos[0]),
                bedrock_entities::int(&pos[1]),
                bedrock_entities::int(&pos[2]),
            ) {
                return Some((x, y, z));
            }
        }
    }

    let (Some(x), Some(y), Some(z)) = (
        entity.get("x").and_then(bedrock_entities::int),
        entity.get("y").and_then(bedrock_entities::int),
        entity.get("z").and_then(bedrock_entities::int),
    ) else {
        return None;
    };

    Some((x, y, z))
}

/// Level.dat structure for Bedrock Edition
/// This struct contains all required fields for a valid Bedrock world
#[derive(serde::Serialize)]
struct BedrockLevelDat {
    // Version information
    #[serde(rename = "StorageVersion")]
    storage_version: i32,
    #[serde(rename = "NetworkVersion")]
    network_version: i32,
    #[serde(rename = "WorldVersion")]
    world_version: i32,
    #[serde(rename = "InventoryVersion")]
    inventory_version: String,
    #[serde(rename = "lastOpenedWithVersion")]
    last_opened_with_version: Vec<i32>,
    #[serde(rename = "MinimumCompatibleClientVersion")]
    minimum_compatible_client_version: Vec<i32>,

    // World identity
    #[serde(rename = "LevelName")]
    level_name: String,
    #[serde(rename = "RandomSeed")]
    random_seed: i64,

    // Spawn location
    #[serde(rename = "SpawnX")]
    spawn_x: i32,
    #[serde(rename = "SpawnY")]
    spawn_y: i32,
    #[serde(rename = "SpawnZ")]
    spawn_z: i32,

    // World generation
    #[serde(rename = "Generator")]
    generator: i32,
    #[serde(rename = "FlatWorldLayers")]
    flat_world_layers: String,
    #[serde(rename = "spawnMobs")]
    spawn_mobs: bool,

    // Game settings
    #[serde(rename = "GameType")]
    game_type: i32,
    #[serde(rename = "Difficulty")]
    difficulty: i32,
    #[serde(rename = "ForceGameType")]
    force_game_type: bool,

    // Time
    #[serde(rename = "LastPlayed")]
    last_played: i64,
    #[serde(rename = "Time")]
    time: i64,
    #[serde(rename = "currentTick")]
    current_tick: i64,

    // Cheats and commands
    #[serde(rename = "commandsEnabled")]
    commands_enabled: bool,
    #[serde(rename = "cheatsEnabled")]
    cheats_enabled: bool,
    #[serde(rename = "commandblocksenabled")]
    command_blocks_enabled: bool,
    #[serde(rename = "commandblockoutput")]
    command_block_output: bool,

    // Multiplayer
    #[serde(rename = "MultiplayerGame")]
    multiplayer_game: bool,
    #[serde(rename = "MultiplayerGameIntent")]
    multiplayer_game_intent: bool,
    #[serde(rename = "LANBroadcast")]
    lan_broadcast: bool,
    #[serde(rename = "LANBroadcastIntent")]
    lan_broadcast_intent: bool,
    #[serde(rename = "XBLBroadcastIntent")]
    xbl_broadcast_intent: i32,
    #[serde(rename = "PlatformBroadcastIntent")]
    platform_broadcast_intent: i32,
    #[serde(rename = "Platform")]
    platform: i32,

    // Game rules
    #[serde(rename = "dodaylightcycle")]
    do_daylight_cycle: bool,
    #[serde(rename = "doweathercycle")]
    do_weather_cycle: bool,
    #[serde(rename = "domobspawning")]
    do_mob_spawning: bool,
    #[serde(rename = "domobloot")]
    do_mob_loot: bool,
    #[serde(rename = "dotiledrops")]
    do_tile_drops: bool,
    #[serde(rename = "doentitydrops")]
    do_entity_drops: bool,
    #[serde(rename = "dofiretick")]
    do_fire_tick: bool,
    #[serde(rename = "mobgriefing")]
    mob_griefing: bool,
    #[serde(rename = "naturalregeneration")]
    natural_regeneration: bool,
    #[serde(rename = "pvp")]
    pvp: bool,
    #[serde(rename = "keepinventory")]
    keep_inventory: bool,
    #[serde(rename = "sendcommandfeedback")]
    send_command_feedback: bool,
    #[serde(rename = "showcoordinates")]
    show_coordinates: bool,
    #[serde(rename = "showdeathmessages")]
    show_death_messages: bool,
    #[serde(rename = "tntexplodes")]
    tnt_explodes: bool,
    #[serde(rename = "respawnblocksexplode")]
    respawn_blocks_explode: bool,
    #[serde(rename = "projectilescanbreakblocks")]
    projectiles_can_break_blocks: bool,

    // Damage settings
    #[serde(rename = "drowningdamage")]
    drowning_damage: bool,
    #[serde(rename = "falldamage")]
    fall_damage: bool,
    #[serde(rename = "firedamage")]
    fire_damage: bool,
    #[serde(rename = "freezedamage")]
    freeze_damage: bool,

    // Weather
    #[serde(rename = "rainLevel")]
    rain_level: f32,
    #[serde(rename = "rainTime")]
    rain_time: i32,
    #[serde(rename = "lightningLevel")]
    lightning_level: f32,
    #[serde(rename = "lightningTime")]
    lightning_time: i32,

    // Misc settings
    #[serde(rename = "NetherScale")]
    nether_scale: i32,
    #[serde(rename = "spawnradius")]
    spawn_radius: i32,
    #[serde(rename = "randomtickspeed")]
    random_tick_speed: i32,
    #[serde(rename = "functioncommandlimit")]
    function_command_limit: i32,
    #[serde(rename = "maxcommandchainlength")]
    max_command_chain_length: i32,
    #[serde(rename = "serverChunkTickRange")]
    server_chunk_tick_range: i32,
    #[serde(rename = "limitedWorldDepth")]
    limited_world_depth: i32,
    #[serde(rename = "limitedWorldWidth")]
    limited_world_width: i32,
    #[serde(rename = "LimitedWorldOriginX")]
    limited_world_origin_x: i32,
    #[serde(rename = "LimitedWorldOriginY")]
    limited_world_origin_y: i32,
    #[serde(rename = "LimitedWorldOriginZ")]
    limited_world_origin_z: i32,
    #[serde(rename = "worldStartCount")]
    world_start_count: i64,

    // Boolean flags
    #[serde(rename = "bonusChestEnabled")]
    bonus_chest_enabled: bool,
    #[serde(rename = "bonusChestSpawned")]
    bonus_chest_spawned: bool,
    #[serde(rename = "hasBeenLoadedInCreative")]
    has_been_loaded_in_creative: bool,
    #[serde(rename = "hasLockedBehaviorPack")]
    has_locked_behavior_pack: bool,
    #[serde(rename = "hasLockedResourcePack")]
    has_locked_resource_pack: bool,
    #[serde(rename = "immutableWorld")]
    immutable_world: bool,
    #[serde(rename = "isFromLockedTemplate")]
    is_from_locked_template: bool,
    #[serde(rename = "isFromWorldTemplate")]
    is_from_world_template: bool,
    #[serde(rename = "isSingleUseWorld")]
    is_single_use_world: bool,
    #[serde(rename = "isWorldTemplateOptionLocked")]
    is_world_template_option_locked: bool,
    #[serde(rename = "texturePacksRequired")]
    texture_packs_required: bool,
    #[serde(rename = "useMsaGamertagsOnly")]
    use_msa_gamertags_only: bool,
    #[serde(rename = "CenterMapsToOrigin")]
    center_maps_to_origin: bool,
    #[serde(rename = "ConfirmedPlatformLockedContent")]
    confirmed_platform_locked_content: bool,
    #[serde(rename = "educationFeaturesEnabled")]
    education_features_enabled: bool,
    #[serde(rename = "startWithMapEnabled")]
    start_with_map_enabled: bool,
    #[serde(rename = "requiresCopiedPackRemovalCheck")]
    requires_copied_pack_removal_check: bool,
    #[serde(rename = "SpawnV1Villagers")]
    spawn_v1_villagers: bool,
    #[serde(rename = "IsHardcore")]
    is_hardcore: bool,
    #[serde(rename = "isCreatedInEditor")]
    is_created_in_editor: bool,
    #[serde(rename = "isExportedFromEditor")]
    is_exported_from_editor: bool,
    #[serde(rename = "isRandomSeedAllowed")]
    is_random_seed_allowed: bool,
    #[serde(rename = "HasUncompleteWorldFileOnDisk")]
    has_uncomplete_world_file_on_disk: bool,
    #[serde(rename = "PlayerHasDied")]
    player_has_died: bool,
    #[serde(rename = "doinsomnia")]
    do_insomnia: bool,
    #[serde(rename = "doimmediaterespawn")]
    do_immediate_respawn: bool,
    #[serde(rename = "dolimitedcrafting")]
    do_limited_crafting: bool,
    #[serde(rename = "recipesunlock")]
    recipes_unlock: bool,
    #[serde(rename = "showtags")]
    show_tags: bool,
    #[serde(rename = "showrecipemessages")]
    show_recipe_messages: bool,
    #[serde(rename = "showbordereffect")]
    show_border_effect: bool,
    #[serde(rename = "showdaysplayed")]
    show_days_played: bool,
    #[serde(rename = "locatorbar")]
    locator_bar: bool,
    #[serde(rename = "tntexplosiondropdecay")]
    tnt_explosion_drop_decay: bool,
    #[serde(rename = "experiments")]
    experiments: BedrockExperiments,

    // Editor
    #[serde(rename = "editorWorldType")]
    editor_world_type: i32,
    #[serde(rename = "eduOffer")]
    edu_offer: i32,

    // Override
    #[serde(rename = "BiomeOverride")]
    biome_override: String,
    #[serde(rename = "prid")]
    prid: String,

    // Player sleeping
    #[serde(rename = "playerssleepingpercentage")]
    players_sleeping_percentage: i32,

    // Permissions
    #[serde(rename = "permissionsLevel")]
    permissions_level: i32,
    #[serde(rename = "playerPermissionsLevel")]
    player_permissions_level: i32,

    // Daylight cycle
    #[serde(rename = "daylightCycle")]
    daylight_cycle: i32,
}

/// The experiments compound as the game writes it with none toggled.
#[derive(Serialize)]
struct BedrockExperiments {
    experiments_ever_used: bool,
    saved_with_toggled_experiments: bool,
}

#[cfg(test)]
mod tests {
    use super::super::common::PackedEntity;
    use super::*;
    use rusty_leveldb::DB;
    use serde_json::Value;
    use zip::ZipArchive;

    pub(super) fn test_writer(output_path: PathBuf) -> BedrockWriter {
        BedrockWriter::new(
            output_path,
            "Arnis World: Test".to_string(),
            None,
            None,
            false,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            0,
            false,
        )
    }

    #[test]
    fn mcworld_path_keeps_dots_in_area_name() {
        let output = PathBuf::from("Arnis St. Louis.mcworld");
        let writer = test_writer(output.clone());
        assert_eq!(writer.mcworld_path, output);
        assert_eq!(
            writer.beside_archive_staging_dir(),
            PathBuf::from("Arnis St. Louis.mcworld.staging")
        );
    }

    #[test]
    fn a_world_unpacked_beside_the_archive_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let unpacked = tmp.path().join("Arnis Test");
        fs::create_dir_all(unpacked.join("db")).unwrap();
        fs::write(unpacked.join("levelname.txt"), b"Arnis World: Test").unwrap();

        let writer = test_writer(unpacked.with_extension("mcworld"));
        writer.remove_legacy_staging();
        let staging = writer.staging_beside_archive().unwrap();
        assert!(staging.dir.join(STAGING_MARKER).is_file());
        assert!(unpacked.join("levelname.txt").is_file());
    }

    #[test]
    fn staging_left_by_an_earlier_version_is_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy = tmp.path().join("Arnis Test");
        fs::create_dir_all(legacy.join("db")).unwrap();
        fs::write(legacy.join(STAGING_MARKER), b"").unwrap();
        let writer = test_writer(legacy.with_extension("mcworld"));
        let beside = writer.beside_archive_staging_dir();
        fs::create_dir_all(beside.join("db")).unwrap();
        fs::write(beside.join(STAGING_MARKER), b"").unwrap();

        writer.remove_legacy_staging();
        assert!(!legacy.exists());
        assert!(!beside.exists());
    }

    #[test]
    fn staging_beside_archive_keeps_foreign_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        let staging = writer.beside_archive_staging_dir();
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("notes.txt"), b"not ours").unwrap();

        assert!(writer.staging_beside_archive().is_err());
        assert!(staging.join("notes.txt").is_file());
    }

    #[test]
    fn staging_beside_archive_keeps_existing_bedrock_world() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        let staging = writer.beside_archive_staging_dir();
        fs::create_dir_all(staging.join("db")).unwrap();
        fs::write(staging.join("levelname.txt"), b"Someone's World").unwrap();
        fs::write(staging.join("db").join("CURRENT"), b"leveldb").unwrap();

        assert!(writer.staging_beside_archive().is_err());
        assert!(staging.join("db").join("CURRENT").is_file());
    }

    #[test]
    fn staging_beside_archive_wipes_previous_staging_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        let dir = writer.beside_archive_staging_dir();
        fs::create_dir_all(dir.join("db")).unwrap();
        fs::write(dir.join(STAGING_MARKER), b"").unwrap();
        fs::write(dir.join("levelname.txt"), b"Arnis World: Old").unwrap();

        let staging = writer.staging_beside_archive().unwrap();
        assert!(staging.dir.join(STAGING_MARKER).is_file());
        assert!(!staging.dir.join("levelname.txt").exists());
        drop(staging);
        assert!(!dir.exists());
    }

    #[test]
    fn staging_beside_archive_accepts_empty_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        fs::create_dir_all(writer.beside_archive_staging_dir()).unwrap();

        let staging = writer.staging_beside_archive().unwrap();
        assert!(staging.dir.join(STAGING_MARKER).is_file());
    }

    #[test]
    fn a_foreign_folder_beside_the_archive_does_not_stop_the_save() {
        let tmp = tempfile::tempdir().unwrap();
        let mut writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        let foreign = writer.beside_archive_staging_dir();
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("notes.txt"), b"not ours").unwrap();

        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        writer
            .write_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert!(writer.mcworld_path.is_file());
        assert!(foreign.join("notes.txt").is_file());
    }

    #[test]
    fn a_world_too_large_for_the_cache_drive_is_staged_beside_the_archive() {
        let tmp = tempfile::tempdir().unwrap();
        // A volume that reports no free space can't be compared against.
        if !fs2::available_space(std::env::temp_dir()).is_ok_and(|free| free > 0) {
            return;
        }
        let writer = test_writer(tmp.path().join("Arnis Test.mcworld"));
        let xzbbox = XZBBox::rect_from_xz_lengths(1e8, 1e8).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let staging = writer
            .stage_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert_eq!(staging.dir, writer.beside_archive_staging_dir());
    }

    #[test]
    fn what_is_at_the_archive_path_and_cannot_be_replaced_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let asked = tmp.path().join("Arnis Test.mcworld");
        let mut writer = test_writer(asked.clone());
        // A folder where the archive goes cannot be replaced by a file.
        fs::create_dir_all(asked.join("keep")).unwrap();
        fs::write(tmp.path().join("Arnis Test (2).mcworld"), b"earlier").unwrap();

        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let saved = writer
            .write_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert_eq!(saved, tmp.path().join("Arnis Test (3).mcworld"));
        assert!(ZipArchive::new(File::open(&saved).unwrap()).is_ok());
        assert!(asked.join("keep").is_dir());
        let mut left: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "Arnis Test (2).mcworld",
                "Arnis Test (3).mcworld",
                "Arnis Test.mcworld"
            ]
        );
    }

    #[test]
    fn an_archive_that_can_be_replaced_is() {
        let tmp = tempfile::tempdir().unwrap();
        let asked = tmp.path().join("Arnis Test.mcworld");
        fs::write(&asked, b"earlier").unwrap();
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let saved = test_writer(asked.clone())
            .write_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert_eq!(saved, asked);
        assert!(ZipArchive::new(File::open(&asked).unwrap()).is_ok());
    }

    /// Windows refuses to rename over an archive another program holds, or a read-only one.
    #[cfg(windows)]
    #[test]
    fn an_archive_held_elsewhere_or_read_only_is_kept() {
        use std::os::windows::fs::OpenOptionsExt;
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let tmp = tempfile::tempdir().unwrap();

        let held = tmp.path().join("Arnis Held.mcworld");
        fs::write(&held, b"earlier").unwrap();
        // Shared for reading and writing but not deleting, as C's fopen opens a file.
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(&held)
            .unwrap();
        let saved = test_writer(held.clone())
            .write_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert_eq!(saved, tmp.path().join("Arnis Held (2).mcworld"));
        drop(handle);
        assert_eq!(fs::read(&held).unwrap(), b"earlier");

        let read_only = tmp.path().join("Arnis Locked.mcworld");
        fs::write(&read_only, b"earlier").unwrap();
        let mut permissions = fs::metadata(&read_only).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions.clone()).unwrap();
        let saved = test_writer(read_only.clone())
            .write_world(&WorldToModify::default(), &xzbbox, &llbbox)
            .unwrap();
        assert_eq!(saved, tmp.path().join("Arnis Locked (2).mcworld"));
        assert_eq!(fs::read(&read_only).unwrap(), b"earlier");
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&read_only, permissions).unwrap();
    }

    /// Only the earlier archive being in the way moves the world: a held new one fails as before.
    #[cfg(windows)]
    #[test]
    fn a_held_new_archive_fails_the_save_and_moves_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("Arnis Test.mcworld");
        let part = tmp.path().join("Arnis Test.mcworld.part");
        fs::write(&archive, b"earlier").unwrap();
        fs::write(&part, b"new").unwrap();
        // Shared for reading and writing, not for deleting, as a scanner may hold it.
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(&part)
            .unwrap();
        assert!(place_archive(&part, &archive).is_err());
        drop(handle);
        assert_eq!(fs::read(&archive).unwrap(), b"earlier");
        assert!(!tmp.path().join("Arnis Test (2).mcworld").exists());
    }

    #[test]
    fn a_numbered_name_already_taken_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("Arnis Test.mcworld");
        let part = tmp.path().join("Arnis Test.mcworld.part");
        fs::create_dir(&archive).unwrap();
        fs::write(&part, b"new").unwrap();
        // Taken by another run after this one looked, or before.
        let taken = tmp.path().join("Arnis Test (2).mcworld");
        fs::write(&taken, b"other run").unwrap();
        fs::create_dir(tmp.path().join("Arnis Test (3).mcworld")).unwrap();
        let placed = place_archive(&part, &archive).unwrap();
        assert_eq!(placed, tmp.path().join("Arnis Test (4).mcworld"));
        assert_eq!(fs::read(&placed).unwrap(), b"new");
        assert_eq!(fs::read(&taken).unwrap(), b"other run");
        assert!(!part.exists());
    }

    #[test]
    fn a_failed_move_to_a_new_name_leaves_no_claim_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("Arnis Test.mcworld");
        fs::create_dir(&archive).unwrap();
        // The new archive is gone, so both renames fail.
        let part = tmp.path().join("Arnis Test.mcworld.part");
        assert!(place_archive(&part, &archive).is_err());
        let left: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("Arnis Test.mcworld")]);
    }

    #[test]
    fn a_failed_package_removes_its_part_and_keeps_the_earlier_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("Arnis Test.mcworld");
        fs::write(&archive, b"earlier").unwrap();
        let staging = tmp.path().join("staging");
        // A folder where a file is read makes packaging fail after the part is created.
        fs::create_dir_all(staging.join("levelname.txt")).unwrap();
        assert!(test_writer(archive.clone())
            .package_mcworld(&staging)
            .is_err());
        assert_eq!(fs::read(&archive).unwrap(), b"earlier");
        let mut left: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["Arnis Test.mcworld", "staging"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_that_is_not_utf8_still_gets_a_numbered_one() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let stem = std::ffi::OsStr::from_bytes(b"Arnis \xff");
        let mut file = stem.to_os_string();
        file.push(".mcworld");
        let archive = tmp.path().join(&file);
        fs::create_dir(&archive).unwrap();
        let part = tmp.path().join("part");
        fs::write(&part, b"new").unwrap();
        let mut expected = stem.to_os_string();
        expected.push(" (2).mcworld");
        assert_eq!(
            place_archive(&part, &archive).unwrap(),
            tmp.path().join(expected)
        );
    }

    #[test]
    fn transient_errors_are_retried_and_lasting_ones_are_not() {
        let mut calls = 0;
        let result = retry_while(
            || {
                calls += 1;
                if calls < 3 {
                    Err("held")
                } else {
                    Ok(calls)
                }
            },
            |e| *e == "held",
        );
        assert_eq!(result.unwrap(), 3);

        let mut calls = 0;
        let result: Result<(), &str> = retry_while(
            || {
                calls += 1;
                Err("gone")
            },
            |e| *e == "held",
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);

        // A sharing violation is a hold on Windows; elsewhere nothing is.
        let sharing = std::io::Error::from_raw_os_error(32);
        assert_eq!(is_transient_io_error(&sharing), cfg!(windows));
        assert!(!is_transient_io_error(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
    }

    #[cfg(unix)]
    #[test]
    fn only_stale_marked_staging_folders_are_removed() {
        let root = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 24 * 3600);
        let make = |name: &str, marked: bool, stale: bool| {
            let dir = root.path().join(name);
            fs::create_dir_all(&dir).unwrap();
            if marked {
                fs::write(dir.join(STAGING_MARKER), b"").unwrap();
            }
            if stale {
                File::open(&dir).unwrap().set_modified(old).unwrap();
            }
            dir
        };
        let stale = make("world-stale", true, true);
        let fresh = make("world-fresh", true, false);
        let foreign = make("someone-else", false, true);

        remove_stale_staging(root.path());
        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(foreign.exists());
    }

    #[test]
    fn chunk_keys_are_the_position_then_the_tag_then_the_subchunk() {
        assert_eq!(
            build_chunk_key_bytes((5, -3), KeyTypeTag::Version, None),
            [5, 0, 0, 0, 0xFD, 0xFF, 0xFF, 0xFF, 44]
        );
        assert_eq!(
            build_chunk_key_bytes((-12, 7), KeyTypeTag::Data3D, None),
            [0xF4, 0xFF, 0xFF, 0xFF, 7, 0, 0, 0, 43]
        );
        assert_eq!(
            build_chunk_key_bytes((100, -50), KeyTypeTag::SubChunkPrefix, Some(4)),
            [100, 0, 0, 0, 0xCE, 0xFF, 0xFF, 0xFF, 47, 4]
        );
        // A section below y=0 keeps its index as a signed byte.
        assert_eq!(
            build_chunk_key_bytes((0, 0), KeyTypeTag::SubChunkPrefix, Some(-4)),
            [0, 0, 0, 0, 0, 0, 0, 0, 47, 0xFC]
        );
        assert_eq!(
            build_chunk_key_bytes((0, 256), KeyTypeTag::BlockEntity, None),
            [0, 0, 0, 0, 0, 1, 0, 0, 49]
        );
        assert_eq!(
            build_chunk_key_bytes((0, 0), KeyTypeTag::FinalizedState, None),
            [0, 0, 0, 0, 0, 0, 0, 0, 54]
        );
    }

    #[test]
    fn writes_mcworld_package_with_metadata() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let output_dir = temp_dir.path().join("bedrock_world");

        let world = WorldToModify::default();
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();

        BedrockWriter::new(
            output_dir.clone(),
            "test-world".to_string(),
            None,
            None,
            false,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            6000,
            false,
        )
        .write_world(&world, &xzbbox, &llbbox)
        .expect("write_world");

        // The temp directory should be cleaned up, but mcworld should exist
        let mcworld_path = output_dir.with_extension("mcworld");
        let file = fs::File::open(&mcworld_path).expect("mcworld archive exists");
        let mut archive = ZipArchive::new(file).expect("zip readable");

        let mut entries: Vec<String> = Vec::new();
        for i in 0..archive.len() {
            if let Ok(file) = archive.by_index(i) {
                entries.push(file.name().unwrap().into_owned());
            }
        }
        entries.sort();

        assert!(entries.contains(&"db/".to_string()));
        assert!(entries.contains(&"levelname.txt".to_string()));
        assert!(entries.contains(&"metadata.json".to_string()));

        // Check metadata inside the archive
        let metadata_file = archive
            .by_name("metadata.json")
            .expect("metadata in archive");
        let metadata: Value = serde_json::from_reader(metadata_file).expect("valid metadata JSON");

        assert_eq!(metadata["format"], "bedrock-mcworld");
        assert_eq!(metadata["chunk_count"], 0); // empty world structure
    }

    #[test]
    fn writes_mcworld_with_custom_spawn_point() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let output_dir = temp_dir.path().join("bedrock_world_spawn");

        let world = WorldToModify::default();
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();

        // Custom spawn point at (42, 84)
        BedrockWriter::new(
            output_dir.clone(),
            "spawn-test".to_string(),
            Some((42, 84)),
            None,
            false,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            6000,
            false,
        )
        .write_world(&world, &xzbbox, &llbbox)
        .expect("write_world");

        // Verify the mcworld was created
        let mcworld_path = output_dir.with_extension("mcworld");
        assert!(mcworld_path.exists(), "mcworld file should exist");
    }

    #[test]
    fn mob_spawning_sets_the_game_rules_and_the_difficulty_monsters_need() {
        use crate::args::MobSpawning;
        use std::io::Read;
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let world = WorldToModify::default();
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();

        let written = |mobs: MobSpawning| {
            let output_dir = temp_dir.path().join(format!("{mobs:?}"));
            test_writer(output_dir.clone())
                .with_mob_spawning(mobs)
                .write_world(&world, &xzbbox, &llbbox)
                .expect("write_world");
            let file = fs::File::open(output_dir.with_extension("mcworld")).unwrap();
            let mut archive = ZipArchive::new(file).unwrap();
            let mut raw = Vec::new();
            archive
                .by_name("level.dat")
                .unwrap()
                .read_to_end(&mut raw)
                .unwrap();
            let mut nbt = &raw[8..];
            let level: StdHashMap<String, nbtx::Value> = nbtx::from_le_bytes(&mut nbt).unwrap();
            let flag = |key: &str| match level.get(key) {
                Some(nbtx::Value::Byte(b)) => *b != 0,
                other => panic!("{key}: {other:?}"),
            };
            let difficulty = match level.get("Difficulty") {
                Some(nbtx::Value::Int(d)) => *d,
                other => panic!("Difficulty: {other:?}"),
            };
            (
                flag("domobspawning"),
                flag("spawnMobs"),
                flag("mobgriefing"),
                difficulty,
            )
        };

        assert_eq!(written(MobSpawning::Off), (false, false, true, 2));
        assert_eq!(written(MobSpawning::Animals), (true, true, true, 0));
        assert_eq!(written(MobSpawning::All), (true, true, false, 2));
    }

    #[test]
    fn writes_mcworld_with_tall_behavior_pack_when_extended() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let output_dir = temp_dir.path().join("bedrock_world_tall");

        let world = WorldToModify::default();
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();

        BedrockWriter::new(
            output_dir.clone(),
            "tall-world".to_string(),
            None,
            None,
            true,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            6000,
            false,
        )
        .write_world(&world, &xzbbox, &llbbox)
        .expect("write_world");

        let mcworld_path = output_dir.with_extension("mcworld");
        let file = fs::File::open(&mcworld_path).expect("mcworld archive exists");
        let mut archive = ZipArchive::new(file).expect("zip readable");

        let mut entries: Vec<String> = Vec::new();
        for i in 0..archive.len() {
            if let Ok(f) = archive.by_index(i) {
                entries.push(f.name().unwrap().into_owned());
            }
        }

        assert!(
            entries.contains(&"world_behavior_packs.json".to_string()),
            "missing world_behavior_packs.json: {entries:?}"
        );
        assert!(
            entries.contains(&"behavior_packs/arnis_tall/manifest.json".to_string()),
            "missing BP manifest: {entries:?}"
        );
        assert!(
            entries.contains(&"behavior_packs/arnis_tall/dimensions/overworld.json".to_string()),
            "missing BP overworld.json: {entries:?}"
        );

        // Pack won't load if header.uuid and pack_id drift apart.
        let manifest_bytes = {
            let mut f = archive
                .by_name("behavior_packs/arnis_tall/manifest.json")
                .expect("open manifest");
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut buf).expect("read manifest");
            buf
        };
        let world_bp_bytes = {
            let mut f = archive
                .by_name("world_behavior_packs.json")
                .expect("open world_behavior_packs.json");
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut buf).expect("read world_bp");
            buf
        };
        let manifest: Value = serde_json::from_slice(&manifest_bytes).expect("manifest JSON");
        let world_bp: Value = serde_json::from_slice(&world_bp_bytes).expect("world_bp JSON");
        let header_uuid = manifest["header"]["uuid"].as_str().expect("header.uuid");
        let listed_uuid = world_bp[0]["pack_id"].as_str().expect("pack_id");
        assert_eq!(
            header_uuid, listed_uuid,
            "BP header UUID must match world_behavior_packs.json pack_id"
        );
    }

    #[test]
    fn writes_the_vehicle_packs_beside_the_tall_pack_and_lists_both() {
        use crate::bedrock_addon::{Addon, Pack};
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let output_dir = temp_dir.path().join("bedrock_world_vehicles");
        let world = WorldToModify::default();
        let xzbbox = XZBBox::rect_from_xz_lengths(15.0, 15.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        let pack = |id: &str, files: &[&str]| Pack {
            id: id.to_string(),
            folder: "arnis_vehicles",
            files: files
                .iter()
                .map(|f| (f.to_string(), b"{}".to_vec()))
                .collect(),
        };
        let addon = Addon {
            behavior: pack("bp-id", &["manifest.json", "scripts/main.js"]),
            resources: pack("rp-id", &["manifest.json", "models/entity/car.geo.json"]),
        };

        BedrockWriter::new(
            output_dir.clone(),
            "vehicle-world".to_string(),
            None,
            None,
            true,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            6000,
            false,
        )
        .with_addon(Some(addon))
        .write_world(&world, &xzbbox, &llbbox)
        .expect("write_world");

        let file = fs::File::open(output_dir.with_extension("mcworld")).expect("archive");
        let mut archive = ZipArchive::new(file).expect("zip readable");
        let entries: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        let mut unique = entries.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), entries.len(), "no entry twice: {entries:?}");
        for path in [
            "behavior_packs/arnis_vehicles/",
            "behavior_packs/arnis_vehicles/scripts/",
            "behavior_packs/arnis_vehicles/scripts/main.js",
            "resource_packs/",
            "resource_packs/arnis_vehicles/models/entity/car.geo.json",
            "behavior_packs/arnis_tall/manifest.json",
        ] {
            assert!(
                entries.iter().any(|e| e == path),
                "missing {path}: {entries:?}"
            );
        }
        let mut read = |name: &str| -> Value {
            let mut f = archive.by_name(name).expect(name);
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut f, &mut buf).unwrap();
            serde_json::from_slice(&buf).unwrap()
        };
        let behavior = read("world_behavior_packs.json");
        let ids: Vec<&str> = behavior
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["pack_id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["a7f3b2e0-8c4d-4e92-9b1a-3d7f5c8e4a61", "bp-id"]);
        assert_eq!(read("world_resource_packs.json")[0]["pack_id"], "rp-id");
    }

    /// Every compound of a record that holds several back to back.
    pub(super) fn compounds(mut bytes: &[u8]) -> Vec<StdHashMap<String, nbtx::Value>> {
        let mut out = Vec::new();
        while !bytes.is_empty() {
            out.push(nbtx::from_le_bytes(&mut bytes).expect("compound"));
        }
        out
    }

    fn nbt_str(value: Option<&nbtx::Value>) -> Option<&str> {
        match value {
            Some(nbtx::Value::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// A chunk with a block, a potted plant, a chest and an item frame, read back.
    #[test]
    fn a_chunk_is_written_in_the_current_format() {
        use fastnbt::Value as V;
        let mut world = WorldToModify::default();
        world.set_block_if_absent(2, 64, 3, crate::block_definitions::STONE);
        world.set_block_if_absent(5, 64, 5, crate::block_definitions::POTTED_RED_TULIP);
        world.set_block_if_absent(6, 64, 5, crate::block_definitions::CHEST);
        let chunk = world.get_or_create_region(0, 0).get_or_create_chunk(0, 0);
        let item = StdHashMap::from([
            ("id".to_string(), V::String("minecraft:apple".into())),
            ("count".to_string(), V::Int(2)),
            ("Slot".to_string(), V::Byte(0)),
        ]);
        let chest = StdHashMap::from([
            ("id".to_string(), V::String("minecraft:chest".into())),
            ("x".to_string(), V::Int(6)),
            ("y".to_string(), V::Int(64)),
            ("z".to_string(), V::Int(5)),
            ("Items".to_string(), V::List(vec![V::Compound(item)])),
        ]);
        chunk.other.insert(
            "block_entities".to_string(),
            V::List(vec![V::Compound(chest)]),
        );
        let frame = StdHashMap::from([
            ("id".to_string(), V::String("minecraft:item_frame".into())),
            ("TileX".to_string(), V::Int(7)),
            ("TileY".to_string(), V::Int(65)),
            ("TileZ".to_string(), V::Int(5)),
            ("Facing".to_string(), V::Byte(3)),
        ]);
        let display = StdHashMap::from([(
            "id".to_string(),
            V::String("minecraft:block_display".into()),
        )]);
        chunk.entities.push(PackedEntity::new(frame));
        chunk.entities.push(PackedEntity::new(display));

        let writer = test_writer(PathBuf::from("unused.mcworld"));
        let records: StdHashMap<Vec<u8>, Vec<u8>> = writer
            .encode_chunk_records(
                0,
                0,
                world.get_or_create_region(0, 0).get_or_create_chunk(0, 0),
                &mut BTreeSet::new(),
            )
            .unwrap()
            .into_iter()
            .collect();
        let pos = (0, 0);
        let record = |tag, y| records.get(&build_chunk_key_bytes(pos, tag, y)).cloned();

        assert_eq!(record(KeyTypeTag::Version, None), Some(vec![CHUNK_VERSION]));
        assert_eq!(
            record(KeyTypeTag::FinalizedState, None),
            Some(2i32.to_le_bytes().to_vec())
        );
        // No entity record (tag 50): the Java entities other than frames have no Bedrock form.
        let mut entity_key = chunk_key_prefix(pos.0, pos.1).to_vec();
        entity_key.push(50);
        assert!(!records.contains_key(&entity_key));

        // Heightmap, then one plains storage and 23 "same as below".
        let data3d = record(KeyTypeTag::Data3D, None).unwrap();
        assert_eq!(data3d.len(), 512 + 5 + 23);
        assert_eq!(i16::from_le_bytes([data3d[100], data3d[101]]), 65);
        assert_eq!(&data3d[512..517], &[1, 1, 0, 0, 0]);
        assert!(data3d[517..].iter().all(|&b| b == 0xFF));

        // Section 4: air, stone, pot, chest and frame, so 3 bits, 10 to a word.
        let sub = record(KeyTypeTag::SubChunkPrefix, Some(4)).unwrap();
        assert_eq!(&sub[..4], &[9, 1, 4, 3 << 1]);
        let count_at = 4 + 4096usize.div_ceil(10) * 4;
        let count = u32::from_le_bytes(sub[count_at..count_at + 4].try_into().unwrap());
        let palette = compounds(&sub[count_at + 4..]);
        assert_eq!(palette.len(), count as usize);
        assert!(palette.iter().all(
            |e| matches!(e.get("version"), Some(nbtx::Value::Int(v)) if *v == BLOCK_STATE_VERSION)
        ));
        let names: Vec<_> = palette
            .iter()
            .filter_map(|e| nbt_str(e.get("name")))
            .collect();
        assert!(names.contains(&"minecraft:frame"), "{names:?}");
        assert!(names.contains(&"minecraft:flower_pot"), "{names:?}");

        let entities = compounds(&record(KeyTypeTag::BlockEntity, None).unwrap());
        let ids: Vec<_> = entities
            .iter()
            .filter_map(|e| nbt_str(e.get("id")))
            .collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        for id in ["Chest", "ItemFrame", "FlowerPot"] {
            assert!(ids.contains(&id), "{ids:?}");
        }
    }

    #[test]
    fn empty_lists_are_left_out_at_any_depth() {
        use fastnbt::Value as V;
        let mut compound = StdHashMap::from([
            ("lists".to_string(), V::List(vec![V::List(Vec::new())])),
            (
                "items".to_string(),
                V::List(vec![V::Compound(StdHashMap::from([
                    ("tags".to_string(), V::List(Vec::new())),
                    ("count".to_string(), V::Int(1)),
                ]))]),
            ),
            ("x".to_string(), V::Int(4)),
        ]);
        strip_empty_lists(&mut compound);
        assert!(!compound.contains_key("lists"));
        assert_eq!(compound.get("x"), Some(&V::Int(4)));
        let Some(V::List(items)) = compound.get("items") else {
            panic!("items kept");
        };
        let V::Compound(item) = &items[0] else {
            panic!("an item compound");
        };
        assert!(!item.contains_key("tags"));
        assert_eq!(item.get("count"), Some(&V::Int(1)));
    }

    #[test]
    fn an_empty_chest_does_not_break_the_block_entities_after_it() {
        use fastnbt::Value as V;
        let mut world = WorldToModify::default();
        world.set_block_if_absent(1, 64, 1, crate::block_definitions::CHEST);
        world.set_block_if_absent(2, 64, 1, crate::block_definitions::CHEST);
        let chest = |x: i32, items: Vec<V>| {
            V::Compound(StdHashMap::from([
                ("id".to_string(), V::String("minecraft:chest".into())),
                ("x".to_string(), V::Int(x)),
                ("y".to_string(), V::Int(64)),
                ("z".to_string(), V::Int(1)),
                ("Items".to_string(), V::List(items)),
            ]))
        };
        let apple = V::Compound(StdHashMap::from([
            ("id".to_string(), V::String("minecraft:apple".into())),
            ("count".to_string(), V::Int(1)),
            ("Slot".to_string(), V::Byte(0)),
        ]));
        let chunk = world.get_or_create_region(0, 0).get_or_create_chunk(0, 0);
        chunk.other.insert(
            "block_entities".to_string(),
            V::List(vec![chest(1, Vec::new()), chest(2, vec![apple])]),
        );

        let writer = test_writer(PathBuf::from("unused.mcworld"));
        let records = writer
            .encode_chunk_records(
                0,
                0,
                world.get_or_create_region(0, 0).get_or_create_chunk(0, 0),
                &mut BTreeSet::new(),
            )
            .unwrap();
        let key = build_chunk_key_bytes((0, 0), KeyTypeTag::BlockEntity, None);
        let (_, data) = records.iter().find(|(k, _)| *k == key).unwrap();
        let entities = compounds(data);
        assert_eq!(entities.len(), 2);
        for entity in &entities {
            assert_eq!(nbt_str(entity.get("id")), Some("Chest"));
            assert!(matches!(entity.get("Findable"), Some(nbtx::Value::Byte(0))));
        }
        let item_counts: Vec<usize> = entities
            .iter()
            .map(|e| match e.get("Items") {
                Some(nbtx::Value::List(items)) => items.len(),
                _ => 0,
            })
            .collect();
        assert!(
            item_counts.contains(&0) && item_counts.contains(&1),
            "{item_counts:?}"
        );
    }

    #[test]
    fn spawn_branding_wins_a_frame_cell_in_either_order() {
        use super::super::{WorldEditor, WorldFormat};
        use nbtx::Value as V;
        let area = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let mut editor = WorldEditor::new_with_format_and_name(
            PathBuf::new(),
            &area,
            LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap(),
            WorldFormat::BedrockMcWorld,
            None,
            None,
            false,
        );
        assert!(editor.place_map_decal_ex(5, 2, 8, 2, 101, 0, false, true));
        editor.place_branding_map_only(5, 5, 100);
        let writer = test_writer(PathBuf::new()).with_branding_map(editor.branding_map_id);
        let chunk = editor
            .world
            .get_or_create_region(0, 0)
            .get_or_create_chunk(0, 0);
        assert_eq!(chunk.entities.len(), 2);
        for _ in 0..2 {
            let mut used = BTreeSet::new();
            let records: StdHashMap<_, _> = writer
                .encode_chunk_records(0, 0, chunk, &mut used)
                .unwrap()
                .into_iter()
                .collect();
            assert_eq!(used, BTreeSet::from([100]));
            let entities =
                compounds(&records[&build_chunk_key_bytes((0, 0), KeyTypeTag::BlockEntity, None)]);
            assert_eq!(entities.len(), 1);
            let V::Compound(item) = &entities[0]["Item"] else {
                panic!("missing map")
            };
            let V::Compound(tag) = &item["tag"] else {
                panic!("missing map tag")
            };
            assert_eq!(tag["map_uuid"], V::Long(100));
            chunk.entities.reverse();
        }
    }

    #[test]
    fn kelp_gets_water_in_the_second_layer_and_frames_skip_walls() {
        use fastnbt::Value as V;
        let mut world = WorldToModify::default();
        world.set_block_if_absent(1, 40, 1, crate::block_definitions::KELP);
        world.set_block_if_absent(4, 40, 4, crate::block_definitions::STONE);
        let chunk = world.get_or_create_region(0, 0).get_or_create_chunk(0, 0);
        let frame = StdHashMap::from([
            ("id".to_string(), V::String("minecraft:item_frame".into())),
            ("TileX".to_string(), V::Int(4)),
            ("TileY".to_string(), V::Int(40)),
            ("TileZ".to_string(), V::Int(4)),
        ]);
        chunk.entities.push(PackedEntity::new(frame));

        let writer = test_writer(PathBuf::from("unused.mcworld"));
        let chunk = world.get_or_create_region(0, 0).get_or_create_chunk(0, 0);
        let records: StdHashMap<Vec<u8>, Vec<u8>> = writer
            .encode_chunk_records(0, 0, chunk, &mut BTreeSet::new())
            .unwrap()
            .into_iter()
            .collect();
        let key = |tag, y| build_chunk_key_bytes((0, 0), tag, y);

        // Air, kelp and stone in 2 bits, 16 to a word; then the water layer in 1 bit.
        let sub = &records[&key(KeyTypeTag::SubChunkPrefix, Some(2))];
        assert_eq!(&sub[..4], &[9, 2, 2, 2 << 1]);
        let mut rest = &sub[4 + 256 * 4..];
        let count = u32::from_le_bytes(rest[..4].try_into().unwrap());
        rest = &rest[4..];
        let blocks: Vec<StdHashMap<String, nbtx::Value>> = (0..count)
            .map(|_| nbtx::from_le_bytes(&mut rest).unwrap())
            .collect();
        assert!(!blocks
            .iter()
            .any(|b| nbt_str(b.get("name")) == Some("minecraft:frame")));
        assert_eq!(rest[0], 1 << 1);
        let water = compounds(&rest[1 + 128 * 4 + 4..]);
        let names: Vec<_> = water
            .iter()
            .filter_map(|e| nbt_str(e.get("name")))
            .collect();
        assert_eq!(names, ["minecraft:air", "minecraft:water"]);
        assert!(!records.contains_key(&key(KeyTypeTag::BlockEntity, None)));
    }

    #[test]
    fn mixed_biomes_are_packed_per_block() {
        let mut ids = [1i32; 16];
        ids[3] = 2; // x 12..16, z 0..4
        let mut buffer = Vec::new();
        write_biome_storage(&mut buffer, &ids);
        assert_eq!(buffer[0], (1 << 1) | 1);
        // 128 words, then the palette.
        assert_eq!(&buffer[1 + 512..], &[2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]);
        let bit = |i: usize| {
            let word = u32::from_le_bytes(
                buffer[1 + i / 32 * 4..1 + i / 32 * 4 + 4]
                    .try_into()
                    .unwrap(),
            );
            word >> (i % 32) & 1
        };
        // XZY order: x 12, z 0 is desert; x 0, z 12 is plains.
        assert_eq!(bit(12 * 256), 1);
        assert_eq!(bit(12 * 16), 0);
    }

    /// Multi-chunk, multi-section world: exercises the parallel encode path and verifies the
    /// expected LevelDB records actually land (the empty-world tests above never reached encoding).
    #[test]
    fn parallel_chunk_encode_writes_expected_records() {
        let mut world = WorldToModify::default();
        // Blocks across several chunks spanning two regions, at three section heights (4, 0, -2).
        let chunk_coords = [(0i32, 0i32), (1, 0), (0, 1), (33, 2)];
        for &(cx, cz) in &chunk_coords {
            for y in [70i32, 5, -20] {
                world.set_block_if_absent(
                    cx * 16 + 2,
                    y,
                    cz * 16 + 3,
                    crate::block_definitions::STONE,
                );
            }
        }

        let temp_dir = tempfile::tempdir().expect("tempdir");
        let writer = BedrockWriter::new(
            temp_dir.path().join("world"),
            "Parallel Test".to_string(),
            None,
            None,
            false,
            "local".to_string(),
            1.0,
            crate::args::GameMode::Creative,
            6000,
            false,
        );
        let staging = temp_dir.path().join("staging");
        fs::create_dir_all(&staging).expect("staging dir");
        writer
            .write_chunks_to_db(&staging, &world)
            .expect("write chunks");

        // Reopen the LevelDB and verify each populated chunk got version + Data3D + subchunk(4).
        let mut opts = bedrock_db_options();
        opts.create_if_missing = false;
        let mut db = DB::open(staging.join("db").into_boxed_path(), opts).expect("reopen db");

        for &(cx, cz) in &chunk_coords {
            let pos = (cx, cz);
            let version = build_chunk_key_bytes(pos, KeyTypeTag::Version, None);
            assert_eq!(
                db.get(&version).as_deref(),
                Some(&[42u8][..]),
                "version record missing for chunk ({cx}, {cz})"
            );

            let data3d = build_chunk_key_bytes(pos, KeyTypeTag::Data3D, None);
            assert!(
                db.get(&data3d).is_some(),
                "Data3D record missing for chunk ({cx}, {cz})"
            );

            // Every section we populated (positive, zero, negative index) must be written.
            for section_y in [4i8, 0, -2] {
                let subchunk =
                    build_chunk_key_bytes(pos, KeyTypeTag::SubChunkPrefix, Some(section_y));
                assert!(
                    db.get(&subchunk).is_some_and(|b| !b.is_empty()),
                    "subchunk {section_y} missing for chunk ({cx}, {cz})"
                );
            }
        }
    }
}

#[cfg(test)]
mod leveldb_tests {
    use super::*;
    use rusty_leveldb::LdbIterator;
    use rusty_leveldb::DB;

    fn writer(dir: &Path) -> BedrockWriter {
        super::tests::test_writer(dir.join("world"))
    }

    /// A world of 20 x 20 chunks around the origin, each with blocks at three section
    /// heights, one of them below zero.
    fn world_around_origin() -> WorldToModify {
        let mut world = WorldToModify::default();
        for cx in -10..10 {
            for cz in -10..10 {
                for y in [70, 5, -20] {
                    world.set_block_if_absent(
                        cx * 16 + 2,
                        y,
                        cz * 16 + 3,
                        crate::block_definitions::STONE,
                    );
                }
            }
        }
        world
    }

    /// Every record of the database under `db_path`, in key order.
    fn read_all(db_path: &Path) -> Vec<DbRecord> {
        let mut opts = bedrock_db_options();
        opts.create_if_missing = false;
        opts.paranoid_checks = true;
        let mut db = DB::open(db_path, opts).expect("open db");
        let mut iter = db.new_iter().expect("iterator");
        let mut records = Vec::new();
        while let Some(record) = iter.next() {
            records.push(record);
        }
        records
    }

    /// What the tables must hold: every chunk's records, in key order.
    fn expected_records(writer: &BedrockWriter, world: &WorldToModify) -> Vec<DbRecord> {
        let mut records: Vec<DbRecord> = sorted_chunks(world)
            .into_iter()
            .flat_map(|(x, z, chunk)| {
                writer
                    .encode_chunk_records(x, z, chunk, &mut BTreeSet::new())
                    .unwrap()
            })
            .collect();
        records.sort();
        records
    }

    #[test]
    fn a_bulk_loaded_world_reads_back_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = writer(tmp.path());
        let world = world_around_origin();
        writer.write_chunks_to_db(tmp.path(), &world).unwrap();

        let db_path = tmp.path().join("db");
        // Nothing but the tables, the manifest and the pointer to it.
        for entry in fs::read_dir(&db_path).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(
                name.ends_with(".ldb") || name.starts_with("MANIFEST-") || name == "CURRENT",
                "unexpected file {name}"
            );
        }

        let expected = expected_records(&writer, &world);
        // Version, finalized state, Data3D and three subchunks per chunk.
        assert_eq!(expected.len(), 400 * 6);
        assert_eq!(read_all(&db_path), expected);
    }

    #[test]
    fn signs_round_trip_across_chunks_with_only_the_maps_in_use() {
        use super::super::{WorldEditor, WorldFormat};
        use crate::block_definitions::STONE;
        use crate::decals::{TextStyle, TrafficSign};
        use nbtx::Value as V;

        let tmp = tempfile::tempdir().unwrap();
        let bounds = XZBBox::rect_from_min_max(-32, -32, 63, 63).unwrap();
        let mut editor = WorldEditor::new_with_format_and_name(
            tmp.path().to_owned(),
            &bounds,
            LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap(),
            WorldFormat::BedrockMcWorld,
            None,
            None,
            false,
        );
        let name = DecalKey::text(TextStyle::Fascia, "Café Central", 2);
        let stop = DecalKey::Traffic(TrafficSign::Stop);
        let ctx = Arc::new(SignageContext::with_keys(vec![name.clone(), stop.clone()]));
        editor.set_signage(ctx.clone());
        // Both frames across a chunk boundary, each alone in its section.
        for x in [15, 16] {
            editor.set_block_absolute(STONE, x, 16, -1, None, None);
            editor.set_block_absolute(STONE, x, 15, 0, None, None);
        }
        assert!(editor.place_decal(15, 16, -1, 3, &name));
        // Bedrock cannot hang another frame back-to-back in that cell.
        assert!(!editor.place_decal(15, 16, 1, 2, &stop));
        // A later solid block wins and must not leave an orphaned map.
        assert!(editor.place_decal(5, 16, 1, 2, &stop));
        editor.set_block_absolute(STONE, 5, 16, 0, None, None);
        editor.set_block_absolute(STONE, 1, 8, 1, None, None);
        assert!(editor.place_wall_sign(1, 8, 1, 3, &["中央通り", "二丁目"]));

        let writer = writer(tmp.path())
            .with_branding_map(Some(1_000_000))
            .with_signage(Some(ctx.clone()), None);
        let db_path = tmp.path().join("db");
        fs::create_dir_all(&db_path).unwrap();
        let chunks = sorted_chunks(&editor.world);
        let progress = SaveProgress::new(chunks.len());
        let tables = writer
            .write_tables(&db_path, &chunks, 1, 1, &progress)
            .unwrap();
        install_tables(&bedrock_db_options(), &db_path, 1, tables).unwrap();
        let records: BTreeMap<_, _> = read_all(&db_path).into_iter().collect();
        assert_eq!(
            records
                .keys()
                .filter(|key| key.starts_with(b"map_"))
                .count(),
            3
        );
        assert!(records.contains_key(b"map_1000000".as_slice()));
        let canvas = render(&name, None);
        let entry = ctx.registry.get(&name).unwrap();
        for col in 0..2 {
            let id = entry.tile_id(col, 0);
            let map = &records[format!("map_{id}").as_bytes()];
            let map = &super::tests::compounds(map)[0];
            assert_eq!(map["mapId"], V::Long(i64::from(id)));
            assert_eq!(map["mapLocked"], V::Byte(1));
            assert_eq!(map["colors"], V::ByteArray(canvas.tile_rgba(col, 0)));
            let pos = (col as i32, 0);
            let sub = &records[&build_chunk_key_bytes(pos, KeyTypeTag::SubChunkPrefix, Some(1))];
            assert!(sub.windows(15).any(|s| s == b"minecraft:frame"));
            let entities = super::tests::compounds(
                &records[&build_chunk_key_bytes(pos, KeyTypeTag::BlockEntity, None)],
            );
            let frames: Vec<_> = entities
                .iter()
                .filter(|e| e["id"] == V::String("ItemFrame".into()))
                .collect();
            assert_eq!(frames.len(), 1);
            let V::Compound(item) = &frames[0]["Item"] else {
                panic!("no map item")
            };
            let V::Compound(tag) = &item["tag"] else {
                panic!("no map tag")
            };
            assert_eq!(tag["map_uuid"], V::Long(i64::from(id)));
            if col == 0 {
                let sign = entities
                    .iter()
                    .find(|e| e["id"] == V::String("Sign".into()))
                    .unwrap();
                let V::Compound(front) = &sign["FrontText"] else {
                    panic!("no front text")
                };
                assert_eq!(front["Text"], V::String("中央通り\n二丁目".into()));
            }
        }
    }

    /// The map at spawn is one more record, whichever run or table it falls into.
    #[test]
    fn the_branding_map_is_stored_among_the_chunks() {
        let world = world_around_origin();
        let far_side = {
            // Chunks whose keys all sort before the map's, and all after it.
            let mut low = WorldToModify::default();
            low.set_block_if_absent(16, 5, 0, crate::block_definitions::STONE);
            let mut high = WorldToModify::default();
            high.set_block_if_absent(-16, 5, 0, crate::block_definitions::STONE);
            [low, high]
        };
        for world in std::iter::once(&world).chain(&far_side) {
            for (per_run, table_bytes) in [(1, 1), (7, MAX_TABLE_BYTES), (1024, MAX_TABLE_BYTES)] {
                let tmp = tempfile::tempdir().unwrap();
                let plain = writer(tmp.path());
                let writer = writer(tmp.path()).with_branding_map(Some(1_000_000));
                let db_path = tmp.path().join("db");
                fs::create_dir_all(&db_path).unwrap();
                let chunks = sorted_chunks(world);
                let progress = SaveProgress::new(chunks.len());
                let tables = writer
                    .write_tables(&db_path, &chunks, per_run, table_bytes, &progress)
                    .unwrap();
                install_tables(&bedrock_db_options(), &db_path, 1, tables).unwrap();

                let (maps, rest): (Vec<_>, Vec<_>) = read_all(&db_path)
                    .into_iter()
                    .partition(|(key, _)| key.starts_with(b"map_"));
                assert_eq!(rest, expected_records(&plain, world));
                assert_eq!(maps.len(), 1);
                assert_eq!(maps[0].0, b"map_1000000");
                // A byte array of 128 x 128 RGBA pixels, the image's own.
                let mut colors = b"\x07\x06\x00colors".to_vec();
                colors.extend_from_slice(&65_536i32.to_le_bytes());
                colors.extend_from_slice(&crate::map_item::branding_map_rgba().unwrap());
                let value = &maps[0].1;
                assert!(value.windows(colors.len()).any(|w| w == colors));
            }
        }
    }

    #[test]
    fn tables_are_closed_at_the_size_limit_and_runs_split_the_work() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = writer(tmp.path());
        let world = world_around_origin();
        let chunks = sorted_chunks(&world);
        let db_path = tmp.path().join("db");
        fs::create_dir_all(&db_path).unwrap();

        // Seven runs of at most 64 chunks, and a limit that a few chunks reach.
        let progress = SaveProgress::new(chunks.len());
        let tables = writer
            .write_tables(&db_path, &chunks, 64, 2048, &progress)
            .unwrap();
        assert!(tables.len() > 7 * 2, "only {} tables", tables.len());
        assert!(tables.iter().all(|t| t.size() < 64 * 1024));
        let mut numbers: Vec<u64> = tables.iter().map(|t| t.num()).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), tables.len());
        assert_eq!(
            tables.iter().map(|t| t.entries()).sum::<usize>(),
            chunks.len() * 6
        );

        install_tables(&bedrock_db_options(), &db_path, 1, tables).unwrap();
        assert_eq!(read_all(&db_path), expected_records(&writer, &world));
    }

    #[test]
    fn an_empty_world_still_gets_a_database() {
        let tmp = tempfile::tempdir().unwrap();
        let writer = writer(tmp.path());
        writer
            .write_chunks_to_db(tmp.path(), &WorldToModify::default())
            .unwrap();
        assert!(tmp.path().join("db").join("CURRENT").is_file());
        assert!(read_all(&tmp.path().join("db")).is_empty());
    }

    #[test]
    fn chunk_keys_sort_bytewise_not_by_coordinate() {
        // The low byte of x comes first, so chunk 256 sorts before chunk 1, and a negative
        // coordinate after every positive one of the same low byte.
        assert!(chunk_key_prefix(256, 0) < chunk_key_prefix(1, 0));
        assert!(chunk_key_prefix(1, 5) < chunk_key_prefix(1, -1));
        assert!(chunk_key_prefix(0, 9) < chunk_key_prefix(-256, 0));
    }

    #[test]
    fn runs_are_sized_between_their_bounds() {
        assert_eq!(chunks_per_run(0, 8), MIN_CHUNKS_PER_RUN);
        assert_eq!(chunks_per_run(3000, 8), MIN_CHUNKS_PER_RUN);
        assert_eq!(chunks_per_run(16_000, 8), 500);
        assert_eq!(chunks_per_run(1_000_000, 8), MAX_CHUNKS_PER_RUN);
        assert_eq!(chunks_per_run(16_000, 0), MAX_CHUNKS_PER_RUN);
    }

    #[test]
    fn the_compressors_round_trip_what_does_and_does_not_compress() {
        // xorshift noise does not compress, so the output outgrows the first buffer.
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let noise: Vec<u8> = (0..70_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        for zlib_header in [false, true] {
            let compressor = DeflateCompressor::new(zlib_header);
            for block in [Vec::new(), vec![7u8; 5000], noise.clone()] {
                let packed = compressor.encode(block.clone()).unwrap();
                // Twice, since the compressor keeps its state between blocks.
                assert_eq!(compressor.encode(block.clone()).unwrap(), packed);
                assert_eq!(compressor.decode(packed).unwrap(), block);
            }
            assert!(compressor.encode(vec![7u8; 5000]).unwrap().len() < 100);
            assert!(compressor.decode(vec![0xFF; 16]).is_err());
        }
    }

    #[test]
    fn tables_are_stored_in_the_archive_and_the_rest_is_deflated() {
        let tmp = tempfile::tempdir().unwrap();
        let mut writer = writer(tmp.path());
        let world = world_around_origin();
        let bbox = XZBBox::rect_from_xz_lengths(320.0, 320.0).unwrap();
        let llbbox = LLBBox::new(0.0, 0.0, 0.01, 0.01).unwrap();
        writer.write_world(&world, &bbox, &llbbox).unwrap();

        let archive = File::open(tmp.path().join("world.mcworld")).unwrap();
        let mut zip = zip::ZipArchive::new(archive).unwrap();
        let mut tables = 0;
        for i in 0..zip.len() {
            let file = zip.by_index(i).unwrap();
            let name = file.name().unwrap().to_string();
            if name.ends_with(".ldb") {
                assert_eq!(file.compression(), CompressionMethod::Stored, "{name}");
                tables += 1;
            } else if name == "level.dat" {
                assert_eq!(file.compression(), CompressionMethod::Deflated);
            }
        }
        assert!(tables > 0);
    }

    /// Tiny memtables and tables force many flushes and compactions, so every block goes
    /// through our compressors both ways, many times over. This workload also used to
    /// corrupt the table cache of rusty-leveldb before 4.0.2.
    #[test]
    fn bedrock_db_survives_heavy_compaction() {
        let tmp = tempfile::tempdir().unwrap();
        let mut opts = bedrock_db_options();
        opts.create_if_missing = true;
        opts.write_buffer_size = 16 * 1024;
        opts.max_file_size = 16 * 1024;
        let mut db = DB::open(tmp.path().join("db").into_boxed_path(), opts).unwrap();

        // xorshift, so keys land out of order and overlap across tables
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for i in 0..15_000u32 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let key = (x % 10_000).to_le_bytes();
            db.put(&key, &[(i % 251) as u8; 200]).unwrap();
        }
        db.flush().unwrap();
        assert!(db.get(&(x % 10_000).to_le_bytes()).is_some());
    }

    #[test]
    fn monotonic_env_clock_never_goes_backwards() {
        let env = MonotonicDiskEnv::new();
        let a = env.micros();
        assert!(a > 0);
        assert!(env.micros() >= a);
    }
}
