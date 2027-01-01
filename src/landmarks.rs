//! Hand-built models for landmarks whose OpenStreetMap geometry is too coarse.
//! Matched by Wikidata QID so a model only replaces that one object, and placed
//! from the anchor lat/lon because ways get clipped to the selected area.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use colored::Colorize;
use fastnbt::Value;
use fnv::FnvHashMap;
use rayon::prelude::*;

use crate::args::Args;
use crate::block_definitions::{
    Block, BlockWithProperties, AIR, LIGHT, LIGHT_GRAY_CONCRETE, POLISHED_BASALT, STONE,
};
use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::{LLBBox, LLPoint};
use crate::floodfill_cache::CoordinateBitmap;
use crate::models_3d::footprint::Bbox;
use crate::osm_parser::ProcessedElement;
use crate::structures::schematic::{
    load_drawing, load_palettized, load_palettized_in_box, rotate_drawing_props, rotate_props,
    turn_drawings, turned_blocks, BlockNeeds, DrawingFile, DrawingPalette, PalettizedSchematic,
    OTHER_SIZE,
};
use crate::world_editor::WorldEditor;

/// Where a landmark's blocks come from.
enum Source {
    /// A gzipped Sponge `.schem`.
    Schem(&'static [u8]),
    /// Built in code, laid out as a loaded `.schem`.
    Built(fn() -> PalettizedSchematic),
    /// Built in code to sit in sloping ground: columns at most a layer above `ground_y` follow
    /// the terrain one by one, and each taller part rests on the highest ground it meets, its
    /// footings carried down to the ground under them.
    OnTerrain(fn() -> PalettizedSchematic),
    /// A gzipped Sponge `.schem` placed as `OnTerrain` is.
    SchemOnTerrain(&'static [u8]),
    /// A `.schem` of terrain itself, placed as `Schem` only where the ground keeps its real height.
    Terrain(&'static [u8]),
    /// A building's gzipped Sponge `.schem` known only at run time: placed as `Schem` in its own
    /// box, at any quarter turn from its `turn`, on the ground under its `footing` columns.
    Drawing {
        run: &'static RunDrawing,
        /// Said after the line that places it.
        credits: &'static str,
        /// It stands level on a slope, on the ground of its upper side.
        levelled: bool,
    },
}

/// A drawing's file as a run reads it.
struct RunDrawing {
    schem: Vec<u8>,
    size: [i32; 3],
    /// How its file is turned to it, where no quarter turn fits the world.
    free: Option<FreeTurn>,
    /// Columns that stand on the ground, a sample of them: model x and z.
    footing: Vec<(i16, i16)>,
    /// One bit per column that holds a block, x fastest.
    columns: Vec<u64>,
    /// What the actual schematic's blocks need, after rotation.
    required: BlockNeeds,
    /// Its layer that stands on the ground, and the highest that holds a block.
    ground_y: i32,
    top_y: i32,
    top_door: Option<i32>,
}

/// Degrees to turn by, the files turned as one and which of them is meant.
struct FreeTurn {
    degrees: f64,
    group: Arc<Vec<GroupFile>>,
    which: usize,
}

/// Drawings that touch: their files, which of them is meant, and the first one's anchor.
pub(crate) struct Group {
    pub files: Arc<Vec<GroupFile>>,
    pub which: usize,
    pub first: (f64, f64),
}

/// The file of one drawing of a group.
pub(crate) struct GroupFile {
    pub schem: Vec<u8>,
    pub sha256: String,
    pub size: [i32; 3],
    pub origin: [i32; 3],
    /// Where its origin lies from the first one's, in the world it was drawn in.
    pub at: (f64, f64),
}

/// One bundled landmark model.
struct Landmark {
    /// Shown in the placement log line.
    name: &'static str,
    /// Wikidata QID of the object this model replaces; empty when it has none.
    qid: &'static str,
    /// Fallback identity if the element lost its `wikidata` tag, and mapped parts the model replaces.
    osm_ids: &'static [(&'static str, u64)],
    /// One block per metre.
    model: Source,
    /// Point the anchor is pinned to.
    lat: f64,
    lon: f64,
    /// Schematic XZ that lands on (`lat`, `lon`).
    anchor_x: f64,
    anchor_z: f64,
    /// Schematic Y sitting at ground level; layers below it get dug in.
    ground_y: i32,
    /// Shift against the sampled ground. Negative digs the model in.
    ground_offset: i32,
    /// Blocks marking the interior, which is dug out. Empty digs out everything.
    interior_marker: &'static [Block],
    /// How far the ground reaches in past the interior, in blocks.
    ground_overlap: i32,
    /// Half-extents in metres of the area whose OSM features this replaces.
    suppress_half_x: f64,
    suppress_half_z: f64,
    /// Width in metres of a ring past the suppress box whose ground sets the base height, for
    /// a model that is mostly a pit; 0 reads the ground over the box itself.
    ground_ring_m: f64,
    /// Farthest the model reaches from the anchor, in metres.
    reach_m: i32,
    /// Blocks the model stands above its ground, so the build height can count it without
    /// decoding it. A test holds it to the model.
    height: i32,
    /// A `Schem` model's walls shared with its neighbours, a `.schem` drawn in the model's box.
    /// They go only where a neighbour leaves the cell empty.
    shared_walls: Option<&'static [u8]>,
    /// The `--rotation` the model is drawn square to; it goes only into worlds within
    /// `TURN_TOLERANCE_DEG` of it, unresampled. `None` turns with any world.
    turn: Option<f64>,
}

/// How far a world may be turned from a model's `turn` and still get it.
const TURN_TOLERANCE_DEG: f64 = 3.0;

// The building and its eleven mapped parts.
const NEW_YORK_PUBLIC_LIBRARY_IDS: &[(&str, u64)] = &[
    ("way", 265_302_076),
    ("way", 292_055_454),
    ("way", 292_055_455),
    ("way", 292_055_456),
    ("way", 292_055_457),
    ("way", 292_055_458),
    ("way", 292_055_802),
    ("way", 292_055_803),
    ("way", 292_055_804),
    ("way", 292_055_805),
    ("way", 292_055_806),
    ("way", 292_055_807),
];
// The block with the 11 Wall Street tower, its building relation and parts.
const NEW_YORK_STOCK_EXCHANGE_IDS: &[(&str, u64)] = &[
    ("way", 278_053_530),
    ("relation", 11_519_485),
    ("way", 378_259_074),
    ("way", 378_259_075),
    ("way", 378_259_076),
    ("way", 378_259_077),
    ("way", 378_259_078),
    ("way", 378_259_079),
    ("way", 378_259_080),
    ("way", 378_259_081),
    ("way", 378_259_082),
    ("way", 378_259_083),
    ("way", 378_259_084),
];
// The chapel, its building relation, steeple stages and portico columns.
const ST_PAULS_CHAPEL_IDS: &[(&str, u64)] = &[
    ("way", 277_904_752),
    ("relation", 11_518_959),
    ("way", 290_510_522),
    ("way", 290_510_523),
    ("way", 290_510_524),
    ("way", 290_510_525),
    ("way", 290_510_526),
    ("way", 290_510_527),
    ("way", 290_510_528),
    ("way", 290_510_529),
    ("way", 290_510_530),
    ("way", 290_510_531),
    ("way", 290_510_532),
    ("way", 290_510_533),
    ("way", 290_510_534),
    ("way", 290_510_535),
];
// Nos. 1 to 13, which have no Wikidata item: six houses mapped alone and Nos. 7 to 13 as one.
const WASHINGTON_SQUARE_NORTH_ROW_IDS: &[(&str, u64)] = &[
    ("way", 248_166_215),
    ("way", 248_166_214),
    ("way", 248_166_216),
    ("way", 248_166_252),
    ("way", 248_166_217),
    ("way", 248_166_213),
    ("way", 248_166_273),
];

// Each pool, its parapet, and the rings mapped inside it: the brink, the pool, the void's lip.
const MEMORIAL_NORTH_POOL_IDS: &[(&str, u64)] = &[
    ("way", 697_722_178),
    ("way", 697_722_177),
    ("relation", 11_034_000),
    ("relation", 6_104_490),
    ("relation", 11_034_002),
    ("way", 407_696_183),
    ("way", 697_619_011),
    ("way", 697_722_176),
];
const MEMORIAL_SOUTH_POOL_IDS: &[(&str, u64)] = &[
    ("way", 697_722_181),
    ("way", 697_722_180),
    ("relation", 11_033_999),
    ("relation", 6_104_489),
    ("relation", 11_034_001),
    ("way", 407_696_184),
    ("way", 697_619_010),
    ("way", 407_696_181),
];

// The town hall's multipolygon and the 41 building parts mapped inside it and on its front line.
const NEUES_RATHAUS_IDS: &[(&str, u64)] = &[
    ("relation", 147_095),
    ("way", 105_070_991),
    ("way", 219_431_689),
    ("way", 222_518_027),
    ("way", 222_518_028),
    ("way", 222_518_030),
    ("way", 223_907_239),
    ("way", 223_907_241),
    ("way", 223_907_242),
    ("way", 223_907_278),
    ("way", 223_907_279),
    ("way", 223_907_281),
    ("way", 223_907_284),
    ("way", 223_907_285),
    ("way", 224_138_001),
    ("way", 224_138_002),
    ("way", 224_138_003),
    ("way", 224_138_004),
    ("way", 224_138_007),
    ("way", 224_138_008),
    ("way", 224_138_009),
    ("way", 224_138_010),
    ("way", 224_138_012),
    ("way", 224_253_363),
    ("way", 224_253_364),
    ("way", 224_253_365),
    ("way", 224_253_366),
    ("way", 224_253_367),
    ("way", 224_253_368),
    ("way", 224_253_369),
    ("way", 224_253_371),
    ("way", 224_253_373),
    ("way", 224_253_375),
    ("way", 224_253_377),
    ("way", 224_253_378),
    ("way", 224_253_380),
    ("way", 224_253_381),
    ("way", 224_253_383),
    ("way", 224_253_385),
    ("way", 224_253_386),
    ("way", 224_253_387),
    ("way", 497_647_021),
];

/// Anchors are measured by matching each model against its real OSM footprint.
const LANDMARKS: &[Landmark] = &[
    Landmark {
        name: "Olympiastadion München",
        qid: "Q131610",
        // The stadium and the eight concrete backstay anchors the model builds.
        osm_ids: &[
            ("way", 419_656_920),
            ("way", 117_479_842),
            ("way", 117_479_843),
            ("way", 117_479_845),
            ("way", 117_479_850),
            ("way", 117_479_852),
            ("way", 117_479_855),
            ("way", 117_479_856),
            ("way", 117_479_858),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/olympiastadion_munich.schem"
        )),
        // Origin of the model's laser survey frame, 4 m WSW of the field centre; true north.
        lat: 48.173_102_3,
        lon: 11.546_496_1,
        anchor_x: 189.5,
        anchor_z: 201.5,
        // The pitch, 8.3 m under the median ground round the bowl.
        ground_y: 3,
        ground_offset: -9,
        // The ring's fill, moat, booth and tunnels; filling the enclosed ring gives the bowl.
        interior_marker: &[LIGHT_GRAY_CONCRETE],
        // Keeps the outer walkway's rim, so its edge meets the terrain.
        ground_overlap: 1,
        // Stops short of the retail units 155 m east and the roofs 210 m north.
        suppress_half_x: 135.0,
        suppress_half_z: 145.0,
        ground_ring_m: 0.0,
        reach_m: 217,
        height: 84,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Olympiahalle",
        qid: "Q48849",
        // The hall, its roof and connectors, and the mapped cable anchors it builds.
        osm_ids: &[
            ("way", 303_099_272),
            ("way", 15_805_226),
            ("way", 302_726_370),
            ("way", 117_477_621),
            ("way", 117_470_701),
            ("way", 117_468_801),
            ("way", 117_468_806),
            ("way", 117_470_696),
            ("way", 117_470_697),
            ("way", 117_470_698),
            ("way", 117_470_700),
            ("way", 117_470_703),
            ("way", 117_470_705),
            ("way", 117_470_707),
            ("way", 117_470_708),
            ("way", 117_470_709),
            ("way", 117_470_711),
            ("way", 117_470_712),
            ("way", 117_470_713),
            ("way", 117_470_714),
            ("way", 117_477_617),
            ("way", 117_479_853),
            ("way", 117_523_417),
            ("way", 117_523_419),
            ("way", 117_524_350),
            ("way", 118_239_000),
            ("way", 118_241_446),
            ("way", 118_241_447),
            ("way", 118_241_448),
            ("way", 118_241_449),
            ("way", 118_241_450),
            ("way", 118_241_451),
            ("way", 360_117_190),
            ("way", 360_117_191),
            ("way", 360_117_192),
            ("way", 360_117_193),
            ("way", 360_117_194),
            ("way", 360_341_546),
            ("way", 360_341_549),
            ("way", 360_341_552),
            ("way", 360_341_554),
            ("way", 360_341_560),
            ("way", 360_341_561),
            ("way", 360_341_564),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/olympiahalle_munich.schem"
        )),
        // Centroid of the mapped outline; roof, masts and anchors at their laser heights.
        lat: 48.174_924_8,
        lon: 11.550_061_4,
        anchor_x: 222.2,
        anchor_z: 176.3,
        // The layer of the laser's median ground over the sampled grid.
        ground_y: 13,
        ground_offset: 0,
        // A sill under every glass-wall column rings exactly the mapped outline.
        interior_marker: &[POLISHED_BASALT],
        ground_overlap: 0,
        // Short of the admin office and the retail unit, which are not modelled.
        suppress_half_x: 60.0,
        suppress_half_z: 50.0,
        ground_ring_m: 0.0,
        reach_m: 238,
        height: 61,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Olympia-Schwimmhalle",
        qid: "Q3882013",
        // The hall, its roof and connector to the Olympiahalle, the lake mast, cables and anchors.
        osm_ids: &[
            ("way", 227_012_665),
            ("way", 15_805_217),
            ("way", 117_468_809),
            ("way", 117_470_710),
            ("way", 117_479_859),
            ("way", 118_153_987),
            ("way", 118_153_988),
            ("way", 118_153_989),
            ("way", 118_153_990),
            ("way", 118_153_991),
            ("way", 118_153_992),
            ("way", 118_153_993),
            ("way", 118_161_792),
            ("way", 118_161_796),
            ("way", 269_819_552),
            ("way", 117_468_804),
            ("way", 117_468_800),
            ("way", 117_468_805),
            ("way", 117_468_808),
            ("way", 117_468_810),
            ("way", 360_117_188),
            ("way", 360_117_189),
            ("way", 360_341_557),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/olympia_schwimmhalle_munich.schem"
        )),
        // Centroid of the mapped outline; roof, mast and anchors at their laser heights.
        lat: 48.173_552_8,
        lon: 11.551_536_7,
        anchor_x: 97.9,
        anchor_z: 114.9,
        ground_y: 12,
        ground_offset: 0,
        // A sill under every glass-wall column rings exactly the mapped outline.
        interior_marker: &[POLISHED_BASALT],
        ground_overlap: 0,
        suppress_half_x: 40.0,
        suppress_half_z: 55.0,
        ground_ring_m: 0.0,
        reach_m: 135,
        height: 69,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Olympiaturm",
        qid: "Q599148",
        osm_ids: &[("way", 164_084_344)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/olympiaturm_munich.schem"
        )),
        // Shaft axis fitted to the laser points.
        lat: 48.174_417_1,
        lon: 11.553_755_7,
        anchor_x: 15.5,
        anchor_z: 15.5,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // Not the visitor entrance building 27 m east.
        suppress_half_x: 22.0,
        suppress_half_z: 22.0,
        ground_ring_m: 0.0,
        reach_m: 22,
        height: 291,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Elizabeth Tower",
        qid: "Q41225",
        osm_ids: &[("way", 123_557_148)],
        model: Source::Built(crate::structures::elizabeth_tower::build),
        // Centre of the mapped outline; standing square to its 6.4 degree turn moves corners ~1 m.
        lat: 51.500_701_2,
        lon: -0.124_573_0,
        anchor_x: 8.5,
        anchor_z: 8.5,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The tower's own parts, not the Palace wings against it.
        suppress_half_x: 8.0,
        suppress_half_z: 8.0,
        ground_ring_m: 0.0,
        reach_m: 13,
        height: 96,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Sydney Opera House",
        qid: "Q45178",
        osm_ids: &[("relation", 9_596_872)],
        model: Source::Built(crate::structures::sydney_opera_house::build),
        // Built on the mapped outline, shell parts and harbour edge; anchored mid-podium.
        lat: -33.857_024_6,
        lon: 151.215_191_8,
        anchor_x: 90.0,
        anchor_z: 105.0,
        // The broadwalk sits on the ground, the seawall below it.
        ground_y: crate::structures::sydney_opera_house::GROUND,
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // The podium and its shells, not the forecourt buildings.
        suppress_half_x: 72.0,
        suppress_half_z: 102.0,
        ground_ring_m: 0.0,
        reach_m: 155,
        height: 64,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Brandenburger Tor",
        qid: "Q82425",
        osm_ids: &[("way", 518_071_791), ("relation", 7_288_267)],
        model: Source::Built(crate::structures::brandenburger_tor::build),
        // Middle of the twelve mapped columns. The model is sheared onto the gate's turn.
        lat: 52.516_271_9,
        lon: 13.377_702_2,
        anchor_x: crate::structures::brandenburger_tor::GATE_X as f64 + 0.5,
        anchor_z: crate::structures::brandenburger_tor::GATE_Z as f64 + 0.5,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // Gate, colonnades and gatehouses, not Haus Sommer or Haus Liebermann beside them.
        suppress_half_x: 30.0,
        suppress_half_z: 38.0,
        ground_ring_m: 0.0,
        reach_m: 46,
        height: 26,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Reichstagsgebäude",
        qid: "Q151897",
        osm_ids: &[("relation", 2_201_742)],
        model: Source::Built(crate::structures::reichstag::build),
        // Middle of the dome, from the mapped outline and Berlin's surface model.
        lat: 52.518_595_7,
        lon: 13.376_098_4,
        anchor_x: crate::structures::reichstag::ANCHOR.0,
        anchor_z: crate::structures::reichstag::ANCHOR.1,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The building and its steps, not the visitor pavilions on Platz der Republik.
        suppress_half_x: 64.0,
        suppress_half_z: 74.0,
        ground_ring_m: 0.0,
        reach_m: 92,
        height: 53,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Elbphilharmonie",
        qid: "Q673223",
        osm_ids: &[("way", 24_981_342)],
        model: Source::Built(crate::structures::elbphilharmonie::build),
        // Middle of the mapped outline's bounding box, which the model is built on.
        lat: 53.541_250_6,
        lon: 9.984_103_2,
        anchor_x: 60.0,
        anchor_z: 44.5,
        ground_y: crate::structures::elbphilharmonie::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The warehouse and its parts, short of the ticket pavilion east of it.
        suppress_half_x: 57.5,
        suppress_half_z: 41.5,
        ground_ring_m: 0.0,
        reach_m: 72,
        height: 100,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Hollywood Sign",
        qid: "Q180376",
        osm_ids: crate::structures::hollywood_sign::LETTER_WAYS,
        model: Source::OnTerrain(crate::structures::hollywood_sign::build),
        // The mapped sign node; the letters stand on their mapped baselines around it.
        lat: 34.134_099_1,
        lon: -118.321_652_0,
        anchor_x: crate::structures::hollywood_sign::ANCHOR_X as f64,
        anchor_z: crate::structures::hollywood_sign::ANCHOR_Z as f64,
        ground_y: crate::structures::hollywood_sign::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 56.0,
        suppress_half_z: 10.0,
        ground_ring_m: 0.0,
        reach_m: 58,
        height: 14,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Stonehenge",
        qid: "Q39671",
        osm_ids: crate::structures::stonehenge::MAPPED,
        model: Source::OnTerrain(crate::structures::stonehenge::build),
        // Centre of the sarsen circle, the stone plan fitted to the mapped stones.
        lat: 51.178_860_4,
        lon: -1.826_203_6,
        anchor_x: crate::structures::stonehenge::CENTRE_X as f64,
        anchor_z: crate::structures::stonehenge::CENTRE_Z as f64,
        ground_y: crate::structures::stonehenge::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The henge; nothing is built inside it.
        suppress_half_x: 62.0,
        suppress_half_z: 62.0,
        ground_ring_m: 0.0,
        reach_m: 162,
        height: 8,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Colosseum",
        qid: "Q10285",
        osm_ids: &[("relation", 1_834_818)],
        model: Source::Built(crate::structures::colosseum::build),
        // Centre of the 188 by 156 m ellipse fitted to the mapped rings, arena and hypogeum.
        lat: 41.890_236_8,
        lon: 12.492_329_1,
        anchor_x: crate::structures::colosseum::CX,
        anchor_z: crate::structures::colosseum::CZ,
        // Arena level; the hypogeum goes down below it.
        ground_y: crate::structures::colosseum::GROUND,
        ground_offset: -1,
        // A tuff course under the cavea; the outer rings and the paving follow the terrain.
        interior_marker: &[crate::block_definitions::TUFF],
        ground_overlap: 0,
        // The ellipse and nothing past it.
        suppress_half_x: 92.0,
        suppress_half_z: 80.0,
        ground_ring_m: 0.0,
        reach_m: 100,
        height: 49,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Cristo Redentor",
        qid: "Q79961",
        // The statue and terrace parts; the stairs down and station escalators stay with OSM.
        osm_ids: &[
            ("node", 4_919_986_733),
            ("relation", 16_147_269),
            ("way", 105_667_349),
            ("way", 1_447_517_217),
            ("way", 1_447_517_218),
            ("way", 1_447_517_219),
            ("way", 1_447_517_220),
            ("way", 1_021_319_646),
            ("way", 1_021_319_647),
            ("way", 1_021_319_651),
            ("way", 1_021_319_652),
            ("way", 1_021_319_653),
            ("way", 274_557_377),
            ("way", 274_562_791),
        ],
        model: Source::SchemOnTerrain(include_bytes!(
            "../assets/structures/landmarks/christ_the_redeemer.schem"
        )),
        // The mapped monument node; statue and pedestal face 80.9 degrees, as the mapped octagon.
        lat: -22.951_917_3,
        lon: -43.210_458_5,
        anchor_x: 21.5,
        anchor_z: 24.5,
        // Layer 0 is the footing, so every column stands on layer 1 as one part.
        ground_y: 1,
        // Puts the platform floor (layer 38) on the summit, which peaks.rs lifts to its mapped height.
        ground_offset: -38,
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 20.0,
        suppress_half_z: 18.0,
        ground_ring_m: 0.0,
        reach_m: 32,
        height: 76,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Taj Mahal",
        qid: "Q9141",
        // The complex way and relation; its 54 mapped parts fall inside the suppress box.
        osm_ids: &[("way", 375_257_537), ("relation", 11_089_173)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/taj_mahal.schem"
        )),
        // Mid-complex on its axis, 163 m south of the dome, so the box stays off the river.
        lat: 27.173_538_0,
        lon: 78.042_100_0,
        anchor_x: 154.5,
        anchor_z: 223.5,
        // Garden turf; the terrace is a metre above it, the river wall 7 layers below.
        ground_y: 7,
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // River wall to great gate, wall to wall; not the forecourt south of the gate.
        suppress_half_x: 155.0,
        suppress_half_z: 224.0,
        ground_ring_m: 0.0,
        reach_m: 275,
        height: 76,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Parthenon",
        qid: "Q10288",
        // Temple, Acropolis relation and corner parts; the box spares the site sheds 8 m south.
        osm_ids: &[
            ("way", 910_010_406),
            ("relation", 4_423_249),
            ("way", 386_428_494),
            ("way", 386_428_497),
            ("way", 386_428_499),
            ("way", 386_428_502),
            ("way", 386_428_503),
            ("way", 386_428_506),
            ("way", 386_428_509),
            ("way", 386_428_510),
            ("way", 386_428_512),
            ("way", 386_428_519),
            ("way", 386_428_521),
            ("way", 386_428_524),
            ("way", 386_428_527),
            ("way", 386_428_530),
            ("way", 386_428_540),
            ("way", 386_428_542),
            ("way", 386_428_543),
            ("way", 386_428_547),
            ("way", 386_428_549),
            ("way", 386_428_552),
            ("way", 386_428_562),
            ("way", 386_428_564),
            ("way", 386_428_579),
            ("way", 386_428_580),
            ("way", 386_428_590),
            ("way", 386_428_591),
            ("way", 386_428_598),
            ("way", 386_428_600),
            ("way", 386_428_602),
            ("way", 386_428_632),
            ("way", 386_428_644),
            ("way", 386_428_651),
            ("way", 386_428_654),
            ("way", 386_428_655),
            ("way", 386_428_686),
            ("way", 386_428_693),
            ("way", 386_428_708),
            ("way", 386_428_711),
            ("way", 386_428_713),
            ("way", 386_428_720),
            ("way", 386_428_737),
            ("way", 386_428_741),
            ("way", 386_428_742),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/parthenon.schem"
        )),
        // Middle of the colonnade; the 46 mapped columns centre within a centimetre of it.
        lat: 37.971_503_4,
        lon: 23.726_617_7,
        anchor_x: 41.0,
        anchor_z: 27.0,
        // Buried footing and euthynteria below; the stylobate stays level, so not on terrain.
        ground_y: 3,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 37.5,
        suppress_half_z: 20.5,
        ground_ring_m: 0.0,
        reach_m: 50,
        height: 18,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Arc de Triomphe",
        qid: "Q64436",
        osm_ids: &[("way", 226_413_508)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/arc_de_triomphe.schem"
        )),
        // Middle of the body from IGN LiDAR HD; the model is built at its 25.6 degree turn.
        lat: 48.873_778_8,
        lon: 2.295_038_7,
        anchor_x: 23.784,
        anchor_z: 29.451,
        // The paving under the vault is dug in.
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 26.0,
        suppress_half_z: 28.0,
        ground_ring_m: 0.0,
        reach_m: 40,
        height: 50,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Mount Rushmore",
        qid: "Q83497",
        // Carving, summit, talus (else grass) and the four head nodes (else statues on the faces).
        osm_ids: &[
            ("way", 550_692_883),
            ("node", 357_100_300),
            ("way", 823_076_723),
            ("node", 11_872_642_649),
            ("node", 11_872_642_650),
            ("node", 11_872_642_651),
            ("node", 11_872_642_652),
        ],
        model: Source::Terrain(include_bytes!(
            "../assets/structures/landmarks/mount_rushmore.schem"
        )),
        // Middle of the footprint's bounding box, on a block corner; shaped from USGS 3DEP lidar.
        lat: 43.878_649_3,
        lon: -103.458_775_4,
        anchor_x: 68.0,
        anchor_z: 93.0,
        // The median ground over the box, 1650 m.
        ground_y: 41,
        ground_offset: 0,
        // Every column is dug out from its lowest block, so carved hollows replace the terrain.
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 64.0,
        suppress_half_z: 89.0,
        ground_ring_m: 0.0,
        reach_m: 116,
        height: 85,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Eiffel Tower",
        qid: "Q243",
        // The tower way and its mapped pillars, floors and parts.
        osm_ids: &[
            ("way", 5_013_364),
            ("way", 69_034_127),
            ("way", 69_034_135),
            ("way", 69_034_179),
            ("way", 69_034_180),
            ("relation", 4_114_839),
            ("relation", 4_114_842),
            ("way", 308_021_389),
            ("way", 308_145_239),
            ("way", 308_145_258),
            ("way", 308_145_259),
            ("way", 308_687_744),
            ("way", 308_687_745),
            ("way", 308_687_748),
            ("way", 308_687_752),
            ("way", 308_687_753),
            ("way", 308_689_164),
            ("way", 308_689_165),
            ("way", 308_689_166),
            ("way", 308_689_167),
            ("way", 1_462_597_762),
            ("way", 1_462_597_763),
            ("way", 1_462_597_764),
            ("way", 1_462_597_765),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/eiffel_tower.schem"
        )),
        // Tower axis from IGN LiDAR HD; the model is built at the real 44.3 degree turn.
        lat: 48.858_260_0,
        lon: 2.294_499_8,
        anchor_x: 92.0,
        anchor_z: 92.0,
        // Two layers of buried pier stones.
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The pillars and the kiosks under them, not the buildings round the esplanade.
        suppress_half_x: 66.0,
        suppress_half_z: 66.0,
        ground_ring_m: 0.0,
        reach_m: 90,
        height: 330,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Gateway Arch",
        qid: "Q2027162",
        // The node carries the QID; the building relation is tagged with the park's QID instead.
        osm_ids: &[("node", 4_004_558_403), ("relation", 12_813_920)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/gateway_arch.schem"
        )),
        // Between the legs at plaza level, from the design solid fitted to USGS 3DEP lidar.
        lat: 38.624_608_0,
        lon: -90.184_975_7,
        anchor_x: 37.5,
        anchor_z: 95.5,
        // Three layers of leg below the plaza.
        ground_y: 3,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        suppress_half_x: 37.0,
        suppress_half_z: 95.0,
        ground_ring_m: 0.0,
        reach_m: 98,
        height: 192,
        shared_walls: None,
        turn: None,
    },
    Landmark {
        name: "Space Needle",
        qid: "Q5317",
        osm_ids: &[("way", 12_903_132), ("relation", 19_745_997)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/space_needle.schem"
        )),
        // Tower axis from USGS 3DEP lidar; the mapped way sits a metre west of it.
        lat: 47.620_503_9,
        lon: -122.349_283_9,
        anchor_x: 25.5,
        anchor_z: 25.5,
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The pavilion and halo, not the entry canopy 30 m south.
        suppress_half_x: 22.0,
        suppress_half_z: 22.0,
        ground_ring_m: 0.0,
        reach_m: 23,
        height: 186,
        shared_walls: None,
        turn: None,
    },
    // New York buildings: one drawing square to the streets and, for most, one north-up.
    Landmark {
        name: "Hotel Chelsea",
        qid: "Q240711",
        osm_ids: &[("way", 264_650_642)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/hotel_chelsea.schem"
        )),
        // Middle of the mapped outline; the model is built square to West 23rd Street.
        lat: 40.744_313_5,
        lon: -73.996_877_4,
        anchor_x: 28.0,
        anchor_z: 15.0,
        ground_y: 1,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The outline, short of the neighbours on either side.
        suppress_half_x: 27.0,
        suppress_half_z: 12.0,
        ground_ring_m: 0.0,
        reach_m: 34,
        height: 58,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/hotel_chelsea_shared.schem"
        )),
        turn: Some(-29.0),
    },
    Landmark {
        name: "Hotel Chelsea",
        qid: "Q240711",
        osm_ids: &[("way", 264_650_642)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/hotel_chelsea_unturned.schem"
        )),
        lat: 40.744_340_6,
        lon: -73.996_972_6,
        anchor_x: 22.0,
        anchor_z: 22.0,
        ground_y: 1,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The outline, short of the neighbours on either side.
        suppress_half_x: 15.0,
        suppress_half_z: 9.0,
        ground_ring_m: 0.0,
        reach_m: 49,
        height: 58,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/hotel_chelsea_unturned_shared.schem"
        )),
        turn: Some(0.0),
    },
    Landmark {
        name: "New York Public Library",
        qid: "Q7013887",
        osm_ids: NEW_YORK_PUBLIC_LIBRARY_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/new_york_public_library.schem"
        )),
        // Middle of the mapped outline; terrace and steps reach out onto Fifth Avenue.
        lat: 40.753_215_5,
        lon: -73.982_233_8,
        anchor_x: 43.0,
        anchor_z: 59.0,
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The outline, not Bryant Park behind it.
        suppress_half_x: 40.0,
        suppress_half_z: 56.0,
        ground_ring_m: 0.0,
        reach_m: 92,
        height: 35,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/new_york_public_library_shared.schem"
        )),
        turn: Some(-29.0),
    },
    Landmark {
        name: "New York Public Library",
        qid: "Q7013887",
        osm_ids: NEW_YORK_PUBLIC_LIBRARY_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/new_york_public_library_unturned.schem"
        )),
        lat: 40.753_260_5,
        lon: -73.982_162_4,
        anchor_x: 70.0,
        anchor_z: 66.0,
        ground_y: 1,
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // The outline, not Bryant Park behind it.
        suppress_half_x: 29.0,
        suppress_half_z: 38.0,
        ground_ring_m: 0.0,
        reach_m: 107,
        height: 35,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/new_york_public_library_unturned_shared.schem"
        )),
        turn: Some(0.0),
    },
    Landmark {
        name: "Federal Hall",
        qid: "Q858689",
        // The hall, its building relation and the mapped portico columns and parts.
        osm_ids: &[
            ("way", 109_337_830),
            ("relation", 11_519_481),
            ("way", 276_177_584),
            ("way", 276_177_585),
            ("way", 276_177_586),
            ("way", 276_177_587),
            ("way", 276_177_588),
            ("way", 276_177_589),
            ("way", 276_177_590),
            ("way", 276_177_593),
            ("way", 276_177_595),
            ("way", 276_177_598),
            ("way", 276_177_602),
            ("way", 276_177_605),
            ("way", 276_177_607),
            ("way", 276_177_610),
            ("way", 276_177_614),
            ("way", 276_177_616),
            ("way", 276_177_619),
        ],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/federal_hall.schem"
        )),
        // Middle of the mapped outline; the portico and steps face Wall Street.
        lat: 40.707_321,
        lon: -74.010_25,
        anchor_x: 18.0,
        anchor_z: 31.0,
        ground_y: 1,
        // The site rises to Pine Street; its median ground is a layer above Wall Street.
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // The outline, not the tower against its east wall.
        suppress_half_x: 14.0,
        suppress_half_z: 28.0,
        ground_ring_m: 0.0,
        reach_m: 38,
        height: 21,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/federal_hall_shared.schem"
        )),
        turn: Some(-36.3),
    },
    Landmark {
        name: "Grand Central Terminal",
        qid: "Q11290",
        osm_ids: &[("way", 265_947_358)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/grand_central_terminal.schem"
        )),
        // Middle of the mapped head house, built square to 42nd Street.
        lat: 40.752_655,
        lon: -73.977_260_6,
        anchor_x: 63.0,
        anchor_z: 54.0,
        ground_y: 3,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The head house; the subway entrance canopy at its south-west corner stays.
        suppress_half_x: 59.0,
        suppress_half_z: 52.0,
        ground_ring_m: 0.0,
        reach_m: 83,
        height: 57,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/grand_central_terminal_shared.schem"
        )),
        turn: Some(-29.1),
    },
    Landmark {
        name: "Grand Central Terminal",
        qid: "Q11290",
        osm_ids: &[("way", 265_947_358)],
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/grand_central_terminal_unturned.schem"
        )),
        lat: 40.752_655,
        lon: -73.977_284_3,
        anchor_x: 77.0,
        anchor_z: 74.0,
        ground_y: 3,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The head house; the subway entrance canopy at its south-west corner stays.
        suppress_half_x: 50.0,
        suppress_half_z: 32.0,
        ground_ring_m: 0.0,
        reach_m: 111,
        height: 54,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/grand_central_terminal_unturned_shared.schem"
        )),
        turn: Some(0.0),
    },
    Landmark {
        name: "New York Stock Exchange",
        qid: "Q24084031",
        osm_ids: NEW_YORK_STOCK_EXCHANGE_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/new_york_stock_exchange.schem"
        )),
        // Middle of the mapped block, built square to the Broad Street front.
        lat: 40.707_012,
        lon: -74.011_211_9,
        anchor_x: 24.0,
        anchor_z: 38.0,
        ground_y: 2,
        // The block rises a storey to New Street; its median ground is a layer above Broad Street.
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // The block and nothing across its streets.
        suppress_half_x: 21.0,
        suppress_half_z: 27.0,
        ground_ring_m: 0.0,
        reach_m: 45,
        height: 96,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/new_york_stock_exchange_shared.schem"
        )),
        turn: Some(-25.6),
    },
    Landmark {
        name: "New York Stock Exchange",
        qid: "Q24084031",
        osm_ids: NEW_YORK_STOCK_EXCHANGE_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/new_york_stock_exchange_unturned.schem"
        )),
        lat: 40.707_012,
        lon: -74.011_2,
        anchor_x: 33.0,
        anchor_z: 42.0,
        ground_y: 2,
        // The block rises a storey to New Street; its median ground is a layer above Broad Street.
        ground_offset: -1,
        interior_marker: &[],
        ground_overlap: 0,
        // The block and nothing across its streets.
        suppress_half_x: 13.0,
        suppress_half_z: 25.0,
        ground_ring_m: 0.0,
        reach_m: 54,
        height: 96,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/new_york_stock_exchange_unturned_shared.schem"
        )),
        turn: Some(0.0),
    },
    Landmark {
        name: "St. Paul's Chapel",
        qid: "Q1325500",
        osm_ids: ST_PAULS_CHAPEL_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/st_pauls_chapel.schem"
        )),
        // Middle of the mapped outline, built square to Broadway.
        lat: 40.711_309,
        lon: -74.009_188_1,
        anchor_x: 27.0,
        anchor_z: 12.0,
        ground_y: 1,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The chapel; the churchyard round it stays.
        suppress_half_x: 19.0,
        suppress_half_z: 11.0,
        ground_ring_m: 0.0,
        reach_m: 30,
        height: 67,
        shared_walls: None,
        turn: Some(-32.8),
    },
    Landmark {
        name: "St. Paul's Chapel",
        qid: "Q1325500",
        osm_ids: ST_PAULS_CHAPEL_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/st_pauls_chapel_unturned.schem"
        )),
        lat: 40.711_327,
        lon: -74.009_223_8,
        anchor_x: 25.0,
        anchor_z: 19.0,
        ground_y: 1,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The chapel; the churchyard round it stays.
        suppress_half_x: 13.0,
        suppress_half_z: 7.0,
        ground_ring_m: 0.0,
        reach_m: 39,
        height: 67,
        shared_walls: None,
        turn: Some(0.0),
    },
    Landmark {
        name: "The Row, Washington Square North",
        qid: "",
        osm_ids: WASHINGTON_SQUARE_NORTH_ROW_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/washington_square_north_row.schem"
        )),
        // Middle of the row front; all thirteen houses share one design.
        lat: 40.731_187,
        lon: -73.996_131_3,
        anchor_x: 61.0,
        anchor_z: 42.0,
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The houses, not the Washington Mews houses behind them.
        suppress_half_x: 59.0,
        suppress_half_z: 4.0,
        ground_ring_m: 0.0,
        reach_m: 75,
        height: 20,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/washington_square_north_row_shared.schem"
        )),
        turn: Some(-33.1),
    },
    Landmark {
        name: "The Row, Washington Square North",
        qid: "",
        osm_ids: WASHINGTON_SQUARE_NORTH_ROW_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/washington_square_north_row_unturned.schem"
        )),
        lat: 40.731_142,
        lon: -73.995_905_5,
        anchor_x: 71.0,
        anchor_z: 56.0,
        ground_y: 2,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The houses, not the Washington Mews houses behind them.
        suppress_half_x: 14.0,
        suppress_half_z: 6.0,
        ground_ring_m: 0.0,
        reach_m: 91,
        height: 21,
        shared_walls: Some(include_bytes!(
            "../assets/structures/landmarks/washington_square_north_row_unturned_shared.schem"
        )),
        turn: Some(0.0),
    },
    Landmark {
        name: "9/11 Memorial North Pool",
        qid: "",
        osm_ids: MEMORIAL_NORTH_POOL_IDS,
        model: Source::Built(crate::structures::september_11_memorial::build_square),
        // Centre of the mapped pool.
        lat: 40.712_139_2,
        lon: -74.013_175_6,
        anchor_x: crate::structures::september_11_memorial::SQUARE_SIDE as f64 / 2.0,
        anchor_z: crate::structures::september_11_memorial::SQUARE_SIDE as f64 / 2.0,
        ground_y: crate::structures::september_11_memorial::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The drawing; the plaza in a ring past it sets the level, as the pool is a pit.
        suppress_half_x: 31.0,
        suppress_half_z: 31.0,
        ground_ring_m: 10.0,
        reach_m: 43,
        height: 1,
        shared_walls: None,
        turn: Some(-29.1),
    },
    Landmark {
        name: "9/11 Memorial North Pool",
        qid: "",
        osm_ids: MEMORIAL_NORTH_POOL_IDS,
        model: Source::Built(crate::structures::september_11_memorial::build),
        // Centre of the mapped pool.
        lat: 40.712_139_2,
        lon: -74.013_175_6,
        anchor_x: crate::structures::september_11_memorial::NORTH_SIDE as f64 / 2.0,
        anchor_z: crate::structures::september_11_memorial::NORTH_SIDE as f64 / 2.0,
        ground_y: crate::structures::september_11_memorial::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The drawing; the plaza in a ring past it sets the level, as the pool is a pit.
        suppress_half_x: 42.0,
        suppress_half_z: 42.0,
        ground_ring_m: 10.0,
        reach_m: 53,
        height: 1,
        shared_walls: None,
        turn: Some(0.0),
    },
    Landmark {
        name: "9/11 Memorial South Pool",
        qid: "",
        osm_ids: MEMORIAL_SOUTH_POOL_IDS,
        model: Source::Built(crate::structures::september_11_memorial::build_square),
        // Centre of the mapped pool.
        lat: 40.711_029_6,
        lon: -74.013_080_5,
        anchor_x: crate::structures::september_11_memorial::SQUARE_SIDE as f64 / 2.0,
        anchor_z: crate::structures::september_11_memorial::SQUARE_SIDE as f64 / 2.0,
        ground_y: crate::structures::september_11_memorial::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The drawing; the plaza in a ring past it sets the level, as the pool is a pit.
        suppress_half_x: 31.0,
        suppress_half_z: 31.0,
        ground_ring_m: 10.0,
        reach_m: 43,
        height: 1,
        shared_walls: None,
        turn: Some(-29.1),
    },
    Landmark {
        name: "9/11 Memorial South Pool",
        qid: "",
        osm_ids: MEMORIAL_SOUTH_POOL_IDS,
        model: Source::Built(crate::structures::september_11_memorial::build),
        // Centre of the mapped pool.
        lat: 40.711_029_6,
        lon: -74.013_080_5,
        anchor_x: crate::structures::september_11_memorial::NORTH_SIDE as f64 / 2.0,
        anchor_z: crate::structures::september_11_memorial::NORTH_SIDE as f64 / 2.0,
        ground_y: crate::structures::september_11_memorial::GROUND,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // The drawing; the plaza in a ring past it sets the level, as the pool is a pit.
        suppress_half_x: 42.0,
        suppress_half_z: 42.0,
        ground_ring_m: 10.0,
        reach_m: 53,
        height: 1,
        shared_walls: None,
        turn: Some(0.0),
    },
    // Munich's Neues Rathaus fills its block, so it shares no walls.
    Landmark {
        name: "Neues Rathaus",
        qid: "Q152979",
        osm_ids: NEUES_RATHAUS_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/neues_rathaus.schem"
        )),
        // Middle of the block, square to the Marienplatz front. Whole cells: at a half cell, a model
        // cell's middle falls on a world cell's edge.
        lat: 48.137_763_7,
        lon: 11.575_921_1,
        anchor_x: 60.0,
        anchor_z: 56.0,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // Inside the outline; the parts on the front line are matched by id.
        suppress_half_x: 48.0,
        suppress_half_z: 40.0,
        ground_ring_m: 0.0,
        reach_m: 76,
        height: 85,
        shared_walls: None,
        turn: Some(-18.4),
    },
    Landmark {
        name: "Neues Rathaus",
        qid: "Q152979",
        osm_ids: NEUES_RATHAUS_IDS,
        model: Source::Schem(include_bytes!(
            "../assets/structures/landmarks/neues_rathaus_unturned.schem"
        )),
        lat: 48.137_765_0,
        lon: 11.575_920_8,
        anchor_x: 74.0,
        anchor_z: 74.0,
        ground_y: 0,
        ground_offset: 0,
        interior_marker: &[],
        ground_overlap: 0,
        // Inside the outline; the parts on the front line are matched by id.
        suppress_half_x: 42.0,
        suppress_half_z: 30.0,
        ground_ring_m: 0.0,
        reach_m: 94,
        height: 85,
        shared_walls: None,
        turn: Some(0.0),
    },
];

