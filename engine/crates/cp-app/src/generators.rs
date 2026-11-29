//! The generator factory (docs/STREAMING.md §4.10): the [`BaseSource`] of a body of
//! `cp-universe`, built from its `CubeDef` and the content registry.
//!
//! `CubeDef.generator` names the generator by key; cp-universe checks only the key's syntax.
//! Cube bodies take the cube generators of cp-worldgen:
//!
//! | key | source |
//! |---|---|
//! | `cubeplanet:cube_hills` | [`CubeHillsSource`]: seed `generator_seed`, relief scaled by the body's size ([`relief_scale`]), landmarks on Heimat only, six rotated palettes |
//! | `cubeplanet:cube_flat` | [`CubeFlatSource`] (validation of the pop probe) |
//!
//! The plane generators of E1/E2 (`cubeplanet:flat`, `cubeplanet:hills`,
//! `cubeplanet:structure_field`) fill an infinite `+Y` plane and are an error on a cube body, as is
//! any other key. The E2 scenes keep building their plane sources directly.
//!
//! The six palettes of a cube body ([`cube_palettes`]) are the base pack's terrain states
//! rotated onto each face with `Registry::rotated(state, Orientation::from_up(face))`, so grass
//! (`up6`) has its top and logs (`axis3`) their axis along the face normal; each palette's key
//! hash is that of its rotated state keys.

use std::sync::Arc;

use cp_content::Registry;
use cp_core::block::BlockFlags;
use cp_core::face::{Face, Orientation};
use cp_core::ids::BlockStateId;
use cp_universe::{BodyDef, CubeDef};
use cp_voxel::BaseSource;
use cp_worldgen::{
    CubeFlatSource, CubeHillsConfig, CubeHillsSource, CubePalettes, CubeShape, FlatSource,
    HillsSource, Landmark, PaletteKeys, PaletteRole, ROLE_COUNT, StructureField, TerrainPalette,
};

use crate::Failure;

/// The body whose cube hills carry the landmarks of STREAMING.md §4.5.
pub const LANDMARK_BODY: &str = "cubeplanet:heimat";

/// Edge (m) from which a body's relief is the full relief of `cubeplanet:cube_hills`:
/// `relief_scale = min(1, edge / 40,960 m)` (STREAMING.md §4.3).
pub const FULL_RELIEF_EDGE_M: f64 = 40_960.0;

/// The keys of the plane generators (E1/E2): an error on a cube body.
pub const PLANE_GENERATORS: [&str; 3] = [FlatSource::KEY, HillsSource::KEY, StructureField::KEY];

/// The tint of the ground maps where a source has none ([`CubeSource::tint`] of the flat cube):
/// neither dry nor lush, no canopy, not alpine, data present.
pub const NEUTRAL_TINT: [u8; 4] = [128, 0, 0, 255];

/// The cube generators a body can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CubeGenerator {
    /// `cubeplanet:cube_hills`, the E3 test body.
    Hills,
    /// `cubeplanet:cube_flat`, every face flat at 3.5 m.
    Flat,
}

impl CubeGenerator {
    /// Both generators, in the order of the usage text.
    pub const ALL: [Self; 2] = [Self::Hills, Self::Flat];

    /// The generator's identity key (`CubeDef.generator`).
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Hills => CubeHillsSource::KEY,
            Self::Flat => CubeFlatSource::KEY,
        }
    }

    /// The short name of the command line (`--generator cube_flat`): the key without its
    /// namespace.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Hills => "cube_hills",
            Self::Flat => "cube_flat",
        }
    }

    /// The generator whose key is `key`.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|generator| generator.key() == key)
    }

    /// The generator whose short name ([`Self::id`]) or key is `text`.
    #[must_use]
    pub fn from_id(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|generator| generator.id() == text || generator.key() == text)
    }
}

/// The source of a cube body with the queries the cube scene needs besides [`BaseSource`]:
/// the level-0 surface, the start point, the ground-map tint and the landmarks.
#[derive(Clone, Debug)]
pub enum CubeSource {
    /// `cubeplanet:cube_hills`.
    Hills(Arc<CubeHillsSource>),
    /// `cubeplanet:cube_flat`.
    Flat(Arc<CubeFlatSource>),
}

