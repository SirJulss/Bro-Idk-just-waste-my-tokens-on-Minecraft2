//! Check one frozen multi-grid cut at each active E3 dither threshold.
//!
//! L19 (UNIVERSUM.md §14): the raw count of enclosed background pixels stays reported. Each
//! of them is classified by its own ray against the level-0 voxel occupancy of every drawn
//! body: a ray that meets an occupied voxel is a crack (gated), a free ray an aperture.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    json::Json,
    metrics::{CrackUnion, enclosed_background_mask, is_back_face, overdrawn_mask},
    probe::holes::check_thresholds,
    universe::{
        RouteSample, UniverseCamera, UniverseFrameReport, Worlds, generators::drawn_planes,
    },
};
use cp_core::{
    block::BlockFlags,
    coords::LodKey,
    ids::GridId,
    math::{DVec3, IVec3},
};
use cp_render::{
    debug_view::DebugView,
    voxel::{FrameInput, Lighting},
};
use cp_stream::{FadeCmd, FadeRole};
use cp_universe::RefFrame;
use cp_voxel::VoxelSnapshot;
use cp_worldgen::FarMirror;
use std::collections::BTreeMap;

/// Separate caps for reported cracks and logged back faces per inspected frame.
const SAMPLES_PER_FRAME: usize = 6;

#[test]
fn e5_g6_c28_caps_only_the_e5_case_list() {
    assert_eq!(crack_sample_limit(None), 6);
    assert_eq!(
        crack_sample_limit(Some(cp_render::settings::Tier::High)),
        4096
    );
}

fn crack_sample_limit(tier: Option<cp_render::settings::Tier>) -> usize {
    if tier.is_some() {
        4096
    } else {
        SAMPLES_PER_FRAME
    }
}

/// One observation from the Holes colour and depth readbacks of the same render.
struct BackFace {
    index: usize,
    threshold: u8,
    jitter: [f32; 2],
    frame: u64,
    depth: f32,
}

impl BackFace {
    fn distance(&self, ray: DVec3) -> Option<f64> {
        // Undo the reversed-Z multiplier HOLES_BACK_BIAS in gbuffer.wgsl.
        let near = f64::from(cp_core::math::Z_NEAR) * (1.0 - 1e-4);
        let d = f64::from(self.depth) * -ray.z;
        (d.is_finite() && d > 0.0).then(|| near / d)
    }
}

/// Keep the first observation per pixel, in threshold order, independently of CrackUnion.
fn sample_back_faces(
    samples: &mut Vec<BackFace>,
    rgba: &[u8],
    depth: &[f32],
    threshold: u8,
    jitter: [f32; 2],
    frame: u64,
) {
    let (pixels, _) = rgba.as_chunks::<4>();
    for (index, (&pixel, &depth)) in pixels.iter().zip(depth).enumerate() {
        if samples.len() == SAMPLES_PER_FRAME {
            break;
        }
        if is_back_face(pixel) && !samples.iter().any(|s| s.index == index) {
            samples.push(BackFace {
                index,
                threshold,
                jitter,
                frame,
                depth,
            });
        }
    }
}

/// The enclosed background pixels of one frame over all thresholds, classified.
#[derive(Default)]
pub(super) struct Inspection {
    pub union: CrackUnion,
    /// Enclosed pixels whose ray meets occupied level-0 voxels of a drawn body.
    pub cracks: usize,
    /// Cracks whose ray also meets an occupied cell in the voxel data of a chunk the cut
    /// shows: geometry that should have been drawn. The others differ from level 0 only by
    /// the coarser representation of their level of detail.
    pub in_shown_data: usize,
    /// Enclosed pixels whose ray stays free in every drawn body.
    pub apertures: usize,
    /// The first cracks of this frame: pixel, body, distance and the drawn chunk there.
    pub samples: Vec<Json>,
    /// Log only. The report keeps the full union count and its existing schema.
    pub back_faces: Vec<String>,
}