/// A landmark resolved to a spot in this world.
pub struct LandmarkPlacement {
    landmark: &'static Landmark,
    /// World XZ the model anchor is pinned to.
    world_x: i32,
    world_z: i32,
    /// The layer it stands on where its job settled one, else read from the ground here.
    base_y: Option<i32>,
}

#[derive(Default)]
pub struct LandmarkPrescan {
    placements: Vec<LandmarkPlacement>,
    suppressed: HashSet<(&'static str, u64)>,
}

impl LandmarkPrescan {
    /// OSM elements a landmark replaces.
    pub fn suppressed(&self) -> &HashSet<(&'static str, u64)> {
        &self.suppressed
    }

    /// Regions each landmark reads or writes, so stream-to-disk keeps them resident until it is in.
    pub fn placement_regions(&self, args: &Args) -> Vec<Vec<(i32, i32)>> {
        self.placements
            .par_iter()
            .map(|p| match Model::extent(p.landmark) {
                Ok(extent) => held_regions(p, args, extent),
                Err(_) => {
                    let r = (p.landmark.reach_m as f64 * args.scale).ceil() as i32;
                    crate::models_3d::region_keys_around(p.world_x, p.world_z, r)
                }
            })
            .collect()
    }
}

/// The landmarks this world may hold, each a tall model as high as it stands, so the build
/// height counts them even where their OSM element carries no height: those whose element is
/// in `data`, and those within reach of `bbox`, which `prescan` places whether or not it is.
/// `rotation` is the world's, or `None` while it is not settled yet, which counts every drawing.
pub fn tall_models_in(
    data: &crate::osm_parser::OsmData,
    bbox: Option<&LLBBox>,
    rotation: Option<f64>,
) -> Vec<crate::elevation::TallModel> {
    let in_reach = |landmark: &Landmark| {
        bbox.is_some_and(|b| {
            let lat_m = 111_320.0;
            let lon_m = lat_m * landmark.lat.to_radians().cos().max(0.01);
            let reach = f64::from(landmark.reach_m);
            landmark.lat + reach / lat_m >= b.min().lat()
                && landmark.lat - reach / lat_m <= b.max().lat()
                && landmark.lon + reach / lon_m >= b.min().lng()
                && landmark.lon - reach / lon_m <= b.max().lng()
        })
    };
    let rows: Vec<&Landmark> = LANDMARKS
        .iter()
        .filter(|l| rotation.is_none_or(|r| l.fits(r)))
        .collect();
    let mut found: Vec<bool> = rows.iter().map(|l| in_reach(l)).collect();
    // One pass over the map for all of them.
    let mut by_id: FnvHashMap<u64, Vec<usize>> = FnvHashMap::default();
    for (i, landmark) in rows.iter().enumerate() {
        for &(_, id) in landmark.osm_ids {
            by_id.entry(id).or_default().push(i);
        }
    }
    for e in data.elements() {
        for &i in by_id.get(&e.id).into_iter().flatten() {
            found[i] |= rows[i].lists(e.r#type.as_str(), e.id);
        }
        if let Some(qid) = e.tags.as_ref().and_then(|t| t.get("wikidata")) {
            for (found, landmark) in found.iter_mut().zip(&rows) {
                *found |= landmark.is_qid(qid);
            }
        }
    }
    rows.iter()
        .zip(found)
        .filter(|(_, found)| *found)
        .map(|(l, _)| crate::elevation::TallModel {
            lat: l.lat,
            lon: l.lon,
            height_m: f64::from(l.height),
        })
        .collect()
}

/// Whether this run places a bundled landmark that builds this OSM element itself: landmarks
/// are placed and one of its drawings suits the world's rotation.
pub fn builds(args: &Args, kind: &str, id: u64) -> bool {
    placed(args)
        && LANDMARKS
            .iter()
            .any(|l| l.fits(args.rotation) && l.lists(kind, id))
}

impl Landmark {
    fn is_qid(&self, qid: &str) -> bool {
        !self.qid.is_empty() && qid.trim() == self.qid
    }

    /// Whether it lists this element among those it replaces.
    fn lists(&self, kind: &str, id: u64) -> bool {
        self.osm_ids.iter().any(|&(k, i)| i == id && k == kind)
    }

    /// Whether a world with this rotation suits the model.
    fn fits(&self, rotation: f64) -> bool {
        match (&self.model, self.turn) {
            (Source::Drawing { .. }, Some(turn)) => quarter_turns(turn, rotation).is_some(),
            (_, turn) => turn.is_none_or(|turn| (rotation - turn).abs() <= TURN_TOLERANCE_DEG),
        }
    }

    /// Where in its cell the anchor lies. A drawing turns about its origin cell's middle, as
    /// the map's cells turn about each other, so a quarter turn takes cells to cells.
    fn anchor_inset(&self) -> f64 {
        match self.model {
            Source::Drawing { .. } => 0.5,
            _ => 0.0,
        }
    }

    /// Degrees the model turns against the world grid; one with a `turn` stays square to it.
    fn spin(&self, args: &Args) -> f64 {
        match (&self.model, self.turn) {
            (Source::Drawing { .. }, Some(turn)) => {
                90.0 * f64::from(quarter_turns(turn, args.rotation).unwrap_or(0))
            }
            (_, Some(_)) => 0.0,
            (_, None) => args.rotation,
        }
    }
}

/// Quarter turns that bring a drawing made at `turn` square to a world turned by `rotation`,
/// if any does within `TURN_TOLERANCE_DEG`.
pub(crate) fn quarter_turns(turn: f64, rotation: f64) -> Option<u8> {
    let quarters = ((rotation - turn) / 90.0).round();
    let off = rotation - turn - quarters * 90.0;
    (off.abs() <= TURN_TOLERANCE_DEG).then(|| quarters.rem_euclid(4.0) as u8)
}

/// Whether this run places landmarks: `--props` (else `--no-3d`) allows them, and it builds
/// objects and buildings.
pub fn placed(args: &Args) -> bool {
    args.props().has(crate::structures::Prop::Landmark) && !args.skip_objects() && args.buildings
}

/// Resolve the landmarks inside this world and collect what they replace.
/// `relief` is the terrain's blocks per metre, `None` without elevation.
pub fn prescan(
    elements: &[ProcessedElement],
    xzbbox: &XZBBox,
    llbbox: LLBBox,
    args: &Args,
    relief: Option<f64>,
) -> LandmarkPrescan {
    let mut placements: Vec<LandmarkPlacement> = Vec::new();

    if !placed(args) {
        return LandmarkPrescan::default();
    }

    for landmark in LANDMARKS.iter().filter(|l| l.fits(args.rotation)) {
        let Some((world_x, world_z)) = world_anchor(landmark.lat, landmark.lon, llbbox, args)
        else {
            continue;
        };
        // The model only matters if its reach overlaps the world.
        let reach = (landmark.reach_m as f64 * args.scale).ceil() as i32;
        if world_x + reach < xzbbox.min_x()
            || world_x - reach > xzbbox.max_x()
            || world_z + reach < xzbbox.min_z()
            || world_z - reach > xzbbox.max_z()
        {
            continue;
        }
        let true_relief = relief.is_some_and(|bpm| (bpm / args.scale - 1.0).abs() <= 0.02);
        if matches!(landmark.model, Source::Terrain(_)) && !true_relief {
            println!(
                "  Left out {}: it needs the terrain at its real height",
                landmark.name
            );
            continue;
        }

        let placement = LandmarkPlacement {
            landmark,
            world_x,
            world_z,
            base_y: None,
        };
        placements.push(placement);
    }

    LandmarkPrescan {
        suppressed: suppressed_by(&placements, elements, args),
        placements,
    }
}

/// Entrance and door node ids on `element`'s walls, the outline of a building relation only where
/// it is no building of its own.
fn entrances(element: &ProcessedElement, mut found: impl FnMut(u64)) {
    let mut ring = |way: &crate::osm_parser::ProcessedWay| {
        let doors = way
            .nodes
            .iter()
            .filter(|n| n.tags.contains_key("door") || n.tags.contains_key("entrance"));
        doors.for_each(|n| found(n.id));
    };
    let building = |tags: &HashMap<String, String>| {
        tags.contains_key("building") || tags.contains_key("building:part")
    };
    match element {
        ProcessedElement::Way(way) => ring(way),
        ProcessedElement::Relation(rel) => {
            let parts = rel.tags.get("type").map(String::as_str) == Some("building");
            for member in &rel.members {
                if !parts || !building(&member.way.tags) {
                    ring(&member.way);
                }
            }
        }
        ProcessedElement::Node(_) => {}
    }
}

/// Project an anchor into world XZ the way the parser projects node coords.
pub(crate) fn world_anchor(lat: f64, lon: f64, llbbox: LLBBox, args: &Args) -> Option<(i32, i32)> {
    let ((x, z), frame) = unturned(lat, lon, llbbox, args)?;
    let turn = crate::map_transformation::rotate::rotate_xz_point;
    Some(turn(x, z, args.rotation, &frame))
}

/// The block of a point before the world is turned, and the box it is turned about.
fn unturned(lat: f64, lon: f64, llbbox: LLBBox, args: &Args) -> Option<((i32, i32), XZBBox)> {
    let llpoint = LLPoint::new(lat, lon).ok()?;
    let (transformer, frame) = crate::projection::ProjectionSpec::from_args(args)
        .transformer(&llbbox)
        .ok()?;
    let point = transformer.transform_point(llpoint);
    Some(((point.x, point.z), frame))
}

/// Where a point lies turned about the frame's zero, which every piece of a job shares.
pub(crate) fn drawn_at(
    lat: f64,
    lon: f64,
    llbbox: LLBBox,
    args: &Args,
    turn: f64,
) -> Option<(f64, f64)> {
    let llpoint = LLPoint::new(lat, lon).ok()?;
    let spec = crate::projection::ProjectionSpec::from_args(args);
    let (x, z) = spec
        .transformer(&llbbox)
        .ok()?
        .0
        .transform_point_f64(llpoint);
    let (sin, cos) = turn.to_radians().sin_cos();
    Some((x * cos - z * sin, x * sin + z * cos))
}

/// Where `lat`, `lon` lies in this world before it is rounded to a block, and the block a map
/// node there is put in.
pub(crate) fn world_point(
    lat: f64,
    lon: f64,
    llbbox: LLBBox,
    args: &Args,
) -> Option<((f64, f64), (i32, i32))> {
    use crate::map_transformation::rotate::{rotate_xz_f64, rotate_xz_point};
    let llpoint = LLPoint::new(lat, lon).ok()?;
    let (transformer, pre_rotation_bbox) = crate::projection::ProjectionSpec::from_args(args)
        .transformer(&llbbox)
        .ok()?;
    let (fx, fz) = transformer.transform_point_f64(llpoint);
    let xz = transformer.transform_point(llpoint);
    Some((
        rotate_xz_f64(fx, fz, args.rotation, &pre_rotation_bbox),
        rotate_xz_point(xz.x, xz.z, args.rotation, &pre_rotation_bbox),
    ))
}

/// The landmarks' own elements plus what stands where their models go.
fn suppressed_by(
    placements: &[LandmarkPlacement],
    elements: &[ProcessedElement],
    args: &Args,
) -> HashSet<(&'static str, u64)> {
    let mut out: HashSet<(&'static str, u64)> = HashSet::new();
    if placements.is_empty() {
        return out;
    }

    for element in elements {
        let (kind, id) = (element.kind(), element.id());
        let qid = element.tags().get("wikidata");
        let mut centre = None;
        let replaced = placements.iter().any(|placement| {
            let landmark = placement.landmark;
            if qid.is_some_and(|q| landmark.is_qid(q)) || landmark.lists(kind, id) {
                return true;
            }
            let centre = *centre.get_or_insert_with(|| {
                is_replaceable(element)
                    .then(|| centroid_xz(element))
                    .flatten()
            });
            centre.is_some_and(|(x, z)| {
                let (mx, mz) = to_model_xz(placement, args, x as f64, z as f64);
                (mx - landmark.anchor_x).abs() <= landmark.suppress_half_x
                    && (mz - landmark.anchor_z).abs() <= landmark.suppress_half_z
            })
        });
        if replaced {
            out.insert((kind, id));
        }
    }

    out
}

/// Features the model renders itself. Roads and greenery are left alone.
fn is_replaceable(element: &ProcessedElement) -> bool {
    let tags = element.tags();
    if tags.contains_key("building") || tags.contains_key("building:part") {
        return true;
    }
    matches!(
        tags.get("leisure").map(String::as_str),
        Some("stadium") | Some("pitch") | Some("track") | Some("sports_centre")
    )
}

/// Whether an element stands on a roof: a raised barrier, a mast, an antenna or a chimney.
pub(crate) fn stands_on_a_roof(tags: &HashMap<String, String>) -> bool {
    let is = |key: &str| tags.contains_key(key);
    if is("building") || is("building:part") {
        return false;
    }
    let raised = || {
        let metres = tags.get("min_height")?.trim_end_matches('m').trim();
        metres.parse::<f64>().ok().filter(|m| *m > 0.0)
    };
    let kind = tags.get("man_made").map(String::as_str);
    matches!(kind, Some("mast" | "antenna" | "chimney")) || (is("barrier") && raised().is_some())
}

/// `ProcessedElement::nodes` is empty for relations, so walk their members.
fn centroid_xz(element: &ProcessedElement) -> Option<(i32, i32)> {
    let (mut sx, mut sz, mut n) = (0i64, 0i64, 0i64);
    let mut add = |x: i32, z: i32| {
        sx += x as i64;
        sz += z as i64;
        n += 1;
    };
    match element {
        ProcessedElement::Node(node) => add(node.x, node.z),
        ProcessedElement::Way(way) => way.nodes.iter().for_each(|p| add(p.x, p.z)),
        ProcessedElement::Relation(rel) => rel
            .members
            .iter()
            .flat_map(|m| m.way.nodes.iter())
            .for_each(|p| add(p.x, p.z)),
    }
    (n > 0).then(|| ((sx / n) as i32, (sz / n) as i32))
}

/// Sine/cosine of the model's turn against the world, matching `map_transformation::rotate`.
#[inline]
fn rotation_sin_cos(landmark: &Landmark, args: &Args) -> (f64, f64) {
    let spin = landmark.spin(args);
    // Exact, so a drawing's cells go one to one at a quarter turn.
    if matches!(landmark.model, Source::Drawing { .. }) {
        let quarter = (spin / 90.0).round().rem_euclid(4.0) as usize;
        return [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][quarter];
    }
    spin.to_radians().sin_cos()
}

/// World XZ to model XZ: undo the rotation and the scale.
#[inline]
fn to_model_xz(placement: &LandmarkPlacement, args: &Args, wx: f64, wz: f64) -> (f64, f64) {
    let (sin_t, cos_t) = rotation_sin_cos(placement.landmark, args);
    let inset = placement.landmark.anchor_inset();
    let dx = (wx - placement.world_x as f64 - inset) / args.scale;
    let dz = (wz - placement.world_z as f64 - inset) / args.scale;
    (
        placement.landmark.anchor_x + inset + dx * cos_t + dz * sin_t,
        placement.landmark.anchor_z + inset - dx * sin_t + dz * cos_t,
    )
}

/// Model XZ to world XZ, the inverse of `to_model_xz`.
#[inline]
fn to_world_xz(placement: &LandmarkPlacement, args: &Args, mx: f64, mz: f64) -> (f64, f64) {
    let (sin_t, cos_t) = rotation_sin_cos(placement.landmark, args);
    let inset = placement.landmark.anchor_inset();
    let dx = (mx - placement.landmark.anchor_x - inset) * args.scale;
    let dz = (mz - placement.landmark.anchor_z - inset) * args.scale;
    (
        placement.world_x as f64 + inset + dx * cos_t - dz * sin_t,
        placement.world_z as f64 + inset + dx * sin_t + dz * cos_t,
    )
}

/// A landmark schematic laid out for column-wise stamping. Palette indices and a
/// dense column table cost about 3 MB at 350k voxels, against 11 MB expanded.
struct Model {
    palette: Vec<BlockWithProperties>,
    /// Voxels sorted by (x, z, y), so every column is one contiguous slice.
    voxels: Vec<(i16, i16, i16, u8)>,
    /// (offset, length) into `voxels`, indexed by `slot`.
    columns: Vec<(u32, u32)>,
    /// The shared walls, stored as `voxels` and `columns` are; empty without any.
    shared: Vec<(i16, i16, i16, u8)>,
    shared_columns: Vec<(u32, u32)>,
    /// Columns dug out down to the model. Elsewhere the ground stays.
    excavated: Vec<bool>,
    /// For a model on terrain, each column's standing part, or `DRAPED`, indexed by `slot`,
    /// and how many parts there are.
    parts: Option<(Vec<u32>, usize)>,
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    /// Highest occupied layer, so how far terrain must be cleared.
    max_y: i32,
}

impl Model {
    /// The landmark's blocks as drawn, shared walls last, and how many come before those.
    fn parse(landmark: &Landmark) -> Result<(PalettizedSchematic, usize), String> {
        Ok(match (&landmark.model, landmark.shared_walls) {
            (&Source::Schem(bytes), Some(walls)) => with_shared_walls(bytes, walls)?,
            (Source::Schem(bytes) | Source::SchemOnTerrain(bytes) | Source::Terrain(bytes), _) => {
                let parsed = load_palettized(bytes)?;
                let own = parsed.voxels.len();
                (parsed, own)
            }
            (Source::Built(build) | Source::OnTerrain(build), _) => {
                let parsed = build();
                let own = parsed.voxels.len();
                (parsed, own)
            }
            (Source::Drawing { run, .. }, _) => {
                let (parsed, own, _) = run.load(true)?;
                (parsed, own)
            }
        })
    }

    /// First and last column along x, then along z, without laying the model out.
    fn extent(landmark: &Landmark) -> Result<[i32; 4], String> {
        let of = |columns: &mut dyn Iterator<Item = (i32, i32)>| {
            columns.fold(
                [i32::MAX, i32::MIN, i32::MAX, i32::MIN],
                |[x0, x1, z0, z1], (x, z)| [x0.min(x), x1.max(x), z0.min(z), z1.max(z)],
            )
        };
        if let Source::Drawing { run, .. } = &landmark.model {
            let cells = (0..run.size[2]).flat_map(|z| (0..run.size[0]).map(move |x| (x, z)));
            return Ok(of(&mut cells.filter(|&(x, z)| run.covers(x, z))));
        }
        let (parsed, own) = Self::parse(landmark)?;
        if own == 0 {
            return Err("no mapped blocks".to_string());
        }
        let voxels = parsed.voxels.iter();
        Ok(of(&mut voxels.map(|v| (i32::from(v.0), i32::from(v.2)))))
    }

    fn load(landmark: &Landmark) -> Result<Self, String> {
        let (mut parsed, own) = Self::parse(landmark)?;
        join_connectables(&mut parsed);
        let mut voxels = parsed.voxels;
        let mut shared = voxels.split_off(own);
        if voxels.is_empty() {
            return Err("no mapped blocks".to_string());
        }
        voxels.sort_unstable_by_key(|v| (v.0, v.2, v.1));
        shared.sort_unstable_by_key(|v| (v.0, v.2, v.1));

        let all = || voxels.iter().chain(&shared);
        let min_x = i32::from(all().map(|v| v.0).min().unwrap_or(0));
        let max_x = i32::from(all().map(|v| v.0).max().unwrap_or(0));
        let min_z = i32::from(all().map(|v| v.2).min().unwrap_or(0));
        let max_z = i32::from(all().map(|v| v.2).max().unwrap_or(0));
        let max_y = i32::from(all().map(|v| v.1).max().unwrap_or(0));

        let span_x = (max_x - min_x + 1) as usize;
        let span_z = (max_z - min_z + 1) as usize;
        let is_marker: Vec<bool> = parsed
            .palette
            .iter()
            .map(|b| landmark.interior_marker.contains(&b.block))
            .collect();
        let index = |voxels: &[(i16, i16, i16, u8)]| {
            let mut columns = vec![(0u32, 0u32); span_x * span_z];
            let mut interior = vec![false; span_x * span_z];
            let mut start = 0usize;
            while start < voxels.len() {
                let (x, _, z, _) = voxels[start];
                let mut end = start + 1;
                while end < voxels.len() && voxels[end].0 == x && voxels[end].2 == z {
                    end += 1;
                }
                let slot =
                    (i32::from(x) - min_x) as usize + (i32::from(z) - min_z) as usize * span_x;
                columns[slot] = (start as u32, (end - start) as u32);
                interior[slot] = voxels[start..end].iter().any(|v| is_marker[v.3 as usize]);
                start = end;
            }
            (columns, interior)
        };
        let (columns, interior) = index(&voxels);
        let shared_columns = if shared.is_empty() {
            Vec::new()
        } else {
            index(&shared).0
        };

        let excavated = if landmark.interior_marker.is_empty() {
            vec![true; span_x * span_z]
        } else {
            let filled = fill_enclosed(&interior, span_x, span_z);
            erode(
                &filled,
                span_x,
                span_z,
                landmark.ground_overlap.max(0) as usize,
            )
        };

        let parts = matches!(
            landmark.model,
            Source::OnTerrain(_) | Source::SchemOnTerrain(_)
        )
        .then(|| {
            let standing: Vec<bool> = columns
                .iter()
                .map(|&(offset, len)| {
                    len > 0
                        && i32::from(voxels[(offset + len - 1) as usize].1) > landmark.ground_y + 1
                })
                .collect();
            standing_parts(&standing, span_x, span_z)
        });

        Ok(Model {
            palette: parsed.palette,
            voxels,
            columns,
            shared,
            shared_columns,
            excavated,
            parts,
            min_x,
            max_x,
            min_z,
            max_z,
            max_y,
        })
    }

    #[inline]
    fn slot(&self, x: i32, z: i32) -> Option<usize> {
        if x < self.min_x || x > self.max_x || z < self.min_z || z > self.max_z {
            return None;
        }
        let span_x = (self.max_x - self.min_x + 1) as usize;
        Some((x - self.min_x) as usize + (z - self.min_z) as usize * span_x)
    }

    #[inline]
    fn column(&self, x: i32, z: i32) -> Option<&[(i16, i16, i16, u8)]> {
        let (offset, len) = self.columns[self.slot(x, z)?];
        (len > 0).then(|| &self.voxels[offset as usize..(offset + len) as usize])
    }

    #[inline]
    fn shared_column(&self, x: i32, z: i32) -> Option<&[(i16, i16, i16, u8)]> {
        let (offset, len) = *self.shared_columns.get(self.slot(x, z)?)?;
        (len > 0).then(|| &self.shared[offset as usize..(offset + len) as usize])
    }

    /// True where the ground is cut away rather than closing over the model.
    #[inline]
    fn excavated(&self, x: i32, z: i32) -> bool {
        self.slot(x, z).is_some_and(|s| self.excavated[s])
    }

    fn outside(&self) -> Option<Outside> {
        let bounds = (self.min_x, self.max_x, self.min_z, self.max_z, self.max_y);
        Outside::new(
            self.voxels.iter().chain(&self.shared),
            &self.palette,
            bounds,
        )
    }
}

/// A model with the shared walls after its own voxels, both laid out from the lower of their
/// lowest layers; the count is how many voxels are its own.
fn with_shared_walls(model: &[u8], walls: &[u8]) -> Result<(PalettizedSchematic, usize), String> {
    let (mut parsed, height) = load_palettized_in_box(model)?;
    let (walls, walls_height) = load_palettized_in_box(walls)?;
    if (walls.width, walls_height, walls.length) != (parsed.width, height, parsed.length) {
        return Err("the shared walls are not drawn in the model's box".to_string());
    }
    let own = parsed.voxels.len();
    let base = parsed.palette.len();
    if base + walls.palette.len() > 256 {
        return Err("more than 256 blocks with the shared walls".to_string());
    }
    parsed.palette.extend(walls.palette);
    parsed.voxels.extend(
        walls
            .voxels
            .iter()
            .map(|&(x, y, z, slot)| (x, y, z, slot + base as u8)),
    );
    if let Some(low) = parsed.voxels.iter().map(|v| v.1).min() {
        for v in &mut parsed.voxels {
            v.1 -= low;
        }
    }
    Ok((parsed, own))
}

/// Which empty cells of a model's box open to the outside, so a wall tells from what is behind it.
struct Outside {
    min_x: i32,
    min_z: i32,
    span_x: usize,
    span_z: usize,
    height: usize,
    /// One bit per cell, x fastest, then z, then y.
    outside: Vec<u64>,
}

fn bit(bits: &[u64], i: usize) -> bool {
    bits[i >> 6] >> (i & 63) & 1 == 1
}

fn set_bit(bits: &mut [u64], i: usize) {
    bits[i >> 6] |= 1 << (i & 63);
}

impl Outside {
    /// The cells of the box round `voxels` that open to the outside through faces; loose plants
    /// count as open. `None` when the box is too big to index.
    fn new<'v>(
        voxels: impl Iterator<Item = &'v (i16, i16, i16, u8)>,
        palette: &[BlockWithProperties],
        (min_x, max_x, min_z, max_z, max_y): (i32, i32, i32, i32, i32),
    ) -> Option<Self> {
        let span_x = (max_x - min_x + 1) as usize;
        let span_z = (max_z - min_z + 1) as usize;
        let height = (max_y + 1) as usize;
        let cells = span_x * span_z * height;
        if cells > u32::MAX as usize {
            return None;
        }
        let layer = span_x * span_z;
        let mut solid = vec![0u64; cells.div_ceil(64)];
        for v in voxels {
            let block = palette[v.3 as usize].block;
            if block != AIR && !crate::ground_decoration::LOOSE_PLANTS.contains(&block) {
                let x = (i32::from(v.0) - min_x) as usize;
                let z = (i32::from(v.2) - min_z) as usize;
                set_bit(&mut solid, v.1 as usize * layer + z * span_x + x);
            }
        }
        let mut outside = vec![0u64; solid.len()];
        let mut stack: Vec<u32> = Vec::new();
        let reach = |i: usize, outside: &mut Vec<u64>, stack: &mut Vec<u32>| {
            if !bit(&solid, i) && !bit(outside, i) {
                set_bit(outside, i);
                stack.push(i as u32);
            }
        };
        for i in 0..cells {
            let (x, z, y) = (i % span_x, i / span_x % span_z, i / layer);
            if x == 0 || z == 0 || y == 0 || x + 1 == span_x || z + 1 == span_z || y + 1 == height {
                reach(i, &mut outside, &mut stack);
            }
        }
        while let Some(i) = stack.pop() {
            let i = i as usize;
            let (x, z, y) = (i % span_x, i / span_x % span_z, i / layer);
            if x > 0 {
                reach(i - 1, &mut outside, &mut stack);
            }
            if x + 1 < span_x {
                reach(i + 1, &mut outside, &mut stack);
            }
            if z > 0 {
                reach(i - span_x, &mut outside, &mut stack);
            }
            if z + 1 < span_z {
                reach(i + span_x, &mut outside, &mut stack);
            }
            if y > 0 {
                reach(i - layer, &mut outside, &mut stack);
            }
            if y + 1 < height {
                reach(i + layer, &mut outside, &mut stack);
            }
        }
        Some(Outside {
            min_x,
            min_z,
            span_x,
            span_z,
            height,
            outside,
        })
    }

    /// Whether a voxel faces the outside sideways; past the box counts as outside.
    fn facade(&self, v: &(i16, i16, i16, u8)) -> bool {
        let (x, y, z) = (
            i32::from(v.0) - self.min_x,
            i32::from(v.1),
            i32::from(v.2) - self.min_z,
        );
        [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)]
            .into_iter()
            .any(|(nx, nz)| {
                if nx < 0 || nz < 0 || nx as usize >= self.span_x || nz as usize >= self.span_z {
                    return true;
                }
                let i = (y as usize * self.span_z + nz as usize) * self.span_x + nx as usize;
                y as usize >= self.height || bit(&self.outside, i)
            })
    }
}

/// `mask` plus what it encloses, by flooding the outside in from the border.
/// A tribune ring becomes the whole bowl, so the pitch counts as interior.
pub(crate) fn fill_enclosed(mask: &[bool], span_x: usize, span_z: usize) -> Vec<bool> {
    let mut outside = vec![false; mask.len()];
    let mut stack: Vec<usize> = Vec::new();
    let push = |i: usize, outside: &mut Vec<bool>, stack: &mut Vec<usize>| {
        if !mask[i] && !outside[i] {
            outside[i] = true;
            stack.push(i);
        }
    };
    for x in 0..span_x {
        push(x, &mut outside, &mut stack);
        push((span_z - 1) * span_x + x, &mut outside, &mut stack);
    }
    for z in 0..span_z {
        push(z * span_x, &mut outside, &mut stack);
        push(z * span_x + span_x - 1, &mut outside, &mut stack);
    }
    while let Some(i) = stack.pop() {
        let (x, z) = (i % span_x, i / span_x);
        if x > 0 {
            push(i - 1, &mut outside, &mut stack);
        }
        if x + 1 < span_x {
            push(i + 1, &mut outside, &mut stack);
        }
        if z > 0 {
            push(i - span_x, &mut outside, &mut stack);
        }
        if z + 1 < span_z {
            push(i + span_x, &mut outside, &mut stack);
        }
    }
    outside.iter().map(|&o| !o).collect()
}

/// Part of a column that follows the terrain on its own.
const DRAPED: u32 = u32::MAX;

/// Number the 8-connected groups of standing columns, the rest draping, and count the groups.
fn standing_parts(standing: &[bool], span_x: usize, span_z: usize) -> (Vec<u32>, usize) {
    let mut parts = vec![DRAPED; standing.len()];
    let mut next = 0u32;
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..standing.len() {
        if !standing[start] || parts[start] != DRAPED {
            continue;
        }
        parts[start] = next;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, z) = ((i % span_x) as i64, (i / span_x) as i64);
            for (dx, dz) in (-1..=1).flat_map(|dz| (-1..=1).map(move |dx| (dx, dz))) {
                let (nx, nz) = (x + dx, z + dz);
                if nx < 0 || nz < 0 || nx >= span_x as i64 || nz >= span_z as i64 {
                    continue;
                }
                let n = nx as usize + nz as usize * span_x;
                if standing[n] && parts[n] == DRAPED {
                    parts[n] = next;
                    stack.push(n);
                }
            }
        }
        next += 1;
    }
    (parts, next as usize)
}

