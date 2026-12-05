//! E3's post-route generation sample across the drawn E4 grids, outside the paced loop.
use super::{Session, failure};
use crate::{
    Failure,
    bench::{
        schema2::GenerationSample,
        stream::{GENERATION_CHUNKS, GENERATION_FAMILIES},
    },
    scene::stream_glue::upload_ranges,
    universe::Worlds,
};
use cp_core::ids::GridId;
use cp_mesh::{Layer, MeshInput, Mesher};
use std::{collections::BTreeSet, time::Instant};

pub(super) fn sample(s: &Session, world: &Worlds) -> Result<GenerationSample, Failure> {
    let mut keys = Vec::new();
    for (i, w) in world.worlds.iter().enumerate() {
        keys.extend(
            s.scene
                .streamer()
                .drawn(GridId::Body(w.id))
                .into_iter()
                .filter(|leaf| leaf.regular_quads > 0 && leaf.key.level <= 6)
                .map(|leaf| (i, leaf.key)),
        );
    }
    let mut out = GenerationSample::default();
    let ms = |begin: Instant| begin.elapsed().as_secs_f64() * 1000.;
    let mut mesher = Mesher::new();
    let mut parents = BTreeSet::new();
    let step = (keys.len() / GENERATION_CHUNKS).max(1);
    for &(i, key) in keys.iter().step_by(step).take(GENERATION_CHUNKS) {
        let snap = &world.worlds[i].snapshot;
        let begin = Instant::now();
        let _ = snap.classify(key);
        out.classify_ms.push(ms(begin));
        let begin = Instant::now();
        let padded = snap.sample_padded(key);
        out.fill_ms.push(ms(begin));
        let begin = Instant::now();
        let mesh = mesher
            .mesh(&MeshInput {
                cells: padded.cells(),
                authored: padded.authored(),
                level: key.level,
                tables: s.engine.assets.mesh_tables(),
            })
            .map_err(failure)?;
        out.mesh_ms.push(ms(begin));
        out.uploaded_quads += upload_ranges(&mesh).0.len() as u64;
        out.wall_quads +=
            (mesh.layer(Layer::Opaque).wall_len() + mesh.layer(Layer::Fluid).wall_len()) as u64;
        if let Some(parent) = key.parent() {
            parents.insert((i, parent));
        }
    }
    let mut scratch = cp_voxel::FamilyScratch::new();
    for (i, p) in parents.into_iter().take(GENERATION_FAMILIES) {
        let begin = Instant::now();
        let children = world.worlds[i]
            .snapshot
            .try_sample_padded_family(p, &|| false, &mut scratch)
            .map_err(|_| failure("generation sample cancelled"))?;
        out.family_ms_per_child.push(ms(begin) / 8.);
        for child in children {
            scratch.recycle(child);
        }
    }
    Ok(out)
}