impl CubeSource {
    /// The source as the voxel world takes it.
    #[must_use]
    pub fn base(&self) -> Arc<dyn BaseSource> {
        match self {
            Self::Hills(source) => Arc::clone(source) as Arc<dyn BaseSource>,
            Self::Flat(source) => Arc::clone(source) as Arc<dyn BaseSource>,
        }
    }

    /// Which generator this is.
    #[must_use]
    pub fn generator(&self) -> CubeGenerator {
        match self {
            Self::Hills(_) => CubeGenerator::Hills,
            Self::Flat(_) => CubeGenerator::Flat,
        }
    }

    /// `H'` of level 0 (m above the reference surface of `face`) at the chart coordinates
    /// `(a, b)` (m, body frame; beyond an edge the edge point): a level-0 cell of that column is
    /// ground iff the height of its centre above the reference plane is below it.
    #[must_use]
    pub fn surface_height(&self, face: Face, a: f64, b: f64) -> f64 {
        match self {
            Self::Hills(source) => source.surface_height(face, a, b),
            Self::Flat(_) => CubeFlatSource::SURFACE_M,
        }
    }

    /// The start point S: its face and chart coordinates (m). The cube hills' land column
    /// nearest the `+Z` face centre ([`CubeHillsSource::start_point`]); the `+Z` face centre on
    /// the flat cube.
    #[must_use]
    pub fn start_point(&self) -> (Face, f64, f64) {
        match self {
            Self::Hills(source) => source.start_point(),
            Self::Flat(_) => (Face::PosZ, 0.0, 0.0),
        }
    }

    /// The ground-map texel of the place `(a, b)` of `face` (cp-render's `GroundMap` channels);
    /// [`NEUTRAL_TINT`] on the flat cube.
    #[must_use]
    pub fn tint(&self, face: Face, a: f64, b: f64) -> [u8; 4] {
        match self {
            Self::Hills(source) => source.tint(face, a, b),
            Self::Flat(_) => NEUTRAL_TINT,
        }
    }

    /// The landmarks (lattice voxel boxes); none on the flat cube and on bodies other than
    /// Heimat.
    #[must_use]
    pub fn landmarks(&self) -> &[Landmark] {
        match self {
            Self::Hills(source) => source.landmarks(),
            Self::Flat(_) => &[],
        }
    }
}

/// The relief factor of `cubeplanet:cube_hills` for a body of `edge` metres:
/// `min(1, edge / 40,960)` (STREAMING.md §4.3; Heimat 1.0, Kiesel 0.134).
#[must_use]
pub fn relief_scale(edge: u32) -> f64 {
    cp_core::det::min(1.0, f64::from(edge) / FULL_RELIEF_EDGE_M)
}

/// The cube frame of a body for cp-worldgen (STREAMING.md §4.2).
#[must_use]
pub fn cube_shape(cube: &CubeDef) -> CubeShape {
    CubeShape {
        edge: cube.edge,
        grid_offset: cube.grid_offset,
        sea_level: cube.sea_level,
    }
}

/// The six face palettes of a cube body: the base pack's terrain states
/// ([`PaletteKeys::BASE`]) rotated onto each face with
/// `Registry::rotated(state, Orientation::from_up(face))`, in [`Face::index`] order. Each
/// palette's key hash is the hash of its rotated state keys, so all six enter the generator's
/// identity.
///
/// # Errors
/// A [`Failure`] naming the role whose state the registry does not define.
pub fn cube_palettes(registry: &Registry) -> Result<CubePalettes, Failure> {
    let mut base = [BlockStateId::AIR; ROLE_COUNT];
    for (slot, role) in base.iter_mut().zip(PaletteRole::ALL) {
        let key = PaletteKeys::BASE.key(role);
        *slot = registry.state(key).ok_or_else(|| {
            Failure::new(format!(
                "terrain palette: role `{}` needs block state `{key}`, which the content packs \
                 do not define",
                role.name()
            ))
        })?;
    }
    let mut faces = Vec::with_capacity(6);
    for face in Face::ALL {
        let orientation = Orientation::from_up(face);
        let keys = PaletteKeys {
            keys: core::array::from_fn(|role| {
                registry.state_key(registry.rotated(base[role], orientation))
            }),
        };
        let palette = TerrainPalette::resolve(&keys, |key| registry.state(key))
            .map_err(|error| Failure::new(format!("terrain palette of face {face:?}: {error}")))?;
        faces.push(palette);
    }
    let faces: [TerrainPalette; 6] = faces
        .try_into()
        .expect("one palette was made per face of Face::ALL");
    Ok(CubePalettes { faces })
}

