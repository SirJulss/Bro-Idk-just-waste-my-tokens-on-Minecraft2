//! Resolve generator parameters and palette roles at the content boundary.
use super::failure;
use crate::{
    Failure,
    scene::generators::{
        CubeGenerator, CubeSource, cube_shape, cube_source_with, land_source, relief_scale,
        rotated_palettes,
    },
    stage::Engine,
};
use cp_core::ids::BodyId;
use cp_core::{coords::LodKey, hash::hash_combine, ids::BlockStateId, math::IAabb};
use cp_universe::{ParamTable, ParamValue, SystemDef};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape};
use cp_worldgen::{
    CubeFlatSource, CubeHillsConfig, CubeHillsSource, FarMirror, PaletteKeys, PaletteRole,
};
use std::sync::Arc;

fn value(v: &ParamValue) -> toml::Value {
    match v {
        ParamValue::String(s) => s.clone().into(),
        ParamValue::Integer(i) => (*i).into(),
        ParamValue::Float(f) => (*f).into(),
        ParamValue::Boolean(b) => (*b).into(),
        ParamValue::Array(a) => toml::Value::Array(a.iter().map(value).collect()),
        ParamValue::Table(t) => toml::Value::Table(table(t)),
    }
}
fn table(t: &ParamTable) -> toml::Table {
    t.iter().map(|(k, v)| (k.to_owned(), value(v))).collect()
}

// A pack-relative file name, never a path supplied by a system.
fn land_file(params: &ParamTable) -> Result<&str, Failure> {
    let mut fields = params.iter();
    if let Some(("file", ParamValue::String(file))) = fields.next()
        && fields.next().is_none()
        && let Some(stem) = file.strip_suffix(".toml")
        && !stem.is_empty()
        && stem
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Ok(file);
    }
    Err(Failure::new(
        "cube_land expects only file = \"<name>.toml\" from the pack's land directory",
    ))
}

pub(super) fn build(
    sys: &SystemDef,
    id: BodyId,
    engine: &Engine,
) -> Result<(CubeSource, Arc<dyn BaseSource>), Failure> {
    let body = sys.body(id);
    let params = &sys.details(id).generator_params;
    let reg = engine.assets.registry();
    let flags = &engine.tables.flags;
    if let Some(cube) = body.cube()
        && cube.generator == CubeGenerator::Land.key()
    {
        let file = land_file(params)?;
        let path = engine
            .assets
            .packs()
            .iter()
            .map(|dir| dir.join("land").join(file))
            .find(|path| path.is_file())
            .ok_or_else(|| Failure::new(format!("{}: missing land/{file}", body.key)))?;
        let input = std::fs::read_to_string(&path)
            .map_err(|error| Failure::new(format!("{}: {error}", path.display())))?;
        let src = land_source(cube, reg, flags, &input)
            .map_err(|error| Failure::new(format!("{}: {}: {error}", body.key, path.display())))?;
        return Ok((src.clone(), parameterized(src.base(), params)));
    }
    if params.0.is_empty() {
        let src = cube_source_with(body, reg, flags, None, true)?;
        return Ok((src.clone(), src.base()));
    }
    let cube = body
        .cube()
        .ok_or_else(|| Failure::new("star cannot own a voxel generator"))?;
    let generator = CubeGenerator::from_key(&cube.generator)
        .ok_or_else(|| Failure::new(format!("invalid cube generator {}", cube.generator)))?;
    let mut data = table(params);
    let remap = data.remove("palette");
    let mut keys = PaletteKeys::BASE;
    if let Some(ref remap) = remap {
        for (role, v) in remap
            .as_table()
            .ok_or_else(|| Failure::new("expected palette table"))?
        {
            let role = PaletteRole::ALL
                .into_iter()
                .find(|r| r.name() == role)
                .ok_or_else(|| Failure::new(format!("unknown terrain role {role}")))?;
            keys = keys.with(
                role,
                v.as_str()
                    .ok_or_else(|| Failure::new("expected block key"))?,
            );
        }
    }
    let palettes = rotated_palettes(reg, &keys)?;
    let shape = cube_shape(cube);
    let src = match generator {
        CubeGenerator::Hills => {
            data.entry("relief_scale")
                .or_insert(relief_scale(cube.edge).into());
            data.entry("landmarks")
                .or_insert((body.key == "cubeplanet:heimat").into());
            let config: CubeHillsConfig = toml::Value::Table(data).try_into().map_err(failure)?;
            CubeSource::Hills(Arc::new(
                CubeHillsSource::new(cube.generator_seed, shape, config, palettes, flags)
                    .map_err(failure)?,
            ))
        }
        CubeGenerator::Flat if data.is_empty() => CubeSource::Flat(Arc::new(
            CubeFlatSource::new(cube.generator_seed, shape, palettes, flags).map_err(failure)?,
        )),
        _ => {
            return Err(Failure::new(
                "unexpected generator parameters for cube_flat",
            ));
        }
    };
    let source = parameterized(src.base(), params);
    Ok((src, source))
}

fn parameterized(source: Arc<dyn BaseSource>, params: &ParamTable) -> Arc<dyn BaseSource> {
    if params.0.is_empty() {
        return source;
    }
    let mut identity = source.identity().clone();
    identity.macro_hash = hash_combine(identity.macro_hash, params.hash());
    Arc::new(Parameterized { identity, source })
}
struct Parameterized {
    source: Arc<dyn BaseSource>,
    identity: GeneratorIdentity,
}
impl BaseSource for Parameterized {
    fn subdivision(&self, level: u8) -> Option<&dyn cp_voxel::Subdivision> {
        self.source.subdivision(level)
    }
    fn identity(&self) -> &GeneratorIdentity {
        &self.identity
    }
    fn fill(
        &self,
        l: u8,
        r: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        self.source.fill(l, r, out, cancel)
    }
    fn classify(&self, k: LodKey) -> NodeClass {
        self.source.classify(k)
    }
    fn subtree_empty(&self, k: LodKey) -> bool {
        self.source.subtree_empty(k)
    }
    fn shape(&self) -> Option<SourceShape> {
        self.source.shape()
    }
}

