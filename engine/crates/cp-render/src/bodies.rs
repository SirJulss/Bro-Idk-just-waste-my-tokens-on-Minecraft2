//! Fragment uniform at group 0, binding 5 (UNIVERSUM §6.7). All centres are
//! camera-relative metres in F. Quaternions are local-to-F, in xyzw order.

use bytemuck::{Pod, Zeroable};

/// Number of receiver records addressable by the low nibble of material B (L10).
pub const MAX_LIGHT_SLOTS: usize = 16;
/// Global capacity; each receiving slot references at most two of these boxes.
pub const MAX_OCCLUDERS: usize = 8;

/// Extinction along a camera ray, shared with the post-TAA sky.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct CameraAir {
    /// Camera up in F, followed by remaining column fraction (zero in vacuum).
    pub up_column: [f32; 4],
    /// Linear RGB extinction per air mass, then the daylight factor at the camera.
    pub extinction_day: [f32; 4],
}

/// Equipotential and ray/cube horizon parameters in the receiver's body frame.
#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SelfShadow {
    /// Rounding width, outer start, outer width, inner start (metres).
    pub outer_shape: [f32; 4],
    /// Inner width, slab shrink, chord softness (metres), reserved.
    pub inner_slab: [f32; 4],
}

/// One receiver. Radiometric RGB is linear Rec.709 before pre-exposure.
#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LightRecord {
    /// Camera-relative centre and cube half edge, in metres.
    pub centre_radius: [f32; 4],
    pub rotation: [f32; 4],
    /// Unit direction towards this body's star, angular radius in radians.
    pub sun_angle: [f32; 4],
    /// Top-of-atmosphere irradiance at this body's distance, in lighting units.
    pub solar_rgb: [f32; 4],
    pub shine_dir: [f32; 4],
    pub shine_rgb: [f32; 4],
    /// Extinction RGB and top in metres. A zero top denotes an airless body.
    pub extinction_top: [f32; 4],
    /// Surface haze radiance at normal solar incidence, optical depth multiplier.
    pub haze: [f32; 4],
    pub shadow: SelfShadow,
    /// Count, first and second global indices, reserved. Unused lanes are zero.
    pub occluders: [u32; 4],
    /// Far-body prefilter (L17). x, slots 1 and above: share of this body's light
    /// that the analytic far cube and the point carry instead of the lit terrain
    /// (0 keeps the terrain fully lit, 1 leaves it dark and opaque). y: weight of
    /// the footprint prefilter of the terrain's own shading (0 off: shade the
    /// G-buffer surface itself). z: §5.3 geometry weight. w: subpixel material weight.
    pub far: [f32; 4],
    /// x: rim weight (L32, §6.6): the coverage after TAA is normalised to the projected
    /// reference hull. y: 1 while the body's terrain is drawn, so that a nearer body's
    /// rim keeps its relief in front of this body's disc (§6.6); 0 for a pure point, a
    /// body hidden behind the sun and a body that is not shown. z: E5 resolved night
    /// luminance target, zero outside live perception. w reserved. At byte 192.
    pub rim: [f32; 4],
    pub reserved: [[u32; 4]; 3],
}

/// Oriented reference box in F, half extents in metres, atmospheric glow in RGB.
#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct OccluderRecord {
    pub centre: [f32; 4],
    pub rotation: [f32; 4],
    pub half_extents: [f32; 4],
    pub glow: [f32; 4],
}

/// The 8 KiB §6.7 binding. Start from the zero default; populate only valid slots.
#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct UniverseData {
    /// Active, valid slot mask, number of global occluders, map mode.
    pub header: [u32; 4],
    /// Camera-relative star centre and emitting half-edge, in metres.
    pub star: [f32; 4],
    pub air: CameraAir,
    /// Pre-exposure, neutral map-fill irradiance, camera altitude (m), visual sky-floor share.
    pub exposure_fill: [f32; 4],
    /// Sixteen column fractions sampled uniformly from sea level to air top.
    pub columns: [[f32; 4]; 4],
    /// Stellar local-to-render rotation, xyzw, at byte 144.
    pub star_rotation: [f32; 4],
    /// E5 [0][0] stores the f32 bits of 1 - solar sky gain, zero for physical observations.
    pub reserved_header: [[u32; 4]; 6],
    pub lights: [LightRecord; MAX_LIGHT_SLOTS],
    pub occluders: [OccluderRecord; MAX_OCCLUDERS],
    /// Per slot, the six face radiances (+X, −X, +Y, −Y, +Z, −Z in body axes) of the
    /// analytic far cube: pre-exposed Lambert RGB after camera extinction. Normally
    /// unobscured. When rim.z is positive RGB includes the eclipse and the subsequent
    /// night floor. Alpha always records the face-mean stellar visibility.
    pub far_faces: [[[f32; 4]; 6]; MAX_LIGHT_SLOTS],
    /// Linear D19 material reflectance before lighting, haze and exposure; alpha reserved.
    pub face_albedo: [[[f32; 4]; 6]; MAX_LIGHT_SLOTS],
    pub reserved_tail: [[u32; 4]; 16],
}
impl Default for UniverseData {
    fn default() -> Self {
        Self::zeroed()
    }
}
impl UniverseData {
    /// Upload verbatim. The default block disables universe lighting.
    pub fn bytes(&self) -> &[u8; 8192] {
        bytemuck::cast_ref(self)
    }
}