/// Entry and exit distance of a ray through a box, if it passes through it ahead of the origin.
fn slab(origin: DVec3, dir: DVec3, lo: DVec3, hi: DVec3) -> Option<(f64, f64)> {
    let mut near = 0.0_f64;
    let mut far = f64::INFINITY;
    for k in 0..3 {
        if dir[k].abs() < 1e-14 {
            if origin[k] < lo[k] || origin[k] > hi[k] {
                return None;
            }
            continue;
        }
        let a = (lo[k] - origin[k]) / dir[k];
        let b = (hi[k] - origin[k]) / dir[k];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some((near, far))
}

/// The first occupied level-0 voxel on the ray (lattice metres, unit `dir`) below `key`:
/// its distance and cell. Empty subtrees are skipped without generating cells.
fn first_hit(
    snapshot: &VoxelSnapshot,
    key: LodKey,
    origin: DVec3,
    dir: DVec3,
    best: &mut Option<(f64, IVec3)>,
) {
    let lo = key.origin_voxel().as_dvec3();
    let hi = lo + DVec3::splat(f64::from(key.chunk_extent()));
    let Some((near, far)) = slab(origin, dir, lo, hi) else {
        return;
    };
    if best.is_some_and(|(d, _)| d <= near) || snapshot.subtree_empty(key) {
        return;
    }
    if key.level == 0 {
        let start = (near - 1e-6).max(0.0);
        if let Some(hit) = snapshot.raycast(origin + dir * start, dir, far - start + 1e-6) {
            let cell = hit.cell;
            let inside = cell.as_dvec3().cmpge(lo).all() && cell.as_dvec3().cmplt(hi).all();
            let d = start + hit.distance;
            if inside && best.is_none_or(|(old, _)| d < old) {
                *best = Some((d, cell));
            }
        }
        return;
    }
    let mut children: Vec<_> = key
        .children()
        .into_iter()
        .filter_map(|child| {
            let lo = child.origin_voxel().as_dvec3();
            let hi = lo + DVec3::splat(f64::from(child.chunk_extent()));
            slab(origin, dir, lo, hi).map(|(near, _)| (near, child))
        })
        .collect();
    children.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, child) in children {
        first_hit(snapshot, child, origin, dir, best);
    }
}

/// A cube body whose coarse seas the renderer lowers to the sea level: its lattice centre and
/// reference radius (the G-buffer vertex shader moves a fluid corner that stands too high above
/// the sea level of its face down to it).
#[derive(Clone, Copy)]
struct Sea {
    centre: DVec3,
    radius: f64,
}

/// How far (m) the G-buffer vertex shader lowers a water top of `level` that stands `above`
/// metres over the sea level of the render frame's body (`water_drop` in gbuffer.wgsl).
fn water_drop(above: f64, level: u8) -> f64 {
    let cell = f64::from(1_u32 << level);
    let reach = above <= 0.5 * cell || (level >= 4 && above < cell);
    if level > 0 && above > 0.0 && reach {
        above
    } else {
        0.0
    }
}

/// The lattice coordinate at which the renderer draws the plane `plane` of `level`: the far
/// levels draw the planes above a body's negative faces further in (UNIVERSUM.md L29).
fn drawn(mirror: Option<FarMirror>, level: u8, plane: i32) -> f64 {
    f64::from(mirror.map_or(plane, |m| m.place(level, plane)))
}

/// The box in which chunk `key` is drawn (lattice metres).
fn drawn_box(mirror: Option<FarMirror>, key: LodKey) -> (DVec3, DVec3) {
    let lo = key.origin_voxel();
    let hi = lo + IVec3::splat(key.chunk_extent());
    let place = |p: IVec3| DVec3::from_array(p.to_array().map(|v| drawn(mirror, key.level, v)));
    (place(lo), place(hi))
}