/// The render snapshot and the CPU forecast must see the same meshes.
pub(crate) fn render(
    sys: &SystemDef,
    id: BodyId,
    engine: &Engine,
) -> Result<(CubeSource, Arc<dyn BaseSource>), Failure> {
    let (src, base) = build(sys, id, engine)?;
    let source: Arc<dyn BaseSource> = match &src {
        CubeSource::Hills(hills) => Arc::new(hills.render_cover()),
        // Only the fixed-camera control bypasses the L4 envelope. The plain cover has
        // its own identity, so neither the mesh nor the disk cache can alias the other.
        #[cfg(test)]
        CubeSource::Land(land) if super::measure::light_cost::whole_cells() => {
            Arc::new(land.cover_from_three())
        }
        CubeSource::Land(land) => crate::scene::generators::land_cover(land),
        CubeSource::Flat(_) => return Ok((src, base)),
    };
    Ok((
        src,
        parameterized(source, &sys.details(id).generator_params),
    ))
}

/// The planes that the far cells of [`render`]'s source are drawn at.
pub(super) fn drawn_planes(source: &CubeSource) -> Option<FarMirror> {
    match source {
        CubeSource::Hills(hills) => hills.far_mirror(),
        CubeSource::Land(land) => land.far_mirror(),
        _ => None,
    }
}

/// The renderer's side of [`render`]: the limit and the coarsest level of the planes that the
/// far cells of that source are drawn at (`VoxelScene::set_object_far_mirror`).
pub(super) fn far_mirror(source: &CubeSource) -> Option<(u8, u8)> {
    let mirror = drawn_planes(source)?;
    Some((mirror.limit_cells(), mirror.through()))
}

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod land_checks;
#[cfg(test)]
mod orbit;

#[cfg(test)]
pub(super) fn staged_engine() -> Engine {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/e6-2b/live/content/base");
    let assets = crate::assets::Assets::load(&[path]).expect("staged land pack");
    Engine {
        pack: crate::content_check::Pack::Live,
        tables: Arc::new(assets.tables().clone()),
        assets,
        jobs: cp_jobs::JobSystem::standard("land"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_land_file_must_belong_to_the_pack() {
        let mut params = ParamTable(Default::default());
        assert!(land_file(&params).is_err());
        for file in [
            "",
            ".toml",
            "../a.toml",
            "dir\\a.toml",
            "a.toml:stream",
            "a",
            "C:/a.toml",
        ] {
            params
                .0
                .insert("file".into(), ParamValue::String(file.into()));
            assert!(land_file(&params).is_err(), "{file}");
        }
        params
            .0
            .insert("file".into(), ParamValue::String("heimat.toml".into()));
        assert_eq!(land_file(&params).unwrap(), "heimat.toml");
        params.0.insert("typo".into(), ParamValue::Boolean(false));
        assert!(land_file(&params).is_err());
    }

    #[test]
    #[ignore = "requires staged land pack"]
    #[allow(clippy::print_stderr)] // Report the eye used for the staged shots.
    fn staged_land_matches_the_pack_on_both_sources() {
        use crate::scene::cube::{HEIMAT, load_body};
        use cp_core::{face::Face, math::IVec3};
        let engine = staged_engine();
        let pack = &engine.assets.packs()[0];
        let (sys, home) = load_body(&pack.join("systems"), HEIMAT).unwrap();
        let (plain, world) = build(&sys, home, &engine).unwrap();
        let (draw, render) = super::render(&sys, home, &engine).unwrap();
        let CubeSource::Land(land) = &plain else {
            panic!("expected cube_land")
        };
        assert_eq!(world.identity().seed, 14159);
        assert_eq!(plain.base().identity(), draw.base().identity());
        assert_ne!(world.identity(), render.identity());
        let cover = land.cover_from_three();
        assert!(!cover.covers(2) && cover.covers(3));
        assert_eq!(far_mirror(&draw).is_some(), cover.mirrors_planes());
        let (face, u, v) = plain.start_point();
        assert_eq!(face, Face::PosZ);
        let cube = sys.body(home).cube().unwrap();
        let feet = crate::universe::worlds::surface_point(cube, &plain, face, u, v, 0.);
        let cell = cube.body_to_lattice(feet).floor().as_ivec3();
        let region = IAabb::from_min_size(cell - IVec3::Z, IVec3::new(1, 1, 4));
        let mut a = [BlockStateId::AIR; 4];
        let mut b = a;
        world.fill(0, region, &mut a, &|| false).unwrap();
        render.fill(0, region, &mut b, &|| false).unwrap();
        assert_eq!(a, b);
        assert!(!a[0].is_air() && a[1..].iter().all(|s| s.is_air()));
        assert_eq!(a[0], land.palette(face).grass);
        eprintln!(
            "Heimat S {feet:?} eye {:?}",
            feet + 1.7 * cp_core::math::DVec3::Z
        );
        for id in sys
            .ids()
            .filter(|&id| id != home && sys.body(id).cube().is_some())
        {
            assert_eq!(
                super::render(&sys, id, &engine).unwrap().0.generator(),
                CubeGenerator::Hills
            );
        }
        crate::universe::worlds::Worlds::without_scene(&engine).unwrap();
    }
}
