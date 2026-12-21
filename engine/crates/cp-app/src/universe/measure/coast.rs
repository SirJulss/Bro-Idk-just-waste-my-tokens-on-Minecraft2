//! C10 measures actual cell sizes, not the requested streaming tolerance.
use super::{Failure, Json, RouteSample, Session, Settings, failure};
use crate::universe::{Target, ViewMode};
use cp_core::{coords::LodKey, ids::GridId, math::DVec3};
use cp_render::voxel::inspection::Inspection;
use cp_universe::RefFrame;
use std::path::Path;

struct Extent {
    lo: DVec3,
    hi: DVec3,
    cell: f64,
}

impl Extent {
    fn new(key: LodKey) -> Self {
        let lo = key.origin_voxel().as_dvec3();
        let hi = lo + DVec3::splat(f64::from(key.chunk_extent()));
        Self {
            lo,
            hi,
            cell: f64::from(key.cell_size()),
        }
    }
}

#[derive(Default)]
struct Samples {
    covered: usize,
    missing: usize,
    maximum: f64,
    over: usize,
}

impl Samples {
    /// Include both chunks at a shared face. Use the same numerical padding as
    /// the U17 back-face report, never a tolerance on the two-pixel limit.
    fn hit(&mut self, chunks: &[Extent], point: DVec3, depth: f64, focal: f64) {
        let pad = DVec3::splat(0.05 + depth * 1e-6);
        let mut cell = 0f64;
        for chunk in chunks {
            if point.cmpge(chunk.lo - pad).all() && point.cmple(chunk.hi + pad).all() {
                cell = cell.max(chunk.cell);
            }
        }
        if cell == 0. || !depth.is_finite() || depth <= 0. {
            self.missing += 1;
            return;
        }
        let px = cell * focal / depth;
        self.covered += 1;
        self.maximum = self.maximum.max(px);
        self.over += usize::from(px > 2.);
    }
    fn status(&self) -> &'static str {
        if self.covered == 0 || self.missing != 0 {
            "unmeasured"
        } else if self.over > 0 {
            "exceeds conservative bound"
        } else {
            "passed"
        }
    }
}

/// Read the target's full disc, including its shore. A projected upper bound
/// over every candidate is sufficient. Exceeding it still requires review.
pub(super) fn record(
    session: &Session,
    pose: &RouteSample,
    raw: &Inspection,
    size: (u32, u32),
    settings: Settings,
    path: &Path,
) -> Result<(), Failure> {
    let scene = &session.scene;
    let sys = scene.system();
    let ViewMode::Telescope(t) = &pose.view else {
        return Err(failure("camera 11 needs a telescope"));
    };
    let Some(Target::Body(id)) = t.target else {
        return Err(failure("missing C10 target"));
    };
    if sys.body(id).key != "cubeplanet:thalassa" || t.eyepiece_fov_deg != 1. {
        return Err(failure("unexpected C10 eyepiece or world"));
    }
    let frames = sys.frames_at(pose.time);
    let eye = scene
        .displayed_camera()
        .in_frame(RefFrame::Body(id), sys, &frames);
    let (index, world) = scene
        .world
        .worlds
        .iter()
        .enumerate()
        .find(|(_, w)| w.id == id)
        .ok_or_else(|| failure("missing Thalassa terrain"))?;
    let slot = u8::try_from(index + 1).map_err(failure)?;
    let origin = world.cube.body_to_lattice(eye.position);
    let chunks: Vec<_> = scene
        .streamer()
        .drawn(GridId::Body(id))
        .into_iter()
        .filter(|chunk| chunk.resident && !matches!(chunk.display.fade, cp_stream::FadeCmd::Hidden))
        .map(|chunk| Extent::new(chunk.key))
        .collect();
    let mut samples = Samples::default();
    let (width, height) = size;
    let (rw, rh) = raw.render_size;
    let pixels = width as usize * height as usize;
    if rw == 0 || rh == 0 || raw.depth_m.len() != pixels || raw.slot.len() != pixels {
        return Err(failure("wrong C10 light readback dimensions"));
    }
    let tangent = cp_core::det::tan(eye.fov_y * 0.5);
    let focal = f64::from(height) / (2. * tangent);
    let axis = |p: u32, n: u32, r: u32, j: f32| {
        let texel = (2 * u64::from(p) + 1) * u64::from(r) / (2 * u64::from(n));
        (texel as f64 + 0.5) * 2. / f64::from(r) - 1. - f64::from(j)
    };
    for (i, &z) in raw.depth_m.iter().enumerate() {
        if z <= 0. || raw.slot[i] != slot {
            continue;
        }
        let x = axis(i as u32 % width, width, rw, raw.jitter[0]) * f64::from(rw) / f64::from(rh);
        let y = axis(i as u32 / width, height, rh, -raw.jitter[1]);
        if x * x + y * y > 1. {
            continue;
        }
        let ray = eye.orientation * DVec3::new(x * tangent, -y * tangent, -1.);
        let depth = f64::from(z);
        samples.hit(&chunks, origin + depth * ray, depth, focal);
    }
    let report=Json::object()
        .with("schema",super::REPORT_SCHEMA).with("condition","C10")
        .with("source","camera-11").with("target","cubeplanet:thalassa")
        .with("tick",pose.time.tick.0).with("fraction",pose.time.frac)
        .with("adapter",crate::bench::adapter_json(&session.gpu))
        .with("method","Entire target in the circular eyepiece. For each visible depth sample use the coarsest overlapping resident cell at its axial depth.")
        .with("body_slot",slot).with("fov_y",eye.fov_y).with("focal_px",focal)
        .with("width",width).with("height",height).with("chunks",chunks.len())
        .with("samples",samples.covered).with("unassigned",samples.missing)
        .with("upper_bound_px",(samples.covered>0).then_some(samples.maximum))
        .with("above_2_px",samples.over).with("status",samples.status());
    let mut receipt = path.as_os_str().to_owned();
    receipt.push(".coast.json");
    crate::write_file(
        Path::new(&receipt),
        super::e5_report(report, settings, session.pack)
            .render()
            .as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::IVec3;
    #[test]
    fn e5_coast_uses_the_coarsest_candidate_at_a_shared_boundary() {
        let chunks = [
            Extent::new(LodKey::new(1, IVec3::NEG_X)),
            Extent::new(LodKey::new(2, IVec3::ZERO)),
        ];
        let mut sample = Samples::default();
        sample.hit(&chunks, DVec3::new(-1., 15., 12.), 100., 50.);
        assert_eq!(sample.maximum, 1.);
        sample.hit(&chunks, DVec3::new(-0.02, 15., 12.), 100., 50.);
        assert_eq!(sample.maximum, 2.);
        assert_eq!(sample.status(), "passed");
        sample.hit(&chunks, DVec3::new(2., 15., 12.), 99., 50.);
        assert_eq!(sample.status(), "exceeds conservative bound");
    }
    #[test]
    fn e5_coast_cannot_claim_a_pass_without_visible_resident_geometry() {
        let mut s = Samples::default();
        assert_eq!(s.status(), "unmeasured");
        s.hit(&[], DVec3::ZERO, 100., 50.);
        let chunk = Extent::new(LodKey::lod0(IVec3::ZERO));
        s.hit(&[chunk], DVec3::ONE, 100., 50.);
        assert_eq!(s.covered, 1);
        assert_eq!(s.missing, 1);
        assert_eq!(s.status(), "unmeasured");
    }
}
