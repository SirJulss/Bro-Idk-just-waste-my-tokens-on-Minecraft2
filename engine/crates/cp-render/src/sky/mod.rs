//! Post-TAA sky drawer (UNIVERSUM §§6.4–6.7). All flux inputs are integrated
//! irradiance in lighting units. The drawer converts to radiance using the
//! displayed camera's solid angle per output pixel.

mod bins;
mod library;
mod pipelines;
mod solar;
#[cfg(test)]
mod test_output;
mod textures;
#[cfg(test)]
use crate as cp_render;
#[cfg(test)]
#[path = "../../tests/common/perf.rs"]
pub(crate) mod perf;
#[cfg(test)]
mod volume_timing;

use bytemuck::{Pod, Zeroable};
use cp_core::{
    det,
    face::Face,
    math::{DMat4, DQuat, DVec3},
};
use std::ops::Range;
use wgpu::util::DeviceExt;

use crate::{
    RenderError, WgpuErrorKind,
    bodies::CameraAir,
    extension::{ExtrasContext, FrameExtras},
    gpu::GpuContext,
    scope::capture,
};
use pipelines::Pipelines;
use textures::Bake;

const MAX_POINTS: usize = 16;
/// Magnitude-zero irradiance in the E2 SUN_TOP = 4 lighting scale (§2.5).
pub const MAG_ZERO_FLUX: f32 = 8.054_897e-11; // 4 * 10^(-0.4 * 26.74)
/// The corona's e-folding width (angle from the resolved sun's outline) in units of the square
/// root of the sun's solid angle (§6.4). Beauty round 1, action 8: wide enough to frame Kiesel in
/// a total eclipse seen from Heimat, where Kiesel stands three times the sun's size; it was 0.1,
/// which hid the whole corona behind Kiesel.
pub const CORONA_WIDTH: f64 = 1.0;
/// The corona's share of the sun's flux (§6.4), a pure exponential: sized so that U14's isolated
/// sky at exposure 1 stays below 1/255 around the covered sun, and the corona shows in the live
/// exposure of totality.
pub const CORONA_SHARE: f64 = 3e-6;
/// How far the corona reaches beyond the sun's outline, in widths (e^-5 of its peak there), so a
/// frame with the sun in view does not pay for a wider sky pass.
pub const CORONA_REACH: f64 = 5.0;

/// Catalogue position in galaxy axes relative to home, in parsecs. RGB is home
/// irradiance before extinction, pre-exposure and aperture gain (24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct StarVertex {
    pub offset_pc: [f32; 3],
    pub flux_rgb: [f32; 3],
}

/// Unit direction in render axes, reversed depth 0.1/d, pre-exposed and
/// extinguished irradiance, and the complementary geometry fade in [0,1].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct SkyPoint {
    pub direction: [f32; 3],
    pub depth: f32,
    pub flux_rgb: [f32; 3],
    pub weight: f32,
}

/// Frame inputs for the displayed eye, map or telescope.
#[derive(Clone, Debug)]
pub struct SkyFrame {
    pub galaxy_to_render: DQuat,
    pub eye_from_home_pc: DVec3,
    pub points: Vec<SkyPoint>,
    /// Camera-relative centre in render axes and emitting half edge in metres.
    pub sun_centre_m: [f32; 3],
    pub sun_half_edge_m: f32,
    /// Local-to-render unit quaternion (xyzw) at this frame's SimTime.
    pub sun_rotation: [f32; 4],
    /// Full incident flux before occultation, extinction and exposure.
    pub sun_flux_rgb: [f32; 3],
    /// Geometric visible fraction used only for the unresolved solar splat.
    pub sun_visible: f32,
    pub air: CameraAir,
    pub exposure: f32,
    pub aperture_gain: f32,
    pub magnitude_limit: f32,
    /// smoothstep(30 pc, 300 pc, map distance), zero in game.
    pub volume_weight: f32,
}

