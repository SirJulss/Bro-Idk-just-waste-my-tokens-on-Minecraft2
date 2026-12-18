//! Ephemeral, shot-only inputs for the E5 showcase (LICHT §11).
//! No world save is opened. The edited snapshot belongs to the capture session.

use super::{
    RouteSample, UniverseCamera, UniverseScene, ViewMode, route::camera, worlds::surface_point,
};
use crate::{Failure, scene::generators::CubeSource, stage::Engine};
use cp_core::{
    det,
    ids::{BlockStateId, BodyId, GridId},
    math::DVec3,
};
use cp_universe::{CubeDef, RefFrame, SimTime};
use cp_voxel::{CellEdit, VoxelWorld, WorldConfig};
use std::sync::Arc;

#[cfg(test)]
mod tests;

pub(super) struct Cave {
    pub(super) mouth: DVec3,
    pub(super) inward: DVec3,
    pub(super) right: DVec3,
    pub(super) up: DVec3,
    slope: f64,
}

impl Cave {
    pub(super) fn find(cube: &CubeDef, source: &CubeSource) -> Result<Self, Failure> {
        let (face, a, b) = source.start_point();
        let up = face.normal().as_dvec3();
        let u = face.u_dir().as_dvec3();
        let v = face.v_dir().as_dvec3();
        // Euclidean distance first, then chart coordinates as a deterministic
        // tie-breaker. Search column centres rather than rounded angular rays.
        let mut offsets = Vec::new();
        for i in -300..=300 {
            for j in -300..=300 {
                let d2 = i * i + j * j;
                if d2 <= 300 * 300 {
                    offsets.push((d2, i, j));
                }
            }
        }
        offsets.sort_unstable();
        // The level-zero voxel surface has metre-wide treads. Measure the
        // local rise of the actual first two columns, on the same grid as
        // the tunnel and its roof, without smoothing the slope over 4 m.
        let ground = |p: DVec3| {
            surface_point(cube, source, face, p[face.u_axis()], p[face.v_axis()], 0.0).dot(up)
                - cube.half_edge()
        };
        let threshold = det::tan(30f64.to_radians());
        let mut steep = 0;
        let mut best_cover = f64::NEG_INFINITY;
        for (_, i, j) in offsets {
            let x = a.floor() + 0.5 + f64::from(i);
            let y = b.floor() + 0.5 + f64::from(j);
            let mouth = surface_point(cube, source, face, x, y, 0.0);
            let base = mouth.dot(up) - cube.half_edge();
            if base < cube.sea_level + 1.0 || (x - a) * (x - a) + (y - b) * (y - b) > 90000.0 {
                continue;
            }
            for inward in [u, -u, v, -v] {
                let slope = ground(mouth + inward) - base;
                if slope < threshold {
                    continue;
                }
                steep += 1;
                let right = up.cross(inward);
                // A hillside must actually cover the eye and the chamber.
                // Leave one complete voxel of roof above the carved air.
                let mut cover = f64::INFINITY;
                for i in 8..26 {
                    let (width, height) = Self::dimensions(i);
                    let ceiling = Self::floor(i) + f64::from(height);
                    for side in -width / 2..width / 2 {
                        let h = ground(mouth + inward * f64::from(i) + right * f64::from(side));
                        cover = det::min(cover, h - base - ceiling);
                    }
                    if cover <= best_cover {
                        break;
                    }
                }
                best_cover = det::max(best_cover, cover);
                if cover >= 1.0 {
                    return Ok(Self {
                        mouth,
                        inward,
                        right,
                        up,
                        slope,
                    });
                }
            }
        }
        Err(Failure::new(format!(
            "no hillside within 300 m of S can cover the test cave ({steep} rises, best cover {best_cover} m)",
        )))
    }

    fn point(&self, depth: f64, side: f64, height: f64) -> DVec3 {
        self.mouth + self.inward * depth + self.right * side + self.up * height
    }

