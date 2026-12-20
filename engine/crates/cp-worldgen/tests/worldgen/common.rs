//! Shared helpers: a small test registry (ids, keys, flags, LOD info), the three sources,
//! chunk fills, the canonical hash and the normative downsample of a parent from its children;
//! and the cube registry and sources of the cube tests (Heimat's shape).

use cp_core::block::{BlockFlags, LodClass, LodInfo};
use cp_core::coords::{CHUNK_VOLUME, LodKey};
use cp_core::face::Face;
use cp_core::hash::{hash_bytes, hash_str};
use cp_core::ids::BlockStateId;
use cp_voxel::{BaseSource, ChunkData, VoxelChunk, chunk_cells, downsample_chunk};
use cp_worldgen::{
    CubeFlatSource, CubeHillsConfig, CubeHillsSource, CubePalettes, CubeShape, FlatSource,
    HillsConfig, HillsSource, PaletteKeys, PaletteRole, StructureField, TerrainPalette,
};

/// Persistent keys of the test states. Like the content registry, the test registry numbers
/// its states by sorted key (air first), so ties of the downsample rule ("smallest id") fall
/// as they do with the base pack: clay < dirt < grass < gravel < leaves < … < log < … < sand <
/// slate < snow < stone < water. (The relative order of the states the generators had before
/// the birch, spruce, cherry and rock roles came is unchanged.)
pub const KEYS: [&str; 19] = [
    "test:air",
    "test:clay",
    "test:dirt",
    "test:grass",
    "test:gravel",
    "test:leaves",
    "test:leaves_birch",
    "test:leaves_cherry",
    "test:leaves_spruce",
    "test:limestone",
    "test:log",
    "test:log_birch",
    "test:log_cherry",
    "test:log_spruce",
    "test:sand",
    "test:slate",
    "test:snow",
    "test:stone",
    "test:water",
];

pub const AIR: BlockStateId = BlockStateId(0);
pub const CLAY: BlockStateId = BlockStateId(1);
pub const DIRT: BlockStateId = BlockStateId(2);
pub const GRASS: BlockStateId = BlockStateId(3);
pub const GRAVEL: BlockStateId = BlockStateId(4);
pub const LEAVES: BlockStateId = BlockStateId(5);
pub const LEAVES_BIRCH: BlockStateId = BlockStateId(6);
pub const LEAVES_CHERRY: BlockStateId = BlockStateId(7);
pub const LEAVES_SPRUCE: BlockStateId = BlockStateId(8);
pub const LIMESTONE: BlockStateId = BlockStateId(9);
pub const LOG: BlockStateId = BlockStateId(10);
pub const LOG_BIRCH: BlockStateId = BlockStateId(11);
pub const LOG_CHERRY: BlockStateId = BlockStateId(12);
pub const LOG_SPRUCE: BlockStateId = BlockStateId(13);
pub const SAND: BlockStateId = BlockStateId(14);
pub const SLATE: BlockStateId = BlockStateId(15);
pub const SNOW: BlockStateId = BlockStateId(16);
pub const STONE: BlockStateId = BlockStateId(17);
pub const WATER: BlockStateId = BlockStateId(18);

/// The palette keys of the test registry.
pub const PALETTE_KEYS: PaletteKeys<'static> = PaletteKeys {
    keys: [
        "test:grass",
        "test:dirt",
        "test:stone",
        "test:sand",
        "test:gravel",
        "test:snow",
        "test:water",
        "test:log",
        "test:leaves",
        "test:log_birch",
        "test:leaves_birch",
        "test:log_spruce",
        "test:leaves_spruce",
        "test:log_cherry",
        "test:leaves_cherry",
        "test:clay",
        "test:slate",
        "test:limestone",
    ],
};

pub fn palette() -> TerrainPalette {
    TerrainPalette::resolve(&PALETTE_KEYS, |key| {
        KEYS.iter()
            .position(|&k| k == key)
            .map(|index| BlockStateId(index as u32))
    })
    .expect("the test registry has every palette key")
}

