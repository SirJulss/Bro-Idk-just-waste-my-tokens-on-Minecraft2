//! LICHT §11.1. Masks are geometric. Read brightness only after assigning a pixel.
use super::{Json, RgbaImage, RouteSample, Session};
use crate::{Failure, universe::options::E5Shot};
use cp_core::{ids::BodyId, math::DVec3};
use std::path::Path;

#[cfg(test)]
mod tests;

/// One synchronized diagnostic readback. Missing planes never stand for zeros.
#[derive(Default, Clone, Copy)]
pub(super) struct Frame<'a> {
    ground: Option<&'a [bool]>,
    render_size: Option<(u32, u32)>,
    scaled_resolve: bool,
    render_delta: Option<&'a [[i8; 2]]>,
    jitter: [f32; 2],
    /// Camera-axis depth in metres, zero for sky.
    pub depth_m: Option<&'a [f32]>,
    /// Unit normals in the pose's reference frame.
    pub normal: Option<&'a [[f32; 3]]>,
    pub slot: Option<&'a [u8]>,
    pub body_slots: Option<&'a [BodyId]>,
    /// Direct visibility, 0 = occluded and 1 = fully lit.
    pub shadow: Option<&'a [f32]>,
    /// Linear scene RGB radiance, before tone mapping.
    pub hdr: Option<&'a [[f32; 3]]>,
    pub eye_visibility: Option<f32>,
    pub zenith: Option<&'a RgbaImage>,
}

pub(super) fn needed(name: E5Shot) -> bool {
    matches!(
        name,
        E5Shot::Noon | E5Shot::Dusk | E5Shot::Night | E5Shot::Cave | E5Shot::Orbit
    )
}

mod companions;
mod masks;
mod reducer;
mod regions;
use masks::Masks;
#[cfg(test)]
use reducer::{Checks, ratio};
use reducer::{Stats, assess};
#[cfg(test)]
use regions::limb_region;

impl<'a> Frame<'a> {
    pub(super) fn inspection(
        raw: &'a cp_render::voxel::inspection::Inspection,
        zenith: Option<&'a RgbaImage>,
    ) -> Self {
        Self {
            depth_m: Some(&raw.depth_m),
            normal: Some(&raw.normal),
            slot: Some(&raw.slot),
            body_slots: None,
            shadow: Some(&raw.shadow),
            hdr: Some(&raw.hdr),
            eye_visibility: Some(raw.eye_visibility),
            zenith,
            ground: Some(&raw.ground),
            render_size: Some(raw.render_size),
            scaled_resolve: raw.scaled_resolve,
            render_delta: Some(&raw.render_delta),
            jitter: raw.jitter,
        }
    }

    fn validate(&self, image: &RgbaImage) -> Result<(), Failure> {
        let n = image.width as usize * image.height as usize;
        let compatible = |im: &RgbaImage| {
            im.srgb
                && im.width == image.width
                && im.height == image.height
                && n.checked_mul(4) == Some(im.pixels.len())
        };
        let visible = |v: f32| (0.0..=1.0).contains(&v);
        if n == 0
            || self.ground.is_some_and(|g| g.len() != n)
            || self.render_size.is_some_and(|(x, y)| x == 0 || y == 0)
            || (self.scaled_resolve && (self.render_size.is_none() || self.render_delta.is_none()))
            || (!self.scaled_resolve
                && self
                    .render_size
                    .is_some_and(|s| s != (image.width, image.height)))
            || self.render_delta.is_some_and(|d| {
                let limit: i8 = if self.scaled_resolve { 2 } else { 0 };
                d.len() != n || d.iter().flatten().any(|v| !(-limit..=limit).contains(v))
            })
            || self.jitter.iter().any(|v| !v.is_finite())
            || !compatible(image)
            || self.zenith.is_some_and(|im| !compatible(im))
            || self
                .depth_m
                .is_some_and(|d| d.len() != n || d.iter().any(|z| !z.is_finite() || *z < 0.))
            || self
                .normal
                .is_some_and(|d| d.len() != n || d.iter().flatten().any(|x| !x.is_finite()))
            || self.slot.is_some_and(|d| d.len() != n)
            || self
                .shadow
                .is_some_and(|d| d.len() != n || d.iter().any(|&v| !visible(v)))
            || self
                .hdr
                .is_some_and(|d| d.len() != n || d.iter().flatten().any(|x| !x.is_finite()))
            || self.eye_visibility.is_some_and(|v| !visible(v))
        {
            return Err(Failure::new(
                "inconsistent G1 frame layout or invalid samples",
            ));
        }
        Ok(())
    }

    fn in_shadow(&self, i: usize) -> Option<bool> {
        self.shadow.map(|v| v[i] < 0.5)
    }
}