    pub(super) fn floor(i: i32) -> f64 {
        // The lintel of the three-metre opening stands one metre above
        // the original hillside. Start the invert two metres below it to
        // allow a continuous rock roof, including the six-metre chamber.
        -2.0 - (f64::from(i.min(20)) * det::tan(5f64.to_radians())).round()
    }

    fn dimensions(i: i32) -> (i32, i32) {
        if i < 20 { (4, 3) } else { (6, 6) }
    }

    fn edits(&self, cube: &CubeDef, lava: BlockStateId) -> Vec<CellEdit> {
        let mut edits = Vec::new();
        for i in 0..26 {
            let (width, height) = Self::dimensions(i);
            for j in -width / 2..width / 2 {
                let cell = |k| {
                    cube.body_to_lattice(self.point(
                        f64::from(i),
                        f64::from(j),
                        Self::floor(i) + f64::from(k) + 0.5,
                    ))
                    .floor()
                    .as_ivec3()
                };
                for k in 0..height {
                    edits.push(CellEdit {
                        cell: cell(k),
                        state: BlockStateId::AIR,
                    });
                }
                // G1 frames both the mouth and the pool from 10 m inside.
                // Place the pool to the side of that line of sight on the
                // entrance side of the eye. The chamber starts at metre 20.
                if (6..8).contains(&i) && (0..2).contains(&j) {
                    edits.push(CellEdit {
                        cell: cell(-1),
                        state: lava,
                    });
                }
            }
        }
        edits
    }

    fn camera(&self, home: BodyId) -> UniverseCamera {
        let position = self.point(10.0, -0.5, Self::floor(10) + 1.7);
        camera(
            RefFrame::Body(home),
            position,
            -self.inward + self.right * 0.1 - self.up * 0.22,
            self.up,
        )
    }
}

/// Prepare the cave only in a fresh capture session. The next stream update
/// consumes the receipt in its normal §6.5 edit group. Remeasure Heimat's
/// eight roots from that exact snapshot before the first exposure evaluation.
pub(super) fn cave(
    scene: &mut UniverseScene,
    engine: &Engine,
    time: SimTime,
) -> Result<RouteSample, Failure> {
    let home = scene.world.home;
    let body = scene
        .world
        .worlds
        .iter_mut()
        .find(|w| w.id == home)
        .ok_or_else(|| Failure::new("missing Home terrain"))?;
    if body.snapshot.sequence() != 0 || !scene.fixture_edits.is_empty() {
        return Err(Failure::new(
            "the cave requires an unedited capture session",
        ));
    }
    let cave = Cave::find(&body.cube, &body.source)?;
    let lava = engine
        .assets
        .registry()
        .state("cubeplanet:lava")
        .ok_or_else(|| Failure::new("the cave requires the base pack lava state"))?;
    let edits = cave.edits(&body.cube, lava);
    let mut world = VoxelWorld::new(
        body.snapshot.base().clone(),
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(body.cube.root_level()),
    );
    let receipt = world.apply(&edits);
    if receipt.rejected != 0 || receipt.changed_cells != edits.len() {
        return Err(Failure::new("the cave edit group was incomplete"));
    }
    let snapshot = Arc::new(world.snapshot());
    let failed = scene.world.backend.measure_roots(
        &engine.jobs,
        engine.assets.mesh_tables(),
        &[(GridId::Body(home), snapshot.as_ref())],
    );
    if let Some((key, why)) = failed.first() {
        return Err(Failure::new(format!(
            "cave D19 root {key:?} failed ({why})"
        )));
    }
    log::info!(
        "E5 cave mouth {:?}, slope {:.1} degrees, {} edited cells",
        cave.mouth,
        det::atan(cave.slope).to_degrees(),
        edits.len()
    );
    body.snapshot = snapshot;
    scene.fixture_edits.push(receipt);
    Ok(RouteSample {
        time,
        camera: cave.camera(home),
        view: ViewMode::Eye,
        observer: None,
    })
}