/// The leaves of the four species.
pub const ALL_LEAVES: [BlockStateId; 4] = [LEAVES, LEAVES_BIRCH, LEAVES_SPRUCE, LEAVES_CHERRY];
/// The logs of the four species.
pub const ALL_LOGS: [BlockStateId; 4] = [LOG, LOG_BIRCH, LOG_SPRUCE, LOG_CHERRY];

/// Flags as the base pack derives them: cube states solid and opaque, logs structural, leaves
/// cutout, water fluid.
pub fn flags() -> Vec<BlockFlags> {
    let cube = BlockFlags::SOLID | BlockFlags::OPAQUE;
    (0..KEYS.len() as u32)
        .map(|id| match BlockStateId(id) {
            AIR => BlockFlags::empty(),
            WATER => BlockFlags::FLUID,
            state if ALL_LEAVES.contains(&state) => BlockFlags::SOLID | BlockFlags::CUTOUT,
            state if ALL_LOGS.contains(&state) => cube | BlockFlags::STRUCTURAL,
            _ => cube,
        })
        .collect()
}

/// LOD info as the base pack derives it: every state is its own proxy.
pub fn lod() -> Vec<LodInfo> {
    (0..KEYS.len() as u32)
        .map(|id| {
            let state = BlockStateId(id);
            LodInfo {
                class: class(state),
                proxy: state,
            }
        })
        .collect()
}

pub fn class(state: BlockStateId) -> LodClass {
    match state {
        AIR => LodClass::Empty,
        WATER => LodClass::Fluid,
        _ => LodClass::Solid,
    }
}

pub fn is_opaque(state: BlockStateId) -> bool {
    flags()[state.index()].contains(BlockFlags::OPAQUE)
}

/// The ground states (everything a column of terrain is made of).
pub fn is_ground(state: BlockStateId) -> bool {
    [
        STONE, DIRT, GRASS, SAND, GRAVEL, SNOW, CLAY, SLATE, LIMESTONE,
    ]
    .contains(&state)
}

pub fn hills(seed: u64) -> HillsSource {
    HillsSource::new(seed, HillsConfig::default(), palette(), &flags())
        .expect("the default hills are valid")
}

pub fn hills_without_trees(seed: u64) -> HillsSource {
    let config = HillsConfig {
        tree_density: 0.0,
        ..HillsConfig::default()
    };
    HillsSource::new(seed, config, palette(), &flags()).expect("valid hills without trees")
}

pub fn flat() -> FlatSource {
    FlatSource::grassland(0, &palette(), 6, &flags()).expect("valid grassland")
}

pub fn structures() -> StructureField {
    StructureField::new(0, palette(), &flags()).expect("valid structure field")
}

/// The 32³ cells of `key`.
pub fn chunk(source: &dyn BaseSource, key: LodKey) -> Vec<BlockStateId> {
    let mut cells = vec![BlockStateId::UNCHANGED; CHUNK_VOLUME];
    source
        .fill(key.level, chunk_cells(key), &mut cells, &|| false)
        .expect("never cancelled");
    assert!(cells.iter().all(|state| !state.is_unchanged()));
    cells
}

/// FNV-1a of the canonical encoding (contract §2.5 rule 5, `ChunkData::write_canonical`):
/// independent of session-local ids.
pub fn canonical_hash(cells: &[BlockStateId]) -> u64 {
    let mut bytes = Vec::new();
    ChunkData::from_cells(cells).write_canonical(&mut bytes, |state| KEYS[state.index()]);
    hash_bytes(&bytes)
}

/// The parent `key` downsampled from its eight generated children by the normative rule.
pub fn downsampled(source: &dyn BaseSource, key: LodKey) -> Vec<BlockStateId> {
    let children: Vec<VoxelChunk> = key
        .children()
        .iter()
        .map(|&child| VoxelChunk::new(ChunkData::from_cells(&chunk(source, child))))
        .collect();
    let children: [&VoxelChunk; 8] = core::array::from_fn(|i| &children[i]);
    downsample_chunk(children, key.level, &flags(), &lod())
        .blocks
        .to_cells()
}

// -------------------------------------------------------------------------------------------
// The cube tests
// -------------------------------------------------------------------------------------------

