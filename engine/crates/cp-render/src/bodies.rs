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
    pub reserved: [[u32; 4]; 5],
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
    /// Pre-exposure, neutral map-fill irradiance, camera altitude (m), reserved.
    pub exposure_fill: [f32; 4],
    /// Sixteen column fractions sampled uniformly from sea level to air top.
    pub columns: [[f32; 4]; 4],
    /// Stellar local-to-render rotation, xyzw, at byte 144.
    pub star_rotation: [f32; 4],
    pub reserved_header: [[u32; 4]; 6],
    pub lights: [LightRecord; MAX_LIGHT_SLOTS],
    pub occluders: [OccluderRecord; MAX_OCCLUDERS],
    pub reserved_tail: [[u32; 4]; 208],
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