/// Instance counts submitted to rasterisation (before clipping and per-star peak rejection).
#[derive(Default, Debug)]
pub struct SkyStats {
    pub stars_drawn: u32,
    pub points_drawn: u32,
    /// The telescope's faint stars ([`SkyRenderer::set_faint_stars`]).
    pub faint_drawn: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    render_to_clip: [[f32; 4]; 4],
    clip_to_render: [[f32; 4]; 4],
    galaxy_to_render: [[f32; 4]; 4],
    eye_hi: [f32; 4],
    eye_lo: [f32; 4],
    viewport: [f32; 4],
    stars: [f32; 4],
    solar: solar::Solar,
    air: CameraAir,
    glow_scale: [f32; 4],
    volume_scale: [f32; 4],
    volume_centre_steps: [f32; 4],
    // The map volume's colours: the disc's RGB and the bulge's, each with the bulge's extent (pc)
    // in w, in the plane and perpendicular to it.
    volume_tint: [[f32; 4]; 2],
    // The panorama's contrast ([`SkyRenderer::set_diffuse_contrast`]): the exponent and the
    // reference luminance times the diffuse gain. Then the shoulder's display level.
    glow_contrast: [f32; 4],
    points: [SkyPoint; MAX_POINTS + 1],
}

fn invalid(operation: &str, message: &str) -> RenderError {
    RenderError::Wgpu {
        operation: operation.into(),
        kind: WgpuErrorKind::Validation,
        message: message.into(),
    }
}

fn peak(star: &StarVertex) -> f32 {
    star.flux_rgb.into_iter().fold(0.0, det::max)
}

/// The nearest home-relative distance (pc) of `stars`, after checking that one buffer holds them
/// and that every offset and flux is valid.
fn checked(what: &str, gpu: &GpuContext, stars: &[StarVertex]) -> Result<f64, RenderError> {
    if size_of_val(stars) as u64 > gpu.caps.enabled_limits.max_buffer_size
        || stars.len() > u32::MAX as usize
    {
        return Err(invalid(what, "too many stars"));
    }
    let mut nearest = f64::INFINITY;
    for star in stars {
        let offset = DVec3::from_array(star.offset_pc.map(f64::from));
        if !offset.is_finite()
            || offset == DVec3::ZERO
            || !star.flux_rgb.iter().all(|v| v.is_finite() && *v >= 0.0)
        {
            return Err(invalid(what, "invalid home-relative offset or flux"));
        }
        nearest = det::min(nearest, offset.length());
    }
    Ok(nearest)
}

impl FrameExtras for (&mut SkyRenderer, &mut crate::map::MapOverlay) {
    fn uses_sky_bins(&self) -> bool {
        self.0.uses_sky_bins()
    }
    fn record_sky_bins(&mut self, p: &mut wgpu::ComputePass<'_>, c: &ExtrasContext<'_>) {
        self.0.record_sky_bins(p, c);
    }
    fn prepare(&mut self, g: &GpuContext, c: &ExtrasContext<'_>) -> Result<(), RenderError> {
        self.0.prepare(g, c)?;
        self.1.prepare(g, c)
    }
    fn record_sky(&mut self, p: &mut wgpu::RenderPass<'_>, c: &ExtrasContext<'_>) {
        self.0.record_sky(p, c);
    }
    fn record_overlay_3d(&mut self, p: &mut wgpu::RenderPass<'_>, c: &ExtrasContext<'_>) {
        self.1.record_overlay_3d(p, c);
    }
    fn pipeline_count(&self) -> usize {
        self.0.pipeline_count() + self.1.pipeline_count()
    }
}