/// The source of a cube body: the generator `CubeDef.generator` names, or `generator` when
/// given (the `--generator` override of the cube scene).
///
/// `cubeplanet:cube_hills` gets the seed `generator_seed`, `relief_scale = min(1, edge /
/// 40,960)`, landmarks for [`LANDMARK_BODY`] only and the six rotated palettes;
/// `cubeplanet:cube_flat` the seed and the palettes.
///
/// # Errors
/// A [`Failure`] for a star (no voxel grid), a plane generator or an unknown key, a palette
/// state the registry lacks, and a generator that rejects the body (for example relief that
/// does not fit the root set).
pub fn cube_source(
    body: &BodyDef,
    registry: &Registry,
    flags: &[BlockFlags],
    generator: Option<CubeGenerator>,
) -> Result<CubeSource, Failure> {
    cube_source_with(body, registry, flags, generator, true)
}

/// [`cube_source`] with the landmarks of [`LANDMARK_BODY`] switched: `landmarks = false` leaves
/// the test towers, fins, the plaza and its structure set out (the showcase shots of the
/// beauty review; every measurement keeps them).
///
/// # Errors
/// Those of [`cube_source`].
pub fn cube_source_with(
    body: &BodyDef,
    registry: &Registry,
    flags: &[BlockFlags],
    generator: Option<CubeGenerator>,
    landmarks: bool,
) -> Result<CubeSource, Failure> {
    let cube = body.cube().ok_or_else(|| {
        Failure::new(format!(
            "body `{}` is a star: it has no voxel grid and no generator",
            body.key
        ))
    })?;
    let generator = match generator {
        Some(generator) => generator,
        None => named_generator(body, cube)?,
    };
    let shape = cube_shape(cube);
    let palettes = cube_palettes(registry)?;
    let rejected = |error: cp_worldgen::WorldgenError| {
        Failure::new(format!(
            "body `{}`: generator `{}`: {error}",
            body.key,
            generator.key()
        ))
    };
    match generator {
        CubeGenerator::Hills => {
            let config = CubeHillsConfig {
                relief_scale: relief_scale(cube.edge),
                landmarks: landmarks && body.key == LANDMARK_BODY,
                ..CubeHillsConfig::default()
            };
            let source = CubeHillsSource::new(cube.generator_seed, shape, config, palettes, flags)
                .map_err(rejected)?;
            Ok(CubeSource::Hills(Arc::new(source)))
        }
        CubeGenerator::Flat => {
            let source = CubeFlatSource::new(cube.generator_seed, shape, palettes, flags)
                .map_err(rejected)?;
            Ok(CubeSource::Flat(Arc::new(source)))
        }
    }
}

/// The generator a cube body names.
fn named_generator(body: &BodyDef, cube: &CubeDef) -> Result<CubeGenerator, Failure> {
    if let Some(generator) = CubeGenerator::from_key(&cube.generator) {
        return Ok(generator);
    }
    if PLANE_GENERATORS.contains(&cube.generator.as_str()) {
        return Err(Failure::new(format!(
            "body `{}` is a cube but names the plane generator `{}`, which fills an infinite \
             +Y plane; cube bodies use {} or {}",
            body.key,
            cube.generator,
            CubeHillsSource::KEY,
            CubeFlatSource::KEY
        )));
    }
    Err(Failure::new(format!(
        "body `{}` names the unknown generator `{}`; cube bodies use {} or {}",
        body.key,
        cube.generator,
        CubeHillsSource::KEY,
        CubeFlatSource::KEY
    )))
}