/// The first occupied cell of chunk `key` at its own level on the ray (lattice metres): the
/// distance at which the ray enters what the chunk's mesh stands for, where `mirror` draws it.
fn chunk_hit(
    snapshot: &VoxelSnapshot,
    key: LodKey,
    origin: DVec3,
    dir: DVec3,
    mirror: Option<FarMirror>,
    sea: Option<Sea>,
) -> Option<f64> {
    let lo = key.origin_voxel();
    let cell = f64::from(key.cell_size());
    let plane = |k: usize, i: i32| drawn(mirror, key.level, lo[k] + i * key.cell_size());
    // The cell `0..32` of axis `k` that is drawn over the coordinate `q`. A plane moves by less
    // than a cell and inwards only, so it is the cell of the lattice or the one before it.
    let cell_at = |k: usize, q: f64| {
        let i = ((q - f64::from(lo[k])) / cell).floor() as i32;
        (i - i32::from(q < plane(k, i))).clamp(0, 31)
    };
    let (drawn_lo, drawn_hi) = drawn_box(mirror, key);
    let (near, far) = slab(origin, dir, drawn_lo, drawn_hi)?;
    let chunk = snapshot.sample(key);
    let mut t = near;
    while t <= far {
        // The stretch of the ray up to the next cell boundary, and the cell that holds it.
        let p = origin + dir * t;
        let mut next = far;
        for k in 0..3 {
            if dir[k].abs() < 1e-14 {
                continue;
            }
            let ahead = p[k] + 1e-9 * cell * dir[k].signum();
            let edge = plane(k, cell_at(k, ahead) + i32::from(dir[k] > 0.0));
            let step = (edge - p[k]) / dir[k];
            if step > 0.0 {
                next = next.min(t + step);
            }
        }
        let middle = origin + dir * (0.5 * (t + next));
        let mid = IVec3::from_array([0, 1, 2].map(|k| cell_at(k, middle[k])));
        let state = chunk.get(cp_core::coords::cell_index(
            mid.x as u8,
            mid.y as u8,
            mid.z as u8,
        ));
        let mut occupied = !state.is_air();
        if occupied
            && key.level > 0
            && let Some(sea) = sea
            && snapshot
                .tables()
                .flags_of(state)
                .contains(BlockFlags::FLUID)
        {
            let c = lo.as_dvec3() + (mid.as_dvec3() + 0.5) * cell - sea.centre;
            let axis = (0..3)
                .max_by(|&a, &b| c[a].abs().total_cmp(&c[b].abs()))
                .expect("three axes");
            let outer = plane(axis, mid[axis] + i32::from(c[axis] > 0.0));
            let own = (outer - sea.centre[axis]).abs() - sea.radius;
            let inner = (0..3)
                .filter(|&k| k != axis)
                .all(|k| c[k].abs() - sea.radius <= -cell);
            if inner && water_drop(own, key.level) > 0.0 {
                // This cell's water is drawn up to the sea level only.
                let altitude =
                    |t: f64| ((origin + dir * t)[axis] - sea.centre[axis]).abs() - sea.radius;
                occupied = altitude(t).min(altitude(next)) <= 0.0;
            }
        }
        if occupied {
            return Some(t);
        }
        if next <= t {
            break;
        }
        t = next;
    }
    None
}

/// The nearest occupied level-0 voxel of any drawn body on the ray of a pixel.
struct Rays<'a> {
    terrain: &'a Worlds,
    /// Per drawn body: the camera in its frame (lattice position, orientation).
    bodies: Vec<(usize, DVec3, cp_core::math::DQuat)>,
    focal: f64,
    /// The render frame of the inspected image.
    frame: RefFrame,
}

