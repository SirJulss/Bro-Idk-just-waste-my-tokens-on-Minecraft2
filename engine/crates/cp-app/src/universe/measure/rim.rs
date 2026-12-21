//! C20 fixes the lunar rim from geometry before measuring any light.
use super::{Failure, Json, RouteSample, Session, Settings, failure};
use cp_render::voxel::inspection::Inspection;
use cp_universe::RefFrame;
use std::path::Path;

const OFFSETS: &str = "Row-major u8. (dx+2) | ((dy+2)<<3), relative to the render centre.";

fn pack_offsets(delta: &[[i8; 2]], count: usize) -> Result<Vec<u8>, Failure> {
    if delta.len() != count || delta.iter().flatten().any(|d| !(-2..=2).contains(d)) {
        return Err(failure("invalid foreground offsets for lunar rim"));
    }
    Ok(delta
        .iter()
        .map(|&[x, y]| ((x + 2) | ((y + 2) << 3)) as u8)
        .collect())
}

fn classify(depth: &[f32], slots: &[u8], moon: u8) -> Result<Vec<u8>, Failure> {
    if moon == 0
        || depth.is_empty()
        || depth.len() != slots.len()
        || depth.iter().any(|d| !d.is_finite() || *d < 0.)
    {
        return Err(failure(
            "invalid depth or body identity in lunar rim readback",
        ));
    }
    Ok(depth
        .iter()
        .zip(slots)
        .map(|(&z, &slot)| {
            if z == 0. {
                0
            } else if slot == moon {
                1
            } else {
                2
            }
        })
        .collect())
}

pub(super) fn record(
    session: &Session,
    pose: &RouteSample,
    raw: &Inspection,
    index: usize,
    settings: Settings,
    path: &Path,
) -> Result<(), Failure> {
    let scene = &session.scene;
    let sys = scene.system();
    let moon = sys
        .find("cubeplanet:kiesel")
        .ok_or_else(|| failure("missing Pebble"))?;
    let slot = scene
        .world
        .worlds
        .iter()
        .position(|w| w.id == moon)
        .and_then(|i| u8::try_from(i + 1).ok())
        .ok_or_else(|| failure("missing lunar light slot"))?;
    let time = pose.time;
    let camera = scene
        .displayed_camera()
        .in_frame(RefFrame::Body(moon), sys, &sys.frames_at(time));
    let (width, height) = session.target.size();
    let mask = classify(&raw.depth_m, &raw.slot, slot)?;
    if mask.len() != width as usize * height as usize {
        return Err(failure("incomplete lunar rim readback"));
    }
    let mut report = Json::object()
        .with("schema", super::REPORT_SCHEMA)
        .with("condition", "C20")
        .with("source", format!("camera-{index}"))
        .with("width", width)
        .with("height", height)
        .with("tick", time.tick.0)
        .with("fraction", time.frac)
        .with("reference_frame", "cubeplanet:kiesel")
        .with(
            "position",
            camera.position.to_array().map(Json::from).to_vec(),
        )
        .with(
            "orientation",
            camera.orientation.to_array().map(Json::from).to_vec(),
        )
        .with("fov_y", camera.fov_y)
        .with("half_edge_m", sys.body(moon).reference_radius())
        .with("jitter_ndc", raw.jitter.map(Json::from).to_vec())
        .with("scaled_resolve", raw.scaled_resolve)
        .with(
            "render_size",
            vec![Json::from(raw.render_size.0), Json::from(raw.render_size.1)],
        )
        .with(
            "mask_format",
            "Row-major u8. 0 sky, 1 Pebble, 2 other geometry.",
        )
        .with("moon_pixels", mask.iter().filter(|v| **v == 1).count())
        .with("adapter", crate::bench::adapter_json(&session.gpu));
    if raw.scaled_resolve {
        let offsets = pack_offsets(&raw.render_delta, mask.len())?;
        let mut extra = path.as_os_str().to_owned();
        extra.push(".rim.offsets.bin");
        crate::write_file(Path::new(&extra), &offsets)?;
        report = report.with("offset_format", OFFSETS);
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".rim.bin");
    crate::write_file(Path::new(&name), &mask)?;
    let mut meta = path.as_os_str().to_owned();
    meta.push(".rim.json");
    crate::write_file(
        Path::new(&meta),
        super::e5_report(report, settings, session.pack)
            .render()
            .as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn e5_rim_scaled_offsets_fit_one_byte_and_reject_incomplete_or_invalid_input() {
        assert_eq!(
            pack_offsets(&[[-2, -2], [0, 0], [2, 2]], 3).unwrap(),
            [0, 18, 36]
        );
        assert!(pack_offsets(&[[0, 0]], 2).is_err());
        assert!(pack_offsets(&[[3, 0]], 1).is_err());
        assert!(pack_offsets(&[[0, -3]], 1).is_err());
    }
    #[test]
    fn e5_rim_mask_uses_the_moon_slot_only_at_positive_depth() {
        let mask = classify(&[0., 2., 4., 8., 0.], &[2, 0, 2, 4, 0], 2).unwrap();
        assert_eq!(mask, [0, 2, 1, 2, 0]);
        assert!(classify(&[0.], &[], 2).is_err());
        assert!(classify(&[f32::NAN], &[2], 2).is_err());
        assert!(classify(&[1.], &[0], 0).is_err());
    }
}