/// Shrink `mask` by `r` blocks, as two linear passes rather than a square.
fn erode(mask: &[bool], span_x: usize, span_z: usize, r: usize) -> Vec<bool> {
    if r == 0 {
        return mask.to_vec();
    }
    let run = |src: &[bool], along_x: bool| -> Vec<bool> {
        let (outer, inner, step) = if along_x {
            (span_z, span_x, 1usize)
        } else {
            (span_x, span_z, span_x)
        };
        let mut out = vec![false; src.len()];
        for o in 0..outer {
            let base = if along_x { o * span_x } else { o };
            for i in 0..inner {
                if i < r || i + r >= inner {
                    continue;
                }
                out[base + i * step] = (i - r..=i + r).all(|k| src[base + k * step]);
            }
        }
        out
    };
    run(&run(mask, true), false)
}

impl LandmarkPrescan {
    /// Entrances on what the landmarks replace, less those a building `drawn` keeps also carries.
    pub fn replaced_doors(
        &self,
        elements: &[ProcessedElement],
        drawn: impl Fn(&(&'static str, u64)) -> bool,
    ) -> Option<Arc<fnv::FnvHashSet<u64>>> {
        if self.suppressed.is_empty() {
            return None;
        }
        let mut doors = fnv::FnvHashSet::default();
        for element in elements {
            if self.suppressed.contains(&(element.kind(), element.id())) {
                entrances(element, |id| {
                    doors.insert(id);
                });
            }
        }
        if doors.is_empty() {
            return None;
        }
        for element in elements {
            let tags = element.tags();
            if (tags.contains_key("building") || tags.contains_key("building:part"))
                && drawn(&(element.kind(), element.id()))
            {
                entrances(element, |id| {
                    doors.remove(&id);
                });
            }
        }
        (!doors.is_empty()).then(|| Arc::new(doors))
    }

    pub fn placement_count(&self) -> usize {
        self.placements.len()
    }

    /// The layer each placement stands on where its job settled one.
    #[cfg(test)]
    pub(crate) fn bases(&self) -> Vec<Option<i32>> {
        self.placements.iter().map(|p| p.base_y).collect()
    }

    /// Per placed drawing, every column holding a block of it and the block round them.
    pub fn drawn_masks(&self, args: &Args) -> Vec<CoordinateBitmap> {
        self.placements
            .iter()
            .filter_map(|p| {
                let Source::Drawing { run, .. } = p.landmark.model else {
                    return None;
                };
                let laid = Laid::of(p, args);
                mask_round(laid.bounds(run), laid.columns(run))
            })
            .collect()
    }

    /// Per placement, a drawing's columns in which a building still `standing` keeps its wall.
    pub fn neighbours_kept(
        &self,
        elements: &[ProcessedElement],
        args: &Args,
        standing: impl Fn(&(&'static str, u64)) -> bool,
    ) -> Vec<HashSet<(i32, i32)>> {
        let laid_of = |p: &LandmarkPlacement| match p.landmark.model {
            Source::Drawing { run, .. } => {
                let laid = Laid::of(p, args);
                Some((laid.bounds(run), laid, run))
            }
            _ => None,
        };
        let drawings: Vec<_> = self.placements.iter().map(laid_of).collect();
        let cleared = |(x, z)| {
            let mut all = drawings.iter().flatten();
            all.any(|(bounds, laid, run)| bounds.contains(x, z) && laid.covers(run, x, z))
        };
        // A room about a metre deep, in the columns of this world.
        let deep = args.scale.round().max(1.0) as i32;
        let kept_of = |drawing: &Option<(Bbox, Laid, &RunDrawing)>| {
            let mut kept = HashSet::new();
            let Some((bounds, laid, run)) = drawing else {
                return kept;
            };
            // Only probe the overlap with each neighbour. A large drawing at
            // 4x would otherwise need a hash table of millions of columns.
            let drawn = |(x, z)| bounds.contains(x, z) && laid.covers(run, x, z);
            for e in elements {
                let tags = e.tags();
                if !crate::models_3d::is_building(tags) {
                    continue;
                }
                let Some(overlap) = Bbox::of(e).and_then(|b| b.intersection(*bounds)) else {
                    continue;
                };
                if standing(&(e.kind(), e.id()))
                    && !crate::element_processing::buildings::is_underground_building(tags)
                {
                    kept.extend(crate::models_3d::footprint::walls_among(
                        e, overlap, drawn, cleared, deep,
                    ));
                }
            }
            kept
        };
        drawings.iter().map(kept_of).collect()
    }

    /// Stamp `indices` (ascending), after ground generation so terrain Y is final.
    /// `kept` is what `neighbours_kept` gave.
    pub fn place(
        &self,
        editor: &mut WorldEditor,
        args: &Args,
        indices: &[usize],
        kept: &[HashSet<(i32, i32)>],
    ) {
        if indices.is_empty() || !editor.place_prop(crate::structures::Prop::Landmark) {
            return;
        }
        for &i in indices {
            place_beside(editor, args, &self.placements[i], kept.get(i));
        }
    }
}

/// `cells` and the block round them, in a bitmap sized to them alone so a large world pays nothing.
pub(crate) fn held_round(cells: &[(i32, i32)]) -> Option<CoordinateBitmap> {
    let span = |at: fn(&(i32, i32)) -> i32| {
        let values = cells.iter().map(at);
        Some((values.clone().min()?, values.max()?))
    };
    let ((x0, x1), (z0, z1)) = (span(|c| c.0)?, span(|c| c.1)?);
    mask_round(
        Bbox {
            min_x: x0,
            max_x: x1,
            min_z: z0,
            max_z: z1,
        },
        cells.iter().copied(),
    )
}

fn mask_round(b: Bbox, cells: impl Iterator<Item = (i32, i32)>) -> Option<CoordinateBitmap> {
    let bbox =
        XZBBox::rect_from_min_max(b.min_x - 1, b.min_z - 1, b.max_x + 1, b.max_z + 1).ok()?;
    let mut mask = CoordinateBitmap::new(&bbox);
    for (x, z) in cells {
        for (dx, dz) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dz| (dx, dz))) {
            mask.set(x + dx, z + dz);
        }
    }
    Some(mask)
}

/// A building's drawing as its entry lists it.
pub(crate) struct Drawing<'a> {
    pub name: &'a str,
    /// Said after the line that places it.
    pub credits: &'a str,
    pub replaces: &'a [(&'static str, u64)],
    /// In a piece of a job, the replaced elements as the job's single run holds them.
    pub outlines: Option<&'a [&'a ProcessedElement]>,
    pub lat: f64,
    pub lon: f64,
    /// The `--rotation` of the world it was drawn in.
    pub turn: f64,
    /// Whether it goes into a world at any other turn too, its cells moved to it.
    pub turns_freely: bool,
    /// The drawings it is turned with, none where it stands alone.
    pub group: Option<&'a Group>,
    /// Blocks along x, y and z.
    pub size: [i32; 3],
    /// The cell that sits on (`lat`, `lon`), in the layer that stands on the ground.
    pub origin: [i32; 3],
    /// A gzipped Sponge `.schem`, and its checksum.
    pub schem: &'a [u8],
    pub sha256: &'a str,
    /// Whether it stands level on a slope, its footing carried down on the lower side.
    pub levelled: bool,
}

/// A drawing judged to go into this world: nothing of it is kept until it is added.
pub(crate) struct ReadyDrawing {
    run: RunDrawing,
    sha256: String,
    name: String,
    credits: String,
    replaces: Vec<(&'static str, u64)>,
    place: (f64, f64),
    turn: f64,
    origin: [i32; 3],
    world: (i32, i32),
    suppressed: HashSet<(&'static str, u64)>,
    levelled: bool,
    /// Its top layers the world's ceiling cuts off.
    pub cut: i32,
    /// The layer it stands on, where its job settled one.
    pub base: Option<i32>,
}

pub(crate) fn drawing_palette(args: &Args) -> DrawingPalette {
    if args.java() && args.mc_version == crate::java_version::JavaVersion::default() {
        DrawingPalette::Java
    } else if args.bedrock {
        DrawingPalette::Bedrock
    } else {
        DrawingPalette::Shared
    }
}

/// Whether a world of `args` takes such blocks, one for an older Java version those its game has.
pub(crate) fn takes_blocks(args: &Args, needs: BlockNeeds) -> bool {
    needs.palette <= drawing_palette(args) || (args.java() && needs.java <= args.mc_version)
}

pub(crate) const BEYOND_TABLE: &str = "it uses blocks without a mapping for this world format";

/// Most blocks a drawing spans along x, y and z: as high as the tall world from flat ground at Y -62.
pub(crate) const MAX_DRAWING_SIZE: [i32; 3] = [
    512,
    crate::world_utils::TALL_DATAPACK_FULL_RANGE.1 + 62,
    512,
];
/// Most layers of a drawing under the ground.
pub(crate) const MAX_CELLAR: i32 = 8;
/// Most layers the world's ceiling may cut off a drawing, and most percent of its height.
const MOST_CUT: i32 = 16;
const MOST_CUT_PERCENT: i32 = 5;

/// Whether a drawing `height` blocks over the ground still goes in with `over` of them cut off.
pub(crate) fn cut_allowed(over: i32, height: i32) -> bool {
    over <= 0 || (over <= MOST_CUT && over * 100 <= height * MOST_CUT_PERCENT)
}

/// As in column_layers, even a compressed top course takes at least one layer.
pub(crate) fn drawing_height(height: i32, scale: f64) -> i32 {
    let layer = |y: i32| (f64::from(y) * scale).round() as i32;
    layer(height).max(layer(height - 1) + 1)
}

/// Most a drawing's file unpacks to, whatever its size.
const MAX_UNPACKED: u64 = 32 * 1024 * 1024;
/// Most bytes of placed drawings a process keeps; past it no further drawing is placed.
const MAX_KEPT: usize = 64 * 1024 * 1024;
/// What a kept landmark costs beside its file and key.
const KEPT_LANDMARK: usize = 512;
/// Most metres of slope under a drawing, outer tenths left out: more buries a storey or leaves it on stilts.
const MAX_GROUND_SPREAD_M: f64 = 2.0;
/// Most between the low and the high side under a drawing that stands level.
pub(crate) const MAX_LEVELLED_SPREAD: i32 = 16;
/// The whole blocks in `MAX_GROUND_SPREAD_M` at `scale`, and one that rounding the ground can add.
pub(crate) fn max_ground_spread(scale: f64) -> i32 {
    (MAX_GROUND_SPREAD_M * scale).floor() as i32 + 1
}

/// Most footing columns the ground is read at.
const FOOTING_SAMPLES: usize = 512;
/// Percent of drawn columns that may lie past the building's box widened by `NEAR_BUILDING`.
pub(crate) const MOST_BEYOND_PERCENT: usize = 15;
pub(crate) const NEAR_BUILDING: i32 = 6;
/// No drawn column lies farther from the building's box.
pub(crate) const FAR_FROM_BUILDING: i32 = 24;

/// Shrink with the drawing, but never let even a large one exceed the piece halo.
pub(crate) fn drawing_margin(metres: i32, scale: f64) -> i32 {
    (f64::from(metres) * scale.min(1.0)).ceil() as i32
}

/// Most bytes a drawing's file of `size` may unpack to.
fn most_unpacked(size: [i32; 3]) -> u64 {
    let cells: u64 = size.iter().map(|&s| s.max(0) as u64).product();
    (cells * 3 + (1 << 20)).min(MAX_UNPACKED)
}

/// The drawings turned in this run, kept to its end, so that it turns each once.
#[derive(Default)]
struct Turned {
    run: u64,
    bytes: usize,
    groups: Vec<(String, TurnedGroup)>,
}
type TurnedGroup = Arc<Vec<crate::structures::free_turn::Cells>>;
static TURNED: std::sync::Mutex<Turned> = std::sync::Mutex::new(Turned {
    run: 0,
    bytes: 0,
    groups: Vec::new(),
});
/// Most kept at once, some fifty palaces; what comes after is turned anew each time.
const MOST_TURNED: usize = 128 << 20;

/// Lets go of a run's turned drawings.
pub(crate) fn forget_turned() {
    *TURNED.lock().unwrap_or_else(|e| e.into_inner()) = Turned::default();
}

impl FreeTurn {
    fn key(&self) -> String {
        let files = self.group.iter();
        let files: Vec<_> = files.map(|f| (&f.sha256, f.size, f.origin, f.at)).collect();
        format!("{} {files:?}", self.degrees)
    }

    /// Every drawing of the group turned.
    fn turned(&self) -> Result<TurnedGroup, String> {
        let (key, run) = (self.key(), crate::net::run_number());
        let lock = || TURNED.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut kept = lock();
            if kept.run != run {
                *kept = Turned {
                    run,
                    ..Default::default()
                };
            }
            if let Some((_, cells)) = kept.groups.iter().find(|(k, _)| *k == key) {
                return Ok(cells.clone());
            }
        }
        let file = |file| {
            let GroupFile {
                schem,
                size,
                origin,
                at,
                ..
            }: &GroupFile = file;
            DrawingFile {
                schem,
                size: *size,
                origin: *origin,
                at: *at,
            }
        };
        let files: Vec<DrawingFile> = self.group.iter().map(file).collect();
        let cells = Arc::new(turn_drawings(&files, most_unpacked, self.degrees)?);
        let voxels = cells.iter().map(|c| c.voxels.len() + c.shared.len());
        let bytes = voxels.sum::<usize>() * std::mem::size_of::<(i16, i16, i16, u16)>();
        let mut kept = lock();
        let known = kept.groups.iter().any(|(k, _)| *k == key);
        if kept.run == run && !known && kept.bytes + bytes <= MOST_TURNED {
            kept.bytes += bytes;
            kept.groups.push((key, cells.clone()));
        }
        Ok(cells)
    }

    /// Every drawing turned, this one's blocks and what they need.
    fn load(&self, named: bool) -> Result<(TurnedGroup, PalettizedSchematic, BlockNeeds), String> {
        let turned = self.turned()?;
        let cells = turned.get(self.which).ok_or("it is not of its own group")?;
        let (parsed, required) = turned_blocks(cells, named)?;
        Ok((turned, parsed, required))
    }
}

impl RunDrawing {
    /// Checks the drawing before allocating ids for any extra block names.
    fn read(schem: &[u8], size: [i32; 3], ground_y: i32) -> Result<RunDrawing, String> {
        let run = RunDrawing {
            schem: schem.to_vec(),
            size,
            free: None,
            footing: Vec::new(),
            columns: Vec::new(),
            required: BlockNeeds::TABLE,
            ground_y,
            top_y: 0,
            top_door: None,
        };
        let (parsed, _, required) = run.load(false)?;
        run.with_columns(&parsed, required)
    }

    /// As `read`, the file turned by `free`; also where its origin comes to lie.
    fn read_turned(free: FreeTurn) -> Result<(RunDrawing, [i32; 3]), String> {
        let (turned, parsed, required) = free.load(false)?;
        let (size, origin) = (turned[free.which].size, turned[free.which].origin);
        // The source (or the whole touching group) already fits MAX_DRAWING_SIZE.
        // Either span can grow to its diagonal. Leave a block at each end for
        // each of the three grid-aligned shears. The height and the volume
        // and cell limits in turned_blocks still apply after turning.
        let [width, height, length] = MAX_DRAWING_SIZE;
        let span = f64::from(width).hypot(f64::from(length)).ceil() as i32 + 2 * 3;
        if size[0] > span || size[1] > height || size[2] > span {
            return Err("turned with this world it is larger than a building".to_string());
        }
        let run = RunDrawing {
            schem: Vec::new(),
            size,
            free: Some(free),
            footing: Vec::new(),
            columns: Vec::new(),
            required: BlockNeeds::TABLE,
            ground_y: origin[1],
            top_y: 0,
            top_door: None,
        };
        Ok((run.with_columns(&parsed, required)?, origin))
    }

    /// Notes the columns `parsed` draws, those it stands on and how high it goes.
    fn with_columns(
        mut self,
        parsed: &PalettizedSchematic,
        required: BlockNeeds,
    ) -> Result<RunDrawing, String> {
        let (size, ground_y) = (self.size, self.ground_y);
        self.required = required;
        let doors: Vec<_> = parsed
            .palette
            .iter()
            // Validation can leave a beyond-table material unnamed until placement.
            .map(|b| match b.block.try_name() {
                Some(name) => name.ends_with("_door"),
                None => matches!(b.properties.as_deref(), Some(Value::Compound(states))
                    if matches!(states.get("half"),Some(Value::String(half)) if half == "lower" || half == "upper")),
            })
            .collect();
        self.columns = vec![0; (size[0] as usize * size[2] as usize).div_ceil(64)];
        let mut lowest = vec![i16::MAX; (size[0] * size[2]) as usize];
        for &(x, y, z, slot) in &parsed.voxels {
            self.top_y = self.top_y.max(i32::from(y));
            if doors[usize::from(slot)] {
                self.top_door = self.top_door.max(Some(i32::from(y)));
            }
            let column = (i32::from(x) + i32::from(z) * size[0]) as usize;
            lowest[column] = lowest[column].min(y);
            set_bit(&mut self.columns, column);
        }
        let mut footing: Vec<(i16, i16)> = lowest
            .iter()
            .enumerate()
            .filter(|(_, &low)| low != i16::MAX && i32::from(low) <= ground_y)
            .map(|(i, _)| ((i as i32 % size[0]) as i16, (i as i32 / size[0]) as i16))
            .collect();
        if footing.is_empty() {
            return Err("nothing of it stands on its ground layer".to_string());
        }
        footing.sort_unstable();
        if footing.len() > FOOTING_SAMPLES {
            // Every n-th of the sorted columns can fall in one row, so the sample is drawn scattered.
            let scattered = |&(x, z): &(i16, i16)| {
                let mix =
                    (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA6B);
                (mix.wrapping_mul(0xC2B2_AE35), x, z)
            };
            footing.sort_unstable_by_key(scattered);
            footing.truncate(FOOTING_SAMPLES);
            footing.sort_unstable();
        }
        self.footing = footing;
        Ok(self)
    }

    /// A compressed doorway still needs two blocks, a floor below, and a
    /// lintel where there is another course above. Reserve that headroom even
    /// for doors near the roof, whose height the file header alone cannot tell.
    fn height(&self, scale: f64) -> i32 {
        let height = drawing_height(self.top_y - self.ground_y + 1, scale);
        let Some(upper) = self.top_door.filter(|_| scale < 1.0) else {
            return height;
        };
        height.max(door_headroom(
            upper - self.ground_y,
            self.top_y - self.ground_y,
            scale,
        ))
    }

    /// The file's blocks, how many come before the shared, and whether any needs its name.
    fn load(&self, named: bool) -> Result<(PalettizedSchematic, usize, BlockNeeds), String> {
        if let Some(free) = &self.free {
            let (turned, parsed, required) = free.load(named)?;
            let own = turned[free.which].voxels.len();
            return Ok((parsed, own, required));
        }
        let most = most_unpacked(self.size);
        let (parsed, height, required) = load_drawing(&self.schem, most, named, self.ground_y)?;
        if [parsed.width, height, parsed.length] != self.size {
            return Err(OTHER_SIZE.to_string());
        }
        let own = parsed.voxels.len();
        Ok((parsed, own, required))
    }

    fn covers(&self, x: i32, z: i32) -> bool {
        let inside = (0..self.size[0]).contains(&x) && (0..self.size[2]).contains(&z);
        inside && bit(&self.columns, (x + z * self.size[0]) as usize)
    }

    fn bytes(&self) -> usize {
        // The members of a group share its files.
        let share = |free: &FreeTurn| {
            let files: usize = free.group.iter().map(|file| file.schem.len()).sum();
            files / free.group.len().max(1)
        };
        let group = self.free.as_ref().map_or(0, share);
        self.schem.len() + group + 4 * self.footing.len() + 8 * self.columns.len() + 256
    }
}

/// A drawing turns about the middle of its anchor cell. Any non-square turn
/// has already been applied to the file, before sampling it at the world's scale.
struct Laid {
    quarters: u8,
    origin: [i32; 3],
    world: (i32, i32),
    grid: DrawingGrid,
}

/// Use the same ratio in both directions so a cell exactly on an edge
/// belongs to the same column during fitting, masking and placement. Eight
/// decimal places keep even twice an i32 offset times the 4x limit in i64.
#[derive(Clone, Copy)]
struct DrawingGrid {
    from: i64,
    to: i64,
}

impl DrawingGrid {
    fn new(scale: f64) -> Self {
        const UNIT: i64 = 100_000_000;
        Self {
            from: UNIT,
            to: (scale * UNIT as f64).round() as i64,
        }
    }

    fn inverse(self) -> Self {
        Self {
            from: self.to,
            to: self.from,
        }
    }

    /// Nearest cell, resolving ties toward the positive axis before turning.
    fn centre(self, i: i32) -> i32 {
        ((2 * i64::from(i) * self.to + self.from).div_euclid(2 * self.from)) as i32
    }

    /// Reducing sends each centre to its nearest cell. Enlarging takes
    /// exactly the cells whose centres map back to this one, a half-open
    /// interval from ceil((i - 0.5) * scale) to ceil((i + 0.5) * scale).
    fn cells(self, i: i32) -> std::ops::Range<i32> {
        if self.to <= self.from {
            let at = if self.to == self.from {
                i
            } else {
                self.centre(i)
            };
            at..at.saturating_add(1)
        } else {
            let edge = |twice: i64| (-(-twice * self.to).div_euclid(2 * self.from)) as i32;
            let twice = 2 * i64::from(i);
            edge(twice - 1)..edge(twice + 1)
        }
    }
}

impl Laid {
    fn of(p: &LandmarkPlacement, args: &Args) -> Self {
        let l = p.landmark;
        Self {
            quarters: quarter_turns(l.turn.unwrap_or_default(), args.rotation).unwrap_or(0),
            origin: [l.anchor_x as i32, l.ground_y, l.anchor_z as i32],
            world: (p.world_x, p.world_z),
            grid: DrawingGrid::new(args.scale),
        }
    }

    fn orient(&self, x: i32, z: i32) -> (i32, i32) {
        let (dx, dz) = [(x, z), (-z, x), (-x, -z), (z, -x)][usize::from(self.quarters)];
        (self.world.0 + dx, self.world.1 + dz)
    }

    /// The sample nearest the source cell's centre, for terrain heights.
    fn to_world(&self, x: i32, z: i32) -> (i32, i32) {
        self.orient(
            self.grid.centre(x - self.origin[0]),
            self.grid.centre(z - self.origin[2]),
        )
    }

    fn model_cells(&self, x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
        let (dx, dz) = (x - self.world.0, z - self.world.1);
        let (dx, dz) = [(dx, dz), (dz, -dx), (-dx, -dz), (-dz, dx)][usize::from(self.quarters)];
        let xs = self.grid.inverse().cells(dx);
        let zs = self.grid.inverse().cells(dz);
        let [ox, _, oz] = self.origin;
        zs.flat_map(move |z| xs.clone().map(move |x| (ox + x, oz + z)))
    }

    /// Every world cell that will be written, including the full width of
    /// enlarged walls. On reduction several columns can share a destination.
    fn columns<'a>(&'a self, run: &'a RunDrawing) -> impl Iterator<Item = (i32, i32)> + 'a {
        (0..run.size[2]).flat_map(move |z| {
            let zs = self.grid.cells(z - self.origin[2]);
            (0..run.size[0])
                .filter(move |&x| run.covers(x, z))
                .flat_map(move |x| {
                    let xs = self.grid.cells(x - self.origin[0]);
                    zs.clone()
                        .flat_map(move |dz| xs.clone().map(move |dx| self.orient(dx, dz)))
                })
        })
    }

    fn covers(&self, run: &RunDrawing, x: i32, z: i32) -> bool {
        self.model_cells(x, z).any(|(mx, mz)| run.covers(mx, mz))
    }

    fn bounds(&self, run: &RunDrawing) -> Bbox {
        let size = run.size;
        let ends = |axis: usize| {
            let lo = self.grid.cells(-self.origin[axis]);
            let hi = self.grid.cells(size[axis] - 1 - self.origin[axis]);
            (lo.start, hi.end - 1)
        };
        let ((x0, x1), (z0, z1)) = (ends(0), ends(2));
        let (a, b) = (self.orient(x0, z0), self.orient(x1, z1));
        Bbox {
            min_x: a.0.min(b.0),
            max_x: a.0.max(b.0),
            min_z: a.1.min(b.1),
            max_z: a.1.max(b.1),
        }
    }

