//! Resolve generator parameters and palette roles at the content boundary.
use super::failure;
use crate::{
    Failure,
    scene::generators::{CubeGenerator, CubeSource, cube_shape, cube_source_with, relief_scale},
    stage::Engine,
};
use cp_core::ids::BodyId;
use cp_core::{
    coords::LodKey,
    face::{Face, Orientation},
    hash::hash_combine,
    ids::BlockStateId,
    math::IAabb,
};
use cp_universe::{ParamTable, ParamValue, SystemDef};
use cp_voxel::{BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape};
use cp_worldgen::{
    CubeFlatSource, CubeHillsConfig, CubeHillsSource, CubePalettes, FarMirror, PaletteKeys,
    PaletteRole, TerrainPalette,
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

pub(super) fn build(
    sys: &SystemDef,
    id: BodyId,
    engine: &Engine,
) -> Result<(CubeSource, Arc<dyn BaseSource>), Failure> {
    let body = sys.body(id);
    let params = &sys.details(id).generator_params;
    let reg = engine.assets.registry();
    let flags = &engine.tables.flags;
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
    let mut faces = Vec::new();
    for face in Face::ALL {
        let base = TerrainPalette::resolve(&keys, |k| reg.state(k)).map_err(failure)?;
        let rotated = PaletteKeys {
            keys: core::array::from_fn(|i| {
                reg.state_key(
                    reg.rotated(base.state(PaletteRole::ALL[i]), Orientation::from_up(face)),
                )
            }),
        };
        faces.push(TerrainPalette::resolve(&rotated, |k| reg.state(k)).map_err(failure)?);
    }
    let palettes = CubePalettes {
        faces: faces.try_into().expect("six faces"),
    };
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
    let source = src.base();
    let mut identity = source.identity().clone();
    identity.macro_hash = hash_combine(identity.macro_hash, params.hash());
    Ok((src, Arc::new(Parameterized { identity, source })))
}
struct Parameterized {
    source: Arc<dyn BaseSource>,
    identity: GeneratorIdentity,
}
impl BaseSource for Parameterized {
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
pub(super) fn render(
    sys: &SystemDef,
    id: BodyId,
    engine: &Engine,
) -> Result<(CubeSource, Arc<dyn BaseSource>), Failure> {
    let (src, base) = build(sys, id, engine)?;
    let CubeSource::Hills(hills) = &src else {
        return Ok((src, base));
    };
    let source = Arc::new(hills.render_cover());
    let mut identity = source.identity().clone();
    let params = &sys.details(id).generator_params;
    if !params.0.is_empty() {
        identity.macro_hash = hash_combine(identity.macro_hash, params.hash());
    }
    Ok((src, Arc::new(Parameterized { identity, source })))
}

/// The planes that the far cells of [`render`]'s source are drawn at.
pub(super) fn drawn_planes(source: &CubeSource) -> Option<FarMirror> {
    match source {
        CubeSource::Hills(hills) => hills.far_mirror(),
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