/// The cube registry: the plane registry's states and the oriented states the cube palettes use
/// (grass with its top along a face normal, logs along x or z, as cp-app builds them with
/// `Registry::rotated`), numbered by sorted key like the content registry, so that the
/// downsample's ties ("smallest id") fall as with the base pack: every grass before stone.
pub const CUBE_KEYS: [&str; 32] = [
    "test:air",
    "test:clay",
    "test:dirt",
    "test:grass",
    "test:grass@+x",
    "test:grass@+z",
    "test:grass@-x",
    "test:grass@-y",
    "test:grass@-z",
    "test:gravel",
    "test:leaves",
    "test:leaves_birch",
    "test:leaves_cherry",
    "test:leaves_spruce",
    "test:limestone",
    "test:log",
    "test:log@x",
    "test:log@z",
    "test:log_birch",
    "test:log_birch@x",
    "test:log_birch@z",
    "test:log_cherry",
    "test:log_cherry@x",
    "test:log_cherry@z",
    "test:log_spruce",
    "test:log_spruce@x",
    "test:log_spruce@z",
    "test:sand",
    "test:slate",
    "test:snow",
    "test:stone",
    "test:water",
];

/// The palette of `face`: grass up along the face normal, logs along its axis.
pub fn cube_palette(face: Face) -> TerrainPalette {
    let grass = match face {
        Face::PosX => "test:grass@+x",
        Face::NegX => "test:grass@-x",
        Face::PosY => "test:grass",
        Face::NegY => "test:grass@-y",
        Face::PosZ => "test:grass@+z",
        Face::NegZ => "test:grass@-z",
    };
    let axis = ["@x", "", "@z"][face.axis()];
    let logs = [
        (PaletteRole::Log, "test:log"),
        (PaletteRole::LogBirch, "test:log_birch"),
        (PaletteRole::LogSpruce, "test:log_spruce"),
        (PaletteRole::LogCherry, "test:log_cherry"),
    ];
    // The oriented log keys are the cube registry's own (static) strings.
    let mut keys = PALETTE_KEYS.with(PaletteRole::Grass, grass);
    for (role, log) in logs {
        let key: &'static str = CUBE_KEYS
            .iter()
            .find(|k| **k == format!("{log}{axis}"))
            .expect("every oriented log is in the cube registry");
        keys = keys.with(role, key);
    }
    TerrainPalette::resolve(&keys, |key| {
        CUBE_KEYS
            .iter()
            .position(|&k| k == key)
            .map(|index| BlockStateId(index as u32))
    })
    .expect("the cube registry has every palette key")
}

/// The six face palettes.
pub fn cube_palettes() -> CubePalettes {
    CubePalettes {
        faces: Face::ALL.map(cube_palette),
    }
}

/// The key of a cube-registry state.
pub fn cube_key(state: BlockStateId) -> &'static str {
    CUBE_KEYS[state.index()]
}

/// True for the leaves of the four species.
pub fn cube_is_leaves(state: BlockStateId) -> bool {
    cube_key(state).starts_with("test:leaves")
}

/// True for the logs of the four species, any orientation.
pub fn cube_is_log(state: BlockStateId) -> bool {
    cube_key(state).starts_with("test:log")
}

/// Flags of the cube registry as the base pack derives them.
pub fn cube_flags() -> Vec<BlockFlags> {
    let cube = BlockFlags::SOLID | BlockFlags::OPAQUE;
    (0..CUBE_KEYS.len() as u32)
        .map(|id| {
            let state = BlockStateId(id);
            match cube_key(state) {
                "test:air" => BlockFlags::empty(),
                "test:water" => BlockFlags::FLUID,
                _ if cube_is_leaves(state) => BlockFlags::SOLID | BlockFlags::CUTOUT,
                _ if cube_is_log(state) => cube | BlockFlags::STRUCTURAL,
                _ => cube,
            }
        })
        .collect()
}

/// LOD info of the cube registry: every state its own proxy.
pub fn cube_lod() -> Vec<LodInfo> {
    (0..CUBE_KEYS.len() as u32)
        .map(|id| LodInfo {
            class: cube_class(BlockStateId(id)),
            proxy: BlockStateId(id),
        })
        .collect()
}