/// Created once per device. The catalogue and bakes survive resize and view changes.
pub struct SkyRenderer {
    pipelines: Pipelines,
    map_bins: Option<bins::MapBins>,
    use_bins: bool,
    uniform: wgpu::Buffer,
    sampler: wgpu::Sampler,
    stars: wgpu::Buffer,
    faint: wgpu::Buffer,
    faint_count: u32,
    faint_flux: f64,
    peaks: Vec<f32>,
    star_bins: Vec<StarBin>,
    visible_stars: Vec<Range<u32>>,
    summed_star_flux: f64,
    nearest_pc: f64,
    diffuse_gain: f32,
    diffuse_contrast: [f32; 2],
    diffuse_shoulder: f32,
    galaxy_tint: [[f32; 4]; 2],
    glow: Bake,
    volume: Bake,
    frame: Option<SkyFrame>,
    bindings: Vec<SkyBindings>,
    active_binding: usize,
    stats: SkyStats,
    sun_point: bool,
    resolved_sun: bool,
    visual_sun: bool,
    filtered_sun: bool,
    clamp_splats: bool,
}

struct SkyBindings {
    resolved: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
}

struct StarBin {
    stars: Range<usize>,
    axis: DVec3,
    half_angle: f64,
}

// The two bakes have one mip level, one sample and uncompressed colour
// formats. Their third extent is the full depth of the galaxy volume.
fn sky_bytes(
    bakes: [(wgpu::Extent3d, wgpu::TextureFormat); 2],
    stores: [u64; 3],
    bins: u64,
) -> (u64, u64, u64) {
    let textures = bakes
        .into_iter()
        .map(|(size, format)| {
            let bytes = format
                .block_copy_size(None)
                .expect("sky bakes have one colour aspect");
            u64::from(size.width)
                * u64::from(size.height)
                * u64::from(size.depth_or_array_layers)
                * u64::from(bytes)
        })
        .sum();
    (textures, stores.into_iter().sum(), bins)
}

impl SkyRenderer {
    /// Logical GPU bytes of the panorama and galaxy, frame and star buffers,
    /// and map bins, respectively. Depth and resolved scene views belong to
    /// the frame graph. Catalogue prefixes and visible counts do not reduce
    /// the size of the underlying buffers.
    #[must_use]
    pub fn resident_bytes(&self) -> (u64, u64, u64) {
        let bakes = [&self.glow, &self.volume].map(|bake| {
            let texture = bake.view.texture();
            (texture.size(), texture.format())
        });
        sky_bytes(
            bakes,
            [self.uniform.size(), self.stars.size(), self.faint.size()],
            self.map_bin_bytes(),
        )
    }

