//! Select a daylight overlook from the same level-zero generator and palette as the scene.
use super::{
    super::{UniverseCamera, generators, route::camera},
    poses::daylight_face,
};
use crate::{Failure, scene::generators::CubeSource, stage::Engine};
use cp_core::{
    face::Face,
    ids::{BlockStateId, BodyId},
    math::{DVec3, IAabb, IVec3},
};
use cp_universe::{CubeDef, RefFrame, SimTime, SystemDef};
use cp_voxel::BaseSource;

pub(super) struct Ground {
    pub camera: UniverseCamera,
    pub elevation: f64,
    pub relief: f64,
    pub widened: bool,
}

struct Terrain<'a> {
    cube: &'a CubeDef,
    source: CubeSource,
    face: Face,
}

impl Terrain<'_> {
    fn height(&self, p: DVec3) -> f64 {
        let r = self.cube.half_edge();
        let col = |i: usize| p[i].floor().clamp(-r, r - 1.) + 0.5;
        let h =
            self.source
                .surface_height(self.face, col(self.face.u_axis()), col(self.face.v_axis()));
        (h.max(self.cube.sea_level) - 0.5).ceil()
    }

    fn air(&self, voxels: &dyn BaseSource, p: DVec3) -> bool {
        let at = self.cube.body_to_lattice(p).floor().as_ivec3();
        let mut cell = [BlockStateId::AIR];
        voxels
            .fill(0, IAabb::from_min_size(at, IVec3::ONE), &mut cell, &|| {
                false
            })
            .expect("tour samples never cancel");
        cell[0] == BlockStateId::AIR
    }
}

pub(super) fn relief_target(radius: f64) -> f64 {
    (0.006 * radius).max(10.)
}

const RAYS: usize = 32;
// At 60° vertical FOV and 16:9 the half-width is 45.75°.
const HALF_FAN: usize = 4;

fn fan(heading: usize) -> impl Iterator<Item = usize> {
    (0..=2 * HALF_FAN).map(move |k| (heading + RAYS + k - HALF_FAN) % RAYS)
}

#[derive(Clone, Copy)]
struct Candidate {
    eye: DVec3,
    heading: usize,
    elevation: f64,
    relief: f64,
}
fn elevation_miss(e: f64) -> f64 {
    (25. - e).max(e - 40.).max(0.)
}

/// Count only slopes visible above nearer samples. Views into a bank get no
/// credit for a deep valley hidden behind it. The result is a drop in metres.
fn visible_drop(terrain: &Terrain<'_>, eye: DVec3, ray: DVec3) -> f64 {
    let r = terrain.cube.half_edge();
    let eye_height = eye.dot(terrain.face.normal().as_dvec3()) - r;
    let mut skyline = f64::NEG_INFINITY;
    let mut depth = 0_f64;
    for d in [
        3.,
        12.,
        30.,
        0.025 * r,
        0.05 * r,
        0.10 * r,
        0.20 * r,
        0.35 * r,
    ] {
        let p = eye + ray * d;
        if p[terrain.face.u_axis()].abs() >= r || p[terrain.face.v_axis()].abs() >= r {
            break;
        }
        let delta = terrain.height(p) - eye_height;
        let slope = delta / d;
        if slope >= skyline {
            depth = depth.max(-delta);
            skyline = slope;
        }
    }
    depth
}

