use cp_core::{
    frames::BodyFrame,
    ids::{BodyId, SystemId},
    math::DVec3,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Body(BodyId),
    Star(SystemId),
}
pub const EYEPIECES: [f64; 5] = [20.0, 3.5, 2.0, 1.0, 0.25];
#[derive(Clone, Debug, PartialEq)]
pub struct TelescopeDesc {
    pub eyepiece_fov_deg: f64,
    pub aperture_m: f64,
    pub lod_focal_cap_px: f64,
    pub target: Option<Target>,
    /// Tracked location in body axes, measured in metres from the target centre.
    pub body_point: DVec3,
    pub tracking: bool,
}
impl Default for TelescopeDesc {
    fn default() -> Self {
        Self {
            eyepiece_fov_deg: 3.5,
            aperture_m: 0.3,
            lod_focal_cap_px: 250000.0,
            target: None,
            body_point: DVec3::ZERO,
            tracking: true,
        }
    }
}
impl TelescopeDesc {
    pub(super) fn point_direction(&self, body: BodyFrame, eye: DVec3) -> DVec3 {
        body.point_to_parent(self.body_point) - eye
    }

    /// Midpoint of the visible edge between an illuminated face and the night side.
    pub(super) fn terminator(body: BodyFrame, eye: DVec3, star: DVec3, radius: f64) -> DVec3 {
        let observer = body.point_to_body(eye).normalize();
        let sun = body.point_to_body(star).normalize();
        let normals = cp_core::face::Face::ALL.map(|face| face.normal().as_dvec3());
        let illuminated = normals
            .into_iter()
            .max_by(|a, b| {
                let score = |n: DVec3| n.dot(sun).max(0.0) * n.dot(observer).max(0.0);
                score(*a).total_cmp(&score(*b))
            })
            .expect("six faces");
        let neighbour = normals
            .into_iter()
            .filter(|n| n.dot(illuminated) == 0.0)
            .max_by(|a, b| {
                let rank = |n: DVec3| (n.dot(observer) > 0.0 && n.dot(sun) <= 0.0, n.dot(observer));
                let (da, va) = rank(*a);
                let (db, vb) = rank(*b);
                da.cmp(&db).then_with(|| va.total_cmp(&vb))
            })
            .expect("four neighbouring faces");
        (illuminated + neighbour) * radius
    }

    pub fn aperture_gain(&self) -> f64 {
        0.8 * (self.aperture_m / 0.007).powi(2)
    }
}