pub fn cube_class(state: BlockStateId) -> LodClass {
    match cube_key(state) {
        "test:air" => LodClass::Empty,
        "test:water" => LodClass::Fluid,
        _ => LodClass::Solid,
    }
}

pub fn cube_is_opaque(state: BlockStateId) -> bool {
    cube_flags()[state.index()].contains(BlockFlags::OPAQUE)
}

/// The ground states of the cube registry (every face's grass, dirt, stone, sand, gravel, snow,
/// slate).
pub fn cube_is_ground(state: BlockStateId) -> bool {
    let key = cube_key(state);
    key.starts_with("test:grass")
        || [
            "test:dirt",
            "test:stone",
            "test:sand",
            "test:gravel",
            "test:snow",
            "test:slate",
        ]
        .contains(&key)
}

/// Heimat's body (`content/base/systems/home.toml`): edge 40,960 m, grid offset 1365, sea
/// level 0; root level 10.
pub const HEIMAT: CubeShape = CubeShape {
    edge: 40_960,
    grid_offset: 1365,
    sea_level: 0.0,
};

/// Heimat's generator seed.
pub const HEIMAT_SEED: u64 = 14159;

/// The cube hills of Heimat (landmarks on) for `seed`.
pub fn cube_hills(seed: u64) -> CubeHillsSource {
    let config = CubeHillsConfig {
        landmarks: true,
        ..CubeHillsConfig::default()
    };
    CubeHillsSource::new(seed, HEIMAT, config, cube_palettes(), &cube_flags())
        .expect("Heimat's cube hills are valid")
}

/// The cube hills of Heimat without trees and landmarks.
pub fn cube_hills_bare(seed: u64) -> CubeHillsSource {
    let config = CubeHillsConfig {
        tree_density: 0.0,
        ..CubeHillsConfig::default()
    };
    CubeHillsSource::new(seed, HEIMAT, config, cube_palettes(), &cube_flags())
        .expect("valid bare cube hills")
}

/// The original Kiesel fixture, before impacts.
pub fn kiesel_hills() -> CubeHillsSource {
    moon(0.0, 0.0)
}

/// Kiesel with impacts. The first version filled depressions with solid mare to sea level.
pub fn kiesel_impacts(dry: bool) -> CubeHillsSource {
    moon(1.0, if dry { -256.0 } else { 0.0 })
}

fn moon(craters: f64, sea_level: f64) -> CubeHillsSource {
    let shape = CubeShape {
        edge: 5_500,
        grid_offset: 0,
        sea_level,
    };
    let config = CubeHillsConfig {
        craters,
        relief_scale: 0.5,
        tree_density: 0.0,
        ..CubeHillsConfig::default()
    };
    let mut keys = PALETTE_KEYS;
    for role in [
        PaletteRole::Grass,
        PaletteRole::Dirt,
        PaletteRole::Sand,
        PaletteRole::Snow,
    ] {
        keys = keys.with(role, "test:gravel");
    }
    // The cube registry's dark rock stands for basalt.
    for role in [PaletteRole::Stone, PaletteRole::Water] {
        keys = keys.with(role, "test:slate");
    }
    if craters > 0.0 {
        // Distinct opaque states for dust (gravel), rock and mare (slate).
        for role in [PaletteRole::Stone, PaletteRole::Gravel, PaletteRole::Slate] {
            keys = keys.with(role, "test:stone");
        }
    }
    let palette = TerrainPalette::resolve(&keys, |key| {
        CUBE_KEYS
            .iter()
            .position(|&k| k == key)
            .map(|index| BlockStateId(index as u32))
    })
    .expect("the cube registry has every palette key");
    let palettes = CubePalettes {
        faces: [palette; 6],
    };
    CubeHillsSource::new(
        hash_str("cubeplanet:kiesel"),
        shape,
        config,
        palettes,
        &cube_flags(),
    )
    .expect("Kiesel's cube hills are valid")
}