/// The base source of `body` (STREAMING.md §4.10): [`cube_source`] with the generator the body
/// names, as the voxel world takes it.
///
/// # Errors
/// Those of [`cube_source`].
pub fn base_source(
    body: &BodyDef,
    registry: &Registry,
    flags: &[BlockFlags],
) -> Result<Arc<dyn BaseSource>, Failure> {
    Ok(cube_source(body, registry, flags, None)?.base())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use cp_universe::{BodyKind, BodyShape, Rotation, SystemDef, load_systems};

    use crate::assets::Assets;

    /// The base pack's registry with its textures (as every scene loads it).
    fn assets() -> Assets {
        Assets::load(&[]).expect("the base pack loads")
    }

    fn systems_dir(assets: &Assets) -> PathBuf {
        assets.packs()[0].join("systems")
    }

    fn home(assets: &Assets) -> SystemDef {
        let mut systems = load_systems(&systems_dir(assets)).expect("the home system loads");
        assert_eq!(systems.len(), 1, "the base pack defines one system");
        systems.remove(0)
    }

    /// A small cube body naming `generator`: Kiesel's size (root level 7, 1,346 m of room above
    /// the faces).
    fn body(generator: &str) -> BodyDef {
        BodyDef {
            key: "test:cube".to_owned(),
            display_name: "Test".to_owned(),
            kind: BodyKind::Planet,
            parent: None,
            shape: BodyShape::Cube(CubeDef {
                edge: 5500,
                sea_level: 0.0,
                grid_offset: 0,
                atmosphere_height: 0.0,
                generator: generator.to_owned(),
                generator_seed: 7,
            }),
            surface_gravity: 9.81,
            rotation: Rotation::Uniform {
                period: 1000.0,
                phase: 0.0,
            },
            axial_tilt: 0.0,
            orbit: None,
        }
    }

    #[test]
    fn generator_names_round_trip() {
        for generator in CubeGenerator::ALL {
            assert_eq!(CubeGenerator::from_key(generator.key()), Some(generator));
            assert_eq!(CubeGenerator::from_id(generator.id()), Some(generator));
            assert_eq!(CubeGenerator::from_id(generator.key()), Some(generator));
        }
        assert_eq!(CubeGenerator::from_key("cubeplanet:hills"), None);
        assert_eq!(CubeGenerator::from_id("hills"), None);
        assert_eq!(relief_scale(40_960), 1.0);
        assert_eq!(relief_scale(81_920), 1.0);
        assert!((relief_scale(5500) - 0.134).abs() < 1e-3);
    }

    #[test]
    fn the_factory_maps_the_cube_keys() {
        let assets = assets();
        let registry = assets.registry();
        let flags = &assets.tables().flags;
        let hills = cube_source(&body(CubeHillsSource::KEY), registry, flags, None)
            .expect("cube hills build");
        assert_eq!(hills.generator(), CubeGenerator::Hills);
        assert_eq!(hills.base().identity().key, CubeHillsSource::KEY);
        assert_eq!(hills.base().identity().seed, 7);
        // Only Heimat carries the landmarks.
        assert!(hills.landmarks().is_empty());
        let flat = cube_source(&body(CubeFlatSource::KEY), registry, flags, None)
            .expect("cube flat builds");
        assert_eq!(flat.generator(), CubeGenerator::Flat);
        assert_eq!(flat.base().identity().key, CubeFlatSource::KEY);
        assert_eq!(flat.surface_height(Face::NegY, 10.0, -3.0), 3.5);
        assert_eq!(flat.start_point(), (Face::PosZ, 0.0, 0.0));
        assert_eq!(flat.tint(Face::PosX, 0.0, 0.0), NEUTRAL_TINT);
        // The override swaps the generator whatever the body names.
        let swapped = cube_source(
            &body(CubeHillsSource::KEY),
            registry,
            flags,
            Some(CubeGenerator::Flat),
        )
        .expect("the override builds");
        assert_eq!(swapped.generator(), CubeGenerator::Flat);
        // `base_source` is the same source as the voxel world takes it.
        let base = base_source(&body(CubeHillsSource::KEY), registry, flags).expect("builds");
        assert_eq!(base.identity(), hills.base().identity());
    }

    #[test]
    fn plane_generators_and_unknown_keys_are_rejected_on_cube_bodies() {
        let assets = assets();
        let registry = assets.registry();
        let flags = &assets.tables().flags;
        for key in PLANE_GENERATORS {
            let error = base_source(&body(key), registry, flags)
                .err()
                .unwrap_or_else(|| panic!("{key} must be rejected on a cube body"));
            assert!(error.message().contains("plane generator"), "{error}");
            assert!(error.message().contains(key), "{error}");
        }
        for key in ["cubeplanet:moon_rock", "test:cube_hills", "cube_hills"] {
            let error = base_source(&body(key), registry, flags)
                .err()
                .unwrap_or_else(|| panic!("{key} must be rejected"));
            assert!(error.message().contains("unknown generator"), "{error}");
        }
        let star = BodyDef {
            kind: BodyKind::Star,
            shape: BodyShape::Sphere { radius: 70_000.0 },
            ..body(CubeHillsSource::KEY)
        };
        let error = base_source(&star, registry, flags)
            .err()
            .expect("a star has no grid");
        assert!(error.message().contains("star"), "{error}");
    }

    #[test]
    fn every_face_palette_has_its_grass_up_and_its_logs_along_the_face_normal() {
        let assets = assets();
        let registry = assets.registry();
        let palettes = cube_palettes(registry).expect("the base pack has every terrain state");
        let up = assets.palette().expect("the plane palette");
        let mut hashes = Vec::new();
        for face in Face::ALL {
            let palette = &palettes.faces[face.index()];
            assert_eq!(
                registry.orientation(palette.grass).up(),
                face,
                "grass of face {face:?}: {}",
                registry.state_key(palette.grass)
            );
            for log in [
                palette.log,
                palette.log_birch,
                palette.log_spruce,
                palette.log_cherry,
            ] {
                assert_eq!(
                    registry.orientation(log).up().axis(),
                    face.axis(),
                    "log of face {face:?}: {}",
                    registry.state_key(log)
                );
            }
            // States without an orientation stay the plane palette's.
            assert_eq!(palette.stone, up.stone);
            assert_eq!(palette.water, up.water);
            assert_eq!(palette.dirt, up.dirt);
            // The key hash is that of the rotated keys.
            let keys = PaletteKeys {
                keys: palette.states().map(|state| registry.state_key(state)),
            };
            assert_eq!(palette.key_hash, keys.hash());
            hashes.push(palette.key_hash);
        }
        // +Y is the unrotated palette; the others differ from it and from each other.
        assert_eq!(palettes.faces[Face::PosY.index()].states(), up.states());
        assert_eq!(palettes.faces[Face::PosY.index()].key_hash, up.key_hash);
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(hashes.len(), 6, "six distinct palette key hashes");
    }

    #[test]
    fn home_names_the_cube_hills_and_every_cube_body_builds() {
        let assets = assets();
        let system = home(&assets);
        let registry = assets.registry();
        let flags = &assets.tables().flags;
        let mut cubes = 0;
        for body in system.bodies() {
            let Some(cube) = body.cube() else {
                assert_eq!(body.kind, BodyKind::Star);
                continue;
            };
            cubes += 1;
            assert_eq!(cube.generator, CubeHillsSource::KEY, "{}", body.key);
            let source = cube_source(body, registry, flags, None)
                .unwrap_or_else(|error| panic!("{}: {error}", body.key));
            assert_eq!(source.generator(), CubeGenerator::Hills);
            assert_eq!(source.base().identity().seed, cube.generator_seed);
            assert_eq!(
                !source.landmarks().is_empty(),
                body.key == LANDMARK_BODY,
                "{}",
                body.key
            );
        }
        assert_eq!(cubes, 8, "eight cube bodies");
        let heimat = system.find(LANDMARK_BODY).expect("Heimat");
        assert_eq!(
            system
                .body(heimat)
                .cube()
                .map(|cube| cube.generator.as_str()),
            Some(CubeHillsSource::KEY)
        );
    }
}