impl<'a> Rays<'a> {
    fn new(
        s: &Session,
        terrain: &'a Worlds,
        time: cp_universe::SimTime,
        c: UniverseCamera,
    ) -> Self {
        let sys = s.scene.system();
        let frames = sys.frames_at(time);
        let bodies = terrain
            .worlds
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                s.scene
                    .stats()
                    .grids
                    .iter()
                    .any(|g| g.grid == GridId::Body(w.id) && g.draw)
            })
            .map(|(i, w)| {
                let local = c.in_frame(RefFrame::Body(w.id), sys, &frames);
                (i, w.cube.body_to_lattice(local.position), local.orientation)
            })
            .collect();
        Self {
            terrain,
            bodies,
            focal: 0.5 * f64::from(SIZE.1) / (c.fov_y * 0.5).tan(),
            frame: c.frame,
        }
    }

    /// The camera-space ray of pixel `index` of a frame with the sub-pixel offset `jitter`.
    fn ray(&self, index: usize, jitter: [f32; 2]) -> DVec3 {
        let x = (index % SIZE.0 as usize) as f64 + 0.5;
        let y = (index / SIZE.0 as usize) as f64 + 0.5;
        let cx = f64::from(SIZE.0) * 0.5 + f64::from(jitter[0]);
        let cy = f64::from(SIZE.1) * 0.5 + f64::from(jitter[1]);
        DVec3::new((x - cx) / self.focal, (cy - y) / self.focal, -1.0).normalize()
    }

    /// Depth gives a point, not the identity of the quad. At a shared boundary report
    /// every nearby resident chunk that kept this threshold, including both sides.
    fn describe_back_face(&self, s: &Session, sample: &BackFace) -> String {
        let x = sample.index % SIZE.0 as usize;
        let y = sample.index / SIZE.0 as usize;
        let pixel = format!(
            "pixel=({x},{y}) threshold={} render_frame={} jitter={:?} depth={:?}",
            sample.threshold, sample.frame, sample.jitter, sample.depth
        );
        let ray = self.ray(sample.index, sample.jitter);
        let Some(distance) = sample.distance(ray) else {
            return format!("{pixel} distance_m=unknown");
        };
        let mut candidates = Vec::new();
        let clock = s.scene.clock_ms();
        // Allow for sub-metre projection rounding and face edges on chunk boundaries.
        let tolerance = DVec3::splat(0.05 + distance * 1e-6);
        for &(i, origin, orientation) in &self.bodies {
            let w = &self.terrain.worlds[i];
            let point = origin + (orientation * ray).normalize() * distance;
            let mirror = drawn_planes(&w.source);
            for chunk in s.scene.streamer().drawn(GridId::Body(w.id)) {
                if !chunk.resident || !chunk.display.fade.keeps(sample.threshold, clock) {
                    continue;
                }
                let (lo, hi) = drawn_box(mirror, chunk.key);
                if point.cmpge(lo - tolerance).all() && point.cmple(hi + tolerance).all() {
                    candidates.push(format!(
                        "body={} approx_lattice_m={:.4?} chunk=L{}{:?} walls={:#04x}",
                        s.scene.system().body(w.id).key.as_str(),
                        point.to_array(),
                        chunk.key.level,
                        chunk.key.pos.to_array(),
                        chunk.display.walls.0
                    ));
                }
            }
        }
        format!(
            "{pixel} approx_distance_m={distance:.4} candidates=[{}]",
            candidates.join(", ")
        )
    }

    /// The distance (m) at which the ray meets an occupied cell of a chunk the live cut of
    /// body `body` shows, in that chunk's own voxel data: the geometry its mesh stands for.
    /// `threshold` is the uniform dither threshold of the image: a fading family shows there
    /// either as its parent or as its children.
    fn shown_hit(
        &self,
        s: &Session,
        body: usize,
        index: usize,
        (jitter, threshold): ([f32; 2], u8),
    ) -> Option<f64> {
        let &(_, origin, orientation) = self.bodies.iter().find(|b| b.0 == body)?;
        let w = &self.terrain.worlds[body];
        let dir = (orientation * self.ray(index, jitter)).normalize();
        let clock = s.scene.clock_ms();
        // Only the body of the render frame has its seas lowered.
        let sea = (self.frame == RefFrame::Body(w.id)).then(|| Sea {
            centre: DVec3::splat(f64::from(w.cube.grid_offset)),
            radius: s.scene.system().body(w.id).reference_radius(),
        });
        let mirror = drawn_planes(&w.source);
        s.scene
            .streamer()
            .drawn(GridId::Body(w.id))
            .into_iter()
            .filter(|chunk| {
                let level = chunk.display.fade.level_at(clock);
                chunk.resident
                    && match chunk.display.fade.role() {
                        FadeRole::Child => threshold < level,
                        FadeRole::Parent => threshold >= level,
                    }
            })
            .filter_map(|chunk| chunk_hit(&w.snapshot, chunk.key, origin, dir, mirror, sea))
            .min_by(f64::total_cmp)
    }

    /// Body index, distance (m) and cell of the first occupied voxel behind pixel `index`
    /// of a frame rendered with the sub-pixel offset `jitter`.
    fn hit(&self, index: usize, jitter: [f32; 2]) -> Option<(usize, f64, IVec3)> {
        let ray = self.ray(index, jitter);
        let mut nearest: Option<(usize, f64, IVec3)> = None;
        for &(i, origin, orientation) in &self.bodies {
            let w = &self.terrain.worlds[i];
            let dir = (orientation * ray).normalize();
            let mut best = None;
            for root in cp_stream::RootSet::body(w.cube.root_level()).keys() {
                first_hit(&w.snapshot, root, origin, dir, &mut best);
            }
            if let Some((d, cell)) = best
                && nearest.is_none_or(|(_, old, _)| d < old)
            {
                nearest = Some((i, d, cell));
            }
        }
        nearest
    }
}