/// The cube hills of Thalassa as `content/base/systems/home.toml` configures them: an ocean
/// world with islands.
pub fn thalassa_hills() -> CubeHillsSource {
    let shape = CubeShape {
        edge: 38_000,
        grid_offset: 149,
        sea_level: 0.0,
    };
    let config = CubeHillsConfig {
        // The relief follows the body's size (cp-app `relief_scale`).
        relief_scale: 38_000.0 / 40_960.0,
        continent_offset_m: 38.0,
        ..CubeHillsConfig::default()
    };
    CubeHillsSource::new(
        hash_str("cubeplanet:thalassa"),
        shape,
        config,
        cube_palettes(),
        &cube_flags(),
    )
    .expect("Thalassa's cube hills are valid")
}

/// The flat cube of Heimat's shape.
pub fn cube_flat() -> CubeFlatSource {
    CubeFlatSource::new(HEIMAT_SEED, HEIMAT, cube_palettes(), &cube_flags())
        .expect("valid flat cube")
}

/// FNV-1a of the canonical encoding with the cube registry's keys.
pub fn cube_canonical_hash(cells: &[BlockStateId]) -> u64 {
    let mut bytes = Vec::new();
    ChunkData::from_cells(cells).write_canonical(&mut bytes, cube_key);
    hash_bytes(&bytes)
}

/// The parent `key` downsampled from its eight generated children (cube registry).
pub fn cube_downsampled(source: &dyn BaseSource, key: LodKey) -> Vec<BlockStateId> {
    let children: Vec<VoxelChunk> = key
        .children()
        .iter()
        .map(|&child| VoxelChunk::new(ChunkData::from_cells(&chunk(source, child))))
        .collect();
    let children: [&VoxelChunk; 8] = core::array::from_fn(|i| &children[i]);
    downsample_chunk(children, key.level, &cube_flags(), &cube_lod())
        .blocks
        .to_cells()
}

/// The cube hills of Heimat with trees and far canopy but without the landmarks.
pub fn cube_hills_forest(seed: u64) -> CubeHillsSource {
    CubeHillsSource::new(
        seed,
        HEIMAT,
        CubeHillsConfig::default(),
        cube_palettes(),
        &cube_flags(),
    )
    .expect("valid cube hills without landmarks")
}

/// The owner face of the lattice cell `cell` of `level` on Heimat (STREAMING.md §4.2).
pub fn cube_owner(level: u8, cell: [i64; 3]) -> Face {
    let o = f64::from(HEIMAT.grid_offset);
    let q = |k: i64| (k as f64 + 0.5) * f64::from(1_u32 << level) - o;
    Face::from_dominant_axis(cp_core::math::DVec3::new(
        q(cell[0]),
        q(cell[1]),
        q(cell[2]),
    ))
}

/// The height (m) of the centre of `cell` (level `level`) above the reference plane of `face`.
pub fn cube_height(level: u8, face: Face, cell: [i64; 3]) -> f64 {
    let o = f64::from(HEIMAT.grid_offset);
    let s = if face.is_negative() { -1.0 } else { 1.0 };
    let q = (cell[face.axis()] as f64 + 0.5) * f64::from(1_u32 << level) - o;
    s * q - f64::from(HEIMAT.edge / 2)
}

/// The chart coordinates `(a, b)` (m) of the column of `cell` (level `level`) in `face`'s chart.
pub fn cube_column(level: u8, face: Face, cell: [i64; 3]) -> (f64, f64) {
    let o = f64::from(HEIMAT.grid_offset);
    let q = |k: i64| (k as f64 + 0.5) * f64::from(1_u32 << level) - o;
    (q(cell[face.u_axis()]), q(cell[face.v_axis()]))
}

/// The lattice cells of the chunk `key` in fill order.
pub fn cube_cells(key: LodKey) -> impl Iterator<Item = [i64; 3]> {
    let region = chunk_cells(key);
    (region.min.y..region.max.y).flat_map(move |y| {
        (region.min.z..region.max.z).flat_map(move |z| {
            (region.min.x..region.max.x).map(move |x| [i64::from(x), i64::from(y), i64::from(z)])
        })
    })
}