    /// Build all pipelines and black fallback bakes before the first frame.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let pipelines = Pipelines::new(gpu)?;
        let (uniform, stars, faint, sampler) = capture(gpu, "sky buffers", |device| {
            let empty = |label| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: size_of::<StarVertex>() as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                })
            };
            (
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("sky frame"),
                    size: size_of::<Uniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                empty("empty star catalogue"),
                empty("no faint stars"),
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("sky linear clamp"),
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    ..Default::default()
                }),
            )
        })?;
        Ok(Self {
            pipelines,
            map_bins: None,
            use_bins: false,
            uniform,
            stars,
            faint,
            faint_count: 0,
            faint_flux: 0.0,
            sampler,
            peaks: Vec::new(),
            star_bins: Vec::new(),
            visible_stars: Vec::new(),
            summed_star_flux: 0.0,
            nearest_pc: f64::INFINITY,
            diffuse_gain: 1.0,
            diffuse_contrast: [0.0; 2],
            diffuse_shoulder: 0.0,
            galaxy_tint: [[1.0; 4]; 2],
            glow: Bake::upload(gpu, [1; 3], &[[0.0; 4]])?,
            volume: Bake::upload(gpu, [1; 3], &[[0.0; 2]])?,
            frame: None,
            bindings: Vec::with_capacity(2),
            active_binding: 0,
            stats: SkyStats::default(),
            sun_point: false,
            resolved_sun: false,
            visual_sun: false,
            filtered_sun: false,
            clamp_splats: true,
        })
    }

    /// E5 resolved-surface detail. Physical photometers leave both flags off.
    /// The amber passband belongs only to a camera with the solar filter.
    pub fn set_e5_sun(&mut self, visual: bool, filtered: bool) {
        self.visual_sun = visual;
        self.filtered_sun = visual && filtered;
    }

    /// Replace the static catalogue. Sort once so a magnitude-limited view submits
    /// just the bright prefix; the GPU applies parallax and extinction per star.
    pub fn set_stars(&mut self, gpu: &GpuContext, stars: &[StarVertex]) -> Result<(), RenderError> {
        let nearest = checked("sky catalogue", gpu, stars)?;
        let mut sorted = stars.to_vec();
        // A quadrant of a cube face bounds each group of home directions.
        // Magnitude order within the group makes the visible prefix contiguous.
        let quadrant = |star: &StarVertex| {
            let d = DVec3::from_array(star.offset_pc.map(f64::from));
            let face = Face::from_dominant_axis(d);
            face.index() * 4
                + usize::from(d[face.u_axis()] >= 0.) * 2
                + usize::from(d[face.v_axis()] >= 0.)
        };
        sorted.sort_by_cached_key(|s| (quadrant(s), std::cmp::Reverse(peak(s).to_bits())));
        let mut start = 0;
        let mut bins = Vec::new();
        for group in sorted.chunk_by(|a, b| quadrant(a) == quadrant(b)) {
            let direction =
                |star: &StarVertex| DVec3::from_array(star.offset_pc.map(f64::from)).normalize();
            let axis = group.iter().map(direction).sum::<DVec3>().normalize();
            let half_angle = group
                .iter()
                .map(|s| axis.angle_between(direction(s)))
                .fold(0., det::max);
            bins.push(StarBin {
                stars: start..start + group.len(),
                axis,
                half_angle,
            });
            start += group.len();
        }
        if !sorted.is_empty() {
            self.stars = capture(gpu, "upload sky catalogue", |device| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("sky catalogue"),
                    contents: bytemuck::cast_slice(&sorted),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
                })
            })?;
        }
        self.map_bins = None;
        self.peaks = sorted.iter().map(peak).collect();
        self.star_bins = bins;
        self.summed_star_flux = self.peaks.iter().map(|&v| f64::from(v)).sum();
        self.nearest_pc = nearest;
        Ok(())
    }

    /// Replace the telescope's faint stars (`cp_universe::FaintSky`, generated for an eyepiece's
    /// cone): drawn after the catalogue with its splats, flux law and limits, as long as the
    /// frame is not the galaxy volume's. An empty slice removes them.
    pub fn set_faint_stars(
        &mut self,
        gpu: &GpuContext,
        stars: &[StarVertex],
    ) -> Result<(), RenderError> {
        checked("faint stars", gpu, stars)?;
        if !stars.is_empty() {
            self.faint = capture(gpu, "upload faint stars", |device| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("faint stars"),
                    contents: bytemuck::cast_slice(stars),
                    usage: wgpu::BufferUsages::VERTEX,
                })
            })?;
        }
        self.faint_count = stars.len() as u32;
        self.faint_flux = stars.iter().map(|s| f64::from(peak(s))).sum();
        Ok(())
    }

    /// Display gain for diffuse emission on the star map. Catalogue and solar flux
    /// retain their physical scale. Ordinary viewing uses a gain of one.
    pub fn set_diffuse_gain(&mut self, gain: f32) {
        self.diffuse_gain = det::max(gain, 0.0);
    }
    /// Contrast of the diffuse panorama: where its Rec. 709 luminance (through the camera's
    /// air, before the diffuse gain) lies below `reference`, its radiance falls by `(L / reference)^exponent`;
    /// at and above `reference` it keeps its value. Exponent 0 (the default) leaves the panorama
    /// as baked. The galaxy volume is unaffected.
    pub fn set_diffuse_contrast(&mut self, exponent: f32, reference: f32) {
        self.diffuse_contrast = if exponent > 0.0 && reference > 0.0 {
            [exponent, reference]
        } else {
            [0.0; 2]
        };
    }
    /// The display level that the diffuse light approaches however bright its source is: a
    /// shoulder for the galactic centre under a dark-adapted gain. Zero (the default) is neutral.
    pub fn set_diffuse_shoulder(&mut self, level: f32) {
        self.diffuse_shoulder = det::max(level, 0.0);
    }
    /// Upload x-fast octahedral linear radiance, +Y at the centre, (X,Z) in the plane.
    pub fn set_glow(
        &mut self,
        gpu: &GpuContext,
        size: u32,
        texels: &[[f32; 4]],
    ) -> Result<(), RenderError> {
        self.glow = Bake::upload(gpu, [size, size, 1], texels)?;
        self.bindings.clear();
        Ok(())
    }
    /// Upload x-fast emission and optical depth per pc. The volume spans the galactocentric box
    /// of ±(20, 5, 20) kpc (`cp_universe::galaxy::VOLUME_HALF_EXTENT_PC`).
    pub fn set_galaxy_volume(
        &mut self,
        gpu: &GpuContext,
        size: [u32; 3],
        voxels: &[[f32; 2]],
    ) -> Result<(), RenderError> {
        self.volume = Bake::upload(gpu, size, voxels)?;
        self.bindings.clear();
        Ok(())
    }
    /// The colours of the galaxy volume (luminance-normalised linear RGB): the disc's, and the
    /// bulge's, which takes over along rays whose closest approach to the galactic centre lies
    /// within about `bulge_extent_pc` (in the plane, perpendicular to it) of the centre. White by
    /// default.
    pub fn set_galaxy_tint(&mut self, disc: [f32; 3], bulge: [f32; 3], bulge_extent_pc: [f32; 2]) {
        self.galaxy_tint = [
            [
                disc[0],
                disc[1],
                disc[2],
                det::max(bulge_extent_pc[0], 1e-3),
            ],
            [
                bulge[0],
                bulge[1],
                bulge[2],
                det::max(bulge_extent_pc[1], 1e-3),
            ],
        ];
    }
    /// Set all CPU inputs for the next prepare. At most sixteen body points.
    pub fn set_frame(&mut self, frame: &SkyFrame) {
        self.frame = Some(frame.clone());
    }
    /// Counts for the most recent prepare, excluding the analytic sun.
    pub fn stats(&self) -> &SkyStats {
        &self.stats
    }

    /// Replay only the current eye panorama into a cleared, output-sized
    /// `Rgba16Float` target. Use immediately after the displayed frame, before
    /// the next prepare. The original bind group supplies the projection,
    /// pre-exposure, atmosphere and resolved transmission. No sources are drawn.
    ///
    /// # Errors
    /// Fails if the views differ from those of the active frame or the original
    /// background used the map, volume or resolved-sun pipeline.
    pub fn record_panorama(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        resolved: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) -> Result<(), RenderError> {
        let op = "sky panorama replay";
        let bindings = self
            .bindings
            .get(self.active_binding)
            .filter(|b| &b.resolved == resolved && &b.depth == depth)
            .ok_or_else(|| invalid(op, "active sky views differ from the submitted frame"))?;
        if self.active_map_bins().is_some()
            || self.resolved_sun
            || self.frame.as_ref().is_none_or(|f| f.volume_weight != 0.)
        {
            return Err(invalid(op, "the submitted background was not the panorama"));
        }
        pass.set_pipeline(&self.pipelines.panorama);
        pass.set_bind_group(0, &bindings.group, &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }

    fn bind(&self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> wgpu::BindGroup {
        use wgpu::{BindGroupEntry, BindingResource};
        let view = |binding, texture| BindGroupEntry {
            binding,
            resource: BindingResource::TextureView(texture),
        };
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky frame"),
            layout: &self.pipelines.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                view(1, ctx.resolved),
                view(2, ctx.depth),
                view(3, &self.glow.view),
                view(4, &self.volume.view),
                BindGroupEntry {
                    binding: 5,
                    resource: BindingResource::Sampler(&self.sampler),
                },
            ],
        })
    }
}