pub(super) fn inspect(
    s: &mut Session,
    terrain: &Worlds,
    pose: &RouteSample,
    report: &UniverseFrameReport,
) -> Result<Inspection, Failure> {
    let camera = displayed(s, pose, report)?;
    let c = camera.render();
    let light = Lighting::default();
    let render = |s: &mut Session, view| {
        s.renderer.debug_view_mut().select(view).map_err(failure)?;
        s.renderer
            .render(
                &s.gpu,
                &FrameInput {
                    camera: &c,
                    lighting: &light,
                    target: s.target.view(),
                    target_size: SIZE,
                    overlay: None,
                },
            )
            .map_err(failure)
    };
    let fading = report.stream.open_families + report.stream.preparing_families > 0;
    let mut union = CrackUnion::default();
    let mut back_faces = Vec::new();
    let rays = Rays::new(s, terrain, pose.time, camera);
    // Per enclosed pixel: the first occupied voxel found behind it in any image.
    let mut classified: BTreeMap<usize, Option<(usize, f64, IVec3)>> = BTreeMap::new();
    let mut images: BTreeMap<usize, ([f32; 2], u8)> = BTreeMap::new();
    for threshold in check_thresholds(fading) {
        s.renderer.set_uniform_dither(Some(threshold));
        s.renderer.request_depth_readback();
        let frame = render(s, DebugView::Holes)?.frame;
        let d = s
            .renderer
            .take_depth(&s.gpu)
            .map_err(failure)?
            .ok_or_else(|| failure("missing holes depth"))?;
        let image = s.image()?;
        let enclosed = enclosed_background_mask(&d.depth, d.width, d.height);
        let cutout = if enclosed.iter().any(|v| *v) {
            render(s, DebugView::Overdraw)?;
            overdrawn_mask(&s.image()?.pixels)
        } else {
            Vec::new()
        };
        // The depth holds the jittered G-buffer of this very frame.
        let jitter = if s.renderer.temporal_aa() {
            cp_render::voxel::jitter_pixels(frame)
        } else {
            [0.0; 2]
        };
        for (index, _) in enclosed.iter().enumerate().filter(|&(_, &e)| e) {
            if cutout.get(index).copied().unwrap_or(false) {
                continue;
            }
            let entry = classified.entry(index).or_insert(None);
            if entry.is_none() {
                *entry = rays.hit(index, jitter);
                images.insert(index, (jitter, threshold));
            }
        }
        let (magenta, _, _) = union.add_classified(Some(&image.pixels), &enclosed, &cutout);
        if magenta > 0 && back_faces.len() < SAMPLES_PER_FRAME {
            sample_back_faces(
                &mut back_faces,
                &image.pixels,
                &d.depth,
                threshold,
                jitter,
                frame,
            );
        }
    }
    s.renderer.set_uniform_dither(None);
    // Restore the last rendered view as well as the selector: a diagnostic view switch
    // must not arrive at the streamer as a camera cut on its next simulation frame.
    render(s, DebugView::Holes)?;
    let cracks = classified.values().filter(|hit| hit.is_some()).count();
    let apertures = union.enclosed().saturating_sub(cracks);
    let limit = crack_sample_limit(s.renderer.render_settings().tier);
    let mut samples = Vec::new();
    let mut in_shown_data = 0;
    for (&index, hit) in &classified {
        let Some((body, distance, cell)) = *hit else {
            continue;
        };
        let shown = rays.shown_hit(s, body, index, images[&index]);
        in_shown_data += usize::from(shown.is_some());
        if samples.len() == limit {
            continue;
        }
        let w = &terrain.worlds[body];
        // The finest drawn chunk of the live cut over the hit voxel.
        let chunk = s
            .scene
            .streamer()
            .drawn(GridId::Body(w.id))
            .into_iter()
            .filter(|chunk| {
                let lo = chunk.key.origin_voxel();
                let hi = lo + IVec3::splat(chunk.key.chunk_extent());
                cell.cmpge(lo).all() && cell.cmplt(hi).all()
            })
            .min_by_key(|chunk| chunk.key.level);
        samples.push(
            Json::object()
                .with(
                    "pixel",
                    vec![
                        Json::from((index % SIZE.0 as usize) as u32),
                        Json::from((index / SIZE.0 as usize) as u32),
                    ],
                )
                .with("body", s.scene.system().body(w.id).key.as_str())
                .with("distance_m", distance)
                .with("shown_data_distance_m", shown)
                .with("cell", cell.to_array().map(Json::from).to_vec())
                .with("chunk_level", chunk.map(|c| u32::from(c.key.level)))
                .with("chunk_resident", chunk.map(|c| c.resident))
                .with(
                    "chunk_hidden",
                    chunk.map(|c| c.display.fade == FadeCmd::Hidden),
                )
                .with("chunk_quads", chunk.map(|c| c.regular_quads)),
        );
    }
    Ok(Inspection {
        union,
        cracks,
        in_shown_data,
        apertures,
        samples,
        back_faces: back_faces
            .iter()
            .map(|sample| rays.describe_back_face(s, sample))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::face::Face;
    use cp_voxel::{VoxelWorld, WorldConfig};

    #[test]
    fn magenta_diagnostics_keep_the_first_matching_threshold_per_pixel() {
        let front = [240, 0, 255, 255];
        let back = [255, 0, 255, 255];
        let mut samples = Vec::new();
        let first = [front, back].concat();
        let depth = cp_core::math::Z_NEAR * (1.0 - 1e-4) / 100.0;
        sample_back_faces(&mut samples, &first, &[0.0, depth], 3, [0.25, -0.5], 71);
        let next = [back; SAMPLES_PER_FRAME + 2].concat();
        let depths = [0.0; SAMPLES_PER_FRAME + 2];
        sample_back_faces(&mut samples, &next, &depths, 4, [0.0; 2], 72);
        assert_eq!(samples.len(), SAMPLES_PER_FRAME);
        assert_eq!(samples[0].index, 1);
        assert_eq!(samples[0].threshold, 3);
        assert_eq!(samples[0].frame, 71);
        assert_eq!(samples[0].jitter, [0.25, -0.5]);
        let ray = DVec3::new(0.6, 0.0, -0.8);
        assert!((samples[0].distance(ray).unwrap() - 125.0).abs() < 1e-4);
        assert_eq!(samples[1].index, 0);
        assert_eq!(samples[1].threshold, 4);
        assert_eq!(samples[1].distance(ray), None);
        assert_eq!(samples[2].index, 2);
    }

    #[test]
    fn slab_gives_the_stretch_of_a_ray_inside_a_box() {
        let (lo, hi) = (DVec3::splat(2.0), DVec3::splat(4.0));
        assert_eq!(slab(DVec3::ZERO, DVec3::X, lo, hi), None);
        assert_eq!(
            slab(DVec3::new(0.0, 3.0, 3.0), DVec3::X, lo, hi),
            Some((2.0, 4.0))
        );
        // The box behind the origin is not met; from inside the stretch starts at once.
        assert_eq!(slab(DVec3::new(9.0, 3.0, 3.0), DVec3::X, lo, hi), None);
        assert_eq!(slab(DVec3::splat(3.0), DVec3::X, lo, hi), Some((0.0, 1.0)));
    }

    #[test]
    #[ignore = "requires staged land pack"]
    fn staged_l19_land_rays_match_full_resolution() {
        use crate::universe::generators;
        let engine = generators::staged_engine();
        let (sys, home) = crate::scene::cube::load_body(
            &engine.assets.packs()[0].join("systems"),
            crate::scene::cube::HEIMAT,
        )
        .unwrap();
        let (_, base) = generators::render(&sys, home, &engine).unwrap();
        assert_eq!(base.identity().key, "cubeplanet:cube_land");
        let cube = sys.body(home).cube().unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        for (u, v) in [
            (789.5, -754.5),
            (-893.5, 2616.5),
            (cube.half_edge() - 40.5, 2.5),
        ] {
            let above = cube.body_to_lattice(DVec3::new(u, v, cube.half_edge() + 600.));
            let mut hits = 0;
            for (a, b) in (-3..=3).flat_map(|a| (-3..=3).map(move |b| (a, b))) {
                let centre = DVec3::new(f64::from(a) * 0.25, f64::from(b) * 0.25, -1.);
                // Check both sides of grid-aligned grazing rays as well as the centre.
                for side in [-1., 0., 1.] {
                    let dir = (centre + side * DVec3::new(0.000317, -0.000531, 0.)).normalize();
                    let direct = snapshot.raycast(above, dir, 4000.);
                    let mut oracle = None;
                    for root in cp_stream::RootSet::body(cube.root_level()).keys() {
                        first_hit(&snapshot, root, above, dir, &mut oracle);
                    }
                    // L19 counts occupied rays. Restarting a DDA at a chunk
                    // can pick the other incident voxel at an exact edge.
                    assert_eq!(direct.is_some(), oracle.is_some(), "{above} {dir}");
                    if let (Some(hit), Some((t, cell))) = (&direct, oracle) {
                        for (d, p) in [(hit.distance, hit.cell), (t, cell)] {
                            let local = above + dir * d - p.as_dvec3();
                            assert!(local.min_element() >= -1e-5 && local.max_element() <= 1.00001);
                        }
                        if (hit.distance - t).abs() >= 1e-5 {
                            // Only a zero-length intersection with the earlier
                            // voxel can depend on axis tie order. Prove that
                            // even its slightly expanded box is grazed.
                            assert_eq!(side, 0.);
                            let early = if hit.distance < t { hit.cell } else { cell }.as_dvec3();
                            let (enter, leave) = slab(
                                above,
                                dir,
                                early - DVec3::splat(1e-8),
                                early + DVec3::splat(1.00000001),
                            )
                            .unwrap();
                            assert!(leave - enter < 1e-6, "{above} {dir} {enter}..{leave}");
                        }
                    }
                    hits += usize::from(direct.is_some());
                }
            }
            assert!(hits > 0);
        }
    }

    #[test]
    fn the_octree_walk_and_the_chunk_walk_agree_with_the_level_zero_raycast() {
        let (engine, sys, home) = crate::universe::tests::frozen();
        let (source, base) = crate::universe::generators::build(&sys, home, &engine).unwrap();
        let cube = sys.body(home).cube().unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        let (face, a, b) = source.start_point();
        assert_eq!(face, Face::PosZ);
        let height = source.surface_height(face, a, b).max(cube.sea_level);
        let above = cube.body_to_lattice(DVec3::new(a, b, cube.half_edge() + height + 60.0));
        let walk = |origin: DVec3, dir: DVec3| {
            let mut best = None;
            for root in cp_stream::RootSet::body(cube.root_level()).keys() {
                first_hit(&snapshot, root, origin, dir, &mut best);
            }
            best
        };
        // Down onto the start point, steeply and at a slant: the walk through the octree
        // finds the voxel the plain level-0 raycast finds.
        for dir in [
            DVec3::NEG_Z,
            DVec3::new(0.6, -0.3, -0.5),
            DVec3::new(-0.9, 0.2, -0.1),
        ] {
            let dir = dir.normalize();
            let direct = snapshot.raycast(above, dir, 4_000.0).expect("ground below");
            let (distance, cell) = walk(above, dir).expect("ground below");
            assert_eq!(cell, direct.cell, "{dir:?}");
            assert!((distance - direct.distance).abs() < 1e-5, "{dir:?}");
            // So does the walk through the level-0 chunk that holds the voxel.
            let key = LodKey::containing(0, cell);
            let own = chunk_hit(&snapshot, key, above, dir, None, None).expect("the voxel's chunk");
            assert!((own - direct.distance).abs() < 1e-5, "{dir:?}: {own}");
        }
        // Away from the body there is nothing.
        assert_eq!(walk(above, DVec3::Z), None);
        // A coarse chunk stands for its own cells: straight down the ray enters the cell of
        // level 5 that holds ground at most one such cell off the level-0 surface.
        let direct = snapshot.raycast(above, DVec3::NEG_Z, 4_000.0).unwrap();
        let key = LodKey::containing(5, direct.cell);
        let coarse =
            chunk_hit(&snapshot, key, above, DVec3::NEG_Z, None, None).expect("coarse ground");
        assert!((coarse - direct.distance).abs() <= 32.0, "{coarse}");
    }

    /// U17, L29: the render source lifts the sea of the covered levels with the land. Lowered
    /// as the vertex shader lowers it, every covered level's sea lies at the sea level on all
    /// six faces of every body, so no level border is a step on open water.
    #[test]
    fn covered_seas_are_drawn_at_the_sea_level_on_every_face() {
        let (engine, sys, home) = crate::universe::tests::frozen();
        let tables = engine.assets.voxel_tables();
        let mut beyond_half = 0;
        for id in sys.ids() {
            let Some(cube) = sys.body(id).cube() else {
                continue;
            };
            let (_, original) = crate::universe::generators::build(&sys, id, &engine).unwrap();
            let (source, render) = crate::universe::generators::render(&sys, id, &engine).unwrap();
            // The far levels draw the planes above negative faces further in (L29).
            let crate::scene::generators::CubeSource::Hills(hills) = &source else {
                unreachable!("the home bodies are hills");
            };
            let mirror = hills.far_mirror();
            let place = |level: u8, plane: i32| mirror.map_or(plane, |m| m.place(level, plane));
            // The hull of the render source grows by half a cell of its last covered level, and by
            // the move of the far planes where there is one; the mirror then names the level.
            let hull = |s: &dyn cp_voxel::BaseSource| s.shape().unwrap().hull.max.x;
            let grown = hull(&*render) - hull(&*original);
            assert!(grown >= 8, "{}: no covered level", sys.body(id).key);
            let last = mirror.map_or_else(|| grown.ilog2() as u8 + 1, |m| m.through());
            assert!(last < cube.root_level(), "the root level stays uncovered");
            if id == home {
                assert_eq!(last, 9);
            }
            let sea = cube.half_edge() + cube.sea_level;
            for level in 4..=last {
                let cell = 1_i32 << level;
                for face in Face::ALL {
                    let (axis, out) = (face.axis(), face.normal()[face.axis()]);
                    let plane = cube.grid_offset + out * sea as i32;
                    // Columns whose corners all lie more than a cell inside the edges.
                    let reach = cube.half_edge() - 2.5 * f64::from(cell);
                    let mut seas = 0;
                    for (i, j) in (0..16).flat_map(|i| (0..16).map(move |j| (i, j))) {
                        let at = |k: i32| (f64::from(k) / 7.5 - 1.0) * reach;
                        let (a, b) = (at(i), at(j));
                        if source.surface_height(face, a, b) >= cube.sea_level {
                            continue;
                        }
                        let mut column = IVec3::splat(cube.grid_offset);
                        column[face.u_axis()] += a.floor() as i32;
                        column[face.v_axis()] += b.floor() as i32;
                        // The outermost water cell within three cells of the sea level.
                        let top = (-3..=3).rev().find_map(|k| {
                            let mut v = column;
                            v[axis] = plane + out * k * cell;
                            let v = v >> u32::from(level);
                            let mut state = [cp_core::ids::BlockStateId::AIR];
                            let one = cp_core::math::IAabb::from_min_size(v, IVec3::ONE);
                            render.fill(level, one, &mut state, &|| false).unwrap();
                            let wet = tables.flags_of(state[0]).contains(BlockFlags::FLUID);
                            wet.then(|| (v[axis] + i32::from(out > 0)) * cell)
                        });
                        // Land that covers a shallow column hides its water.
                        let Some(top) = top else { continue };
                        let top = place(level, top);
                        let above = f64::from((top - cube.grid_offset) * out) - sea;
                        assert!(
                            (0.0..f64::from(cell)).contains(&above),
                            "{} L{level} {face:?}: the sea stands at {above} m",
                            sys.body(id).key
                        );
                        assert_eq!(above - water_drop(above, level), 0.0);
                        beyond_half += u32::from(above > 0.5 * f64::from(cell));
                        seas += 1;
                    }
                    assert!(
                        seas > 0 || id != home,
                        "no sea seen on {face:?} at level {level}"
                    );
                }
            }
        }
        assert!(beyond_half > 0, "no sea stands more than half a cell high");
        // Level 0 is never lowered, and levels 1 to 3 keep the half-cell rule.
        assert_eq!(water_drop(1.0, 0), 0.0);
        assert_eq!((water_drop(4.0, 3), water_drop(5.0, 3)), (4.0, 0.0));
        assert_eq!(water_drop(16.0, 4), 0.0);
    }

    /// U12, L29: the diagnostic walk meets the far cells where the renderer draws them. On
    /// Heimat's -Z face the top water cell of level 8 is drawn 170 m further in, and its sea at
    /// the sea level, 85 m outside the cell's lattice place.
    #[test]
    fn the_chunk_walk_meets_mirrored_far_cells_where_they_are_drawn() {
        let (engine, sys, home) = crate::universe::tests::frozen();
        let (source, base) = crate::universe::generators::render(&sys, home, &engine).unwrap();
        let mirror = drawn_planes(&source);
        let cube = sys.body(home).cube().unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        let sea = Some(Sea {
            centre: DVec3::splat(f64::from(cube.grid_offset)),
            radius: cube.half_edge() + cube.sea_level,
        });
        let key = LodKey::containing(8, IVec3::new(0, 0, -19_456));
        let lo = key.origin_voxel();
        let chunk = snapshot.sample(key);
        let row = (-19_456 - lo.z) / 256;
        let wet = |x: u8, y: u8| {
            let state = chunk.get(cp_core::coords::cell_index(x, y, row as u8));
            let flags = snapshot.tables().flags_of(state);
            flags.contains(BlockFlags::FLUID)
        };
        let (x, y) = (4..28)
            .flat_map(|x| (4..28).map(move |y| (x, y)))
            .find(|&(x, y)| wet(x, y))
            .expect("a sea on -Z");
        let at = |z: f64| {
            let column = IVec3::new(i32::from(x), i32::from(y), 0) * 256 + 128;
            (lo + column).as_dvec3().with_z(z)
        };
        // Straight in: the top is drawn at -19,286, not at its lattice plane -19,456.
        let below = at(-20_000.0);
        let hit = |mirror| chunk_hit(&snapshot, key, below, DVec3::Z, mirror, None).unwrap();
        assert!((hit(mirror) - 714.0).abs() < 1e-6, "{}", hit(mirror));
        assert!((hit(None) - 544.0).abs() < 1e-6, "{}", hit(None));
        // Outwards from 50 m above the sea there is only air: the cell's water is lowered.
        let low = at(-19_165.0);
        let out = |sea| chunk_hit(&snapshot, key, low, DVec3::NEG_Z, mirror, sea);
        assert_eq!(out(None), Some(0.0));
        assert_eq!(out(sea), None);
        // From 10 m below the sea level the ray starts in the water.
        let under = at(-19_105.0);
        assert!(chunk_hit(&snapshot, key, under, DVec3::NEG_Z, mirror, sea).is_some());
    }
}