    /// Whether `run` covers the outlines' middle and half their box, and keeps its blocks near it.
    fn lies_on(&self, run: &RunDrawing, outlines: &[(i32, i32)]) -> bool {
        let (xs, zs) = (outlines.iter().map(|p| p.0), outlines.iter().map(|p| p.1));
        let (Some(x0), Some(x1), Some(z0), Some(z1)) =
            (xs.clone().min(), xs.max(), zs.clone().min(), zs.max())
        else {
            return false;
        };

        let drawn = self.bounds(run);
        // A closed way lists its first node again.
        let mut nodes = outlines.to_vec();
        nodes.sort_unstable();
        nodes.dedup();
        let n = nodes.len() as i64;
        let sum = |at: fn(&(i32, i32)) -> i32| nodes.iter().map(|p| i64::from(at(p))).sum::<i64>();
        let (mx, mz) = ((sum(|p| p.0) / n) as i32, (sum(|p| p.1) / n) as i32);
        let over =
            |a: (i32, i32), b: (i32, i32)| i64::from((a.1.min(b.1) - a.0.max(b.0) + 1).max(0));
        let shared =
            over((x0, x1), (drawn.min_x, drawn.max_x)) * over((z0, z1), (drawn.min_z, drawn.max_z));
        let whole = i64::from(x1 - x0 + 1) * i64::from(z1 - z0 + 1);
        let on_it = drawn.contains(mx, mz);
        if !on_it || 2 * shared < whole {
            return false;
        }
        // From the drawing's side too: a drawing larger than its building would bury the neighbours.
        let (mut drawn, mut beyond) = (0usize, 0usize);
        let scale = self.grid.to as f64 / self.grid.from as f64;
        let near = drawing_margin(NEAR_BUILDING, scale);
        let far = drawing_margin(FAR_FROM_BUILDING, scale);
        for (wx, wz) in self.columns(run) {
            let off = (x0 - wx).max(wx - x1);
            let off = off.max(z0 - wz).max(wz - z1);
            if off > far {
                return false;
            }
            drawn += 1;
            beyond += usize::from(off > near);
        }
        beyond * 100 <= drawn * MOST_BEYOND_PERCENT
    }
}

/// The placed drawings a process keeps, files by their checksum and origin.
#[derive(Default)]
struct Kept {
    files: Vec<(String, &'static RunDrawing)>,
    landmarks: Vec<(String, &'static Landmark)>,
    bytes: usize,
}

static KEPT: std::sync::Mutex<Kept> = std::sync::Mutex::new(Kept {
    files: Vec::new(),
    landmarks: Vec::new(),
    bytes: 0,
});

impl ReadyDrawing {
    /// The layer it stands on over `ground`, read as `base_ground_y` reads it on placing.
    pub(crate) fn base_on(&self, ground: &dyn Fn(i32, i32) -> i32, args: &Args) -> i32 {
        let laid = Laid {
            quarters: quarter_turns(self.turn, args.rotation).unwrap_or(0),
            origin: self.origin,
            world: self.world,
            grid: DrawingGrid::new(args.scale),
        };
        let cells = self.run.footing.iter();
        let levels = cells
            .map(|&(x, z)| laid.to_world(i32::from(x), i32::from(z)))
            .map(|(x, z)| ground(x, z))
            .collect();
        base_of(levels, 0, self.levelled)
    }

    /// A file as read for its origin and turn: the footing hangs on the layer on the ground.
    fn file_key(&self) -> String {
        let free = self.run.free.as_ref();
        let free = free.map(|free| (free.which, free.key()));
        format!("{} {:?} {free:?}", self.sha256, self.origin)
    }

    /// Tells one entry's landmark from another's of the same file.
    fn key(&self) -> String {
        format!(
            "{} {:?} {:?} {} {:?} {:?} {}",
            self.file_key(),
            self.replaces,
            self.place,
            self.turn,
            self.name,
            self.credits,
            self.levelled
        )
    }
}

impl Kept {
    /// Whether keeping `ready` stays within `most` bytes.
    fn has_room(&self, ready: &ReadyDrawing, most: usize) -> bool {
        let key = ready.key();
        let file = match self.files.iter().any(|(k, _)| *k == ready.file_key()) {
            true => 0,
            false => ready.run.bytes(),
        };
        let landmark = match self.landmarks.iter().any(|(k, _)| *k == key) {
            true => 0,
            false => key.len() + KEPT_LANDMARK,
        };
        self.bytes + file + landmark <= most
    }

    /// The landmark a placed drawing is in this process, kept until it ends.
    fn keep(&mut self, ready: ReadyDrawing) -> LandmarkPlacement {
        let (key, file_key) = (ready.key(), ready.file_key());
        let r = ready;
        let (world_x, world_z) = r.world;
        let base_y = r.base;
        if let Some(&(_, landmark)) = self.landmarks.iter().find(|(k, _)| *k == key) {
            return LandmarkPlacement {
                landmark,
                world_x,
                world_z,
                base_y,
            };
        }
        let run = match self.files.iter().find(|(k, _)| *k == file_key) {
            Some((_, run)) => *run,
            None => {
                self.bytes += r.run.bytes();
                let run: &'static RunDrawing = Box::leak(Box::new(r.run));
                self.files.push((file_key, run));
                run
            }
        };
        self.bytes += key.len() + KEPT_LANDMARK;
        let [ox, oy, oz] = r.origin;
        let reach = [0, run.size[0]]
            .iter()
            .flat_map(|x| [0, run.size[2]].map(|z| f64::from(x - ox).hypot(f64::from(z - oz))))
            .fold(0.0, f64::max);
        let landmark: &'static Landmark = Box::leak(Box::new(Landmark {
            name: Box::leak(r.name.into_boxed_str()),
            qid: "",
            osm_ids: Box::leak(r.replaces.into_boxed_slice()),
            model: Source::Drawing {
                run,
                credits: Box::leak(r.credits.into_boxed_str()),
                levelled: r.levelled,
            },
            lat: r.place.0,
            lon: r.place.1,
            anchor_x: f64::from(ox),
            anchor_z: f64::from(oz),
            ground_y: oy,
            ground_offset: 0,
            interior_marker: &[],
            ground_overlap: 0,
            suppress_half_x: 0.0,
            suppress_half_z: 0.0,
            ground_ring_m: 0.0,
            reach_m: reach.ceil() as i32,
            height: run.size[1] - oy,
            shared_walls: None,
            turn: Some(r.turn),
        }));
        self.landmarks.push((key, landmark));
        LandmarkPlacement {
            landmark,
            world_x,
            world_z,
            base_y,
        }
    }
}

impl LandmarkPrescan {
    /// Judges `drawing` for this world, or says why not; no `ground` where another piece did.
    pub(crate) fn judge_drawing(
        &self,
        drawing: &Drawing,
        elements: &[ProcessedElement],
        llbbox: LLBBox,
        args: &Args,
        ground: Option<&dyn Fn(i32, i32) -> i32>,
    ) -> Result<ReadyDrawing, String> {
        let d = drawing;
        let quarters = quarter_turns(d.turn, args.rotation);
        if quarters.is_none() && !d.turns_freely {
            return Err("it is drawn for another turn of the world".to_string());
        }
        let sized = (d.size.iter().zip(MAX_DRAWING_SIZE)).all(|(s, most)| (1..=most).contains(s));
        let inside = (d.origin.iter().zip(&d.size)).all(|(o, s)| (0..*s).contains(o));
        if !sized || !inside || d.origin[1] > MAX_CELLAR {
            return Err("its size or its origin is not a building's".to_string());
        }
        // Turned freely it is from here on a drawing made in this very world.
        let (run, origin, turn, quarters) = match quarters {
            Some(quarters) => {
                let run = RunDrawing::read(d.schem, d.size, d.origin[1])?;
                (run, d.origin, d.turn, quarters)
            }
            None => {
                let alone = || GroupFile {
                    schem: d.schem.to_vec(),
                    sha256: d.sha256.to_string(),
                    size: d.size,
                    origin: d.origin,
                    at: (0.0, 0.0),
                };
                let (group, which) = match d.group {
                    Some(group) => (group.files.clone(), group.which),
                    None => (Arc::new(vec![alone()]), 0),
                };
                let free = FreeTurn {
                    degrees: args.rotation - d.turn,
                    group,
                    which,
                };
                let (run, origin) = RunDrawing::read_turned(free)?;
                (run, origin, args.rotation, 0)
            }
        };
        if !takes_blocks(args, run.required) {
            return Err(BEYOND_TABLE.to_string());
        }
        // Drawings turned as one stand on one anchor.
        let (lat, lon) = match (d.group, &run.free) {
            (Some(group), Some(_)) => group.first,
            _ => (d.lat, d.lon),
        };
        let world =
            world_anchor(lat, lon, llbbox, args).ok_or("its anchor is no place in this world")?;
        let laid = Laid {
            quarters,
            origin,
            world,
            grid: DrawingGrid::new(args.scale),
        };
        let replaced = |e: &&ProcessedElement| d.replaces.contains(&(e.kind(), e.id()));
        let own: Vec<&ProcessedElement> = match d.outlines {
            Some(on) => on.to_vec(),
            None => elements.iter().filter(replaced).collect(),
        };
        let mut cut = 0;
        if let Some(ground) = ground {
            let points = |e: &ProcessedElement| -> Vec<(i32, i32)> {
                match e {
                    ProcessedElement::Node(n) => vec![(n.x, n.z)],
                    ProcessedElement::Way(w) => w.nodes.iter().map(|n| (n.x, n.z)).collect(),
                    ProcessedElement::Relation(r) => {
                        let nodes = r.members.iter().flat_map(|m| m.way.nodes.iter());
                        nodes.map(|n| (n.x, n.z)).collect()
                    }
                }
            };
            let outlines: Vec<(i32, i32)> = own.iter().flat_map(|e| points(e)).collect();
            // A wrong anchor would take the building out and stand the drawing elsewhere.
            if !laid.lies_on(&run, &outlines) {
                return Err("it does not lie on the building it replaces".to_string());
            }
            let cells = run.footing.iter();
            let mut levels: Vec<i32> = cells
                .map(|&(x, z)| laid.to_world(i32::from(x), i32::from(z)))
                .map(|(x, z)| ground(x, z))
                .collect();
            levels.sort_unstable();
            let tenth = levels.len() / 10;
            let most = match d.levelled {
                true => MAX_LEVELLED_SPREAD,
                false => max_ground_spread(args.scale),
            };
            if levels[levels.len() - 1 - tenth] - levels[tenth] > most {
                return Err("the ground under it is too uneven".to_string());
            }
            // The editor drops what lies over the ceiling: a mast's tip may go, not more.
            let height = run.height(args.scale);
            let top = base_of(levels, 0, d.levelled) + height - 1;
            let ceiling = crate::world_editor::world_max_y();
            cut = (top - ceiling).max(0);
            if !cut_allowed(cut, height) {
                return Err(format!(
                    "it reaches Y {top} and this world ends at Y {ceiling}"
                ));
            }
        }
        let drawn_at = |(x, z): (i32, i32)| laid.covers(&run, x, z);
        let grounds = std::cell::LazyCell::new(|| crate::models_3d::footprint::Grounds::of(&own));
        let on_building = |at: (i32, i32)| drawn_at(at) || grounds.holds(at);
        // By its nodes: the middle of a railing round a courtyard lies on no roof.
        let on_roof = |e: &ProcessedElement| {
            let reach = i32::from(e.tags().contains_key("barrier"));
            let near = |&(x, z): &(i32, i32)| {
                let mut round =
                    (-reach..=reach).flat_map(|a| (-reach..=reach).map(move |b| (a, b)));
                round.any(|(a, b)| on_building((x + a, z + b)))
            };
            let line = crate::models_3d::footprint::line_of(e);
            2 * line.iter().filter(|at| near(at)).count() > line.len()
        };
        // Only what it lists goes, parts drawn over, and what would hang without the roof under it.
        let goes = |e: &ProcessedElement| {
            let part = e.tags().contains_key("building:part");
            (part && centroid_xz(e).is_some_and(drawn_at))
                || (stands_on_a_roof(e.tags()) && on_roof(e))
        };
        let suppressed: HashSet<_> = elements
            .iter()
            .filter(|e| replaced(e) || goes(e))
            .map(|e| (e.kind(), e.id()))
            .collect();
        let ready = ReadyDrawing {
            run,
            sha256: d.sha256.to_string(),
            name: d.name.to_string(),
            credits: d.credits.to_string(),
            replaces: d.replaces.to_vec(),
            place: (d.lat, d.lon),
            turn,
            origin,
            world,
            suppressed,
            levelled: d.levelled,
            cut,
            base: None,
        };
        let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if !kept.has_room(&ready, MAX_KEPT) {
            return Err("this session has placed as many drawings as it keeps".to_string());
        }
        Ok(ready)
    }

    /// Places a judged drawing, kept for the process.
    pub(crate) fn add_drawing(&mut self, mut ready: ReadyDrawing) {
        self.suppressed
            .extend(std::mem::take(&mut ready.suppressed));
        let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        self.placements.push(kept.keep(ready));
    }
}

/// Regions under the model's footprint, which `place_one` stamps, and under its base-height sample.
fn held_regions(placement: &LandmarkPlacement, args: &Args, extent: [i32; 4]) -> Vec<(i32, i32)> {
    let (fx0, fx1, fz0, fz1) = footprint_bounds(placement, args, extent);
    let (sx0, sx1, sz0, sz1) = sample_bounds(placement, args);
    let (x0, x1, z0, z1) = (fx0.min(sx0), fx1.max(sx1), fz0.min(sz0), fz1.max(sz1));
    ((x0 >> 9)..=(x1 >> 9))
        .flat_map(|rx| ((z0 >> 9)..=(z1 >> 9)).map(move |rz| (rx, rz)))
        .collect()
}

/// World AABB of the base-height sample: the corners of the suppress box and its ring, rounded
/// as the samples are.
fn sample_bounds(placement: &LandmarkPlacement, args: &Args) -> (i32, i32, i32, i32) {
    let l = placement.landmark;
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for (sx, sz) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let (mx, mz) = (
            l.anchor_x + sx * (l.suppress_half_x + l.ground_ring_m),
            l.anchor_z + sz * (l.suppress_half_z + l.ground_ring_m),
        );
        let (wx, wz) = to_world_xz(placement, args, mx, mz);
        let (wx, wz) = (wx.round() as i32, wz.round() as i32);
        min_x = min_x.min(wx);
        max_x = max_x.max(wx);
        min_z = min_z.min(wz);
        max_z = max_z.max(wz);
    }
    (min_x, max_x, min_z, max_z)
}

/// World AABB of a model's columns, its four corners turned into the world: all it writes.
fn footprint_bounds(
    placement: &LandmarkPlacement,
    args: &Args,
    [x0, x1, z0, z1]: [i32; 4],
) -> (i32, i32, i32, i32) {
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for (cx, cz) in [(x0, z0), (x1 + 1, z0), (x0, z1 + 1), (x1 + 1, z1 + 1)] {
        let (wx, wz) = to_world_xz(placement, args, cx as f64, cz as f64);
        min_x = min_x.min(wx.floor() as i32);
        max_x = max_x.max(wx.ceil() as i32);
        min_z = min_z.min(wz.floor() as i32);
        max_z = max_z.max(wz.ceil() as i32);
    }
    (min_x, max_x, min_z, max_z)
}

/// Columns out from a drawing's door a neighbour's wall gives way in.
const DOOR_WAY: i32 = 3;

/// The floor before each door of `model` and the door's own row, by column.
fn door_ways(model: &Model) -> HashMap<(i32, i32), Vec<(i32, i32)>> {
    let block = |v: &(i16, i16, i16, u8)| model.palette[v.3 as usize].block;
    let is_door = |v: &(i16, i16, i16, u8)| block(v).name().ends_with("_door");
    let mut ways: HashMap<_, Vec<_>> = HashMap::new();
    for (i, door) in model.voxels.iter().enumerate() {
        let (x, row, z) = (i32::from(door.0), i32::from(door.1), i32::from(door.2));
        let upper = i.checked_sub(1).map(|i| &model.voxels[i]);
        let upper = upper.is_some_and(|v| (v.0, v.1 + 1, v.2) == (door.0, door.1, door.2));
        if !is_door(door) || upper && is_door(&model.voxels[i - 1]) {
            continue;
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for at in (1..=DOOR_WAY).map(|i| (x + dx * i, z + dz * i)) {
                let column = model.column(at.0, at.1).unwrap_or_default().iter();
                let built = column.filter(|v| block(v) != LIGHT).map(|v| i32::from(v.1));
                let floor = built.filter(|&r| r <= row + 1).max().map(|r| r + 1);
                // Two steps down or one up; past a drop, a wall or the drawing's edge no more.
                let Some(floor) = floor.filter(|f| (row - 2..=row + 1).contains(f)) else {
                    break;
                };
                ways.entry(at).or_default().push((floor, row));
            }
        }
    }
    ways
}

/// `place_beside` with no neighbour to keep.
#[cfg(test)]
fn place_one(editor: &mut WorldEditor, args: &Args, placement: &LandmarkPlacement) {
    place_beside(editor, args, placement, None);
}

fn place_beside(
    editor: &mut WorldEditor,
    args: &Args,
    placement: &LandmarkPlacement,
    kept: Option<&HashSet<(i32, i32)>>,
) {
    let landmark = placement.landmark;
    let model = match Model::load(landmark) {
        Ok(m) => m,
        Err(e) => {
            eprintln!(
                "{} {} model failed to load: {e}",
                "Warning:".yellow().bold(),
                landmark.name
            );
            return;
        }
    };

    let base_y = placement
        .base_y
        .unwrap_or_else(|| base_ground_y(editor, args, placement));
    let rotate_props: fn(&Value, u8) -> Value = match landmark.model {
        Source::Drawing { .. } => rotate_drawing_props,
        _ => rotate_props,
    };
    // Block states rotate in quarter turns only. Doing it once per palette
    // entry keeps it off the per-voxel path.
    let quarter = (landmark.spin(args) / 90.0).round().rem_euclid(4.0) as u8;
    let palette: Vec<BlockWithProperties> = if quarter == 0 {
        model.palette.clone()
    } else {
        model
            .palette
            .iter()
            .map(|b| {
                let props = b
                    .properties
                    .as_ref()
                    .map(|p| crate::block_definitions::intern_props(rotate_props(p, quarter)));
                BlockWithProperties::from_arc(b.block, props)
            })
            .collect()
    };
    // Luanti and Hytale turn flowing water into sources, which would flood what it falls into.
    let sources_only = matches!(
        editor.format(),
        crate::world_editor::WorldFormat::LuantiWorld
            | crate::world_editor::WorldFormat::HytaleWorld
    );
    let left_out: Vec<bool> = palette
        .iter()
        .map(|b| sources_only && is_flowing_water(b))
        .collect();
    // A model layer covers `scale` world layers, so nothing gaps at scale > 1.
    let layer = |dy: i32| base_y + (dy as f64 * args.scale).round() as i32;
    // Columns reaching the ground layer carry load; roof spans do not. A drawing is a whole
    // building, so what starts above its ground layer hangs: an awning gets no stilts.
    let bury_below = match landmark.model {
        Source::Drawing { .. } => landmark.ground_y,
        _ => landmark.ground_y + 2,
    };

    let extent = [model.min_x, model.max_x, model.min_z, model.max_z];
    let (mut min_x, mut max_x, mut min_z, mut max_z) = footprint_bounds(placement, args, extent);
    let (world_min_x, world_min_z) = editor.get_min_coords();
    let (world_max_x, world_max_z) = editor.get_max_coords();
    min_x = min_x.max(world_min_x);
    max_x = max_x.min(world_max_x);
    min_z = min_z.max(world_min_z);
    max_z = max_z.min(world_max_z);

    if let Some((parts, part_count)) = &model.parts {
        let bounds = (min_x, max_x, min_z, max_z);
        let parts = (parts.as_slice(), *part_count);
        stand_on_terrain(editor, args, placement, &model, parts, &palette, bounds);
        return;
    }

    let clear_top = match landmark.model {
        Source::Drawing { run, .. } => base_y + run.height(args.scale),
        _ => layer(model.max_y - landmark.ground_y + 1),
    };
    // Writes past the world floor get clamped onto it rather than dropped, so a
    // dug-in model would smear its buried courses across bedrock. Skip them.
    let world_floor = crate::world_editor::min_y() + 1;
    let mut placed = 0usize;
    // Below full scale a world column merges several model columns; walls win over what's behind.
    let outside = (args.scale < 1.0).then(|| model.outside()).flatten();
    let lay = |columns: &[Column]| {
        let (low, layers) = layers_with_doors(
            columns,
            landmark.ground_y,
            args.scale,
            &palette,
            outside.as_ref(),
        );
        (base_y + low, layers)
    };

    let ways = match kept {
        Some(k) if !k.is_empty() => door_ways(&model),
        _ => HashMap::new(),
    };

    // Sampling the destination grid keeps it hole-free at any rotation or scale.
    for wz in min_z..=max_z {
        for wx in min_x..=max_x {
            let spots = model_spots(placement, args, wx, wz);
            let own: Vec<Column> = spots
                .iter()
                .filter_map(|&(x, z)| model.column(x, z))
                .collect();
            let shared: Vec<Column> = spots
                .iter()
                .filter_map(|&(x, z)| model.shared_column(x, z))
                .collect();
            if own.is_empty() && shared.is_empty() {
                continue;
            }
            let terrain = editor.get_ground_level(wx, wz);
            // Bottom of what carries load, to bridge any gap under it.
            let mut bearing: Option<i32> = None;
            let mut own_rows = (0, Vec::new());

            if !own.is_empty() {
                let column_low = own.iter().map(|c| i32::from(c[0].1)).min().unwrap_or(0);
                let (column_bottom, layers) = lay(&own);
                own_rows = (column_bottom, layers.clone());
                let column_top = column_bottom + layers.len() as i32;

                // Inside the interior this is a hole, so cut down to the model.
                // Outside, cut only what stands where the model breaks through.
                // A span overhead keeps what stands on the ground under it.
                let span = column_low > bury_below;
                let clear_from = if spots.iter().any(|&(x, z)| model.excavated(x, z)) {
                    if span {
                        column_bottom
                    } else {
                        column_bottom.min(terrain + 1)
                    }
                } else if column_top > terrain {
                    if span {
                        column_bottom.max(terrain + 1)
                    } else {
                        terrain + 1
                    }
                } else {
                    clear_top
                };
                // Beside a neighbour only what this column builds is cleared, so a taller one keeps its wall.
                let top = if shared.is_empty() {
                    clear_top
                } else {
                    column_top.min(clear_top)
                };
                // A pit opens to the sky, through any ground standing higher and what grows on it.
                let pit = own
                    .iter()
                    .all(|c| i32::from(c[c.len() - 1].1) < landmark.ground_y - 1);
                let top = if pit && shared.is_empty() {
                    top.max(terrain + 3)
                } else {
                    top
                };
                // A neighbour's wall stays wherever the drawing holds no block, but before no door.
                let beside = kept.is_some_and(|k| k.contains(&(wx, wz)));
                // Two blocks of door and one for a step up, and never under two over the floor.
                let rows = |&(floor, row): &(i32, i32)| {
                    let foot = door_foot(row - landmark.ground_y, args.scale);
                    let floor = layer(floor - landmark.ground_y);
                    floor..(base_y + foot + 3).max(floor + 2)
                };
                let ways: Vec<std::ops::Range<i32>> = spots
                    .iter()
                    .filter(|_| beside)
                    .filter_map(|spot| ways.get(spot))
                    .flat_map(|ways| ways.iter().map(rows))
                    .collect();
                let drawn = |y: i32| {
                    let row = usize::try_from(y - column_bottom).ok();
                    row.and_then(|i| layers.get(i)).is_some_and(Option::is_some)
                };
                for y in clear_from.max(world_floor)..top {
                    let way = ways.iter().any(|w| w.contains(&y));
                    if beside && y > terrain && !drawn(y) && !way {
                        continue;
                    }
                    if editor.get_block_absolute(wx, y, wz).is_some() {
                        editor.set_block_absolute(AIR, wx, y, wz, None, Some(&[]));
                    }
                }
                if column_low <= bury_below {
                    bearing = Some(column_bottom);
                }
                for (y, slot) in (column_bottom..).zip(layers) {
                    let Some(slot) = slot.filter(|&s| y >= world_floor && !left_out[s as usize])
                    else {
                        continue;
                    };
                    editor.set_block_with_properties_absolute(
                        palette[slot as usize].clone(),
                        wx,
                        y,
                        wz,
                        None,
                        Some(&[]),
                    );
                    placed += 1;
                }
            }

            // A shared wall fills only what the neighbour leaves empty. Below full scale it is
            // ranked with this column's own blocks, so a wall beats the floor behind it.
            if !shared.is_empty() {
                let merge = outside.is_some() && !own.is_empty();
                let (bottom, layers) = if merge {
                    lay(&[own.as_slice(), shared.as_slice()].concat())
                } else {
                    lay(&shared)
                };
                let own_at = |y: i32| {
                    usize::try_from(y - own_rows.0)
                        .ok()
                        .and_then(|i| own_rows.1.get(i).copied().flatten())
                        .filter(|_| merge)
                };
                for (y, slot) in (bottom..).zip(layers) {
                    let Some(slot) = slot.filter(|_| y >= world_floor) else {
                        continue;
                    };
                    let free = match own_at(y) {
                        Some(mine) => mine != slot,
                        None => editor.get_block_absolute(wx, y, wz).is_none(),
                    };
                    if free {
                        editor.set_block_with_properties_absolute(
                            palette[slot as usize].clone(),
                            wx,
                            y,
                            wz,
                            None,
                            Some(&[]),
                        );
                        placed += 1;
                    }
                }
                if shared.iter().any(|c| i32::from(c[0].1) <= bury_below) {
                    bearing = Some(bearing.map_or(bottom, |b| b.min(bottom)));
                }
            }

            // Bridge any gap under a load-bearing column so nothing floats.
            // Starting under its lowest block keeps a below-grade section hollow.
            if let Some(bottom) = bearing {
                let floor = (bottom - MAX_FOUNDATION_DEPTH).max(world_floor);
                let mut y = bottom - 1;
                while y >= floor && editor.get_block_absolute(wx, y, wz).is_none() {
                    editor.set_block_absolute(STONE, wx, y, wz, None, Some(&[]));
                    y -= 1;
                }
            }
        }
    }

    if placed > 0 {
        let credits = match landmark.model {
            Source::Drawing { credits, .. } => credits,
            _ => "",
        };
        println!(
            "  Placed {} ({} blocks){credits}",
            landmark.name.bright_white().bold(),
            placed
        );
    }
}

/// Water with a level other than a source's.
fn is_flowing_water(block: &BlockWithProperties) -> bool {
    let level = match block.properties.as_deref() {
        Some(Value::Compound(map)) => map.get("level"),
        _ => None,
    };
    block.block == crate::block_definitions::WATER
        && matches!(level, Some(Value::String(l)) if l != "0")
}

/// The ground offset in blocks, scaled like the model's layers.
fn scaled_offset(landmark: &Landmark, args: &Args) -> i32 {
    (f64::from(landmark.ground_offset) * args.scale).round() as i32
}

/// Joins walls, fences, bars and panes inside the model as a block update would in game.
fn join_connectables(model: &mut PalettizedSchematic) {
    use crate::element_processing::connected_blocks::{is_connectable, joined, joins};
    const SIDES: [(i16, i16); 4] = [(0, -1), (0, 1), (1, 0), (-1, 0)];
    let cells: HashMap<(i16, i16, i16), u8> = model
        .voxels
        .iter()
        .map(|v| ((v.0, v.1, v.2), v.3))
        .collect();
    let mut slots: HashMap<(u8, [bool; 4]), u8> = HashMap::new();
    let mut palette = model.palette.clone();
    for v in &mut model.voxels {
        let authored = &model.palette[v.3 as usize];
        let block = authored.block;
        if !is_connectable(block) {
            continue;
        }
        let sides = SIDES.map(|(dx, dz)| {
            cells.get(&(v.0 + dx, v.1, v.2 + dz)).is_some_and(|&s| {
                let n = model.palette[s as usize].block;
                joins(block, n) || sturdy(n)
            })
        });
        let slot = *slots.entry((v.3, sides)).or_insert_with(|| {
            if palette.len() >= 256 {
                return v.3;
            }
            let mut fresh = joined(block, sides);
            keep_authored(&mut fresh, authored);
            palette.push(fresh);
            (palette.len() - 1) as u8
        });
        v.3 = slot;
    }
    model.palette = palette;
}

/// Carries over what joining can't tell: tall wall sides, a raised post, water.
pub(crate) fn keep_authored(fresh: &mut BlockWithProperties, authored: &BlockWithProperties) {
    let is = |props: &HashMap<String, Value>, key: &str, want: &str| matches!(props.get(key), Some(Value::String(v)) if v == want);
    let (Some(Value::Compound(old)), Some(new)) =
        (authored.properties.as_deref(), fresh.properties.as_mut())
    else {
        return;
    };
    let Value::Compound(new) = Arc::make_mut(new) else {
        return;
    };
    for side in ["north", "south", "east", "west"] {
        if is(old, side, "tall") && is(new, side, "low") {
            new.insert(side.to_string(), Value::String("tall".to_string()));
        }
    }
    for key in ["up", "waterlogged"] {
        if is(old, key, "true") && new.contains_key(key) {
            new.insert(key.to_string(), Value::String("true".to_string()));
        }
    }
}

/// A block with full sides that walls, fences and panes join, read from its name.
pub(crate) fn sturdy(block: Block) -> bool {
    sturdy_name(block.name())
}

pub(crate) fn sturdy_name(name: &str) -> bool {
    const THIN: &[&str] = &[
        "air",
        "light",
        "water",
        "lava",
        "fire",
        "soul_fire",
        "ladder",
        "rail",
        "snow",
        "scaffolding",
        "anvil",
        "hopper",
        "grindstone",
        "lectern",
        "chain",
        "iron_chain",
        "cobweb",
        "vine",
        "cauldron",
        "chest",
        "bell",
        "short_grass",
        "tall_grass",
        "fern",
        "large_fern",
        "dead_bush",
        "lantern",
        "soul_lantern",
        "torch",
        "end_rod",
        "lightning_rod",
        "flower_pot",
        "cactus",
        "bamboo",
        "sugar_cane",
        "lily_pad",
        "kelp",
        "seagrass",
        "poppy",
        "dandelion",
        "allium",
        "cornflower",
        "sunflower",
        "lilac",
        "peony",
        "lily_of_the_valley",
        "barrier",
        "carved_pumpkin",
        "jack_o_lantern",
        "melon",
        "pumpkin",
    ];
    const THIN_KINDS: &[&str] = &[
        "slab", "stairs", "wall", "fence", "gate", "pane", "bars", "trapdoor", "door", "carpet",
        "button", "plate", "torch", "banner", "sign", "leaves", "head", "skull", "bed", "candle",
        "pickle", "sapling", "tulip", "orchid", "bluet", "daisy", "bush", "flower", "box",
    ];
    let kind = name.rsplit('_').next().unwrap_or(name);
    !(THIN.contains(&name) || THIN_KINDS.contains(&kind) || name.starts_with("potted_"))
}

/// Places a model on terrain: draped columns on their own ground, each part on the highest
/// ground under it with its footings carried down. Nothing is dug out, and the footprint is
/// cleared to the model's full height as for other landmarks.
fn stand_on_terrain(
    editor: &mut WorldEditor,
    args: &Args,
    placement: &LandmarkPlacement,
    model: &Model,
    (parts, part_count): (&[u32], usize),
    palette: &[BlockWithProperties],
    (min_x, max_x, min_z, max_z): (i32, i32, i32, i32),
) {
    let landmark = placement.landmark;
    let columns_at = |wx: i32, wz: i32| covering_columns(model, parts, placement, args, wx, wz);

    // A part rests on its columns that meet the ground layer; one without any, on all of them.
    let mut part_ground = vec![(i32::MIN, i32::MIN); part_count];
    for wz in min_z..=max_z {
        for wx in min_x..=max_x {
            if let Some((columns, part)) = columns_at(wx, wz) {
                let column = columns[columns.len() - 1];
                if part != DRAPED {
                    let terrain = editor.get_ground_level(wx, wz);
                    let (bearing, any) = &mut part_ground[part as usize];
                    *any = (*any).max(terrain);
                    if column.iter().any(|v| i32::from(v.1) == landmark.ground_y) {
                        *bearing = (*bearing).max(terrain);
                    }
                }
            }
        }
    }

    let height = model.max_y - landmark.ground_y + 1;
    let world_floor = crate::world_editor::min_y() + 1;
    let mut placed = 0usize;
    for wz in min_z..=max_z {
        for wx in min_x..=max_x {
            let Some((columns, part)) = columns_at(wx, wz) else {
                continue;
            };
            let column = columns[columns.len() - 1];
            let terrain = editor.get_ground_level(wx, wz);
            let ground = match part {
                DRAPED => terrain,
                _ => match part_ground[part as usize] {
                    (i32::MIN, any) => any,
                    (bearing, _) => bearing,
                },
            };
            let base = ground + 1 + scaled_offset(landmark, args);
            let (low, layers) =
                layers_with_doors(&columns, landmark.ground_y, args.scale, palette, None);
            let bottom = base + low;
            let top = bottom + layers.len() as i32;
            let clear_top = top.max(base + (f64::from(height) * args.scale).round() as i32);
            for y in (terrain + 1).max(world_floor)..=clear_top {
                if editor.get_block_absolute(wx, y, wz).is_some() {
                    editor.set_block_absolute(AIR, wx, y, wz, None, Some(&[]));
                }
            }
            // A footing below the ground layer goes on down to the terrain under it.
            let footing = (part != DRAPED && i32::from(column[0].1) < landmark.ground_y)
                .then_some(column[0].3);
            let below = footing.map_or(0, |_| (bottom - terrain - 1).max(0));
            let layers = std::iter::repeat_n(footing, below as usize).chain(layers);
            for (y, slot) in (bottom - below..).zip(layers) {
                let Some(slot) = slot.filter(|_| y >= world_floor) else {
                    continue;
                };
                editor.set_block_with_properties_absolute(
                    palette[slot as usize].clone(),
                    wx,
                    y,
                    wz,
                    None,
                    Some(&[]),
                );
                placed += 1;
            }
        }
    }

    if placed > 0 {
        println!(
            "  Placed {} ({} blocks)",
            landmark.name.bright_white().bold(),
            placed
        );
    }
}