impl FrameExtras for SkyRenderer {
    fn uses_sky_bins(&self) -> bool {
        self.use_bins
    }
    fn record_sky_bins(&mut self, pass: &mut wgpu::ComputePass<'_>, _ctx: &ExtrasContext<'_>) {
        if let Some(bins) = self.active_map_bins() {
            bins.record(pass, &self.bindings[self.active_binding].group);
        }
    }
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError> {
        if self.use_bins {
            self.prepare_map_bins(gpu, ctx.size)?;
        }
        let Some(f) = &self.frame else {
            return Ok(());
        };
        if f.points.len() > MAX_POINTS {
            return Err(invalid("sky frame", "more than 16 body points"));
        }
        let mut u = Uniforms::zeroed();
        u.render_to_clip = ctx.render_to_clip.as_mat4().to_cols_array_2d();
        u.clip_to_render = ctx.render_to_clip.inverse().as_mat4().to_cols_array_2d();
        u.galaxy_to_render = DMat4::from_quat(f.galaxy_to_render)
            .as_mat4()
            .to_cols_array_2d();
        let hi = f.eye_from_home_pc.as_vec3();
        u.eye_hi = hi.extend(0.0).to_array();
        u.eye_lo = (f.eye_from_home_pc - hi.as_dvec3())
            .as_vec3()
            .extend(0.0)
            .to_array();
        let focal = 0.5 * ctx.size.1 as f32 * ctx.camera.projection(ctx.aspect).y_axis.y;
        let min_flux = MAG_ZERO_FLUX * det::powf(10.0, -0.4 * f64::from(f.magnitude_limit)) as f32;
        u.viewport = [ctx.size.0 as f32, ctx.size.1 as f32, focal, f.exposure];
        u.stars = [
            min_flux,
            f.aperture_gain,
            f.volume_weight,
            f.points.len() as f32,
        ];
        u.air = f.air;
        u.glow_scale = self.glow.scale;
        for c in &mut u.glow_scale[..3] {
            *c *= self.diffuse_gain;
        }
        u.volume_scale = self.volume.scale;
        u.volume_scale[0] *= self.diffuse_gain;
        u.volume_tint = self.galaxy_tint;
        u.glow_contrast = [
            self.diffuse_contrast[0],
            self.diffuse_contrast[1] * self.diffuse_gain,
            self.diffuse_shoulder,
            // A live E5 frame: lit air and clouds outshine the stars (splat.wgsl).
            f32::from(self.visual_sun),
        ];
        // Catalogue v1 HOME_POSITION in sectors of 2^40 m, at the sector centre.
        // Compose the box centre relative to this eye before narrowing to f32.
        const PC_M: f64 = 149_597_870_700.0 * 648_000.0 / std::f64::consts::PI;
        let home_pc = DVec3::new(230_000_000.5, 560_000.5, 32_768.5) * (1_099_511_627_776.0 / PC_M);
        // Full-resolution 32-step fallback of UNIVERSUM §6.4.
        let steps = 32.0;
        u.volume_centre_steps = (-home_pc - f.eye_from_home_pc)
            .as_vec3()
            .extend(steps)
            .to_array();
        u.points[..f.points.len()].copy_from_slice(&f.points);
        // The map keeps the sun of its own drawing style.
        let live = self.visual_sun && !self.use_bins;
        self.sun_point = solar::prepare(f, ctx.render_to_clip, &mut u, live);
        solar::appearance(&mut u.solar, live, self.filtered_sun);
        self.resolved_sun = u.solar.params[0] != 0.;
        // Triangle inequality bounds even the nearest catalogue star's brightening.
        let ratio = det::max(0.0, 1.0 - f.eye_from_home_pc.length() / self.nearest_pc);
        let home_cut = (f64::from(min_flux) * ratio * ratio) as f32;
        self.visible_stars.clear();
        self.stats.stars_drawn = 0;
        self.stats.faint_drawn = 0;
        if f.volume_weight < 1.0 {
            self.stats.faint_drawn = self.faint_count;
            let forward = f.galaxy_to_render.conjugate() * ctx.camera.orientation * DVec3::NEG_Z;
            // Include the complete glare footprint and the maximum displacement
            // by parallax. Beyond the nearest star, keep all directional bins.
            let diagonal = det::hypot(
                0.5 * f64::from(ctx.size.0) + 18.,
                0.5 * f64::from(ctx.size.1) + 18.,
            );
            let parallax = f.eye_from_home_pc.length() / self.nearest_pc;
            let view_angle = det::atan(diagonal / f64::from(focal));
            for bin in &self.star_bins {
                if parallax < 1.
                    && bin.axis.angle_between(forward)
                        > view_angle + det::asin(parallax) + bin.half_angle + 1e-5
                {
                    continue;
                }
                let count = self.peaks[bin.stars.clone()].partition_point(|p| *p >= home_cut);
                if count > 0 {
                    self.visible_stars
                        .push(bin.stars.start as u32..(bin.stars.start + count) as u32);
                    self.stats.stars_drawn += count as u32;
                }
            }
        }
        self.stats.points_drawn = f.points.len() as u32;
        // Bound even the case where every splat hits one pixel. An additive
        // binary16 store can round a positive increment up to twice its value.
        // The extra margin covers subnormal stores and CPU/GPU arithmetic.
        self.clamp_splats = true;
        if !self.resolved_sun && !self.sun_point && f.volume_weight == 0.0 && ratio > 0. {
            let focal = f64::from(focal);
            let far_x = (0.5 * f64::from(ctx.size.0) + 18.) / focal;
            let far_y = (0.5 * f64::from(ctx.size.1) + 18.) / focal;
            let longest_ray = (1. + far_x * far_x + far_y * far_y).sqrt();
            let inverse_sr = focal * focal * longest_ray * longest_ray * longest_ray;
            let faint = if self.stats.faint_drawn > 0 {
                self.faint_flux
            } else {
                0.0
            };
            let stars = (self.summed_star_flux + faint)
                * f64::from(f.exposure)
                * f64::from(f.aperture_gain)
                / (ratio * ratio);
            let points: f64 = f
                .points
                .iter()
                .map(|p| f64::from(p.flux_rgb.into_iter().fold(0., det::max)) * f64::from(p.weight))
                .sum();
            let panorama = u.glow_scale[..3].iter().copied().fold(0., det::max) * f.exposure;
            let upper = f64::from(panorama) + 2. * inverse_sr * (stars + points);
            self.clamp_splats = !(0.0..59000.0).contains(&upper);
        }
        gpu.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        if let Some(index) = self
            .bindings
            .iter()
            .position(|b| &b.resolved == ctx.resolved && &b.depth == ctx.depth)
        {
            self.active_binding = index;
        } else {
            let group = capture(gpu, "prepare sky bindings", |_| self.bind(gpu, ctx))?;
            if self.bindings.len() == 2 {
                self.bindings.swap_remove(1 - self.active_binding);
            }
            self.active_binding = self.bindings.len();
            self.bindings.push(SkyBindings {
                resolved: ctx.resolved.clone(),
                depth: ctx.depth.clone(),
                group,
            });
        }
        Ok(())
    }

