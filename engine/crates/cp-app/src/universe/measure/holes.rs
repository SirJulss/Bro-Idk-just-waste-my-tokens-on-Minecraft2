//! Check one frozen multi-grid cut at each active E3 dither threshold.
use super::{SIZE, Session, failure, lighting::displayed};
use crate::{
    Failure,
    metrics::{CrackUnion, enclosed_background_mask, overdrawn_mask},
    probe::holes::check_thresholds,
    universe::{RouteSample, UniverseFrameReport},
};
use cp_render::{
    debug_view::DebugView,
    voxel::{FrameInput, Lighting},
};

pub(super) fn inspect(
    s: &mut Session,
    pose: &RouteSample,
    report: &UniverseFrameReport,
) -> Result<CrackUnion, Failure> {
    let c = displayed(s, pose, report)?.render();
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
    for threshold in check_thresholds(fading) {
        s.renderer.set_uniform_dither(Some(threshold));
        s.renderer.request_depth_readback();
        render(s, DebugView::Holes)?;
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
        union.add_classified(Some(&image.pixels), &enclosed, &cutout);
    }
    s.renderer.set_uniform_dither(None);
    // Restore the last rendered view as well as the selector: a diagnostic view switch
    // must not arrive at the streamer as a camera cut on its next simulation frame.
    render(s, DebugView::Holes)?;
    Ok(union)
}