fn search_region(
    terrain: &Terrain<'_>,
    centre: DVec3,
    rays: &[DVec3; RAYS],
    sun: DVec3,
    gravity: &cp_universe::GravityField,
    voxels: &dyn BaseSource,
) -> Option<Candidate> {
    let r = terrain.cube.half_edge();
    let n = terrain.face.normal().as_dvec3();
    let step = (0.03 * r).min(300.);
    let mut candidates = Vec::new();
    for i in -3..=3 {
        for j in -3..=3 {
            let p = centre + step * (f64::from(i) * rays[0] + f64::from(j) * rays[RAYS / 4]);
            let mut eye = p.floor() + 0.5;
            eye[terrain.face.axis()] = 0.;
            if eye.abs().max_element() + 31. >= r {
                continue;
            }
            eye += n * (r + terrain.height(eye) + 1.7);
            let elevation = gravity
                .up(eye)
                .dot((sun - eye).normalize())
                .asin()
                .to_degrees();
            let drops = rays.map(|ray| visible_drop(terrain, eye, ray));
            for heading in (0..RAYS).step_by(2) {
                let relief =
                    fan(heading).map(|k| drops[k]).sum::<f64>() / (2 * HALF_FAN + 1) as f64;
                candidates.push(Candidate {
                    eye,
                    heading,
                    elevation,
                    relief,
                });
            }
        }
    }
    candidates.sort_by(|a, b| {
        elevation_miss(a.elevation)
            .total_cmp(&elevation_miss(b.elevation))
            .then(b.relief.total_cmp(&a.relief))
    });
    candidates.into_iter().find(|c| {
        terrain.air(voxels, c.eye)
            && fan(c.heading)
                .all(|k| (1..=30).all(|d| terrain.air(voxels, c.eye + f64::from(d) * rays[k])))
    })
}

pub(super) fn choose(
    sys: &SystemDef,
    id: BodyId,
    time: SimTime,
    engine: &Engine,
) -> Result<Ground, Failure> {
    let cube = sys
        .body(id)
        .cube()
        .ok_or_else(|| Failure::new("missing tour terrain"))?;
    let sun = sys
        .body_frame_at(id, time)
        .point_to_body(sys.sun_pose(time).centre);
    let (face, _) = daylight_face(sun.normalize());
    let (source, voxels) = generators::build(sys, id, engine)?;
    let terrain = Terrain { cube, source, face };
    let gravity = sys.gravity(id);
    let r = cube.half_edge();
    let rays = std::array::from_fn(|k| {
        let (s, c) = (std::f64::consts::TAU * k as f64 / RAYS as f64).sin_cos();
        face.u_dir().as_dvec3() * c + face.v_dir().as_dvec3() * s
    });
    // Rank regions by local height range, so a high but level plateau is not
    // the default start. Search additional regions for flat or occluded views.
    let regions = |extent: i32, spacing: f64| {
        let mut regions = Vec::new();
        for i in -extent..=extent {
            for j in -extent..=extent {
                let p = (f64::from(i) * rays[0] + f64::from(j) * rays[RAYS / 4]) * (spacing * r);
                let mut low = terrain.height(p);
                let mut high = low;
                for k in (0..RAYS).step_by(4) {
                    let h = terrain.height(p + rays[k] * (0.09 * r));
                    high = high.max(h);
                    low = low.min(h);
                }
                regions.push((p, high - low));
            }
        }
        regions.sort_by(|a, b| b.1.total_cmp(&a.1));
        regions
    };
    let mut best: Option<Candidate> = None;
    let mut widened = false;
    // The finer survey reaches the outer 20% of the face and picks up narrow
    // ridges missed by the interior survey. Only build it when necessary.
    'survey: for (extent, spacing, limit) in [(3, 0.25, 1), (12, 0.078, 24)] {
        widened = extent > 3;
        for (centre, _) in regions(extent, spacing).into_iter().take(limit) {
            if let Some(c) = search_region(&terrain, centre, &rays, sun, gravity, &*voxels) {
                if best.is_none_or(|b| {
                    elevation_miss(c.elevation) < elevation_miss(b.elevation)
                        || (elevation_miss(c.elevation) == elevation_miss(b.elevation)
                            && c.relief > b.relief)
                }) {
                    best = Some(c);
                }
                if elevation_miss(c.elevation) == 0. && c.relief >= relief_target(r) {
                    break 'survey;
                }
            }
        }
    }
    let c =
        best.ok_or_else(|| Failure::new("no clear ground panorama in the daylight face search"))?;
    let up = gravity.up(c.eye);
    let dir = rays[c.heading];
    Ok(Ground {
        camera: camera(RefFrame::Body(id), c.eye, dir - up * dir.dot(up), up),
        elevation: c.elevation,
        relief: c.relief,
        widened,
    })
}