/// A model column: its voxels from the lowest up.
type Column<'m> = &'m [(i16, i16, i16, u8)];

/// The model columns a world column shows: the one under its middle, or below full scale all
/// those whose middle falls in it.
fn model_spots(placement: &LandmarkPlacement, args: &Args, wx: i32, wz: i32) -> Vec<(i32, i32)> {
    if args.scale != 1.0 && matches!(placement.landmark.model, Source::Drawing { .. }) {
        return Laid::of(placement, args).model_cells(wx, wz).collect();
    }
    let (mx, mz) = to_model_xz(placement, args, wx as f64 + 0.5, wz as f64 + 0.5);
    let centre = vec![(mx.floor() as i32, mz.floor() as i32)];
    if args.scale >= 1.0 {
        return centre;
    }
    let corners = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)]
        .map(|(dx, dz)| to_model_xz(placement, args, wx as f64 + dx, wz as f64 + dz));
    let span = |pick: fn(&(f64, f64)) -> f64| {
        let values = corners.iter().map(pick);
        let low = values.clone().fold(f64::INFINITY, f64::min).floor() as i32;
        (low, values.fold(f64::NEG_INFINITY, f64::max).ceil() as i32)
    };
    let ((x0, x1), (z0, z1)) = (span(|c| c.0), span(|c| c.1));
    let spots: Vec<(i32, i32)> = (z0..=z1)
        .flat_map(|z| (x0..=x1).map(move |x| (x, z)))
        .filter(|&(x, z)| {
            let (cx, cz) = to_world_xz(placement, args, x as f64 + 0.5, z as f64 + 0.5);
            (cx.floor() as i32, cz.floor() as i32) == (wx, wz)
        })
        .collect();
    if spots.is_empty() {
        centre
    } else {
        spots
    }
}

/// The model columns a world column shows, the one setting its part last, and that part. Below
/// full scale the tallest, then fullest, sets the part.
fn covering_columns<'m>(
    model: &'m Model,
    parts: &[u32],
    placement: &LandmarkPlacement,
    args: &Args,
    wx: i32,
    wz: i32,
) -> Option<(Vec<Column<'m>>, u32)> {
    let at = |(x, z): (i32, i32)| Some((model.column(x, z)?, parts[model.slot(x, z)?]));
    let mut columns: Vec<(Column<'m>, u32)> = model_spots(placement, args, wx, wz)
        .into_iter()
        .filter_map(at)
        .collect();
    let rank = |c: Column| (c[c.len() - 1].1, c.len());
    columns.sort_by_key(|&(c, _)| rank(c));
    let part = columns.last()?.1;
    Some((columns.into_iter().map(|(c, _)| c).collect(), part))
}

/// Columns laid out in world layers from their lowest, offset from the ground layer, as for
/// other landmarks: each model layer covers at least one world layer. Where several share one,
/// a solid block facing `outside` beats one behind it, then a plain block one with states, that
/// a plant, that an unseen light, that air; then the higher layer, then the later column.
fn column_layers(
    columns: &[Column],
    ground_y: i32,
    scale: f64,
    palette: &[BlockWithProperties],
    outside: Option<&Outside>,
) -> (i32, Vec<Option<u8>>) {
    let offset = |dy: i32| (f64::from(dy) * scale).round() as i32;
    let low = columns
        .iter()
        .map(|c| offset(i32::from(c[0].1) - ground_y))
        .min()
        .unwrap_or(0);
    let mut layers: Vec<Option<(u8, u8)>> = Vec::new();
    for voxel in columns.iter().flat_map(|c| c.iter()) {
        let &(_, my, _, slot) = voxel;
        let dy = i32::from(my) - ground_y;
        let start = offset(dy);
        let end = offset(dy + 1).max(start + 1);
        let block = &palette[slot as usize];
        let class = if block.block == AIR {
            0
        } else if block.block == LIGHT {
            1
        } else if crate::ground_decoration::LOOSE_PLANTS.contains(&block.block) {
            2
        } else if block.properties.is_some() {
            3
        } else {
            4
        };
        let class = class
            + if class >= 3 && outside.is_some_and(|o| o.facade(voxel)) {
                4
            } else {
                0
            };
        for y in start..end {
            let i = (y - low) as usize;
            if layers.len() <= i {
                layers.resize(i + 1, None);
            }
            if layers[i].is_none_or(|(_, kept)| class >= kept) {
                layers[i] = Some((slot, class));
            }
        }
    }
    let layers = layers.into_iter().map(|l| l.map(|(slot, _)| slot));
    (low, layers.collect())
}

fn door_foot(dy: i32, scale: f64) -> i32 {
    let offset = |y: i32| (f64::from(y) * scale).round() as i32;
    offset(dy).max(offset(dy - 1) + 1)
}

/// A doorway that ends at the roof needs no lintel, but a second one
/// a course lower can land at the same height and still have a lintel.
fn door_headroom(upper: i32, roof: i32, scale: f64) -> i32 {
    let exposed = door_foot(upper - 1, scale) + 2;
    let covered = door_foot(upper.min(roof - 1) - 1, scale) + 3;
    exposed.max(covered)
}

/// `column_layers` with every door whole at any scale, between the blocks under and over it.
fn layers_with_doors(
    columns: &[Column],
    ground_y: i32,
    scale: f64,
    palette: &[BlockWithProperties],
    outside: Option<&Outside>,
) -> (i32, Vec<Option<u8>>) {
    let is_door = |slot: u8| palette[slot as usize].block.name().ends_with("_door");
    if scale == 1.0 || !columns.iter().any(|c| c.iter().any(|v| is_door(v.3))) {
        return column_layers(columns, ground_y, scale, palette, outside);
    }
    // A door block without its other half is dropped here, as it opens nothing.
    let bare: Vec<Vec<_>> = columns
        .iter()
        .map(|c| c.iter().filter(|v| !is_door(v.3)).copied().collect())
        .filter(|c: &Vec<_>| !c.is_empty())
        .collect();
    let bare: Vec<Column> = bare.iter().map(Vec::as_slice).collect();
    let (mut low, mut layers) = column_layers(&bare, ground_y, scale, palette, outside);
    let offset = |dy: i32| (f64::from(dy) * scale).round() as i32;
    // Two door blocks over each other, not the upper of one pair and what stands on it.
    let halves = |c: Column, i: usize| {
        c.get(i..i + 2)
            .is_some_and(|p| is_door(p[0].3) && is_door(p[1].3) && p[1].1 == p[0].1 + 1)
    };
    let open = |layer: Option<&Option<u8>>| {
        layer.copied().flatten().is_none_or(|s| {
            let block = palette[s as usize].block;
            block == AIR || block == LIGHT
        })
    };
    let mut feet: Vec<i32> = Vec::new();
    for column in columns {
        for i in (0..column.len()).filter(|&i| halves(column, i)) {
            if i > 0 && halves(column, i - 1) {
                continue;
            }
            let (lower, upper) = (column[i], column[i + 1]);
            let dy = i32::from(lower.1) - ground_y;
            let foot = door_foot(dy, scale);
            // Right over another door or half in it, it has no room at this scale.
            if feet.iter().any(|f| matches!((foot - f).abs(), 1 | 2)) {
                continue;
            }
            feet.push(foot);
            let over = column.get(i + 2).filter(|v| v.1 == upper.1 + 1);
            if layers.is_empty() || foot < low {
                let gap = if layers.is_empty() { 0 } else { low - foot };
                layers.splice(0..0, (0..gap).map(|_| None));
                low = foot;
            }
            let at = (foot - low) as usize;
            let mut head = ((offset(dy + 2) - low).max(0) as usize).max(at + 2);
            // A thin floor that shared the layer of its upper half goes on over it.
            if over.is_some() && open(layers.get(at + 2)) {
                head = head.max(at + 3);
            }
            layers.resize(layers.len().max(head), None);
            let under = i.checked_sub(1).map(|b| column[b]);
            if let Some(under) = under.filter(|v| at > 0 && v.1 == lower.1 - 1) {
                layers[at - 1] = Some(under.3);
            }
            layers[at] = Some(lower.3);
            layers[at + 1] = Some(upper.3);
            for layer in &mut layers[at + 2..head] {
                *layer = over.map(|v| v.3);
            }
        }
    }
    (low, layers)
}

/// The cells the base height is read at: a 17 by 17 grid over the suppress box, or over the box
/// and its ring with the box itself left out; for a drawing, its footing.
fn ground_samples<'a>(
    placement: &'a LandmarkPlacement,
    args: &'a Args,
) -> impl Iterator<Item = (i32, i32)> + 'a {
    const SAMPLES: i32 = 16;
    let landmark = placement.landmark;
    let ring = landmark.ground_ring_m.max(0.0);
    let (half_x, half_z) = (
        landmark.suppress_half_x + ring,
        landmark.suppress_half_z + ring,
    );
    // A drawing stands on the ground under its own footing.
    let (footing, grid) = match landmark.model {
        Source::Drawing { run, .. } => (run.footing.as_slice(), 0),
        _ => (&[][..], SAMPLES + 1),
    };
    let laid = Laid::of(placement, args);
    let footing = footing
        .iter()
        .map(move |&(x, z)| laid.to_world(i32::from(x), i32::from(z)));
    let grid = (0..grid).flat_map(move |i| {
        (0..=SAMPLES).filter_map(move |j| {
            let dx = half_x * (2.0 * i as f64 / SAMPLES as f64 - 1.0);
            let dz = half_z * (2.0 * j as f64 / SAMPLES as f64 - 1.0);
            let in_box = dx.abs() < landmark.suppress_half_x && dz.abs() < landmark.suppress_half_z;
            if ring > 0.0 && in_box {
                return None;
            }
            let (mx, mz) = (landmark.anchor_x + dx, landmark.anchor_z + dz);
            let (wx, wz) = to_world_xz(placement, args, mx, mz);
            Some((wx.round() as i32, wz.round() as i32))
        })
    });
    footing.chain(grid)
}

/// Deepest foundation built when terrain falls away below a landmark.
const MAX_FOUNDATION_DEPTH: i32 = 64;

/// Median terrain over the replaced area plus the offset, so a slope cannot drag
/// the build. Only the ground layer is held above bedrock; buried courses drop.
fn base_ground_y(editor: &WorldEditor, args: &Args, placement: &LandmarkPlacement) -> i32 {
    let levels = ground_samples(placement, args)
        .map(|(x, z)| editor.get_ground_level(x, z))
        .collect();
    let levelled = matches!(
        placement.landmark.model,
        Source::Drawing { levelled: true, .. }
    );
    base_of(levels, scaled_offset(placement.landmark, args), levelled)
}