    fn record_sky(&mut self, pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {
        let Some(bindings) = self.bindings.get(self.active_binding) else {
            return;
        };
        let map_bins = self.active_map_bins();
        if let Some(bins) = map_bins {
            pass.set_bind_group(1, &bins.read, &[]);
        }
        pass.set_pipeline(if let Some(bins) = map_bins {
            &bins.background
        } else if self.resolved_sun {
            &self.pipelines.background
        } else if self.frame.as_ref().is_some_and(|f| f.volume_weight == 0.0) {
            &self.pipelines.panorama
        } else {
            &self.pipelines.diffuse
        });
        pass.set_bind_group(0, &bindings.group, &[]);
        pass.draw(0..3, 0..1);
        // Per-source limits do not bound an additive overlap. A final MIN blend
        // visits just the splat footprints, without a second full-screen write.
        for (clamp, stars, points) in [
            (false, &self.pipelines.stars, &self.pipelines.points),
            (
                true,
                &self.pipelines.clamp_stars,
                &self.pipelines.clamp_points,
            ),
        ] {
            if clamp && !self.clamp_splats {
                break;
            }
            if map_bins.is_none() && self.stats.stars_drawn > 0 || self.stats.faint_drawn > 0 {
                pass.set_pipeline(stars);
            }
            if map_bins.is_none() && self.stats.stars_drawn > 0 {
                pass.set_vertex_buffer(0, self.stars.slice(..));
                for range in &self.visible_stars {
                    pass.draw(0..4, range.clone());
                }
            }
            if self.stats.faint_drawn > 0 {
                pass.set_vertex_buffer(0, self.faint.slice(..));
                pass.draw(0..4, 0..self.stats.faint_drawn);
            }
            if self.stats.points_drawn > 0 || self.sun_point {
                pass.set_pipeline(points);
                pass.draw(0..4, 0..self.stats.points_drawn);
                if self.sun_point {
                    pass.draw(0..4, MAX_POINTS as u32..MAX_POINTS as u32 + 1);
                }
            }
        }
    }
    fn pipeline_count(&self) -> usize {
        7 + self.map_bin_pipeline_count()
    }
}

#[cfg(test)]
mod resident_tests {
    use super::*;
    use wgpu::{Extent3d, TextureFormat};