fn labels(name: E5Shot) -> &'static [&'static str] {
    match name {
        E5Shot::Noon => &["tree_shade", "sunlit", "horizon", "zenith"],
        E5Shot::Dusk => &["crescent", "dark_side", "sky"],
        E5Shot::Night => &["shadow", "moonlit", "riser", "ground"],
        E5Shot::Cave => &["near_pool_walls", "open_mouth"],
        E5Shot::Orbit => &["night_faces", "space", "corner_limb", "face_limb", "heimat"],
        _ => &[],
    }
}

// The approach looks down the +Z face normal. Exclude the luminous limb,
// and separately compare the same central 3 km radius at all four heights.
pub(super) fn night_approach(
    image: &RgbaImage,
    frame: Frame<'_>,
    km: u32,
    fov_y: f64,
    radius: f64,
) -> Result<Json, Failure> {
    frame.validate(image)?;
    let (Some(slot), Some(depth)) = (frame.slot, frame.depth_m) else {
        return Err(Failure::new("missing night approach geometry"));
    };
    let (w, h) = (image.width as usize, image.height as usize);
    let metres = 2000. * f64::from(km) * (0.5 * fov_y).tan() / h as f64;
    let mut masks = Masks::new(w, h);
    for i in 0..w * h {
        if slot[i] != 0 || depth[i] <= 0. {
            continue;
        }
        let x = (i % w) as f64 + 0.5 - 0.5 * w as f64;
        let y = (i / w) as f64 + 0.5 - 0.5 * h as f64;
        let d2 = (x * x + y * y) * metres * metres;
        if d2 <= (0.85 * radius).powi(2) {
            masks.mark(i, 0);
        }
        if d2 <= 3000_f64.powi(2) {
            masks.mark(i, 1);
        }
    }
    let stats = masks.collect(E5Shot::NightApproach, 2, image, frame);
    let row = |i: usize, name: &str| -> Result<Json, Failure> {
        let s = &stats[i];
        let mean = s
            .mean_linear()
            .ok_or_else(|| Failure::new("empty night approach mask"))?;
        let hdr = s
            .mean_hdr()
            .ok_or_else(|| Failure::new("missing night approach radiance"))?;
        Ok(s.summary(name, i)
            .with("mean_linear", mean)
            .with("mean_hdr", hdr))
    };
    Ok(Json::object()
        .with("altitude_km", km)
        .with("night_face", row(0, "night_face")?)
        .with("centre_3km", row(1, "centre_3km")?))
}

/// Evaluate only the five golden cameras. The caller adds the pose, tier,
/// settings and exact tick to the same receipt. A missing input produces
/// an "unmeasured" row, never a successful check.
pub(super) fn evaluate(
    name: E5Shot,
    session: &Session,
    pose: &RouteSample,
    path: &Path,
    image: &RgbaImage,
    frame: Frame<'_>,
) -> Result<Json, Failure> {
    if !needed(name) {
        return Err(Failure::new("unexpected G1 camera"));
    }
    frame.validate(image)?;
    let pre_exposure = session.renderer.universe_radiance().map(|(_, _, _, p)| p);
    let names = labels(name);
    let mut masks = Masks::new(image.width as usize, image.height as usize);
    let inputs = regions::build(name, &session.scene, pose, frame, &mut masks)?;
    let stats = masks.collect(name, names.len(), image, frame);
    let checks = assess(name, &stats, &masks, frame);
    let summaries: Vec<_> = stats
        .iter()
        .zip(names)
        .enumerate()
        .map(|(i, (stats, name))| stats.summary(name, i))
        .collect();
    let dest = masks.save(path)?;
    let mut status = checks.status();
    let mut companions = Json::object();
    if name == E5Shot::Noon {
        let c25 = companions::soft::measure(session, path)?;
        let c26 = companions::cloud::measure(session, pose, path)?;
        for result in [&c25, &c26] {
            match result.get("status").and_then(Json::as_str) {
                Some("passed") => {}
                Some("failed") => status = "failed",
                _ if status != "failed" => status = "unmeasured",
                _ => {}
            }
        }
        companions = companions.with("C25", c25).with("C26", c26);
    }
    Ok(Json::object()
        .with("status",status)
        .with("image_status",checks.status())
        .with("companions",companions)
        .with("inputs",inputs)
        .with("has_depth",frame.depth_m.is_some())
        .with("has_normal",frame.normal.is_some())
        .with("has_slot",frame.slot.is_some())
        .with("has_shadow",frame.shadow.is_some())
        .with("has_hdr",frame.hdr.is_some())
        .with("has_zenith",frame.zenith.is_some())
        .with("pre_exposure",pre_exposure.map_or(Json::Null, Json::from))
        .with("eye_visibility",frame.eye_visibility.map_or(Json::Null,Json::from))
        .with("mask_png",dest)
        .with("mask_format","red channel bitset; bit 0 is the least significant; zenith uses its own frame")
        .with("photometry","Rec.709 Y of sRGB codes, decoded linear RGB and pre-bloom HDR respectively; clipped if any channel is 255")
        .with("regions",summaries)
        .with("checks",checks.rows))
}