/// The layer over the median of `levels` raised by `offset`, or `levelled` over all but their top tenth.
fn base_of(mut levels: Vec<i32>, offset: i32, levelled: bool) -> i32 {
    levels.sort_unstable();
    let at = match levelled {
        true => levels.len() - 1 - levels.len() / 10,
        false => levels.len() / 2,
    };
    let base = levels[at] + 1 + offset;
    // One course above the lowest writable layer so the ground layer exists.
    base.max(crate::world_editor::min_y() + 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looked up by identity so adding a landmark cannot repoint a test.
    fn landmark(qid: &str) -> &'static Landmark {
        LANDMARKS
            .iter()
            .find(|l| l.qid == qid)
            .unwrap_or_else(|| panic!("no landmark {qid}"))
    }

    const STADIUM: &str = "Q131610";
    const TOWER: &str = "Q599148";
    const SWIM_HALL: &str = "Q3882013";
    const EVENT_HALL: &str = "Q48849";

    #[test]
    fn a_landmark_in_the_data_counts_as_tall_as_its_model() {
        let data: crate::osm_parser::OsmData = serde_json::from_str(
            r#"{"elements": [
                {"type": "node", "id": 1, "lat": 48.17, "lon": 11.55},
                {"type": "way", "id": 164084344, "nodes": [1], "tags": {"building": "tower"}},
                {"type": "node", "id": 2, "lat": 51.5, "lon": -0.12, "tags": {"wikidata": "Q41225"}}
            ]}"#,
        )
        .unwrap();
        let found = tall_models_in(&data, None, Some(0.0));
        assert_eq!(found.len(), 2, "{found:?}");
        let tower = landmark(TOWER);
        let olympiaturm = found.iter().find(|m| m.lat == tower.lat).unwrap();
        // The 291 m tower, less the empty layers at the top of its schematic.
        assert!(olympiaturm.height_m > 280.0, "{olympiaturm:?}");
        let empty: crate::osm_parser::OsmData =
            serde_json::from_str(r#"{"elements": []}"#).unwrap();
        assert!(tall_models_in(&empty, None, Some(0.0)).is_empty());
        // Placed from its anchor even when the bbox stops short of its OSM outline.
        let near = LLBBox::new(48.1740, 11.5530, 48.1743, 11.5536).unwrap();
        let reached = tall_models_in(&empty, Some(&near), Some(0.0));
        assert!(reached.iter().any(|m| m.lat == tower.lat), "{reached:?}");
        let far = LLBBox::new(48.0, 11.0, 48.01, 11.01).unwrap();
        assert!(tall_models_in(&empty, Some(&far), Some(0.0)).is_empty());
    }

    // Below full scale a model layer still shows: a lintel five up keeps a world layer over its
    // upright, grass in a ditch gives way to the turf under it, and a stone beside a tuft wins.
    #[test]
    fn half_scale_columns_keep_their_layers() {
        use crate::block_definitions::{ANDESITE, GRASS, GRASS_BLOCK};
        let palette = [STONE, ANDESITE, GRASS_BLOCK, GRASS].map(BlockWithProperties::simple);
        let trilithon: Vec<(i16, i16, i16, u8)> = (8..=14)
            .map(|y| (0, y, 0, 0))
            .chain([(0, 15, 0, 1)])
            .collect();
        let (low, layers) = column_layers(&[&trilithon], 10, 0.5, &palette, None);
        assert_eq!(low, -1);
        assert_eq!(layers.last(), Some(&Some(1)));
        assert!(layers.iter().all(Option::is_some));
        let ditch = [(0, 8, 0, 2), (0, 9, 0, 3)];
        assert_eq!(
            column_layers(&[&ditch], 10, 0.5, &palette, None),
            (-1, vec![Some(2)])
        );
        let turf = [(1, 9, 0, 2), (1, 10, 0, 3)];
        let stone = [(0, 9, 0, 0), (0, 10, 0, 0)];
        let merged = column_layers(&[&turf, &stone], 10, 0.5, &palette, None);
        assert_eq!(merged, (-1, vec![Some(0), Some(0)]));
        let (low, layers) = column_layers(&[&trilithon], 10, 1.0, &palette, None);
        assert_eq!((low, layers.len()), (-2, trilithon.len()));
    }

    #[test]
    fn every_landmark_height_is_its_models() {
        for l in LANDMARKS {
            let top = Model::load(l).unwrap().max_y + 1;
            assert_eq!(
                l.height,
                top - l.ground_y + l.ground_offset.max(0),
                "{}",
                l.name
            );
        }
    }

    #[test]
    fn every_landmark_asset_parses() {
        for landmark in LANDMARKS {
            let model = Model::load(landmark)
                .unwrap_or_else(|e| panic!("{} failed to load: {e}", landmark.name));
            assert!(!model.voxels.is_empty(), "{} has no blocks", landmark.name);
            // The anchor and ground layer must be inside the model, or the
            // placement maths would pin it to empty space.
            assert!(
                (model.min_x as f64) <= landmark.anchor_x
                    && landmark.anchor_x <= (model.max_x + 1) as f64,
                "{} anchor_x outside the model",
                landmark.name
            );
            assert!(
                (model.min_z as f64) <= landmark.anchor_z
                    && landmark.anchor_z <= (model.max_z + 1) as f64,
                "{} anchor_z outside the model",
                landmark.name
            );
            assert!(
                landmark.ground_y >= 0 && landmark.ground_y <= model.max_y,
                "{} ground_y outside the model",
                landmark.name
            );
        }
    }

    #[test]
    fn landmark_identities_are_unique() {
        // A building drawn more than once has turns no world can fit two of.
        for (i, a) in LANDMARKS.iter().enumerate() {
            for b in &LANDMARKS[i + 1..] {
                if a.qid != b.qid || a.name != b.name {
                    assert!(
                        a.qid.is_empty() || a.qid != b.qid,
                        "{} shares a QID",
                        a.name
                    );
                    continue;
                }
                let (Some(x), Some(y)) = (a.turn, b.turn) else {
                    panic!("{} is listed twice", a.name);
                };
                assert!((x - y).abs() > 2.0 * TURN_TOLERANCE_DEG, "{}", a.name);
            }
        }
    }

    #[test]
    fn model_columns_cover_every_voxel() {
        let model = Model::load(landmark(TOWER)).expect("tower parses");
        let mut seen = 0usize;
        for &(x, _, z, _) in &model.voxels {
            seen += model
                .column(i32::from(x), i32::from(z))
                .map(<[_]>::len)
                .unwrap_or(0);
        }
        // Every voxel is reachable through its own column exactly len times.
        assert!(seen >= model.voxels.len());
        for &(x, _, z, _) in &model.voxels {
            let column = model
                .column(i32::from(x), i32::from(z))
                .expect("column exists");
            assert!(column.windows(2).all(|w| w[0].1 <= w[1].1), "column sorted");
            assert!(
                column.iter().all(|v| (v.3 as usize) < model.palette.len()),
                "palette index in range"
            );
        }
    }

    // Pin the storage form: palette indices and a dense column table.
    #[test]
    fn landmark_models_stay_compact() {
        assert_eq!(std::mem::size_of::<(i16, i16, i16, u8)>(), 8);
        for landmark in LANDMARKS {
            let model = Model::load(landmark).expect("parses");
            let bytes = model.voxels.len() * std::mem::size_of::<(i16, i16, i16, u8)>()
                + model.columns.len() * std::mem::size_of::<(u32, u32)>();
            assert!(
                bytes < 8 * 1024 * 1024,
                "{} model needs {bytes} bytes resident",
                landmark.name
            );
        }
    }

    // The marker ring must resolve to the bowl: the pitch it encloses is dug
    // out, the concourse and pylon feet outside it stay under the park.
    #[test]
    fn stadium_excavates_its_bowl_and_nothing_else() {
        let landmark = landmark(STADIUM);
        let model = Model::load(landmark).expect("stadium parses");
        let to_world = |ax: f64, az: f64| (ax.round() as i32, az.round() as i32);

        let (px, pz) = to_world(landmark.anchor_x, landmark.anchor_z);
        assert!(model.excavated(px, pz), "pitch centre must be dug out");

        // The model's outermost filled columns are concourse and roof feet.
        for (x, z) in [
            (model.min_x, (model.min_z + model.max_z) / 2),
            (model.max_x, (model.min_z + model.max_z) / 2),
            ((model.min_x + model.max_x) / 2, model.min_z),
            ((model.min_x + model.max_x) / 2, model.max_z),
        ] {
            assert!(!model.excavated(x, z), "edge ({x}, {z}) must stay buried");
        }

        // The overlap must actually pull the boundary inside the marker ring.
        let markers: HashSet<(i16, i16)> = model
            .voxels
            .iter()
            .filter(|v| {
                landmark
                    .interior_marker
                    .contains(&model.palette[v.3 as usize].block)
            })
            .map(|v| (v.0, v.2))
            .collect();
        assert!(
            markers
                .iter()
                .any(|&(x, z)| !model.excavated(i32::from(x), i32::from(z))),
            "ground_overlap must reach in under the tribunes"
        );
    }

    #[test]
    fn joins_read_whole_block_names_and_keep_tall_sides() {
        use crate::block_definitions::{LANTERN, SEA_LANTERN, STONE_BRICK_WALL, WATER};
        assert!(sturdy(LIGHT_GRAY_CONCRETE) && sturdy(SEA_LANTERN) && sturdy(STONE));
        assert!(!sturdy(LIGHT) && !sturdy(LANTERN) && !sturdy(WATER) && !sturdy(AIR));

        let tall = BlockWithProperties::new(
            STONE_BRICK_WALL,
            Some(Value::Compound(HashMap::from([
                ("east".to_string(), Value::String("tall".to_string())),
                ("up".to_string(), Value::String("true".to_string())),
            ]))),
        );
        let mut model = PalettizedSchematic {
            palette: vec![tall, BlockWithProperties::simple(STONE)],
            voxels: vec![(0, 0, 0, 0), (1, 0, 0, 1)],
            width: 2,
            length: 1,
        };
        join_connectables(&mut model);
        let props = model.palette[model.voxels[0].3 as usize].properties.clone();
        let Some(Value::Compound(props)) = props.as_deref().cloned() else {
            panic!("no properties");
        };
        let get = |k: &str| props.get(k).cloned();
        assert_eq!(get("east"), Some(Value::String("tall".to_string())));
        assert_eq!(get("west"), Some(Value::String("none".to_string())));
        assert_eq!(get("up"), Some(Value::String("true".to_string())));
    }

    // The swim hall's glazed façade is a closed ring, so hole-filling it must
    // yield the building interior while the roof cables outside stay buried.
    #[test]
    fn swim_hall_excavates_only_inside_its_facade() {
        let landmark = landmark(SWIM_HALL);
        let model = Model::load(landmark).expect("swim hall parses");

        let (cx, cz) = (landmark.anchor_x as i32, landmark.anchor_z as i32);
        assert!(model.excavated(cx, cz), "hall interior must be dug out");

        // The roof cables and their anchors reach far past the hall; the park
        // under them has to survive.
        assert!(!model.excavated(model.min_x, cz), "west cable anchor");
        assert!(!model.excavated(model.max_x, cz), "east cable anchor");
        assert!(!model.excavated(cx, model.max_z), "south cable anchor");

        // The dug-out area must be the façade's interior, not its bounding box.
        let facade: Vec<(i32, i32)> = model
            .voxels
            .iter()
            .filter(|v| model.palette[v.3 as usize].block == POLISHED_BASALT)
            .map(|v| (i32::from(v.0), i32::from(v.2)))
            .collect();
        let (fx0, fx1) = (
            facade.iter().map(|p| p.0).min().unwrap(),
            facade.iter().map(|p| p.0).max().unwrap(),
        );
        let (fz0, fz1) = (
            facade.iter().map(|p| p.1).min().unwrap(),
            facade.iter().map(|p| p.1).max().unwrap(),
        );
        // Corners of the façade bbox lie outside the rounded ring.
        assert!(
            !model.excavated(fx0, fz0) && !model.excavated(fx1, fz1),
            "façade bbox corners are outside the ring, so not interior"
        );
    }

    // The event hall's cladding wraps it, so the same hole-fill must isolate the
    // building from the roof cables reaching out across the park.
    #[test]
    fn event_hall_excavates_only_its_building() {
        let landmark = landmark(EVENT_HALL);
        let model = Model::load(landmark).expect("event hall parses");
        let (cx, cz) = (landmark.anchor_x as i32, landmark.anchor_z as i32);
        assert!(model.excavated(cx, cz), "hall interior must be dug out");
        assert!(!model.excavated(model.min_x, model.min_z), "cable corner");
        assert!(!model.excavated(model.max_x, model.max_z), "cable corner");

        // The dug-out area should be the building, not the model's full reach.
        let dug = model.excavated.iter().filter(|&&e| e).count();
        let footprint =
            ((model.max_x - model.min_x + 1) * (model.max_z - model.min_z + 1)) as usize;
        assert!(
            dug * 2 < footprint,
            "excavation covers {dug} of {footprint} cells, too much of the reach"
        );
    }

    // Without a marker the whole footprint is dug out, as for the tower.
    #[test]
    fn markerless_landmark_excavates_everything() {
        let model = Model::load(landmark(TOWER)).expect("tower parses");
        assert!(model.excavated(model.min_x, model.min_z));
        assert!(model.excavated(model.max_x, model.max_z));
        assert!(!model.excavated(model.min_x - 1, model.min_z));
    }

    // A cell the model does not fill must not resolve to a neighbour's column.
    #[test]
    fn empty_columns_resolve_to_none() {
        let model = Model::load(landmark(TOWER)).expect("tower parses");
        assert!(model.column(model.min_x - 1, model.min_z).is_none());
        assert!(model.column(model.max_x + 1, model.max_z).is_none());
        let filled: HashSet<(i16, i16)> = model.voxels.iter().map(|v| (v.0, v.2)).collect();
        for z in model.min_z..=model.max_z {
            for x in model.min_x..=model.max_x {
                let has = filled.contains(&(x as i16, z as i16));
                assert_eq!(has, model.column(x, z).is_some(), "column ({x}, {z})");
            }
        }
    }

    fn world_turned(bbox: &str, rotation: f64) -> Args {
        use clap::Parser;
        Args::parse_from([
            "arnis".to_string(),
            format!("--bbox={bbox}"),
            format!("--rotation={rotation}"),
        ])
    }

    #[test]
    fn a_memorial_pool_counts_as_built_only_where_its_model_goes() {
        use clap::Parser;
        let pool = ("way", 697_722_178);
        assert!(builds(&world_turned(MEMORIAL_BBOX, -29.1), pool.0, pool.1));
        assert!(builds(&world_turned(MEMORIAL_BBOX, 0.0), pool.0, pool.1));
        assert!(!builds(&world_turned(MEMORIAL_BBOX, 45.0), pool.0, pool.1));
        let no_models = Args::parse_from(["arnis", &format!("--bbox={MEMORIAL_BBOX}"), "--no-3d"]);
        assert!(!builds(&no_models, pool.0, pool.1));
        assert!(!builds(&world_turned(MEMORIAL_BBOX, 0.0), "way", 1));
    }

    #[test]
    fn a_pit_reads_its_ground_from_the_ring_past_it() {
        let args = world_turned(MEMORIAL_BBOX, -29.1);
        let pool = LANDMARKS
            .iter()
            .find(|l| l.name == "9/11 Memorial North Pool" && l.turn == Some(-29.1))
            .unwrap();
        let placement = LandmarkPlacement {
            landmark: pool,
            world_x: 0,
            world_z: 0,
            base_y: None,
        };
        let samples: Vec<(i32, i32)> = ground_samples(&placement, &args).collect();
        assert!(!samples.is_empty());
        for (x, z) in samples {
            let (mx, mz) = to_model_xz(&placement, &args, x as f64, z as f64);
            let out = (mx - pool.anchor_x).abs().max((mz - pool.anchor_z).abs());
            assert!(
                out >= pool.suppress_half_x - 1.0,
                "sample {out} m out reads the pit"
            );
        }
        // Without a ring the box itself is read.
        let plain = LANDMARKS.iter().find(|l| l.ground_ring_m == 0.0).unwrap();
        let placement = LandmarkPlacement {
            landmark: plain,
            world_x: 0,
            world_z: 0,
            base_y: None,
        };
        assert_eq!(ground_samples(&placement, &args).count(), 17 * 17);
    }

    fn drawing(qid: &str, turn: f64) -> &'static Landmark {
        LANDMARKS
            .iter()
            .find(|l| l.qid == qid && l.turn == Some(turn))
            .unwrap_or_else(|| panic!("no drawing of {qid} at {turn}"))
    }

    const CHELSEA: &str = "Q240711";
    const CHELSEA_BBOX: &str = "40.7432,-73.9983,40.7454,-73.9953";
    const RATHAUS: &str = "Q152979";
    const MARIENPLATZ_BBOX: &str = "48.13664,11.57416,48.13894,11.57779";
    const MEMORIAL_BBOX: &str = "40.7095,-74.0160,40.7135,-74.0110";

    // Within the tolerance every block lands on its own cell, as at the drawing's own turn.
    #[test]
    fn a_drawing_lands_block_for_block_in_a_world_turned_near_it() {
        let drawn: Vec<&Landmark> = LANDMARKS.iter().filter(|l| l.turn.is_some()).collect();
        assert!(!drawn.is_empty());
        for l in drawn {
            let placement = LandmarkPlacement {
                landmark: l,
                world_x: 100,
                world_z: -40,
                base_y: None,
            };
            let turn = l.turn.unwrap_or_default();
            for rotation in [turn, turn + 2.9, turn - 3.0] {
                let args = world_turned("40.70,-74.02,40.76,-73.97", rotation);
                assert!(l.fits(rotation), "{} at {rotation}", l.name);
                for (wx, wz) in [(100, -40), (137, 3), (61, -77)] {
                    let (mx, mz) = to_model_xz(&placement, &args, wx as f64 + 0.5, wz as f64 + 0.5);
                    assert_eq!(mx - l.anchor_x, f64::from(wx - 100) + 0.5, "{}", l.name);
                    assert_eq!(mz - l.anchor_z, f64::from(wz + 40) + 0.5, "{}", l.name);
                }
            }
        }
    }

    // In a world turned like it each drawing stands on its mapped outline: the model column on an
    // outline corner lands on that node's cell, and would miss with the turn's sign flipped.
    #[test]
    fn each_drawing_stands_on_its_mapped_corner() {
        let corners = [
            (
                "Hotel Chelsea",
                -29.0,
                "40.7432,-73.9983,40.7454,-73.9953",
                40.744_536_9,
                -73.997_065_8,
                2,
                1,
            ),
            (
                "New York Public Library",
                -29.0,
                "40.75195,-73.98387,40.75449,-73.98055",
                40.753_836_9,
                -73.982_331_5,
                3,
                3,
            ),
            (
                "Federal Hall",
                -36.3,
                "40.70620,-74.01173,40.70846,-74.00877",
                40.707_604_7,
                -74.010_188_1,
                3,
                2,
            ),
            (
                "Grand Central Terminal",
                -29.1,
                "40.75148,-73.97880,40.75374,-73.97584",
                40.752_524_6,
                -73.978_187_6,
                1,
                104,
            ),
            (
                "New York Stock Exchange",
                -25.6,
                "40.70590,-74.01268,40.70816,-74.00972",
                40.707_392_3,
                -74.011_248_9,
                3,
                1,
            ),
            (
                "St. Paul's Chapel",
                -32.8,
                "40.71017,-74.01068,40.71243,-74.00772",
                40.711_439_8,
                -74.009_445_2,
                0,
                11,
            ),
            (
                "The Row, Washington Square North",
                -33.1,
                "40.73012,-73.99754,40.73238,-73.99458",
                40.731_068_7,
                -73.995_387_4,
                120,
                19,
            ),
            (
                "Hotel Chelsea",
                0.0,
                "40.7432,-73.9983,40.7454,-73.9953",
                40.744_338_8,
                -73.996_595_3,
                54,
                22,
            ),
            (
                "New York Public Library",
                0.0,
                "40.75195,-73.98387,40.75449,-73.98055",
                40.752_996_4,
                -73.982_956_4,
                3,
                95,
            ),
            (
                "Grand Central Terminal",
                0.0,
                "40.75148,-73.97880,40.75374,-73.97584",
                40.752_796_7,
                -73.976_361_8,
                155,
                58,
            ),
            (
                "New York Stock Exchange",
                0.0,
                "40.70590,-74.01268,40.70816,-74.00972",
                40.707_392_3,
                -74.011_248_9,
                29,
                0,
            ),
            (
                "St. Paul's Chapel",
                0.0,
                "40.71017,-74.01068,40.71243,-74.00772",
                40.711_291_6,
                -74.008_923,
                50,
                23,
            ),
            (
                "The Row, Washington Square North",
                0.0,
                "40.73012,-73.99754,40.73238,-73.99458",
                40.731_068_7,
                -73.995_387_4,
                115,
                64,
            ),
            (
                "Neues Rathaus",
                -18.4,
                MARIENPLATZ_BBOX,
                48.137_267_5,
                11.576_369_9,
                109,
                98,
            ),
            (
                "Neues Rathaus",
                0.0,
                MARIENPLATZ_BBOX,
                48.137_989_3,
                11.576_850_0,
                143,
                49,
            ),
            (
                "9/11 Memorial North Pool",
                -29.1,
                MEMORIAL_BBOX,
                40.712_470_8,
                -74.013_300_3,
                4,
                4,
            ),
            (
                "9/11 Memorial North Pool",
                0.0,
                MEMORIAL_BBOX,
                40.712_470_8,
                -74.013_300_3,
                32,
                5,
            ),
            (
                "9/11 Memorial South Pool",
                -29.1,
                MEMORIAL_BBOX,
                40.711_361_2,
                -74.013_205_2,
                4,
                3,
            ),
            (
                "9/11 Memorial South Pool",
                0.0,
                MEMORIAL_BBOX,
                40.711_361_2,
                -74.013_205_2,
                32,
                5,
            ),
        ];
        let drawn = LANDMARKS.iter().filter(|l| l.turn.is_some()).count();
        assert_eq!(corners.len(), drawn);
        for (name, turn, bbox, lat, lon, mx, mz) in corners {
            let l = LANDMARKS
                .iter()
                .find(|l| l.name == name && l.turn == Some(turn))
                .unwrap_or_else(|| panic!("no drawing of {name} at {turn}"));
            let b: Vec<f64> = bbox.split(',').map(|v| v.parse().unwrap()).collect();
            let ll = LLBBox::new(b[0], b[1], b[2], b[3]).unwrap();
            let lands = |rotation: f64| {
                let args = world_turned(bbox, rotation);
                let (world_x, world_z) = world_anchor(l.lat, l.lon, ll, &args).unwrap();
                let placement = LandmarkPlacement {
                    landmark: l,
                    world_x,
                    world_z,
                    base_y: None,
                };
                let (wx, wz) =
                    to_world_xz(&placement, &args, f64::from(mx) + 0.5, f64::from(mz) + 0.5);
                let corner = world_anchor(lat, lon, ll, &args).unwrap();
                (wx.floor() as i32, wz.floor() as i32) == corner
            };
            assert!(lands(turn), "{name} at {turn}");
            if turn != 0.0 {
                assert!(!lands(-turn), "{name} at {}", -turn);
            }
        }
    }

    // A building drawn twice gets the drawing near the world's turn; between them it is left out
    // and replaces nothing, so Arnis builds its own version.
    #[test]
    fn a_building_takes_the_drawing_turned_like_the_world() {
        let street = drawing(CHELSEA, -29.0);
        drawing(CHELSEA, 0.0);
        let ll = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let scan = |rotation: f64| {
            let args = world_turned(CHELSEA_BBOX, rotation);
            let (_, xz) = crate::projection::ProjectionSpec::from_args(&args)
                .transformer(&ll)
                .unwrap();
            let (x, z) = world_anchor(street.lat, street.lon, ll, &args).unwrap();
            // The mapped hotel and a building inside its box, by id and by place.
            let way = |id: u64| {
                ProcessedElement::Way(crate::osm_parser::ProcessedWay {
                    id,
                    nodes: vec![crate::osm_parser::ProcessedNode {
                        id: 1,
                        tags: Default::default(),
                        x,
                        z,
                    }],
                    tags: HashMap::from([("building".to_string(), "yes".to_string())]),
                })
            };
            let elements = [way(264_650_642), way(1)];
            prescan(&elements, &xz, ll, &args, None)
        };
        let turns = |scan: &LandmarkPrescan| -> Vec<Option<f64>> {
            let placed = scan.placements.iter().filter(|p| p.landmark.qid == CHELSEA);
            placed.map(|p| p.landmark.turn).collect()
        };
        for (rotation, turn) in [(-28.0, -29.0), (2.0, 0.0)] {
            let near = scan(rotation);
            assert_eq!(turns(&near), [Some(turn)], "at {rotation}");
            assert!(near.suppressed().contains(&("way", 264_650_642)));
            assert!(near.suppressed().contains(&("way", 1)));
        }
        for rotation in [-15.0, -32.5, 3.5, 40.0] {
            let far = scan(rotation);
            assert!(turns(&far).is_empty(), "at {rotation}");
            assert!(far.suppressed().is_empty(), "at {rotation}");
        }
    }

    // The Neues Rathaus takes its own drawing near -18.4 and the north-up one near 0, and either
    // replaces the parts mapped on its front line; between them Arnis builds its own town hall.
    #[test]
    fn the_rathaus_takes_the_drawing_turned_like_the_world() {
        let ll = LLBBox::new(48.13664, 11.57416, 48.13894, 11.57779).unwrap();
        let scan = |rotation: f64| {
            let args = world_turned(MARIENPLATZ_BBOX, rotation);
            let (_, xz) = crate::projection::ProjectionSpec::from_args(&args)
                .transformer(&ll)
                .unwrap();
            let part = |id: u64, lat: f64, lon: f64| {
                let (x, z) = world_anchor(lat, lon, ll, &args).unwrap();
                ProcessedElement::Way(crate::osm_parser::ProcessedWay {
                    id,
                    nodes: vec![crate::osm_parser::ProcessedNode {
                        id: 1,
                        tags: Default::default(),
                        x,
                        z,
                    }],
                    tags: HashMap::from([("building:part".to_string(), "yes".to_string())]),
                })
            };
            // A pinnacle on the front line, a part in the block's middle and one across Marienplatz.
            let elements = [
                part(224_253_373, 48.137_404_7, 11.575_757_5),
                part(1, 48.137_76, 11.575_92),
                part(2, 48.136_908_4, 11.575_483_4),
            ];
            prescan(&elements, &xz, ll, &args, None)
        };
        for (rotation, turn) in [(-18.4, -18.4), (-16.0, -18.4), (-21.0, -18.4), (2.5, 0.0)] {
            let near = scan(rotation);
            let placed: Vec<Option<f64>> =
                near.placements.iter().map(|p| p.landmark.turn).collect();
            assert_eq!(placed, [Some(turn)], "at {rotation}");
            assert!(near.suppressed().contains(&("way", 224_253_373)));
            assert!(near.suppressed().contains(&("way", 1)));
            assert!(!near.suppressed().contains(&("way", 2)), "at {rotation}");
        }
        for rotation in [-9.0, -21.5, 3.5, 18.4] {
            let far = scan(rotation);
            assert!(far.placements.is_empty(), "at {rotation}");
            assert!(far.suppressed().is_empty(), "at {rotation}");
        }
    }

    // Entrances on what a landmark replaces set no door, matched by node: one shared with a building
    // still drawn keeps it, as does another in the same cell; one shared with an outline its parts
    // replace, or on a building relation's untagged outline, does not.
    #[test]
    fn entrances_on_a_replaced_building_set_no_door() {
        use crate::block_definitions::DARK_OAK_DOOR_LOWER;
        use crate::element_processing::doors::generate_doors;
        use crate::osm_parser::{
            ProcessedMember, ProcessedMemberRole, ProcessedNode, ProcessedRelation, ProcessedWay,
        };
        use clap::Parser;
        let ll = LLBBox::new(48.13664, 11.57416, 48.13894, 11.57779).unwrap();
        for scale in ["1", "0.5"] {
            let args = Args::parse_from([
                "arnis".to_string(),
                format!("--bbox={MARIENPLATZ_BBOX}"),
                format!("--scale={scale}"),
            ]);
            let (_, xz) = crate::projection::ProjectionSpec::from_args(&args)
                .transformer(&ll)
                .unwrap();
            let node = |id: u64, lat: f64, lon: f64, entrance: bool| {
                let (x, z) = world_anchor(lat, lon, ll, &args).unwrap();
                let tags = if entrance {
                    HashMap::from([("entrance".to_string(), "yes".to_string())])
                } else {
                    HashMap::new()
                };
                ProcessedNode {
                    id,
                    tags: tags.into(),
                    x,
                    z,
                }
            };
            let way = |id: u64, nodes: Vec<ProcessedNode>, key: &str| {
                ProcessedElement::Way(ProcessedWay {
                    id,
                    nodes,
                    tags: HashMap::from([(key.to_string(), "yes".to_string())]),
                })
            };
            // The Prunkhof entrance in the tower portal, one the part shares with a shop that stays,
            // and a shop door across Marienplatz.
            let portal = node(2_330_735_089, 48.137_449_2, 11.575_479_1, true);
            let shared = node(8, 48.137_43, 11.575_52, true);
            let across = node(9, 48.136_95, 11.575_60, true);
            // Another of the shop's doors in the portal's own cell, as two close nodes land at half scale.
            let beside = ProcessedNode {
                id: 10,
                ..portal.clone()
            };
            // One the part shares with an outline its parts replace, and a gate on the town hall
            // relation's untagged outline.
            let outlined = node(11, 48.137_43, 11.575_45, true);
            let gate = node(12, 48.137_60, 11.575_20, true);
            let elements = [
                way(
                    224_253_373,
                    vec![
                        node(1, 48.137_44, 11.575_40, false),
                        portal.clone(),
                        outlined.clone(),
                        shared.clone(),
                        node(2, 48.137_42, 11.575_55, false),
                    ],
                    "building:part",
                ),
                way(
                    6,
                    vec![
                        shared.clone(),
                        beside.clone(),
                        node(3, 48.136_80, 11.575_40, false),
                        node(4, 48.136_80, 11.575_52, false),
                    ],
                    "building",
                ),
                way(
                    5,
                    vec![across.clone(), node(7, 48.136_90, 11.575_70, false)],
                    "building",
                ),
                way(
                    13,
                    vec![
                        outlined.clone(),
                        node(14, 48.136_80, 11.575_45, false),
                        node(15, 48.136_80, 11.575_30, false),
                    ],
                    "building",
                ),
                ProcessedElement::Relation(ProcessedRelation {
                    id: 147_095,
                    tags: HashMap::from([("type".to_string(), "building".to_string())]),
                    members: vec![ProcessedMember {
                        role: ProcessedMemberRole::Outer,
                        way: std::sync::Arc::new(ProcessedWay {
                            id: 16,
                            nodes: vec![gate.clone(), node(17, 48.138_00, 11.575_30, false)],
                            tags: HashMap::new(),
                        }),
                    }],
                }),
            ];
            let scan = prescan(&elements, &xz, ll, &args, None);
            assert!(scan.suppressed().contains(&("way", 224_253_373)), "{scale}");
            assert!(
                scan.suppressed().contains(&("relation", 147_095)),
                "{scale}"
            );
            assert!(!scan.suppressed().contains(&("way", 6)), "{scale}");
            assert!(!scan.suppressed().contains(&("way", 13)), "{scale}");
            // Way 13 stands for an outline its parts replace, which is never drawn.
            let drawn =
                |k: &(&'static str, u64)| !scan.suppressed().contains(k) && *k != ("way", 13);
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &xz, ll);
            if let Some(doors) = scan.replaced_doors(&elements, drawn) {
                editor.set_replaced_doors(doors);
            }
            let mut door = |n: &ProcessedNode| {
                generate_doors(&mut editor, n);
                editor.check_for_block(n.x, 1, n.z, Some(&[DARK_OAK_DOOR_LOWER]))
            };
            assert!(!door(&portal), "{scale}");
            assert!(!door(&outlined), "{scale}");
            assert!(!door(&gate), "{scale}");
            assert!(door(&shared), "{scale}");
            assert!(door(&across), "{scale}");
            assert!(door(&beside), "{scale}");
        }
    }

    // Each landmark keeps resident the regions it stamps and reads its base height in, at any scale
    // and turn, anchored near a region corner so its footprint spans several.
    #[test]
    fn a_landmark_holds_the_regions_it_stamps_and_reads() {
        use clap::Parser;
        use rayon::prelude::*;
        LANDMARKS.par_iter().for_each(|l| {
            let model = Model::load(l).unwrap_or_else(|e| panic!("{}: {e}", l.name));
            let extent = Model::extent(l).unwrap();
            let laid_out = [model.min_x, model.max_x, model.min_z, model.max_z];
            assert_eq!(extent, laid_out, "{}", l.name);
            let turns: Vec<f64> = match l.turn {
                Some(t) => vec![t - 3.0, t, t + 3.0],
                None => vec![0.0, 17.0, 45.0, -33.0],
            };
            for scale in ["0.5", "1", "2"] {
                for &turn in &turns {
                    let args = Args::parse_from([
                        "arnis".to_string(),
                        "--bbox=48.17,11.54,48.18,11.56".to_string(),
                        format!("--rotation={turn}"),
                        format!("--scale={scale}"),
                    ]);
                    let placement = LandmarkPlacement {
                        landmark: l,
                        world_x: 1030,
                        world_z: 1020,
                        base_y: None,
                    };
                    let regions = held_regions(&placement, &args, extent);
                    let held = |x: i32, z: i32| regions.contains(&(x >> 9, z >> 9));
                    let what = format!("{} at {turn} x{scale}", l.name);
                    for (x, z) in ground_samples(&placement, &args) {
                        assert!(held(x, z), "{what}: sample {x} {z}");
                    }
                    let (x0, x1, z0, z1) = footprint_bounds(&placement, &args, extent);
                    for wz in z0 - 2..=z1 + 2 {
                        for wx in x0 - 2..=x1 + 2 {
                            let stamped =
                                model_spots(&placement, &args, wx, wz)
                                    .iter()
                                    .any(|&(x, z)| {
                                        model.column(x, z).is_some()
                                            || model.shared_column(x, z).is_some()
                                    });
                            assert!(!stamped || held(wx, wz), "{what}: cell {wx} {wz}");
                        }
                    }
                }
            }
        });
    }

    // A drawn anchor sits on a whole cell: at a half cell a model cell's middle is a world cell's edge.
    #[test]
    fn drawn_anchors_sit_on_whole_cells() {
        for l in LANDMARKS.iter().filter(|l| l.turn.is_some()) {
            assert_eq!(l.anchor_x, l.anchor_x.trunc(), "{} at {:?}", l.name, l.turn);
            assert_eq!(l.anchor_z, l.anchor_z.trunc(), "{} at {:?}", l.name, l.turn);
        }
    }

    // Both Rathaus drawings, as stamped, reach the outline's corners at ground level within these blocks.
    #[test]
    fn the_rathaus_ground_floor_meets_its_mapped_corners() {
        let ll = LLBBox::new(48.13664, 11.57416, 48.13894, 11.57779).unwrap();
        let corners = [
            (48.137_566_0, 11.575_099_7, 1),
            (48.138_310_3, 11.575_419_5, 2),
            (48.137_989_3, 11.576_850_0, 1),
            (48.137_267_5, 11.576_369_9, 2),
        ];
        for turn in [-18.4, 0.0] {
            let l = drawing(RATHAUS, turn);
            let model = Model::load(l).unwrap();
            let args = world_turned(MARIENPLATZ_BBOX, turn);
            let (world_x, world_z) = world_anchor(l.lat, l.lon, ll, &args).unwrap();
            let placement = LandmarkPlacement {
                landmark: l,
                world_x,
                world_z,
                base_y: None,
            };
            let ground: HashSet<(i32, i32)> = model
                .voxels
                .iter()
                .filter(|v| (1..=3).contains(&(i32::from(v.1) - l.ground_y)))
                .map(|v| (i32::from(v.0), i32::from(v.2)))
                .collect();
            for (lat, lon, within) in corners {
                let (cx, cz) = world_anchor(lat, lon, ll, &args).unwrap();
                let off = (0..=4)
                    .find(|&r| {
                        (-r..=r).any(|dx| {
                            (-r..=r).any(|dz| {
                                model_spots(&placement, &args, cx + dx, cz + dz)
                                    .iter()
                                    .any(|spot| ground.contains(spot))
                            })
                        })
                    })
                    .unwrap_or(5);
                assert!(off <= within, "{turn}: corner {lat} {lon} is {off} off");
            }
        }
    }

    #[test]
    fn models_without_a_drawn_turn_follow_every_world_turn() {
        for l in LANDMARKS.iter().filter(|l| l.turn.is_none()) {
            for rotation in [0.0, -29.0, 17.5, 90.0] {
                let args = world_turned("48.17,11.54,48.18,11.56", rotation);
                assert!(l.fits(rotation), "{}", l.name);
                assert_eq!(l.spin(&args), rotation, "{}", l.name);
            }
        }
    }

    // Alone the shared walls stand whole. Beside a taller neighbour its wall stays above the
    // model's own columns, and in them wherever the model doesn't clear its own column.
    #[test]
    fn shared_walls_fill_only_cells_a_neighbour_leaves_empty() {
        use crate::block_definitions::SPONGE;
        let l = drawing(CHELSEA, -29.0);
        let model = Model::load(l).unwrap();
        assert!(!model.shared.is_empty());
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let placement = LandmarkPlacement {
            landmark: l,
            world_x: 100,
            world_z: 100,
            base_y: None,
        };
        let bbox = XZBBox::rect_from_min_max(0, 0, 200, 200).unwrap();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let editor =
            || WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
        let base = base_ground_y(&editor(), &args, &placement);
        let g = l.ground_y;
        let cell = |x: i16, y: i32, z: i16| {
            let (wx, wz) = to_world_xz(&placement, &args, f64::from(x) + 0.5, f64::from(z) + 0.5);
            (wx.floor() as i32, base + y - g, wz.floor() as i32)
        };

        let mut alone = editor();
        place_one(&mut alone, &args, &placement);
        for v in &model.shared {
            let (x, y, z) = cell(v.0, i32::from(v.1), v.2);
            let block = model.palette[v.3 as usize].block;
            assert_eq!(alone.get_block_absolute(x, y, z), Some(block), "{v:?}");
        }

        // A neighbour in every shared column, from the shared wall's foot to past the model's top.
        let mut beside = editor();
        let top = model.max_y + 10;
        let columns: HashSet<(i16, i16)> = model.shared.iter().map(|v| (v.0, v.2)).collect();
        let own_cells: HashSet<(i16, i16, i16)> =
            model.voxels.iter().map(|v| (v.0, v.1, v.2)).collect();
        let foot = |x: i16, z: i16| {
            let walls = model.shared_column(x.into(), z.into()).unwrap();
            i32::from(walls[0].1)
        };
        for &(x, z) in &columns {
            for y in foot(x, z)..=top {
                if !own_cells.contains(&(x, y as i16, z)) {
                    let (wx, wy, wz) = cell(x, y, z);
                    beside.set_block_absolute(SPONGE, wx, wy, wz, None, None);
                }
            }
        }
        let terrain = beside.get_ground_level(cell(0, 0, 0).0, cell(0, 0, 0).2);
        place_one(&mut beside, &args, &placement);
        // As placement clears a column with its own blocks: from its foot, or the ground where it
        // reaches down, up to its top.
        let cleared = |x: i16, y: i32, z: i16| {
            model.column(x.into(), z.into()).is_some_and(|c| {
                let (low, high) = (i32::from(c[0].1), i32::from(c[c.len() - 1].1));
                let from = if low > g + 2 {
                    low
                } else {
                    low.min(terrain + 1 - base + g)
                };
                (from..=high).contains(&y)
            })
        };
        for &(x, z) in &columns {
            for y in foot(x, z)..=top {
                if own_cells.contains(&(x, y as i16, z)) {
                    continue;
                }
                let (wx, wy, wz) = cell(x, y, z);
                let kept = beside.get_block_absolute(wx, wy, wz) == Some(SPONGE);
                assert_eq!(kept, !cleared(x, y, z), "{x} {y} {z}");
            }
        }
    }

    // At half scale no loose plant takes a world cell from a solid block of the model.
    #[test]
    fn half_scale_plants_never_replace_solid_blocks() {
        use crate::ground_decoration::LOOSE_PLANTS;
        use clap::Parser;
        let bbox = XZBBox::rect_from_min_max(-600, -600, 600, 600).unwrap();
        let llbbox = LLBBox::new(48.17, 11.54, 48.18, 11.56).unwrap();
        for l in LANDMARKS {
            let model = Model::load(l).unwrap();
            if model.parts.is_some() {
                continue;
            }
            let args = Args::parse_from([
                "arnis".to_string(),
                "--bbox=48.17,11.54,48.18,11.56".to_string(),
                "--scale=0.5".to_string(),
                format!("--rotation={}", l.turn.unwrap_or_default()),
            ]);
            let placement = LandmarkPlacement {
                landmark: l,
                world_x: 0,
                world_z: 0,
                base_y: None,
            };
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
            let base = base_ground_y(&editor, &args, &placement);
            place_one(&mut editor, &args, &placement);
            let reach = (f64::from(l.reach_m) * 0.5).ceil() as i32 + 2;
            let layer = |dy: i32| (f64::from(dy) * 0.5).round() as i32;
            let mut cells = 0usize;
            for wz in -reach..=reach {
                for wx in -reach..=reach {
                    for (x, z) in model_spots(&placement, &args, wx, wz) {
                        for &(_, my, _, slot) in model.column(x, z).unwrap_or(&[]) {
                            let block = model.palette[slot as usize].block;
                            if block == AIR || LOOSE_PLANTS.contains(&block) {
                                continue;
                            }
                            let dy = i32::from(my) - l.ground_y;
                            let y0 = layer(dy);
                            for y in y0..layer(dy + 1).max(y0 + 1) {
                                let got = editor.get_block_absolute(wx, base + y, wz);
                                cells += 1;
                                assert!(
                                    !got.is_some_and(|b| LOOSE_PLANTS.contains(&b)),
                                    "{} at {wx} {} {wz}",
                                    l.name,
                                    base + y
                                );
                            }
                        }
                    }
                }
            }
            assert!(cells > 0, "{}", l.name);
        }
    }

    // At half scale a shared wall is ranked with the model's own blocks in the cell it shares.
    #[test]
    fn half_scale_ranks_shared_walls_with_the_model() {
        use clap::Parser;
        let bbox = XZBBox::rect_from_min_max(-600, -600, 600, 600).unwrap();
        let llbbox = LLBBox::new(48.17, 11.54, 48.18, 11.56).unwrap();
        let mut checked = 0usize;
        for l in LANDMARKS.iter().filter(|l| l.shared_walls.is_some()) {
            let model = Model::load(l).unwrap();
            let args = Args::parse_from([
                "arnis".to_string(),
                "--bbox=48.17,11.54,48.18,11.56".to_string(),
                "--scale=0.5".to_string(),
                format!("--rotation={}", l.turn.unwrap_or_default()),
            ]);
            let placement = LandmarkPlacement {
                landmark: l,
                world_x: 0,
                world_z: 0,
                base_y: None,
            };
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
            let base = base_ground_y(&editor, &args, &placement);
            place_one(&mut editor, &args, &placement);
            let outside = model.outside();
            let reach = (f64::from(l.reach_m) * 0.5).ceil() as i32 + 2;
            for wz in -reach..=reach {
                for wx in -reach..=reach {
                    let spots = model_spots(&placement, &args, wx, wz);
                    let own: Vec<Column> = spots
                        .iter()
                        .filter_map(|&(x, z)| model.column(x, z))
                        .collect();
                    let shared: Vec<Column> = spots
                        .iter()
                        .filter_map(|&(x, z)| model.shared_column(x, z))
                        .collect();
                    if own.is_empty() || shared.is_empty() {
                        continue;
                    }
                    let both = [own.as_slice(), shared.as_slice()].concat();
                    let (low, layers) =
                        layers_with_doors(&both, l.ground_y, 0.5, &model.palette, outside.as_ref());
                    for (y, slot) in (base + low..).zip(layers) {
                        let Some(block) = slot.map(|s| model.palette[s as usize].block) else {
                            continue;
                        };
                        if block == AIR {
                            continue;
                        }
                        checked += 1;
                        assert_eq!(
                            editor.get_block_absolute(wx, y, wz),
                            Some(block),
                            "{} at {wx} {y} {wz}",
                            l.name
                        );
                    }
                }
            }
        }
        assert!(checked > 0);
    }

    // Every block of a drawing hangs on its ground layer through faces, not edges.
    #[test]
    fn drawings_have_no_loose_pieces() {
        for l in LANDMARKS.iter().filter(|l| l.turn.is_some()) {
            let model = Model::load(l).unwrap();
            let cells: HashSet<(i16, i16, i16)> = model
                .voxels
                .iter()
                .chain(&model.shared)
                .map(|v| (v.0, v.1, v.2))
                .collect();
            let mut seen: HashSet<(i16, i16, i16)> = cells
                .iter()
                .copied()
                .filter(|c| i32::from(c.1) <= l.ground_y)
                .collect();
            let mut stack: Vec<(i16, i16, i16)> = seen.iter().copied().collect();
            while let Some((x, y, z)) = stack.pop() {
                for n in [
                    (x - 1, y, z),
                    (x + 1, y, z),
                    (x, y - 1, z),
                    (x, y + 1, z),
                    (x, y, z - 1),
                    (x, y, z + 1),
                ] {
                    if cells.contains(&n) && seen.insert(n) {
                        stack.push(n);
                    }
                }
            }
            assert_eq!(seen.len(), cells.len(), "{} has loose pieces", l.name);
        }
    }

    // Each model column is laid out on its own at full scale and above, as it was before
    // columns could merge.
    #[test]
    fn full_and_double_scale_lay_out_each_column_alone() {
        use clap::Parser;
        for l in LANDMARKS {
            let model = Model::load(l).unwrap();
            let placement = LandmarkPlacement {
                landmark: l,
                world_x: 0,
                world_z: 0,
                base_y: None,
            };
            for scale in [1.0, 2.0] {
                let args = Args::parse_from([
                    "arnis".to_string(),
                    "--bbox=48.17,11.54,48.18,11.56".to_string(),
                    format!("--scale={scale}"),
                ]);
                assert_eq!(model_spots(&placement, &args, 7, -3).len(), 1);
                let offset = |dy: i32| (f64::from(dy) * scale).round() as i32;
                for &(start, len) in &model.columns {
                    let column = &model.voxels[start as usize..(start + len) as usize];
                    if column.is_empty() {
                        continue;
                    }
                    let (low, layers) =
                        column_layers(&[column], l.ground_y, scale, &model.palette, None);
                    let mut alone = vec![None; layers.len()];
                    for &(_, my, _, slot) in column {
                        let dy = i32::from(my) - l.ground_y;
                        let y0 = offset(dy);
                        for y in y0..offset(dy + 1).max(y0 + 1) {
                            alone[(y - low) as usize] = Some(slot);
                        }
                    }
                    assert_eq!(layers, alone, "{} at scale {scale}", l.name);
                }
            }
        }
    }

    // At half scale a one-block wall wins its world column over the floor behind it.
    #[test]
    fn half_scale_keeps_a_thin_wall_before_the_floor_behind_it() {
        use crate::block_definitions::{BRICK, OAK_PLANKS};
        let palette = [BRICK, OAK_PLANKS].map(BlockWithProperties::simple);
        // A walled 4 by 4 yard, floored inside.
        let mut voxels = Vec::new();
        for x in 0..4i16 {
            for z in 0..4i16 {
                let rim = x == 0 || z == 0 || x == 3 || z == 3;
                for y in 0..4i16 {
                    if rim {
                        voxels.push((x, y, z, 0));
                    } else if y == 0 {
                        voxels.push((x, y, z, 1));
                    }
                }
            }
        }
        let outside = Outside::new(voxels.iter(), &palette, (0, 3, 0, 3, 3)).unwrap();
        let wall: Vec<_> = voxels
            .iter()
            .copied()
            .filter(|v| (v.0, v.2) == (0, 1))
            .collect();
        let floor: Vec<_> = voxels
            .iter()
            .copied()
            .filter(|v| (v.0, v.2) == (1, 1))
            .collect();
        let columns: [Column; 2] = [&wall, &floor];
        let (_, merged) = column_layers(&columns, 0, 0.5, &palette, Some(&outside));
        assert_eq!(merged[0], Some(0));
        let (_, unsorted) = column_layers(&columns, 0, 0.5, &palette, None);
        assert_eq!(unsorted[0], Some(1));

        // A tuft in the open still gives way to a solid block behind a wall.
        use crate::block_definitions::{GRASS, STONE};
        assert!(crate::ground_decoration::LOOSE_PLANTS.contains(&GRASS));
        let palette = [STONE, GRASS].map(BlockWithProperties::simple);
        let mut voxels: Vec<_> = (0..3i16)
            .flat_map(|x| (0..3i16).map(move |z| (x, 1, z, 0)))
            .collect();
        voxels.push((5, 2, 5, 1));
        let outside = Outside::new(voxels.iter(), &palette, (0, 5, 0, 5, 2)).unwrap();
        let (inner, tuft) = ([(1, 1, 1, 0)], [(5, 2, 5, 1)]);
        let columns: [Column; 2] = [&inner, &tuft];
        let merged = column_layers(&columns, 0, 0.5, &palette, Some(&outside));
        assert_eq!(merged, (1, vec![Some(0)]));
    }

    /// A landmark placed on flat ground, and the layer its ground layer lands on.
    fn placed_at<'a>(
        l: &'static Landmark,
        scale: f64,
        rotation: f64,
        bbox: &'a XZBBox,
    ) -> (WorldEditor<'a>, i32) {
        use clap::Parser;
        let llbbox = LLBBox::new(48.17, 11.54, 48.18, 11.56).unwrap();
        let args = Args::parse_from([
            "arnis".to_string(),
            "--bbox=48.17,11.54,48.18,11.56".to_string(),
            format!("--scale={scale}"),
            format!("--rotation={rotation}"),
        ]);
        let placement = LandmarkPlacement {
            landmark: l,
            world_x: 0,
            world_z: 0,
            base_y: None,
        };
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), bbox, llbbox);
        let base = base_ground_y(&editor, &args, &placement);
        place_one(&mut editor, &args, &placement);
        (editor, base)
    }

    /// Every door of a placed landmark, checked to be whole, and whether both its sides are free.
    fn whole_doors(editor: &WorldEditor, l: &Landmark, scale: f64) -> Vec<((i32, i32, i32), bool)> {
        let at = |x: i32, y: i32, z: i32| editor.get_block_absolute(x, y, z);
        let is_door = |b: Option<Block>| b.is_some_and(|b| b.name().ends_with("_door"));
        let state =
            |x: i32, y: i32, z: i32, key: &str| match editor.block_properties_absolute(x, y, z) {
                Some(Value::Compound(p)) => match p.get(key) {
                    Some(Value::String(v)) => v.clone(),
                    _ => panic!("{x} {y} {z} has no {key}"),
                },
                _ => panic!("{x} {y} {z} has no states"),
            };
        let free = |b: Option<Block>| b.is_none() || b == Some(LIGHT) || is_door(b);
        let reach = (f64::from(l.reach_m) * scale).ceil() as i32;
        let mut doors = Vec::new();
        for x in -reach..=reach {
            for z in -reach..=reach {
                for y in (0..=100).filter(|&y| is_door(at(x, y, z)) && !is_door(at(x, y - 1, z))) {
                    let here = format!("{} at {x} {y} {z}, scale {scale}", l.name);
                    assert_eq!(state(x, y, z, "half"), "lower", "{here}");
                    assert!(is_door(at(x, y + 1, z)), "half a door: {here}");
                    assert_eq!(state(x, y + 1, z, "half"), "upper", "{here}");
                    assert!(!is_door(at(x, y + 2, z)), "stacked: {here}");
                    let under = at(x, y - 1, z).map(|b| sturdy(b) && !b.name().ends_with("_pane"));
                    assert_eq!(under, Some(true), "nothing whole under it: {here}");
                    let (dx, dz) = match state(x, y, z, "facing").as_str() {
                        "east" | "west" => (1, 0),
                        _ => (0, 1),
                    };
                    let open = [-1, 1].iter().all(|side| {
                        let (x, z) = (x + side * dx, z + side * dz);
                        let foot = at(x, y, z);
                        // A lower slab is a step.
                        let step = foot.is_some_and(|b| b.name().ends_with("_slab"))
                            && state(x, y, z, "type") == "bottom";
                        (free(foot) || step) && free(at(x, y + 1, z))
                    });
                    doors.push(((x, y, z), open));
                }
            }
        }
        doors
    }

    #[test]
    fn scaled_doors_are_whole_and_free_to_walk_through() {
        use crate::block_definitions::DARK_OAK_DOOR_LOWER;
        let l = landmark("Q151897");
        let bbox = XZBBox::rect_from_min_max(-600, -600, 600, 600).unwrap();
        let model = Model::load(l).unwrap();
        let lower = model
            .voxels
            .iter()
            .filter(|v| model.palette[v.3 as usize].block == DARK_OAK_DOOR_LOWER);
        for scale in [0.5, 0.75, 0.9, 1.0, 2.0] {
            let (editor, _) = placed_at(l, scale, 0.0, &bbox);
            let doors = whole_doors(&editor, l, scale);
            for (at, open) in &doors {
                assert!(open, "walled up at {at:?}, scale {scale}");
            }
            for v in lower.clone() {
                let world = |c: i16, anchor: f64| ((f64::from(c) + 0.5 - anchor) * scale).floor();
                let at = (world(v.0, l.anchor_x) as i32, world(v.2, l.anchor_z) as i32);
                assert!(
                    doors.iter().any(|((x, _, z), _)| (*x, *z) == at),
                    "no door at {at:?}, scale {scale}"
                );
            }
        }
    }

    // Turning takes the nearest column of the model, which can leave a wall before a door.
    #[test]
    fn a_turned_world_keeps_doors_whole_but_may_wall_one_up() {
        let l = landmark("Q151897");
        let bbox = XZBBox::rect_from_min_max(-600, -600, 600, 600).unwrap();
        let (editor, _) = placed_at(l, 1.0, 30.0, &bbox);
        let doors = whole_doors(&editor, l, 1.0);
        let shut = doors.iter().filter(|(_, open)| !open).count();
        assert!(doors.len() >= 12 && shut <= 1, "{shut} of {}", doors.len());
    }

    #[test]
    fn a_landmark_on_terrain_keeps_its_doors_whole_too() {
        let l = landmark("Q79961");
        let bbox = XZBBox::rect_from_min_max(-600, -600, 600, 600).unwrap();
        for scale in [0.5, 0.75, 1.0, 2.0] {
            let (editor, _) = placed_at(l, scale, 0.0, &bbox);
            assert!(!whole_doors(&editor, l, scale).is_empty(), "scale {scale}");
        }
    }

    // A hidden lamp right by a floor once won its layer below full scale.
    #[test]
    fn a_floor_keeps_the_layer_it_shares_with_a_hidden_lamp() {
        use crate::block_definitions::STONE_BLOCK_SLAB;
        let palette = [STONE_BLOCK_SLAB, LIGHT]
            .map(|b| BlockWithProperties::new(b, Some(Value::Compound(Default::default()))));
        for (lower, upper) in [(0, 1), (1, 0)] {
            let column = [(0, 1, 0, lower), (0, 2, 0, upper)];
            let merged = column_layers(&[&column], 0, 0.5, &palette, None);
            assert_eq!(merged, (1, vec![Some(0)]));
        }
    }

    #[test]
    fn a_scaled_door_keeps_the_floor_over_it_and_gives_way_to_the_one_below() {
        use crate::block_definitions::{DARK_OAK_DOOR_LOWER, DARK_OAK_DOOR_UPPER};
        let palette = [STONE, DARK_OAK_DOOR_LOWER, DARK_OAK_DOOR_UPPER]
            .map(|b| BlockWithProperties::new(b, None));
        let half = |slots: &[(i16, u8)]| {
            let column: Vec<_> = slots.iter().map(|&(y, slot)| (0, y, 0, slot)).collect();
            layers_with_doors(&[&column], 0, 0.5, &palette, None)
        };
        let door = [(0, 0), (1, 1), (2, 2), (3, 0)];
        let whole = [Some(0), Some(1), Some(2), Some(0)];
        assert_eq!(half(&door), (0, whole.to_vec()));
        assert_eq!(door_headroom(2, 3, 0.5), whole.len() as i32);
        // The second door reaches the top layer, the first keeps a lintel.
        let covered = [(0, 0, 0, 0), (0, 1, 0, 1), (0, 2, 0, 2), (0, 3, 0, 0)];
        let exposed = [(1, 1, 0, 0), (1, 2, 0, 1), (1, 3, 0, 2)];
        for scale in [0.3, 0.5, 0.75] {
            let top = |c: Column| {
                let (low, layers) = layers_with_doors(&[c], 0, scale, &palette, None);
                low + layers.len() as i32
            };
            assert_eq!(door_headroom(3, 3, scale), top(&covered).max(top(&exposed)));
        }
        // One in the storey over it, four blocks up, has no room of its own.
        let (_, layers) = half(&[&door[..], &[(4, 0), (5, 1), (6, 2), (7, 0)]].concat());
        assert_eq!(layers[..3], whole[..3]);
        assert!(layers[3..].iter().all(|s| matches!(s, None | Some(0))));
    }

    // The loader drops a block name it does not know, which would leave a hole in the model.
    #[test]
    fn every_landmark_block_is_known() {
        use std::io::Read;
        let files = LANDMARKS.iter().flat_map(|l| {
            let model = match l.model {
                Source::Schem(b) | Source::SchemOnTerrain(b) | Source::Terrain(b) => Some(b),
                Source::Built(_) | Source::OnTerrain(_) | Source::Drawing { .. } => None,
            };
            [model, l.shared_walls]
                .into_iter()
                .flatten()
                .map(move |b| (l, b))
        });
        for (l, bytes) in files {
            let mut raw = Vec::new();
            flate2::read::GzDecoder::new(bytes)
                .read_to_end(&mut raw)
                .unwrap();
            // The bounds a drawing's file is held to suit every bundled model.
            let bounded = crate::structures::schematic::nbt_within_bounds(&raw);
            assert!(bounded.is_ok(), "{} is out of a drawing's bounds", l.name);
            let root: Value = fastnbt::from_bytes(&raw).unwrap();
            let child = |v: &Value, key: &str| match v {
                Value::Compound(c) => c.get(key).cloned(),
                _ => None,
            };
            let schematic = child(&root, "Schematic").unwrap_or(root);
            let palette = child(&schematic, "Blocks")
                .and_then(|b| child(&b, "Palette"))
                .or_else(|| child(&schematic, "Palette"));
            let Some(Value::Compound(palette)) = palette else {
                panic!("{} has no palette", l.name);
            };
            let named = palette.keys().filter(|k| *k != "minecraft:air").count();
            let loaded = load_palettized(bytes).unwrap().palette.len();
            assert_eq!(loaded, named, "{} drops block names", l.name);
        }
    }

    #[test]
    fn a_landmark_without_a_qid_matches_by_its_ids_only() {
        let row = LANDMARKS.iter().find(|l| l.qid.is_empty()).unwrap();
        assert!(!row.is_qid(""));
        let tagged: crate::osm_parser::OsmData = serde_json::from_str(
            r#"{"elements": [
                {"type": "node", "id": 1, "lat": 10.0, "lon": 10.0, "tags": {"wikidata": " "}}
            ]}"#,
        )
        .unwrap();
        assert!(tall_models_in(&tagged, None, Some(0.0)).is_empty());
        let mapped: crate::osm_parser::OsmData = serde_json::from_str(
            r#"{"elements": [
                {"type": "node", "id": 1, "lat": 40.73, "lon": -73.99},
                {"type": "way", "id": 248166273, "nodes": [1], "tags": {"building": "university"}}
            ]}"#,
        )
        .unwrap();
        let found = tall_models_in(&mapped, None, row.turn);
        assert!(found.iter().any(|m| m.lat == row.lat), "{found:?}");
    }

    // Only the drawing that fits the world's turn counts towards the build height; while the
    // turn is unsettled every drawing does.
    #[test]
    fn only_a_fitting_drawing_counts_as_tall() {
        let data: crate::osm_parser::OsmData = serde_json::from_str(
            r#"{"elements": [
                {"type": "node", "id": 1, "lat": 40.7527, "lon": -73.9772},
                {"type": "way", "id": 265947358, "nodes": [1], "tags": {"building": "yes"}}
            ]}"#,
        )
        .unwrap();
        let heights = |rotation: Option<f64>| {
            let found = tall_models_in(&data, None, rotation);
            found.iter().map(|m| m.height_m).collect::<Vec<f64>>()
        };
        let (street, north) = (drawing("Q11290", -29.1), drawing("Q11290", 0.0));
        assert_eq!(heights(Some(-28.0)), [f64::from(street.height)]);
        assert_eq!(heights(Some(1.0)), [f64::from(north.height)]);
        assert!(heights(Some(-15.0)).is_empty());
        assert_eq!(heights(None).len(), 2);
    }

    #[test]
    fn a_drawing_fits_a_world_turned_like_it_or_by_quarter_turns_from_it() {
        for (turn, rotation, quarters) in [
            (-71.83, -71.83, Some(0)),
            (-71.83, 18.17, Some(1)),
            (-71.83, 108.17, Some(2)),
            (-71.83, -161.83, Some(3)),
            (-71.83, -69.0, Some(0)),
            (-71.83, -74.83, Some(0)),
            (-71.83, -68.8, None),
            (-71.83, 21.0, Some(1)),
            (0.0, 0.0, Some(0)),
            (0.0, 30.0, None),
            (0.0, 45.0, None),
            (0.0, 87.5, Some(1)),
            (10.0, -80.0, Some(3)),
            (0.0, 180.0, Some(2)),
            (0.0, -180.0, Some(2)),
        ] {
            assert_eq!(quarter_turns(turn, rotation), quarters, "{turn} {rotation}");
        }
    }

    /// The state of `block[..]` as the tests write it, turned by `quarters`.
    fn turned(state: &str, quarters: u8) -> String {
        use crate::structures::schematic::rotate_drawing_props;
        let props: HashMap<String, Value> = state
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
            .collect();
        let Value::Compound(out) = rotate_drawing_props(&Value::Compound(props), quarters) else {
            unreachable!()
        };
        let mut out: Vec<String> = out
            .iter()
            .map(|(k, v)| match v {
                Value::String(v) => format!("{k}={v}"),
                _ => unreachable!(),
            })
            .collect();
        out.sort();
        out.join(",")
    }

    // What a quarter turn clockwise makes of each kind of block state a drawing may hold.
    #[test]
    fn every_kind_of_block_state_turns_with_a_drawing() {
        for (kind, drawn, quarter) in [
            (
                "stairs",
                "facing=east,half=top,shape=inner_left",
                "facing=south,half=top,shape=inner_left",
            ),
            ("slab", "type=top", "type=top"),
            (
                "trapdoor",
                "facing=north,half=top,open=true",
                "facing=east,half=top,open=true",
            ),
            (
                "door",
                "facing=west,half=lower,hinge=left",
                "facing=north,half=lower,hinge=left",
            ),
            (
                "pane",
                "east=true,north=false,south=false,west=true",
                "east=false,north=true,south=true,west=false",
            ),
            (
                "wall",
                "east=low,north=none,south=tall,up=true,west=none",
                "east=none,north=none,south=low,up=true,west=tall",
            ),
            (
                "fence",
                "east=false,north=true,south=false,west=false",
                "east=true,north=false,south=false,west=false",
            ),
            (
                "fence gate",
                "facing=south,in_wall=true,open=false",
                "facing=west,in_wall=true,open=false",
            ),
            ("log", "axis=x", "axis=z"),
            ("pillar", "axis=y", "axis=y"),
            ("chain", "axis=z", "axis=x"),
            ("rail", "shape=north_south", "shape=east_west"),
            (
                "sloped rail",
                "shape=ascending_east",
                "shape=ascending_south",
            ),
            ("curved rail", "shape=south_east", "shape=south_west"),
            ("wall sign", "facing=south", "facing=west"),
            ("standing sign", "rotation=3", "rotation=7"),
            ("standing banner", "rotation=14", "rotation=2"),
            ("ladder", "facing=west", "facing=north"),
            ("lever", "face=wall,facing=east", "face=wall,facing=south"),
            (
                "button",
                "face=floor,facing=north",
                "face=floor,facing=east",
            ),
            ("hopper", "facing=down", "facing=down"),
            ("end rod", "facing=up", "facing=up"),
            ("bed", "facing=north,part=head", "facing=east,part=head"),
            ("chest", "facing=east,type=left", "facing=south,type=left"),
            (
                "vine",
                "east=false,north=true,south=false,up=true,west=false",
                "east=true,north=false,south=false,up=true,west=false",
            ),
            ("wall torch", "facing=north", "facing=east"),
            ("furnace", "facing=south,lit=false", "facing=west,lit=false"),
            ("lantern", "hanging=true", "hanging=true"),
        ] {
            assert_eq!(turned(drawn, 0), drawn, "{kind} unturned");
            assert_eq!(turned(drawn, 1), quarter, "{kind}");
            assert_eq!(turned(&turned(drawn, 1), 1), turned(drawn, 2), "{kind}");
            assert_eq!(turned(&turned(drawn, 2), 1), turned(drawn, 3), "{kind}");
            assert_eq!(turned(&turned(drawn, 3), 1), drawn, "{kind} turned round");
        }
    }

    const STAIRS: &str = "minecraft:oak_stairs[facing=east,half=bottom,shape=straight]";
    const TRAPDOOR: &str = "minecraft:birch_trapdoor[facing=north,half=top,open=true]";
    const DOOR: &str = "minecraft:dark_oak_door[facing=west,half=lower,hinge=left]";
    const SIGN: &str = "minecraft:oak_sign[rotation=3]";

    type Cells = Vec<([i16; 3], &'static str)>;

    /// A drawing no turn leaves as it is: unlike corners, states that face a way, a pane
    /// between two blocks and a wall beside one.
    fn turnable() -> (Vec<u8>, [i32; 3], Cells) {
        let cells = vec![
            ([0, 0, 0], "minecraft:stone"),
            ([4, 0, 0], "minecraft:bricks"),
            ([0, 0, 2], "minecraft:oak_planks"),
            ([4, 1, 2], "minecraft:glass"),
            ([1, 0, 0], STAIRS),
            ([2, 0, 0], TRAPDOOR),
            ([3, 0, 0], DOOR),
            ([1, 1, 0], SIGN),
            ([1, 0, 1], "minecraft:stone"),
            ([2, 0, 1], "minecraft:gray_stained_glass_pane"),
            ([3, 0, 1], "minecraft:stone"),
            ([4, 1, 1], "minecraft:stone_brick_wall"),
            ([3, 0, 2], "minecraft:oak_log[axis=x]"),
        ];
        let schem = crate::structures::schematic::test_schem([5, 2, 3], &cells);
        (schem, [5, 2, 3], cells)
    }

    fn drawing_of<'a>(schem: &'a [u8], size: [i32; 3], turn: f64, name: &'a str) -> Drawing<'a> {
        Drawing {
            name,
            credits: "",
            replaces: &[("way", 7)],
            outlines: None,
            lat: 40.7443,
            lon: -73.9968,
            turn,
            size,
            origin: [0, 0, 0],
            schem,
            sha256: name,
            levelled: false,
            turns_freely: false,
            group: None,
        }
    }

    /// The building way 7 under `d`, turned with the world as the map's outline is.
    fn building_under(d: &Drawing, args: &Args, llbbox: LLBBox) -> ProcessedElement {
        let laid = Laid {
            quarters: quarter_turns(d.turn, args.rotation).unwrap_or(0),
            origin: d.origin,
            world: world_anchor(d.lat, d.lon, llbbox, args).unwrap(),
            grid: DrawingGrid::new(args.scale),
        };
        let (a, b) = (
            laid.to_world(0, 0),
            laid.to_world(d.size[0] - 1, d.size[2] - 1),
        );
        let (x0, x1, z0, z1) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
        let way = crate::element_processing::building_test_support::rect_way;
        ProcessedElement::Way(way(7, x0, z0, x1, z1, &[("building", "yes")]))
    }

    /// `d` judged on flat ground in a world holding its building.
    fn judged(d: &Drawing, args: &Args, llbbox: LLBBox) -> Result<ReadyDrawing, String> {
        let building = [building_under(d, args, llbbox)];
        let flat = |_: i32, _: i32| 0;
        LandmarkPrescan::default().judge_drawing(d, &building, llbbox, args, Some(&flat))
    }

    #[test]
    fn drawing_grid_round_trips_at_every_slider_setting() {
        let slider = (6..=50).map(|step| f64::from(step) / 20.0);
        for scale in slider.chain([4.0, 2.000000003, 0.499999999]) {
            let grid = DrawingGrid::new(scale);
            for i in -520..=520 {
                let cells = grid.cells(i);
                assert!(!cells.is_empty());
                for j in cells {
                    assert!(grid.inverse().cells(j).contains(&i), "{scale}: {i} -> {j}");
                }
            }
        }
    }

    // The mask keeping street trees and neighbouring walls clear must agree
    // with the actual blocks, including the edge of a widened wall.
    #[test]
    fn scaled_drawing_footprint_and_height_match_the_placed_blocks() {
        let area = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let schem = house();
        let d = Drawing {
            origin: [6, 0, 9],
            ..drawing_of(&schem, [24, 4, 14], 0.0, "scaled-footing")
        };
        for (scale, yaw) in [
            (0.3, 0.0),
            (0.5, 90.0),
            (0.75, -90.0),
            (1.25, 180.0),
            (1.5, 90.0),
            (2.0, -90.0),
            (2.5, 0.0),
            (4.0, 180.0),
        ] {
            let mut args = world_turned(CHELSEA_BBOX, yaw);
            args.scale = scale;
            let mut prescan = LandmarkPrescan::default();
            let ready = judged(&d, &args, area).unwrap();
            let (ax, az) = ready.world;
            let ground = |x: i32, z: i32| (x - ax + z - az).rem_euclid(5);
            let base = ready.base_on(&ground, &args);
            prescan.add_drawing(ready);
            let p = &prescan.placements[0];
            let levels = ground_samples(p, &args)
                .map(|(x, z)| ground(x, z))
                .collect();
            assert_eq!(base, base_of(levels, 0, false));
            let bounds = XZBBox::rect_from_min_max(ax - 80, az - 80, ax + 80, az + 80).unwrap();
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bounds, area);
            let floor = editor.get_ground_level(ax, az) + 1;
            place_one(&mut editor, &args, p);
            let Source::Drawing { run, .. } = p.landmark.model else {
                unreachable!()
            };
            let laid = Laid::of(p, &args);
            let predicted: HashSet<_> = laid.columns(run).collect();
            let masks = prescan.drawn_masks(&args);
            for &(x, z) in &predicted {
                assert!(laid.bounds(run).contains(x, z) && laid.covers(run, x, z));
                assert!(masks[0].contains(x + 1, z - 1));
            }
            let mut top = 0;
            let mut written = HashSet::new();
            for x in ax - 80..=ax + 80 {
                for z in az - 80..=az + 80 {
                    if editor.get_block_absolute(x, floor, z).is_some() {
                        written.insert((x, z));
                        for y in (0..=17).rev() {
                            if editor.get_block_absolute(x, floor + y, z).is_some() {
                                top = top.max(y + 1);
                                break;
                            }
                        }
                    }
                }
            }
            assert!(
                !written.is_empty() && written == predicted,
                "scale {scale} at {yaw}"
            );
            assert_eq!(top, drawing_height(4, scale));
            if scale == 2.0 {
                assert_eq!(written.len(), 24 * 14 * 4);
            }
        }
    }

    // At the drawing's own turn and at each quarter turn from it every block lands on its own
    // cell, turned about the origin's cell, with its state turned as far.
    #[test]
    fn a_drawing_goes_cell_for_cell_at_every_quarter_turn() {
        let (schem, size, cells) = turnable();
        let turn = -29.0;
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        for quarters in 0..4u8 {
            let rotation = turn + 90.0 * f64::from(quarters);
            let args = world_turned(CHELSEA_BBOX, rotation);
            let drawing = drawing_of(&schem, size, turn, "turnable");
            let mut landmarks = LandmarkPrescan::default();
            landmarks.add_drawing(judged(&drawing, &args, llbbox).unwrap());
            let (x0, z0) = (
                landmarks.placements[0].world_x,
                landmarks.placements[0].world_z,
            );
            let bbox = XZBBox::rect_from_min_max(x0 - 20, z0 - 20, x0 + 20, z0 + 20).unwrap();
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
            let base = editor.get_ground_level(x0, z0) + 1;
            place_one(&mut editor, &args, &landmarks.placements[0]);
            let at = |[x, y, z]: [i16; 3]| {
                let (x, y, z) = (i32::from(x), i32::from(y), i32::from(z));
                let (dx, dz) = [(x, z), (-z, x), (-x, -z), (z, -x)][usize::from(quarters)];
                (x0 + dx, base + y, z0 + dz)
            };
            let mut placed = 0;
            for &(cell, state) in &cells {
                let (x, y, z) = at(cell);
                let name = state.split('[').next().unwrap();
                let block = editor.get_block_absolute(x, y, z);
                assert_eq!(
                    block.map(|b| format!("minecraft:{}", b.name())).as_deref(),
                    Some(name),
                    "{state} at {quarters} quarters"
                );
                placed += 1;
                let Some((_, drawn)) = state.trim_end_matches(']').split_once('[') else {
                    continue;
                };
                let Some(Value::Compound(props)) = editor.block_properties_absolute(x, y, z) else {
                    panic!("{state} lost its state");
                };
                for kv in turned(drawn, quarters).split(',') {
                    let (k, v) = kv.split_once('=').unwrap();
                    let got = props.get(k);
                    assert_eq!(got, Some(&Value::String(v.into())), "{state} {quarters}");
                }
            }
            // The pane joins the blocks beside it, the wall its neighbour, wherever they lie now.
            let sides = |cell: [i16; 3]| {
                let (x, y, z) = at(cell);
                let Some(Value::Compound(props)) = editor.block_properties_absolute(x, y, z) else {
                    panic!("no state at {cell:?}");
                };
                let joined = |side: &&str| matches!(props.get(*side), Some(Value::String(v)) if v != "false" && v != "none");
                let all = ["north", "east", "south", "west"];
                all.into_iter().filter(joined).collect::<Vec<&str>>()
            };
            let along = [["east", "west"], ["north", "south"]][usize::from(quarters % 2)];
            assert_eq!(sides([2, 0, 1]), along, "pane at {quarters}");
            let one = ["south", "west", "north", "east"][usize::from(quarters)];
            assert_eq!(sides([4, 1, 1]), [one], "wall at {quarters}");
            // Nothing else stands in the cells around.
            let mut found = 0;
            for x in x0 - 8..=x0 + 8 {
                for z in z0 - 8..=z0 + 8 {
                    for y in base..base + 3 {
                        found += usize::from(editor.get_block_absolute(x, y, z).is_some());
                    }
                }
            }
            assert_eq!(found, placed, "{quarters} quarters");
        }
    }

    /// A house of 24 by 14 blocks about its middle, its floor on the ground layer.
    fn house() -> Vec<u8> {
        let mut cells: Vec<([i16; 3], &str)> = Vec::new();
        for (x, z) in (0..24).flat_map(|x| (0..14).map(move |z| (x, z))) {
            cells.push(([x, 0, z], "minecraft:stone"));
            if x == 0 || z == 0 || x == 23 || z == 13 {
                cells.extend((1..4).map(|y| ([x, y, z], "minecraft:bricks")));
            }
        }
        crate::structures::schematic::test_schem([24, 4, 14], &cells)
    }

    #[test]
    fn a_turned_drawing_can_span_the_diagonal_of_its_source() {
        // A wide, low building fits on both original axes. After turning, the
        // two opposite corners alone span more than either source limit.
        let size = [512, 1, 512];
        let corners = [[0, 0, 0], [511, 0, 0], [0, 0, 511], [511, 0, 511]];
        let cells = corners.map(|pos| (pos, "minecraft:stone"));
        let free = FreeTurn {
            // With an off-centre origin the snapped shears can carry the last
            // block beyond the mathematical diagonal.
            degrees: 43.26,
            group: Arc::new(vec![GroupFile {
                schem: crate::structures::schematic::test_schem(size, &cells),
                sha256: "diagonal".to_string(),
                size: size.map(i32::from),
                origin: [256, 0, 0],
                at: (0.0, 0.0),
            }]),
            which: 0,
        };
        let (run, _) = RunDrawing::read_turned(free).unwrap();
        assert!(run.size[0] > MAX_DRAWING_SIZE[0]);
        assert!(run.size[2] > MAX_DRAWING_SIZE[2]);
        assert_eq!(run.footing.len(), 4);
    }

    #[test]
    fn a_run_turns_each_of_many_drawings_once() {
        let schem = house();
        let free = |degrees: i32| FreeTurn {
            degrees: f64::from(degrees) + 0.5,
            group: Arc::new(vec![GroupFile {
                schem: schem.clone(),
                sha256: "many".to_string(),
                size: [24, 4, 14],
                origin: [0; 3],
                at: (0.0, 0.0),
            }]),
            which: 0,
        };
        // Another test's run may end in between and take them along.
        let kept = (0..20).any(|_| {
            let first: Vec<_> = (1..=12).map(|d| free(d).turned().unwrap()).collect();
            let again = (1..=12).map(|d| free(d).turned().unwrap());
            first.iter().zip(again).all(|(a, b)| Arc::ptr_eq(a, &b))
        });
        assert!(kept);
    }

    #[test]
    fn a_drawing_that_turns_freely_lands_on_its_turned_outline() {
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let schem = house();
        let d = Drawing {
            origin: [4, 0, 3],
            turns_freely: true,
            ..drawing_of(&schem, [24, 4, 14], 0.0, "free")
        };
        let flat = |_: i32, _: i32| 0;
        for rotation in [-33.0f64, -3.1, 3.1, 20.0, 45.0, 70.0] {
            let args = world_turned(CHELSEA_BBOX, rotation);
            let (ax, az) = world_anchor(d.lat, d.lon, llbbox, &args).unwrap();
            let (sin, cos) = rotation.to_radians().sin_cos();
            // The outline is turned as the map is, by the world's own rotator.
            let still = world_turned(CHELSEA_BBOX, 0.0);
            let (sx, sz) = world_anchor(d.lat, d.lon, llbbox, &still).unwrap();
            let (_, mut area) = unturned(d.lat, d.lon, llbbox, &still).unwrap();
            let way = crate::element_processing::building_test_support::rect_way;
            let tags = [("building", "yes")];
            let house = way(7, sx - 4, sz - 3, sx + 19, sz + 10, &tags);
            let mut building = [ProcessedElement::Way(house)];
            let mut land = crate::ground::Ground::new_flat(0);
            let rotate = crate::map_transformation::rotate::rotate_world_onto;
            rotate(rotation, &mut building, &mut area, &mut land, None).unwrap();
            let judge = |d: &Drawing, ground: &dyn Fn(i32, i32) -> i32| {
                LandmarkPrescan::default().judge_drawing(d, &building, llbbox, &args, Some(ground))
            };
            let bound = Drawing {
                turns_freely: false,
                ..d
            };
            assert_eq!(
                judge(&bound, &flat).err().as_deref(),
                Some("it is drawn for another turn of the world")
            );
            let ready = judge(&d, &flat).unwrap();
            let mut landmarks = LandmarkPrescan::default();
            landmarks.add_drawing(ready);
            // Every column of it lies within three blocks of the turned house, the mask one wider.
            let masks = landmarks.drawn_masks(&args);
            let (mut on, mut off) = (0, 0);
            for (x, z) in (-40..=40).flat_map(|a| (-40..=40).map(move |b| (ax + a, az + b))) {
                if !masks[0].contains(x, z) {
                    continue;
                }
                let (a, b) = (f64::from(x - ax), f64::from(z - az));
                let (mx, mz) = (a * cos + b * sin + 4.0, b * cos - a * sin + 3.0);
                let near = (-4.0..=27.0).contains(&mx) && (-4.0..=17.0).contains(&mz);
                (on, off) = (on + i32::from(near), off + i32::from(!near));
            }
            assert!(on >= 26 * 16 && off == 0, "{rotation}: {on} on, {off} off");
            // Its ground is judged where it stands now, by the same rules.
            let slope =
                |x: i32, z: i32| ((f64::from(x - ax) * cos + f64::from(z - az) * sin) / 3.0) as i32;
            assert_eq!(
                judge(&d, &slope).err().as_deref(),
                Some("the ground under it is too uneven"),
                "{rotation}"
            );
            let level = Drawing {
                levelled: true,
                ..d
            };
            assert!(judge(&level, &slope).is_ok(), "{rotation}");
        }
    }

    // Within the tolerance a drawing that turns freely goes in as one that does not.
    #[test]
    fn a_drawing_that_turns_freely_is_not_moved_near_a_quarter_turn() {
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        for off in [-3.0, 0.0, 2.9, 90.0, 181.5] {
            let args = world_turned(CHELSEA_BBOX, -29.0 + off);
            let laid = |turns_freely: bool| {
                let d = Drawing {
                    turns_freely,
                    ..drawing_of(&schem, size, -29.0, "near")
                };
                let ready = judged(&d, &args, llbbox).unwrap();
                assert!(ready.run.free.is_none(), "{off}");
                (
                    ready.key(),
                    ready.file_key(),
                    ready.run.footing,
                    ready.run.columns,
                )
            };
            assert_eq!(laid(true), laid(false), "{off}");
        }
    }

    #[test]
    fn a_drawing_is_left_out_for_what_it_names_its_size_its_turn_and_its_ground() {
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let landmarks = LandmarkPrescan::default();
        let judge = |d: &Drawing, args: &Args, ground: &dyn Fn(i32, i32) -> i32| {
            let building = [building_under(d, args, llbbox)];
            let ready = landmarks.judge_drawing(d, &building, llbbox, args, Some(ground));
            ready.map(|_| ()).unwrap_err()
        };
        let flat = |_: i32, _: i32| 0;
        // A block this build does not place: none of the drawing goes in.
        for (i, (refused, said)) in [
            (
                "minecraft:repeating_command_block[facing=up]",
                "command_block",
            ),
            ("minecraft:lava", "lava"),
            ("minecraft:water[level=3]", "water"),
            ("minecraft:oak_wall_sign[facing=north]", "oak_wall_sign"),
            ("minecraft:crafter[orientation=north_up]", "crafter"),
            ("minecraft:block_of_tomorrow", "block_of_tomorrow"),
            ("othermod:cogwheel", "no form"),
            ("minecraft:Stone", "no form"),
            ("minecraft:stone[facing=north", "no form"),
        ]
        .into_iter()
        .enumerate()
        {
            let cells = [([0i16, 0, 0], "minecraft:stone"), ([1, 0, 0], refused)];
            let schem = crate::structures::schematic::test_schem([2, 1, 1], &cells);
            let name = format!("refused {i}");
            let why = judge(&drawing_of(&schem, [2, 1, 1], -29.0, &name), &args, &flat);
            assert!(why.contains(said), "{refused}: {why}");
        }
        let why = judge(&drawing_of(&schem, [5, 2, 4], -29.0, "sized"), &args, &flat);
        assert_eq!(why, "it is not of its listed size");
        let why = judge(
            &drawing_of(b"no schem", size, -29.0, "broken"),
            &args,
            &flat,
        );
        assert!(why.starts_with("schem:"), "{why}");
        // More than its size lets it unpack to.
        let bomb = crate::structures::schematic::test_schem([200, 200, 200], &[]);
        let why = judge(&drawing_of(&bomb, [2, 2, 2], -29.0, "bomb"), &args, &flat);
        assert!(why.contains("unpacks"), "{why}");
        let d = drawing_of(&schem, size, -29.0, "turnable");
        let off = world_turned(CHELSEA_BBOX, 1.0);
        assert_eq!(
            judge(&d, &off, &flat),
            "it is drawn for another turn of the world"
        );
        let mut scaled = world_turned(CHELSEA_BBOX, -29.0);
        scaled.scale = 2.0;
        assert!(judged(&d, &scaled, llbbox).is_ok());
        // A step under it is taken, a slope of more blocks is not.
        let x0 = world_anchor(d.lat, d.lon, llbbox, &args).unwrap().0;
        let step = move |x: i32, _: i32| if x > x0 + 2 { 2 } else { 0 };
        let building = [building_under(&d, &args, llbbox)];
        assert!(landmarks
            .judge_drawing(&d, &building, llbbox, &args, Some(&step))
            .is_ok());
        let slope = move |x: i32, _: i32| 2 * (x - x0);
        assert_eq!(
            judge(&d, &args, &slope),
            "the ground under it is too uneven"
        );
        // Where another piece of the job judged the ground, it is not judged again.
        assert!(landmarks
            .judge_drawing(&d, &building, llbbox, &args, None)
            .is_ok());
        // One that stands level takes a slope and stands on its upper side; a cliff it does not.
        let level = Drawing {
            levelled: true,
            name: "levelled",
            ..d
        };
        let judged = |d: &Drawing, ground: Option<&dyn Fn(i32, i32) -> i32>| {
            let ready = landmarks.judge_drawing(d, &building, llbbox, &args, ground);
            ready.map(|r| r.base_on(&slope, &args))
        };
        let (stood, plain) = (judged(&level, Some(&slope)), judged(&d, None));
        assert!(stood.clone().unwrap() > plain.unwrap(), "{stood:?}");
        assert_eq!(
            (
                base_of((0..20).collect(), 0, true),
                base_of((0..20).collect(), 0, false)
            ),
            (18, 11)
        );
        let ready = landmarks.judge_drawing(&level, &building, llbbox, &args, Some(&slope));
        let placed = Kept::default().keep(ready.unwrap());
        let stands_level = matches!(
            placed.landmark.model,
            Source::Drawing { levelled: true, .. }
        );
        assert!(stands_level);
        let cliff = move |x: i32, _: i32| 20 * (x - x0);
        assert_eq!(
            judge(&level, &args, &cliff),
            "the ground under it is too uneven"
        );
        // Larger than a building, or more than a cellar's depth under the ground.
        for (size, origin) in [
            ([513, 2, 3], [0, 0, 0]),
            ([5, 2094, 3], [0, 0, 0]),
            ([5, 12, 3], [0, 9, 0]),
        ] {
            let big = Drawing { size, origin, ..d };
            assert!(judge(&big, &args, &flat).contains("not a building's"));
        }
    }

    // A file declared small or large unpacks to 32 MiB at most.
    #[test]
    fn a_drawings_file_unpacks_to_a_fixed_bound_whatever_its_size() {
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        use std::io::Write;
        let size = [256, 384, 256];
        let schematic = HashMap::from([
            ("Width".to_string(), Value::Short(256)),
            ("Height".to_string(), Value::Short(384)),
            ("Length".to_string(), Value::Short(256)),
            ("Palette".to_string(), Value::Compound(HashMap::new())),
            (
                "BlockData".to_string(),
                Value::ByteArray(fastnbt::ByteArray::new(vec![0; 34_000_000])),
            ),
        ]);
        let nbt = fastnbt::to_bytes(&Value::Compound(schematic)).unwrap();
        let mut full = Vec::new();
        let mut gz = flate2::write::GzEncoder::new(&mut full, flate2::Compression::fast());
        gz.write_all(&nbt).unwrap();
        gz.finish().unwrap();
        let d = drawing_of(&full, size, -29.0, "full");
        assert!(judged(&d, &args, llbbox).err().unwrap().contains("unpacks"));
    }

    // A drawing must cover its building's middle and half the building's box.
    #[test]
    fn a_drawing_off_its_building_is_left_and_the_building_stands() {
        use crate::element_processing::building_test_support::rect_way;
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, size, -29.0, "anchored");
        let (x, z) = world_anchor(d.lat, d.lon, llbbox, &args).unwrap();
        let flat = |_: i32, _: i32| 0;
        let landmarks = LandmarkPrescan::default();
        let judge = |x0, z0, x1, z1| {
            let building = [ProcessedElement::Way(rect_way(7, x0, z0, x1, z1, &[]))];
            landmarks.judge_drawing(&d, &building, llbbox, &args, Some(&flat))
        };
        // The drawing spans x..x+4 and z..z+2.
        assert!(judge(x, z, x + 4, z + 2).is_ok());
        assert!(
            judge(x, z, x + 5, z + 2).is_ok(),
            "the building a little larger"
        );
        for (x0, z0, x1, z1) in [
            (x + 40, z, x + 44, z + 2),
            (x + 3, z, x + 9, z + 2),
            (x - 6, z - 6, x + 10, z + 8),
        ] {
            let why = judge(x0, z0, x1, z1).err().unwrap();
            assert_eq!(
                why, "it does not lie on the building it replaces",
                "{x0} {z0}"
            );
        }
        let elsewhere = [ProcessedElement::Way(rect_way(8, x, z, x + 4, z + 2, &[]))];
        let why = landmarks.judge_drawing(&d, &elsewhere, llbbox, &args, Some(&flat));
        assert!(why.is_err(), "its own building is not in the world");
    }

    /// A drawing of `size` with a floor under `floor` cells (x, z) and one block at each of `posts`.
    fn floor_and_posts(size: [i16; 3], floor: (i16, i16), posts: &[(i16, i16)]) -> Vec<u8> {
        let mut cells: Vec<([i16; 3], &str)> = Vec::new();
        for x in 0..floor.0 {
            for z in 0..floor.1 {
                cells.push(([x, 0, z], "minecraft:stone"));
            }
        }
        cells.extend(posts.iter().map(|&(x, z)| ([x, 0, z], "minecraft:stone")));
        crate::structures::schematic::test_schem(size, &cells)
    }

    // A drawing far larger than its building, or with blocks far from it, would bury the neighbours.
    #[test]
    fn a_drawing_keeps_its_blocks_near_its_building() {
        use crate::element_processing::building_test_support::rect_way;
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let flat = |_: i32, _: i32| 0;
        let (x, z) = world_anchor(40.7443, -73.9968, llbbox, &args).unwrap();
        // A kiosk of 10 by 10 blocks at the anchor.
        let kiosk = [ProcessedElement::Way(rect_way(7, x, z, x + 9, z + 9, &[]))];
        let judge = |schem: &[u8], size: [i16; 3]| {
            let d = drawing_of(schem, size.map(i32::from), -29.0, "kiosk");
            let landmarks = LandmarkPrescan::default();
            landmarks.judge_drawing(&d, &kiosk, llbbox, &args, Some(&flat))
        };
        let solid = floor_and_posts([60, 1, 60], (60, 60), &[]);
        assert!(
            judge(&solid, [60, 1, 60]).is_err(),
            "solid, six times as wide"
        );
        let eaves = floor_and_posts([14, 1, 14], (14, 14), &[]);
        assert!(
            judge(&eaves, [14, 1, 14]).is_ok(),
            "four blocks of eaves on two sides"
        );
        let far = floor_and_posts([10, 1, 40], (10, 10), &[(5, 33)]);
        assert!(judge(&far, [10, 1, 40]).is_ok(), "one block 24 out");
        let farther = floor_and_posts([10, 1, 40], (10, 10), &[(5, 34)]);
        assert!(judge(&farther, [10, 1, 40]).is_err(), "one block 25 out");
        let posts: Vec<(i16, i16)> = (0..10).flat_map(|x| [(x, 16), (x, 17)]).collect();
        let near = floor_and_posts([10, 1, 18], (10, 10), &posts[..11]);
        assert!(
            judge(&near, [10, 1, 18]).is_ok(),
            "a tenth of its columns 7 out"
        );
        let many = floor_and_posts([10, 1, 18], (10, 10), &posts);
        assert!(
            judge(&many, [10, 1, 18]).is_err(),
            "a sixth of its columns 7 out"
        );
    }

    // The expectation turns each cell by its own sine and cosine, apart from `Laid`.
    #[test]
    fn a_drawing_lies_on_its_building_at_every_quarter_turn() {
        use crate::element_processing::building_test_support::rect_way;
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let schem = floor_and_posts([12, 1, 5], (12, 5), &[]);
        let flat = |_: i32, _: i32| 0;
        for quarters in 0..4 {
            let args = world_turned(CHELSEA_BBOX, -29.0 + 90.0 * f64::from(quarters));
            let d = Drawing {
                origin: [3, 0, 1],
                ..drawing_of(&schem, [12, 1, 5], -29.0, "quartered")
            };
            let (ax, az) = world_anchor(d.lat, d.lon, llbbox, &args).unwrap();
            let (sin, cos) = f64::from(90 * quarters).to_radians().sin_cos();
            let turned = |x: i32, z: i32| {
                let (dx, dz) = (f64::from(x - 3), f64::from(z - 1));
                let wx = ax + (dx * cos - dz * sin).round() as i32;
                (wx, az + (dx * sin + dz * cos).round() as i32)
            };
            let (a, b) = (turned(0, 0), turned(11, 4));
            let (x0, x1, z0, z1) = (a.0.min(b.0), a.0.max(b.0), a.1.min(b.1), a.1.max(b.1));
            let landmarks = LandmarkPrescan::default();
            let judge = |dx: i32, dz: i32| {
                let way = rect_way(7, x0 + dx, z0 + dz, x1 + dx, z1 + dz, &[]);
                let building = [ProcessedElement::Way(way)];
                landmarks.judge_drawing(&d, &building, llbbox, &args, Some(&flat))
            };
            assert!(judge(0, 0).is_ok(), "{quarters} quarters");
            let (w, l) = (x1 - x0 + 1, z1 - z0 + 1);
            assert!(
                judge(w, 0).is_err() && judge(0, l).is_err(),
                "{quarters} quarters"
            );
            assert!(
                judge(-w, 0).is_err() && judge(0, -l).is_err(),
                "{quarters} quarters"
            );
        }
    }

    // What a drawing clears is its own drawn columns: a hole in it keeps what stands there.
    #[test]
    fn a_drawing_clears_only_the_columns_it_draws() {
        use crate::block_definitions::BRICK;
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, size, -29.0, "holed");
        let mut landmarks = LandmarkPrescan::default();
        landmarks.add_drawing(judged(&d, &args, llbbox).unwrap());
        let placement = &landmarks.placements[0];
        let (x0, z0) = (placement.world_x, placement.world_z);
        let bbox = XZBBox::rect_from_min_max(x0 - 9, z0 - 9, x0 + 9, z0 + 9).unwrap();
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
        let base = editor.get_ground_level(x0, z0) + 1;
        // (2, 2) is empty in the drawing, (2, 1) holds a pane on the ground layer only.
        for (x, z) in [(2, 2), (2, 1)] {
            editor.set_block_absolute(BRICK, x0 + x, base + 1, z0 + z, None, None);
        }
        place_one(&mut editor, &args, placement);
        let at = |x: i32, z: i32| editor.get_block_absolute(x0 + x, base + 1, z0 + z);
        assert_eq!((at(2, 2), at(2, 1)), (Some(BRICK), None));
    }

    // The wall a neighbour shares with a replaced building stands on where the drawing is low.
    #[test]
    fn a_neighbour_keeps_its_wall_in_the_columns_a_drawing_shares_with_it() {
        use crate::block_definitions::{BRICK, OAK_PLANKS};
        use crate::element_processing::building_test_support::rect_way;
        let mut cells: Vec<([i16; 3], &str)> = (0..36)
            .map(|i| ([i % 6, 0, i / 6], "minecraft:stone"))
            .collect();
        cells.push(([0, 3, 0], "minecraft:stone"));
        cells.push(([5, 1, 2], "minecraft:oak_planks"));
        let schem = crate::structures::schematic::test_schem([6, 4, 6], &cells);
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, [6, 4, 6], -29.0, "beside");
        let mut landmarks = LandmarkPrescan::default();
        landmarks.add_drawing(judged(&d, &args, llbbox).unwrap());
        let (x0, z0) = (
            landmarks.placements[0].world_x,
            landmarks.placements[0].world_z,
        );
        let way = |id, xs: (i32, i32), zs: (i32, i32), kind: &str| {
            let (xs, zs) = ((x0 + xs.0, x0 + xs.1), (z0 + zs.0, z0 + zs.1));
            ProcessedElement::Way(rect_way(id, xs.0, zs.0, xs.1, zs.1, &[(kind, "yes")]))
        };
        let elements = [
            way(8, (5, 12), (0, 5), "building"),
            way(9, (0, 5), (5, 12), "building:part"),
            // Drawn over whole, it is no neighbour.
            way(10, (1, 4), (1, 4), "building"),
        ];
        let bbox = XZBBox::rect_from_min_max(x0 - 9, z0 - 9, x0 + 20, z0 + 20).unwrap();
        let after = |standing: &dyn Fn(&(&'static str, u64)) -> bool| {
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
            let base = editor.get_ground_level(x0, z0) + 1;
            let walls = [(5, 2), (2, 5), (1, 2)];
            for (x, z) in walls {
                for y in 0..4 {
                    editor.set_block_absolute(BRICK, x0 + x, base + y, z0 + z, None, None);
                }
            }
            let kept = landmarks.neighbours_kept(&elements, &args, standing);
            landmarks.place(&mut editor, &args, &[0], &kept);
            walls.map(|(x, z)| {
                let at = |y| editor.get_block_absolute(x0 + x, base + y, z0 + z);
                [at(0), at(1), at(2), at(3)]
            })
        };
        let (brick, stone, planks) = (Some(BRICK), Some(STONE), Some(OAK_PLANKS));
        let cut = [stone, None, None, None];
        assert_eq!(
            after(&|_| true),
            [
                [stone, planks, brick, brick],
                [stone, brick, brick, brick],
                cut
            ]
        );
        // One that is replaced as well, or that another model stands for, has no wall to keep.
        assert_eq!(after(&|_| false), [[stone, planks, None, None], cut, cut]);
    }

    /// What stands at `look` once a drawing is placed beside a house, BRICK standing at `built`.
    fn beside_a_neighbour(
        name: &str,
        cells: &[([i16; 3], &str)],
        size: [i16; 3],
        neighbour: [i32; 4],
        built: &[[i32; 3]],
        look: &[[i32; 3]],
    ) -> Vec<Option<Block>> {
        use crate::block_definitions::BRICK;
        use crate::element_processing::building_test_support::rect_way;
        let schem = crate::structures::schematic::test_schem(size, cells);
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, size.map(i32::from), -29.0, name);
        let mut landmarks = LandmarkPrescan::default();
        landmarks.add_drawing(judged(&d, &args, llbbox).unwrap());
        let p = &landmarks.placements[0];
        let (x0, z0) = (p.world_x, p.world_z);
        let [ax, az, bx, bz] = neighbour;
        let house = rect_way(
            8,
            x0 + ax,
            z0 + az,
            x0 + bx,
            z0 + bz,
            &[("building", "yes")],
        );
        let elements = [ProcessedElement::Way(house)];
        let bbox = XZBBox::rect_from_min_max(x0 - 19, z0 - 19, x0 + 30, z0 + 30).unwrap();
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
        let base = editor.get_ground_level(x0, z0) + 1;
        for &[x, y, z] in built {
            editor.set_block_absolute(BRICK, x0 + x, base + y, z0 + z, None, None);
        }
        let kept = landmarks.neighbours_kept(&elements, &args, |_| true);
        landmarks.place(&mut editor, &args, &[0], &kept);
        let at = |&[x, y, z]: &[i32; 3]| editor.get_block_absolute(x0 + x, base + y, z0 + z);
        look.iter().map(at).collect()
    }

    // A neighbour the drawing reaches into keeps its wall while that closes a room, and no floor.
    #[test]
    fn a_neighbour_drawn_into_keeps_a_wall_beside_its_room_and_no_floor() {
        let mut cells: Vec<([i16; 3], &str)> = (0..36)
            .map(|i| ([i % 6, 0, i / 6], "minecraft:stone"))
            .collect();
        cells.push(([0, 3, 0], "minecraft:stone"));
        let row: Vec<[i32; 3]> = (2..=7).map(|x| [x, 2, 2]).collect();
        let left = |wall: i32| -> Vec<i32> {
            let name = format!("into {wall}");
            let at = beside_a_neighbour(&name, &cells, [6, 4, 6], [wall, 0, 12, 5], &row, &row);
            (2..=7).filter(|x| at[*x as usize - 2].is_some()).collect()
        };
        assert_eq!(left(5), [5, 6, 7]);
        assert_eq!(left(4), [4, 5, 6, 7]);
        assert_eq!(left(3), [6, 7]);
    }

    // A tower drawn in the corner of a neighbour's outline, its door behind that outline's wall.
    #[test]
    fn a_neighbours_wall_far_from_its_rooms_does_not_cross_a_drawing() {
        let mut cells: Vec<([i16; 3], &str)> = (0..72)
            .map(|i| ([i % 8, 0, i / 8], "minecraft:stone"))
            .collect();
        for x in 0..8 {
            cells.extend((1..4).map(|y| ([x, y, 3], "minecraft:stone")));
        }
        cells.retain(|(at, _)| !matches!(at, [3, 1 | 2, 3]));
        cells.push(([3, 1, 3], "minecraft:oak_door[facing=north,half=lower]"));
        cells.push(([3, 2, 3], "minecraft:oak_door[facing=north,half=upper]"));
        let wall: Vec<[i32; 3]> = (-9..=16)
            .flat_map(|x| (1..4).map(move |y| [x, y, 2]))
            .collect();
        let look = [[3, 1, 3], [3, 1, 2], [3, 2, 2], [4, 1, 2], [-1, 1, 2]];
        let at = beside_a_neighbour("door", &cells, [8, 4, 9], [-9, 2, 16, 16], &wall, &look);
        assert!(at[0].is_some_and(|b| b.name().ends_with("_door")));
        assert_eq!(at[1..4], [None; 3], "the way out of the door");
        assert!(at[4].is_some(), "beside the drawing the wall stands");
    }

    // A porch two deep in a neighbour's edge: its wall would close a room there, and the door.
    #[test]
    fn a_neighbours_wall_gives_way_in_a_porch_as_high_as_the_door_needs() {
        let porch = |x: i16, z: i16| x == 3 && z < 2;
        let door = |x: i16, y: i16, z: i16| (x, z) == (3, 2) && (y == 1 || y == 2);
        let mut cells: Vec<([i16; 3], &str)> = Vec::new();
        for (x, z) in (0..8).flat_map(|x| (0..9).map(move |z| (x, z))) {
            cells.push(([x, 0, z], "minecraft:stone"));
            for y in (1..6).filter(|&y| z < 3 && !porch(x, z) && !door(x, y, z)) {
                cells.push(([x, y, z], "minecraft:stone"));
            }
        }
        cells.push(([3, 1, 2], "minecraft:oak_door[facing=north,half=lower]"));
        cells.push(([3, 2, 2], "minecraft:oak_door[facing=north,half=upper]"));
        let wall: Vec<[i32; 3]> = (-1..=1)
            .flat_map(|z| (1..6).map(move |y| [3, y, z]))
            .collect();
        let at = beside_a_neighbour("porch", &cells, [8, 6, 9], [3, -9, 16, 1], &wall, &wall);
        let stands: Vec<bool> = at.iter().map(Option::is_some).collect();
        let (whole, open) = ([true; 5], [false, false, false, true, true]);
        assert_eq!(stands, [whole, open, open].concat());
    }

    // A neighbour's wall along a passage five columns long, to a door at its end.
    #[test]
    fn a_neighbours_wall_gives_way_three_columns_before_a_door_and_not_down_a_drop() {
        let wall: Vec<[i32; 3]> = (0..5)
            .flat_map(|z| (1..9).map(move |y| [3, y, z]))
            .collect();
        // The rows left standing in each column of the passage, from the far end to the door.
        let stands = |name: &str, door: i16, mat: bool| -> Vec<Vec<i32>> {
            let mut cells: Vec<([i16; 3], &str)> = Vec::new();
            for (x, z) in (0..12).flat_map(|x| (0..12).map(move |z| (x, z))) {
                if x > 3 && z < 5 {
                    continue;
                }
                cells.push(([x, 0, z], "minecraft:stone"));
                let open = |y: i16| x == 3 && (z < 5 || z == 5 && (door..door + 2).contains(&y));
                let built = (1..9).filter(|&y| z < 6 && !open(y));
                cells.extend(built.map(|y| ([x, y, z], "minecraft:stone")));
            }
            if mat {
                cells.push(([3, door, 4], "minecraft:white_carpet"));
            }
            let halves = ["lower", "upper"].map(|h| format!("minecraft:oak_door[half={h}]"));
            for (y, half) in (door..).zip(&halves) {
                cells.push(([3, y, 5], half));
            }
            let at = beside_a_neighbour(name, &cells, [12, 9, 12], [3, -9, 16, 4], &wall, &wall);
            let row = |(y, b): (i32, &Option<Block>)| b.map(|_| y);
            at.chunks(8)
                .map(|column| (1..).zip(column).filter_map(row).collect())
                .collect()
        };
        let whole: Vec<i32> = (1..9).collect();
        let from = |row: i32| (row..9).collect::<Vec<i32>>();
        for (name, door, over) in [("level", 1, 4), ("two steps down", 3, 6)] {
            let way = from(over);
            let want = [&whole, &whole, &way, &way, &way].map(Vec::clone);
            assert_eq!(stands(name, door, false), want, "{name}");
        }
        // The mat itself stays, and the way goes on past it.
        let (way, mat) = (from(4), [vec![1], from(4)].concat());
        let want = [&whole, &whole, &way, &way, &mat].map(Vec::clone);
        assert_eq!(stands("a mat", 1, true), want);
        assert_eq!(stands("over a court", 4, false), vec![whole; 5]);
    }

    #[test]
    fn a_neighbours_wall_leaves_a_door_free_at_every_scale() {
        use crate::block_definitions::{BRICK, WHITE_CARPET};
        use crate::element_processing::building_test_support::rect_way;
        // A passage five metres long between a wall and a neighbour's, to a door at its end.
        let mut cells: Vec<([i16; 3], &str)> = Vec::new();
        for (x, z) in (0..12).flat_map(|x| (0..12).map(move |z| (x, z))) {
            if x > 3 && z < 5 {
                continue;
            }
            cells.push(([x, 0, z], "minecraft:stone"));
            let open = |y: i16| x == 3 && (z < 5 || z == 5 && y < 3);
            let built = (1..9).filter(|&y| z < 6 && !open(y));
            cells.extend(built.map(|y| ([x, y, z], "minecraft:stone")));
        }
        cells.push(([3, 1, 5], "minecraft:oak_door[facing=north,half=lower]"));
        cells.push(([3, 2, 5], "minecraft:oak_door[facing=north,half=upper]"));
        let bare = crate::structures::schematic::test_schem([12, 9, 12], &cells);
        cells.push(([3, 1, 4], "minecraft:white_carpet"));
        let matted = crate::structures::schematic::test_schem([12, 9, 12], &cells);
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        for (scale, mat) in [0.5, 1.0, 2.0].map(|s| [(s, false), (s, true)]).concat() {
            let mut args = world_turned(CHELSEA_BBOX, -29.0);
            args.scale = scale;
            let name = format!("door at {scale}, mat {mat}");
            let schem = if mat { &matted } else { &bare };
            let d = drawing_of(schem, [12, 9, 12], -29.0, &name);
            let mut landmarks = LandmarkPrescan::default();
            landmarks.add_drawing(judged(&d, &args, llbbox).unwrap());
            let p = &landmarks.placements[0];
            let (x0, z0) = (p.world_x, p.world_z);
            let blocks = |metres: i32| (f64::from(metres) * scale).round() as i32;
            let (wall, far, near) = (x0 + blocks(3), z0 + blocks(-9), z0 + blocks(4));
            let house = rect_way(8, wall, far, x0 + blocks(16), near, &[("building", "yes")]);
            let elements = [ProcessedElement::Way(house)];
            let bbox = XZBBox::rect_from_min_max(x0 - 60, z0 - 60, x0 + 60, z0 + 60).unwrap();
            let mut editor =
                WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
            let base = editor.get_ground_level(x0, z0) + 1;
            for (y, z) in (base..base + 16).flat_map(|y| (far..=near).map(move |z| (y, z))) {
                editor.set_block_absolute(BRICK, wall, y, z, None, None);
            }
            let kept = landmarks.neighbours_kept(&elements, &args, |_| true);
            landmarks.place(&mut editor, &args, &[0], &kept);
            let at = |y: i32, z: i32| editor.get_block_absolute(wall, y, z);
            let is_door = |b: Option<Block>| b.is_some_and(|b| b.name().ends_with("_door"));
            let mut cells = (z0..z0 + 30).flat_map(|z| (base..base + 16).map(move |y| (y, z)));
            let (foot, z) = cells.find(|&(y, z)| is_door(at(y, z))).unwrap();
            assert_eq!(foot, base + blocks(1).max(1), "at {scale}");
            // Two rows to stand in over the floor or the mat, and three over the door's own.
            let mut rows = foot..base + 16;
            let floor = rows.find(|&y| at(y, z - 1) != Some(WHITE_CARPET)).unwrap();
            assert_eq!(floor > foot, mat, "{name}");
            let over = (foot + 3).max(floor + 2);
            assert!((floor..over).all(|y| at(y, z - 1).is_none()), "{name}");
            assert_eq!(at(over, z - 1), Some(BRICK), "{name}");
        }
    }

    // One slope rounds to two blocks in one terrain and to three in the next.
    #[test]
    fn a_drawing_is_not_left_out_for_how_its_ground_rounds() {
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, size, -29.0, "rounded");
        let building = [building_under(&d, &args, llbbox)];
        let x0 = world_anchor(d.lat, d.lon, llbbox, &args).unwrap().0;
        // Its footing less a tenth at either end spans three columns.
        let on_slope = |rise: f64, phase: f64| {
            let ground = |x: i32, _: i32| (f64::from(x - x0) / 3.0 * rise + phase).round() as i32;
            let judged = LandmarkPrescan::default().judge_drawing(
                &d,
                &building,
                llbbox,
                &args,
                Some(&ground),
            );
            (ground(x0 + 3, 0) - ground(x0, 0), judged.is_ok())
        };
        assert_eq!(on_slope(2.4, 0.0), (2, true));
        assert_eq!(on_slope(2.4, 0.3), (3, true));
        assert_eq!(on_slope(4.0, 0.0), (4, false));
    }

    // Two metres are as many more blocks as the world is larger.
    #[test]
    fn the_slope_a_drawing_takes_follows_the_scale_of_the_world() {
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let mut args = world_turned(CHELSEA_BBOX, -29.0);
        let limits = [(0.5, 2), (0.75, 2), (1.0, 3), (1.05, 3), (2.0, 5), (4.0, 9)];
        for (scale, most) in limits {
            args.scale = scale;
            let name = format!("sloped at {scale}");
            let d = drawing_of(&schem, size, -29.0, &name);
            let building = [building_under(&d, &args, llbbox)];
            let x0 = world_anchor(d.lat, d.lon, llbbox, &args).unwrap().0;
            let placed = |step: i32| {
                let ground = |x: i32, _: i32| if x > x0 { step } else { 0 };
                let scan = LandmarkPrescan::default();
                let judged = scan.judge_drawing(&d, &building, llbbox, &args, Some(&ground));
                judged.map(|_| ()).map_err(|why| why.contains("uneven"))
            };
            assert_eq!(placed(most - 1), Ok(()), "at {scale}");
            assert_eq!(placed(most), Ok(()), "at {scale}");
            assert_eq!(placed(most + 1), Err(true), "at {scale}");
        }
    }

    // Only placed drawings are kept, each file once, within a bound.
    #[test]
    fn placed_drawings_are_kept_by_their_checksum_and_within_a_bound() {
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let kept_file = |sum: &str| {
            let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
            kept.files
                .iter()
                .any(|(k, _)| k.starts_with(&format!("{sum} ")))
        };
        let judged_only = drawing_of(&schem, size, -29.0, "judged only");
        assert!(judged(&judged_only, &args, llbbox).is_ok());
        assert!(!kept_file("judged only"));
        let mut kept = Kept::default();
        let one = drawing_of(&schem, size, -29.0, "one file");
        let other_entry = Drawing {
            name: "another entry",
            ..drawing_of(&schem, size, -29.0, "one file")
        };
        for d in [&one, &other_entry, &one] {
            let ready = judged(d, &args, llbbox).unwrap();
            assert!(kept.has_room(&ready, MAX_KEPT));
            kept.keep(ready);
        }
        assert_eq!((kept.files.len(), kept.landmarks.len()), (1, 2));
        let third = drawing_of(&schem, size, -29.0, "third file");
        let ready = judged(&third, &args, llbbox).unwrap();
        assert!(!kept.has_room(&ready, kept.bytes + 100));
        assert!(kept.has_room(&ready, kept.bytes + ready.run.bytes() + 4096));
        let mut landmarks = LandmarkPrescan::default();
        landmarks.add_drawing(ready);
        assert!(kept_file("third file"));
    }

    // One file listed at two origins stands on two footings: what hangs on the origin is kept by it.
    #[test]
    fn a_file_kept_for_one_origin_is_not_reused_for_another() {
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let cells = [
            ([0i16, 0, 0], "minecraft:stone"),
            ([1, 1, 0], "minecraft:stone"),
        ];
        let schem = crate::structures::schematic::test_schem([2, 2, 1], &cells);
        let low = drawing_of(&schem, [2, 2, 1], -29.0, "two origins");
        let high = Drawing {
            origin: [0, 1, 0],
            name: "the other entry",
            ..low
        };
        let mut kept = Kept::default();
        for d in [&low, &high] {
            kept.keep(judged(d, &args, llbbox).unwrap());
        }
        let footing = |i: usize| match kept.landmarks[i].1.model {
            Source::Drawing { run, .. } => run.footing.len(),
            _ => 0,
        };
        assert_eq!((kept.files.len(), footing(0), footing(1)), (2, 1, 2));
    }

    // A wide floor is sampled across its depth, not along one edge.
    #[test]
    fn a_wide_footing_is_sampled_all_over() {
        let cells: Vec<([i16; 3], &str)> = (0..500)
            .flat_map(|x| (0..100).map(move |z| ([x, 0, z], "minecraft:stone")))
            .collect();
        let schem = crate::structures::schematic::test_schem([500, 1, 100], &cells);
        let run = RunDrawing::read(&schem, [500, 1, 100], 0).unwrap();
        let rows: HashSet<i16> = run.footing.iter().map(|&(_, z)| z).collect();
        let lines: HashSet<i16> = run.footing.iter().map(|&(x, _)| x).collect();
        assert_eq!(run.footing.len(), FOOTING_SAMPLES);
        assert!(
            rows.len() > 80 && lines.len() > 250,
            "{} {}",
            rows.len(),
            lines.len()
        );
    }

    // A refused drawing leaves no block name behind: names are taken only for one placed.
    #[test]
    fn a_refused_drawing_names_no_block() {
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let mut bedrock = world_turned(CHELSEA_BBOX, -29.0);
        bedrock.bedrock = true;
        let cells = [
            ([0i16, 0, 0], "minecraft:stone"),
            ([1, 0, 0], "minecraft:chorus_plant"),
        ];
        let schem = crate::structures::schematic::test_schem([2, 1, 1], &cells);
        let d = drawing_of(&schem, [2, 1, 1], -29.0, "chorus_plant");
        assert_eq!(
            judged(&d, &bedrock, llbbox).err().as_deref(),
            Some(BEYOND_TABLE)
        );
        let states: Vec<String> = (0..300)
            .map(|i| format!("minecraft:oak_sign[rotation={}]", i % 16))
            .chain((0..300).map(|i| format!("minecraft:stone_brick_wall[east=low,up={i}]")))
            .collect();
        let mut cells: Vec<([i16; 3], &str)> = vec![([0, 0, 0], "minecraft:chorus_plant")];
        let at = |i: usize| [(i % 200) as i16, 0, (i / 200) as i16];
        cells.extend(
            states
                .iter()
                .enumerate()
                .map(|(i, s)| (at(i + 1), s.as_str())),
        );
        let wide = crate::structures::schematic::test_schem([200, 1, 4], &cells);
        let d = drawing_of(&wide, [200, 1, 4], -29.0, "too many states");
        assert!(judged(&d, &args, llbbox).is_err());
        assert!(!crate::block_definitions::Block::is_drawn("chorus_plant"));
    }

    // A block of the game the table lacks goes into a Java world under its own name and state;
    // no other format takes the drawing.
    #[test]
    fn a_block_beyond_the_table_goes_into_a_java_world_by_its_name() {
        let cells = [
            ([0i16, 0, 0], "minecraft:stone"),
            ([1, 0, 0], "minecraft:purpur_pillar[axis=x,lit=true]"),
            ([2, 0, 0], "minecraft:dried_kelp_block"),
        ];
        let schem = crate::structures::schematic::test_schem([3, 1, 1], &cells);
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, 61.0);
        let d = drawing_of(&schem, [3, 1, 1], -29.0, "purpur");
        let mut landmarks = LandmarkPrescan::default();
        landmarks.add_drawing(judged(&d, &args, llbbox).unwrap());
        let (x0, z0) = (
            landmarks.placements[0].world_x,
            landmarks.placements[0].world_z,
        );
        let bbox = XZBBox::rect_from_min_max(x0 - 9, z0 - 9, x0 + 9, z0 + 9).unwrap();
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
        let base = editor.get_ground_level(x0, z0) + 1;
        place_one(&mut editor, &args, &landmarks.placements[0]);
        // A quarter turn on: x runs south.
        let block = editor.get_block_absolute(x0, base, z0 + 1).unwrap();
        assert!(block.beyond_table());
        assert_eq!(block.name(), "purpur_pillar");
        let Some(Value::Compound(props)) = editor.block_properties_absolute(x0, base, z0 + 1)
        else {
            panic!("no state");
        };
        assert_eq!(props.get("axis"), Some(&Value::String("z".into())));
        assert_eq!(props.get("lit"), None, "only a lamp or a candle is lit");
        let kelp = editor.get_block_absolute(x0, base, z0 + 2).unwrap();
        assert_eq!(kelp.name(), "dried_kelp_block");
        assert_eq!(
            crate::block_definitions::Block::drawn("dried_kelp_block"),
            Some(kelp)
        );

        let mut bedrock = world_turned(CHELSEA_BBOX, 61.0);
        bedrock.bedrock = true;
        let left = judged(&d, &bedrock, llbbox);
        assert_eq!(left.err().as_deref(), Some(BEYOND_TABLE));
    }

    // Square to the world and turned freely.
    #[test]
    fn a_world_for_an_older_game_takes_the_drawings_that_game_has_every_block_of() {
        use crate::java_version::JavaVersion::{V1_20_1, V1_21_1, V1_21_4};
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        // The first versions, and whether Bedrock and the others take it.
        for (state, since, bedrock, others) in [
            ("minecraft:stone", V1_20_1, true, true),
            // In the table, where an older game gets its stand-in.
            ("minecraft:pale_oak_planks", V1_20_1, true, true),
            ("minecraft:prismarine_wall[up=true]", V1_20_1, true, false),
            ("minecraft:purpur_pillar[axis=x]", V1_20_1, false, false),
            ("minecraft:polished_tuff", V1_21_1, true, false),
            ("minecraft:pale_oak_door[half=lower]", V1_21_4, true, false),
            ("minecraft:resin_clump[up=true]", V1_21_4, false, false),
        ] {
            let cells = [([0i16, 0, 0], "minecraft:bricks"), ([1, 0, 0], state)];
            let schem = crate::structures::schematic::test_schem([2, 1, 1], &cells);
            for rotation in [-29.0, 4.0] {
                let mut d = drawing_of(&schem, [2, 1, 1], -29.0, state);
                d.turns_freely = true;
                let world = |change: &dyn Fn(&mut Args)| {
                    let mut args = world_turned(CHELSEA_BBOX, rotation);
                    change(&mut args);
                    let judged = judged(&d, &args, llbbox);
                    let why = judged.err();
                    assert!(why.as_deref().is_none_or(|w| w == BEYOND_TABLE), "{why:?}");
                    why.is_none()
                };
                for version in [V1_20_1, V1_21_1, V1_21_4] {
                    let takes = world(&|args| args.mc_version = version);
                    assert_eq!(takes, version >= since, "{state} {version:?}");
                }
                assert_eq!(world(&|args| args.bedrock = true), bedrock, "{state}");
                assert_eq!(world(&|args| args.luanti = true), others, "{state}");
                assert_eq!(world(&|args| args.hytale = true), others, "{state}");
            }
        }
    }

    // A drawing replaces what its entry lists and the parts drawn over, and no building beside.
    #[test]
    fn a_drawing_replaces_what_it_lists_and_parts_it_covers() {
        use crate::element_processing::building_test_support::rect_way;
        let (schem, size, _) = turnable();
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let args = world_turned(CHELSEA_BBOX, -29.0);
        let d = drawing_of(&schem, size, -29.0, "turnable");
        let (x, z) = world_anchor(d.lat, d.lon, llbbox, &args).unwrap();
        let way = |id, x0, z0, x1, z1, tags: &[(&str, &str)]| {
            ProcessedElement::Way(rect_way(id, x0, z0, x1, z1, tags))
        };
        let elements = [
            way(7, x, z, x + 4, z + 2, &[("building", "yes")]),
            way(8, x + 1, z, x + 3, z, &[("building:part", "yes")]),
            way(9, x, z, x + 4, z + 2, &[("building", "yes")]),
            way(10, x + 9, z, x + 12, z + 2, &[("building:part", "yes")]),
        ];
        let landmarks = LandmarkPrescan::default();
        let ready = landmarks
            .judge_drawing(&d, &elements, llbbox, &args, Some(&|_, _| 0))
            .unwrap();
        let mut ids: Vec<u64> = ready.suppressed.iter().map(|k| k.1).collect();
        ids.sort_unstable();
        assert_eq!(ids, [7, 8]);
    }
}