    #[test]
    fn e5_sky_residency_counts_the_full_volume_and_each_buffer_once() {
        let map = Extent3d {
            width: 1024,
            height: 1024,
            depth_or_array_layers: 1,
        };
        let volume = Extent3d {
            width: 256,
            height: 64,
            depth_or_array_layers: 256,
        };
        let textures = [
            (map, TextureFormat::Rgba16Float),
            (volume, TextureFormat::Rg16Float),
        ];
        // The map projects catalogue records already owned by the sky. Its
        // separate subtotal covers the projection scratch, not a second copy.
        let stores = [size_of::<Uniforms>() as u64, 24 * 7032, 24 * 49];
        let unbinned = sky_bytes(textures, stores, 0);
        let bins = 16 * 1920 * 1080 + 32 * 7032 + 1040 + 64;
        let binned = sky_bytes(textures, stores, bins);
        assert_eq!(unbinned, (24 << 20, stores.iter().sum::<u64>(), 0));
        assert_eq!(binned, (unbinned.0, unbinned.1, bins));
    }

    #[test]
    fn e5_sky_residency_counts_black_fallbacks_and_retained_catalogue_capacity() {
        let pixel = Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let textures = [
            (pixel, TextureFormat::Rgba16Float),
            (pixel, TextureFormat::Rg16Float),
        ];
        let frame = size_of::<Uniforms>() as u64;
        let star = size_of::<StarVertex>() as u64;
        // The initial empty buffers each hold one vertex. An empty faint
        // field can still retain a larger upload from an earlier eyepiece.
        assert_eq!(
            sky_bytes(textures, [frame, star, star], 0),
            (12, frame + 48, 0)
        );
        assert_eq!(
            sky_bytes(textures, [frame, star, 96 * star], 0),
            (12, frame + 97 * 24, 0)
        );
    }
}
