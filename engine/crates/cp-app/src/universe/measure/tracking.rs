//! Angular tracking from a depth fiducial on the independently computed eye-to-moon ray.
use super::{SIZE, Session, failure};
use crate::{
    Failure,
    json::Json,
    universe::{Route, RouteName, camera::look},
};
use cp_core::{
    face::Face,
    ids::MaterialId,
    math::{DVec3, IAabb, IVec3, Z_NEAR},
    quad::PackedQuad,
};
use cp_render::voxel::{ChunkUpload, GridPose, LayerCounts, ObjectDesc, storage_slot};
use cp_universe::RefFrame;

pub(super) fn measure(s: &mut Session) -> Result<Json, Failure> {
    let route: Route = s.scene.route(RouteName::Telescope)?;
    let initial = route.sample(20.);
    s.settle(&initial)?;
    s.warm(&initial, 32)?;
    let object = s
        .renderer
        .scene_mut()
        .add_object(ObjectDesc {
            bounds: IAabb::new(IVec3::ZERO, IVec3::splat(32)),
            pose: GridPose::IDENTITY,
        })
        .map_err(failure)?;
    let face = Face::PosZ;
    let quad =
        PackedQuad::new([0, 0, 0], 32, 32, face, MaterialId(0), 0, false).map_err(failure)?;
    let mut counts = [0; 12];
    counts[storage_slot(face)] = 1;
    s.renderer
        .scene_mut()
        .insert_chunk(&ChunkUpload {
            quads: &[quad],
            layers: [
                LayerCounts::from_slots(counts),
                LayerCounts::EMPTY,
                LayerCounts::EMPTY,
            ],
            origin: IVec3::ZERO,
            level: 0,
            object,
        })
        .map_err(failure)?;
    s.renderer.scene_mut().flush_all_uploads(&s.gpu);
    let mut max: Option<f64> = None;
    let mut detected = 0;
    for i in 0..=1800 {
        let mut pose = route.sample(20. + f64::from(i) / 60.);
        pose.view = initial.view.clone();
        let sys = s.scene.system();
        let f = sys.frames_at(pose.time);
        let body_frame = RefFrame::Body(route.moon);
        let eye = pose.camera.in_frame(body_frame, sys, &f).position;
        // Halfway to the centre, so the terrain cannot hide the reference point.
        // A 32 m square at this depth covers several pixels in the 2-degree eyepiece.
        let rotation = look(-eye, DVec3::Y);
        let translation = eye * 0.5 - rotation * DVec3::new(16., 16., 1.);
        s.renderer
            .scene_mut()
            .set_object_pose(
                object,
                GridPose {
                    rotation,
                    translation,
                },
            )
            .map_err(failure)?;
        s.renderer.request_depth_readback();
        let r = s.frame(pose)?;
        if r.frame != body_frame {
            return Err(failure("unexpected tracking render frame"));
        }
        let depth = s
            .renderer
            .take_depth(&s.gpu)
            .map_err(failure)?
            .ok_or_else(|| failure("missing fiducial depth"))?;
        let wanted = f64::from(Z_NEAR) / (eye.length() * 0.5);
        let mut sum = [0.; 2];
        let mut count = 0u32;
        for (i, &d) in depth.depth.iter().enumerate() {
            if (f64::from(d) - wanted).abs() <= 2e-6 * wanted {
                sum[0] += (i % SIZE.0 as usize) as f64 + 0.5;
                sum[1] += (i / SIZE.0 as usize) as f64 + 0.5;
                count += 1;
            }
        }
        if count > 0 {
            let residual =
                (sum[0] / f64::from(count) - 960.).hypot(sum[1] / f64::from(count) - 540.);
            max = Some(max.unwrap_or(0.).max(residual));
            detected += 1;
        }
    }
    Ok(Json::object()
        .with("frames", 1801)
        .with("observed_frames", detected)
        .with("max_error_px", max))
}
