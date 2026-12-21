//! The analytic far body (UNIVERSUM L17): below the hand-over size a body's light is
//! not taken from single G-buffer samples of its terrain but from its reference cube,
//! face by face, with the face material averages and the exact area of every face in
//! every pixel. The faces go unjittered into the post-TAA sky layer, like the body
//! points they blend into (§6.4), so their summed flux is the same in every frame.
//!
//! cp-app supplies the six pre-exposed face radiances per light slot in
//! [`UniverseData::far_faces`]; the pose comes from the slot's [`LightRecord`].
//!
//! [`LightRecord`]: crate::bodies::LightRecord

use bytemuck::{Pod, Zeroable};
use cp_core::math::{DMat4, DQuat, DVec2, DVec3, DVec4, IAabb, Z_NEAR};

use super::camera::{Camera, GridPose};
use super::pipelines::HDR_FORMAT;
use crate::bodies::{MAX_LIGHT_SLOTS, UniverseData};
use crate::error::RenderError;
use crate::gpu::GpuContext;
use crate::scope::capture;
use crate::shader::ShaderLibrary;

/// Terrain transfer with the transmission, silhouette depth, additive light and HDR limit.
pub(crate) const FAR_BODY_PIPELINES: usize = 4;
const FAR_BODY_E5_PIPELINES: usize = 2;

// Map views continue to use their existing neutral fill and have no camera air.
fn eye_hulls(table: Option<&UniverseData>) -> bool {
    table.is_some_and(|table| table.header[3] == 0)
}
// Three visible faces, a point footprint and the silhouette per slot.
const MAX_FACES: usize = 5 * MAX_LIGHT_SLOTS;
/// How far beyond the projected bound of a body's geometry `far_terrain`'s 3×3 search can
/// find that body's terrain, in pixels: a covered pixel's centre lies within half a pixel of
/// the unjittered projection (the TAA jitter, `taa::jitter_pixels`), and the search reaches
/// one pixel further. Rounded up. TAA ghosts farther out have no terrain pixel within the
/// search's reach, so the search cannot assign them anyway (UNIVERSUM §6.6, L32 (8)).
const SEARCH_MARGIN: f64 = 2.;
/// The hull outlines by light slot (64 bytes each), the region of the hulls, the bounds of
/// the search region and the search rectangle of each light slot (16 bytes each), see
/// `Footprints` in `universe/far_body.wgsl`.
const FOOTPRINTS_BYTES: usize = MAX_LIGHT_SLOTS * 64 + 32 + MAX_LIGHT_SLOTS * 16;
/// A rectangle that contains every pixel; it keeps infinities out of the uniform.
const EVERYWHERE: DVec4 = DVec4::new(-1e9, -1e9, 1e9, 1e9);

/// One projected face (80 bytes), see `universe/far_body.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct FaceInstance {
    /// The four corners in output pixels, in perimeter order.
    pub corners: [[f32; 2]; 4],
    pub radiance: [f32; 3],
    /// Reversed depth of the front of the body's bounding sphere.
    pub depth: f32,
    /// The covered pixel rectangle in normalised device coordinates: left, top, right, bottom.
    pub bounds: [f32; 4],
    /// Slot, point flag, point centre in output pixels.
    pub body: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
struct Body {
    centre: DVec3,
    rotation: DQuat,
    half_edge: f64,
    faces: [[f32; 3]; 6],
    slot: usize,
    point: [f32; 3],
    /// w_k of §6.6: the weight with which the projected hull replaces the terrain.
    hull: f32,
    /// The geometry weight that scales the hull's coverage in the 4 → 2 px band, else 1.
    geometry: f32,
    /// Weight with which the body counts as a terrain disc behind a nearer body's rim.
    backdrop: f32,
}

/// The convex silhouette of up to three visible quads, in perimeter order.
/// Integrating the outline once avoids double attenuation at shared face edges.
fn outline(mut points: Vec<DVec2>) -> Vec<DVec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    let mut hull = Vec::<DVec2>::with_capacity(8);
    for reverse in [false, true] {
        let start = hull.len();
        for i in 0..points.len() {
            let p = points[if reverse { points.len() - 1 - i } else { i }];
            while hull.len() >= start + 2 {
                let n = hull.len();
                if (hull[n - 1] - hull[n - 2]).perp_dot(p - hull[n - 1]) > 0. {
                    break;
                }
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// The pixel rectangle (left, top, right, bottom) that holds a grid's geometry: the bounding
/// box of the eight projected corners of its voxel bounds, which contain every chunk of the
/// grid (for a body the root set, which holds its relief). [`EMPTY_RECT`] when no corner
/// lies beyond the near plane (nothing of the box is drawn), [`EVERYWHERE`] when the box
/// reaches through it.
fn grid_box(
    render_to_clip: DMat4,
    eye: DVec3,
    size: (u32, u32),
    bounds: &IAabb,
    pose: &GridPose,
) -> DVec4 {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let (lo, hi) = (bounds.min.as_dvec3(), bounds.max.as_dvec3());
    let mut rect = EMPTY_RECT;
    let mut cut = 0;
    for corner in 0..8 {
        let local = DVec3::new(
            if corner & 1 == 0 { lo.x } else { hi.x },
            if corner & 2 == 0 { lo.y } else { hi.y },
            if corner & 4 == 0 { lo.z } else { hi.z },
        );
        let clip = render_to_clip * (pose.rotation * local + pose.translation - eye).extend(1.);
        if clip.w <= f64::from(Z_NEAR) {
            cut += 1;
            continue;
        }
        let pixel = DVec2::new(
            (0.5 + 0.5 * clip.x / clip.w) * width,
            (0.5 - 0.5 * clip.y / clip.w) * height,
        );
        rect = union(rect, pixel, pixel);
    }
    match cut {
        0 => rect,
        8 => EMPTY_RECT,
        _ => EVERYWHERE,
    }
}

/// A rectangle (left, top, right, bottom) that contains nothing.
const EMPTY_RECT: DVec4 = DVec4::new(
    f64::INFINITY,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NEG_INFINITY,
);

/// `rect` grown to contain the rectangle from `lo` to `hi`.
fn union(rect: DVec4, lo: DVec2, hi: DVec2) -> DVec4 {
    DVec4::new(
        cp_core::det::min(rect.x, lo.x),
        cp_core::det::min(rect.y, lo.y),
        cp_core::det::max(rect.z, hi.x),
        cp_core::det::max(rect.w, hi.y),
    )
}

/// Where `far_terrain` searches (UNIVERSUM §6.6, L32 (8)), as it writes `Footprints` of
/// `universe/far_body.wgsl`, in output pixels (left, top, right, bottom).
struct Regions {
    /// The hulls' box, 2 px wider: every point of every hull with a weight.
    region: [f32; 4],
    /// By light slot: its hull 2 px wider and the projected bounds of its grids widened by
    /// [`SEARCH_MARGIN`], for the slots whose terrain the pass hands over; empty otherwise.
    reach: [DVec4; MAX_LIGHT_SLOTS],
    /// The box around the reach rectangles, clipped to the screen.
    search: DVec4,
}

/// The search regions of one frame. `hulls` are the frame's projected hulls, `weighted` the
/// light slots whose terrain the pass hands over (one bit each) and `grids` the light slot, voxel
/// bounds and pose of every grid of the scene.
fn regions(
    hulls: &[FaceInstance],
    weighted: u16,
    grids: impl IntoIterator<Item = (usize, IAabb, GridPose)>,
    render_to_clip: DMat4,
    eye: DVec3,
    size: (u32, u32),
) -> Regions {
    let mut region = [size.0 as f32, size.1 as f32, 0., 0.];
    let mut reach = [EMPTY_RECT; MAX_LIGHT_SLOTS];
    for hull in hulls {
        if hull.body[3] <= 0. {
            continue;
        }
        let [a, b, c, d] = hull.corners;
        let slot = hull.body[0] as usize;
        for [x, y] in [
            a,
            b,
            c,
            d,
            [hull.radiance[0], hull.radiance[1]],
            [hull.radiance[2], hull.depth],
        ] {
            region[0] = cp_core::det::min(region[0], x - 2.);
            region[1] = cp_core::det::min(region[1], y - 2.);
            region[2] = cp_core::det::max(region[2], x + 2.);
            region[3] = cp_core::det::max(region[3], y + 2.);
            let point = DVec2::new(f64::from(x), f64::from(y));
            reach[slot] = union(reach[slot], point - 2., point + 2.);
        }
    }
    for (slot, bounds, pose) in grids {
        if bounds.min.cmpge(bounds.max).any() || weighted & (1 << slot) == 0 {
            continue;
        }
        let rect = grid_box(render_to_clip, eye, size, &bounds, &pose);
        reach[slot] = union(
            reach[slot],
            DVec2::new(rect.x, rect.y) - SEARCH_MARGIN,
            DVec2::new(rect.z, rect.w) + SEARCH_MARGIN,
        );
    }
    // Their bounds on the screen: one comparison rejects nearly every pixel.
    let mut search = EMPTY_RECT;
    for rect in &reach {
        let lo = DVec2::new(rect.x, rect.y).max(DVec2::ZERO);
        let hi = DVec2::new(rect.z, rect.w).min(DVec2::new(f64::from(size.0), f64::from(size.1)));
        if lo.cmple(hi).all() {
            search = union(search, lo, hi);
        }
    }
    Regions {
        region,
        reach,
        search,
    }
}

/// The pixels of a `size` output whose centre lies in `rect` (left, top, right, bottom, edges
/// included: the shader's `inside`).
fn pixels_inside(rect: [f32; 4], size: (u32, u32)) -> u64 {
    // Centres lie at k + 0.5 for k = 0 … n − 1.
    let centres = |lo: f32, hi: f32, n: u32| -> u64 {
        let first = cp_core::det::max((f64::from(lo) - 0.5).ceil(), 0.);
        let last = cp_core::det::min((f64::from(hi) - 0.5).floor(), f64::from(n) - 1.);
        if last >= first {
            (last - first) as u64 + 1
        } else {
            0
        }
    };
    centres(rect[0], rect[2], size.0) * centres(rect[1], rect[3], size.1)
}

/// What `far_terrain` searched in a frame that drew it (UNIVERSUM §8.4, L37 (3)), counted from
/// the rectangles the pass received: the pixels whose centre lies in each rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FarTerrainReach {
    /// The light slots whose terrain the pass hands over (`far.x` or `rim.x` above 0), one bit
    /// each.
    pub slots: u16,
    /// By light slot: the pixels of its reach rectangle (its hull 2 px wider and its grid bounds
    /// widened by the jitter and the search radius) on the screen; 0 outside `slots`.
    pub reach_px: [u64; MAX_LIGHT_SLOTS],
    /// The pixels of the box around the reach rectangles, where the pass tests them one by one.
    pub search_px: u64,
    /// The pixels of the hulls' box (2 px wider), where the pass multiplies in every hull's T.
    pub hulls_px: u64,
    /// The pixels of the output.
    pub screen_px: u64,
}

impl FarTerrainReach {
    /// The counts of the rectangles `regions` as the uniform holds them.
    fn of(regions: &Regions, weighted: u16, size: (u32, u32)) -> Self {
        let mut reach_px = [0; MAX_LIGHT_SLOTS];
        for (slot, (px, rect)) in reach_px.iter_mut().zip(&regions.reach).enumerate() {
            if weighted & (1 << slot) != 0 {
                *px = pixels_inside(finite(*rect), size);
            }
        }
        Self {
            slots: weighted,
            reach_px,
            search_px: pixels_inside(finite(regions.search), size),
            hulls_px: pixels_inside(regions.region, size),
            screen_px: u64::from(size.0) * u64::from(size.1),
        }
    }

    /// Whether the reach rectangle of `slot` covers the whole screen.
    #[must_use]
    pub fn whole_screen(&self, slot: usize) -> bool {
        self.slots & (1 << slot) != 0 && self.reach_px[slot] == self.screen_px
    }
}

/// `rect` as the uniform holds it: pixel coordinates stay far inside this range, which keeps
/// infinities out of the uniform.
fn finite(rect: DVec4) -> [f32; 4] {
    let limit = DVec4::splat(1e9);
    rect.clamp(-limit, limit).as_vec4().to_array()
}

/// The visible lights and the (possibly unlit) projected hulls, farthest first.
fn project(bodies: &[Body], render_to_clip: DMat4, size: (u32, u32)) -> Vec<FaceInstance> {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let mut faces = Vec::new();
    let mut order: Vec<&Body> = bodies.iter().collect();
    order.sort_by(|a, b| {
        b.centre
            .length_squared()
            .total_cmp(&a.centre.length_squared())
    });
    for body in order {
        let r = body.half_edge;
        let clip = render_to_clip * body.centre.extend(1.);
        let centre_w = clip.w;
        let front = centre_w - 3f64.sqrt() * r;
        // A body this close is resolved terrain; its corners may also lie behind the eye.
        if front <= f64::from(Z_NEAR) {
            continue;
        }
        let depth = (f64::from(Z_NEAR) / front) as f32;
        let centre = DVec2::new(
            (1. + clip.x / centre_w) * width / 2.,
            (1. - clip.y / centre_w) * height / 2.,
        );
        let mut silhouette = Vec::with_capacity(12);
        for (index, radiance) in body.faces.iter().enumerate() {
            if body.hull == 0. && body.backdrop == 0. && radiance.iter().all(|c| *c <= 0.0) {
                continue;
            }
            let axis = index / 2;
            let sign = if index % 2 == 0 { 1.0 } else { -1.0 };
            let mut normal = DVec3::ZERO;
            normal[axis] = sign;
            let face_centre = body.centre + body.rotation * (normal * r);
            // The eye is the origin: a face is seen from its outer side only.
            if (body.rotation * normal).dot(face_centre) >= 0.0 {
                continue;
            }
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let mut corners = [[0f32; 2]; 4];
            let mut lo = DVec2::splat(f64::INFINITY);
            let mut hi = DVec2::splat(f64::NEG_INFINITY);
            for (corner, (a, b)) in
                corners
                    .iter_mut()
                    .zip([(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)])
            {
                let mut local = normal * r;
                local[u] = a * r;
                local[v] = b * r;
                let clip = render_to_clip * (body.centre + body.rotation * local).extend(1.0);
                let pixel = DVec2::new(
                    (0.5 + 0.5 * clip.x / clip.w) * width,
                    (0.5 - 0.5 * clip.y / clip.w) * height,
                );
                lo = lo.min(pixel);
                hi = hi.max(pixel);
                *corner = pixel.as_vec2().to_array();
                silhouette.push(pixel);
            }
            let lo = lo.floor().max(DVec2::ZERO);
            let hi = hi.ceil().min(DVec2::new(width, height));
            if lo.x >= hi.x || lo.y >= hi.y || radiance.iter().all(|c| *c <= 0.0) {
                continue;
            }
            faces.push(FaceInstance {
                corners,
                radiance: *radiance,
                depth,
                bounds: [
                    (lo.x / width * 2.0 - 1.0) as f32,
                    (1.0 - lo.y / height * 2.0) as f32,
                    (hi.x / width * 2.0 - 1.0) as f32,
                    (1.0 - hi.y / height * 2.0) as f32,
                ],
                body: [body.slot as f32, 0., centre.x as f32, centre.y as f32],
            });
        }
        if body.hull > 0. || body.backdrop > 0. {
            let hull = outline(silhouette);
            if (3..=6).contains(&hull.len()) {
                let points: [[f32; 2]; 6] =
                    std::array::from_fn(|i| hull[i.min(hull.len() - 1)].as_vec2().to_array());
                let lo = hull
                    .iter()
                    .copied()
                    .reduce(DVec2::min)
                    .expect("nonempty hull")
                    .floor();
                let hi = hull
                    .iter()
                    .copied()
                    .reduce(DVec2::max)
                    .expect("nonempty hull")
                    .ceil();
                if hi.x > 0. && hi.y > 0. && lo.x < width && lo.y < height {
                    faces.push(FaceInstance {
                        corners: [points[0], points[1], points[2], points[3]],
                        radiance: [points[4][0], points[4][1], points[5][0]],
                        depth: points[5][1],
                        bounds: [
                            (2. * lo.x / width - 1.) as f32,
                            (1. - 2. * lo.y / height) as f32,
                            (2. * hi.x / width - 1.) as f32,
                            (1. - 2. * hi.y / height) as f32,
                        ],
                        body: [body.slot as f32, 2., depth, body.hull],
                    });
                }
            }
        }
        if body.point.iter().any(|&v| v > 0.) {
            // |row_y| is the vertical focal length in NDC even for a rotated camera.
            let focal = render_to_clip.row(1).truncate().length() * height / 2.;
            let inv_sr = focal * focal / cp_core::det::powi(centre_w / body.centre.length(), 3);
            let lo = centre.floor() - 17.;
            let hi = centre.floor() + 18.;
            if hi.x > 0. && hi.y > 0. && lo.x < width && lo.y < height {
                faces.push(FaceInstance {
                    corners: [[0.; 2]; 4],
                    radiance: body.point.map(|flux| (f64::from(flux) * inv_sr) as f32),
                    depth,
                    bounds: [
                        (2. * lo.x / width - 1.) as f32,
                        (1. - 2. * lo.y / height) as f32,
                        (2. * hi.x / width - 1.) as f32,
                        (1. - 2. * hi.y / height) as f32,
                    ],
                    body: [body.slot as f32, 1., centre.x as f32, centre.y as f32],
                });
            }
        }
    }
    faces
}

#[derive(Debug)]
struct Group {
    resolved: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
    sky: wgpu::BindGroup,
}

#[derive(Debug)]
pub(crate) struct FarBodies {
    e5: Option<[wgpu::RenderPipeline; FAR_BODY_E5_PIPELINES]>,
    eye_hulls: bool,
    faces: wgpu::RenderPipeline,
    limit: wgpu::RenderPipeline,
    terrain: wgpu::RenderPipeline,
    mask: wgpu::RenderPipeline,
    sky_depth: Option<wgpu::TextureView>,
    mask_start: u32,
    layout: wgpu::BindGroupLayout,
    instances: wgpu::Buffer,
    hulls: wgpu::Buffer,
    bodies: Vec<Body>,
    /// The light slots whose terrain `far_terrain` hands over (`far.x` or `rim.x` above 0,
    /// as in the shader), one bit each, whether or not the body is drawn.
    weighted: u16,
    count: u32,
    pub(crate) resolved_terrain: bool,
    /// What the last prepared frame searched; it holds for that frame while `resolved_terrain`.
    reach: FarTerrainReach,
    groups: Vec<Group>,
    active: usize,
}

fn far_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    stages: &wgpu::PipelineLayout,
    label: &str,
    fragment: &str,
) -> wgpu::RenderPipeline {
    use wgpu::*;
    let attributes =
        vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4,3=>Float32x4,4=>Float32x4];
    let screen = matches!(fragment, "far_terrain" | "far_terrain_e5");
    let operation = if fragment == "far_face_limit" {
        BlendOperation::Min
    } else {
        BlendOperation::Add
    };
    let mask = fragment == "far_mask";
    let buffers = [Some(VertexBufferLayout {
        array_stride: size_of::<FaceInstance>() as u64,
        step_mode: VertexStepMode::Instance,
        attributes: &attributes,
    })];
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(stages),
        vertex: VertexState {
            module,
            entry_point: Some(if screen {
                "far_screen"
            } else {
                "far_face_vertex"
            }),
            compilation_options: Default::default(),
            buffers: if screen { &[] } else { &buffers },
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: HDR_FORMAT,
                blend: (!screen).then_some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation,
                    },
                    alpha: BlendComponent::REPLACE,
                }),
                // The silhouettes write the receiver depth alone.
                write_mask: if screen {
                    ColorWrites::ALL
                } else if mask {
                    ColorWrites::empty()
                } else {
                    ColorWrites::COLOR
                },
            })],
        }),
        multisample: Default::default(),
        depth_stencil: (screen || mask).then_some(DepthStencilState {
            format: TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(if screen {
                CompareFunction::Always
            } else {
                CompareFunction::GreaterEqual
            }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn display_face([r, g, b, visibility]: [f32; 4], night_floor: f32) -> [f32; 3] {
    if night_floor > 0. {
        // The live producer applied visibility before the night floor.
        [r, g, b]
    } else {
        [r, g, b].map(|v| v * visibility)
    }
}

impl FarBodies {
    pub(crate) fn new(gpu: &GpuContext, library: &ShaderLibrary) -> Result<Self, RenderError> {
        use wgpu::*;
        let module = library.create_module(gpu, "universe/far_body.wgsl")?;
        capture(gpu, "far body pipelines", |device| {
            let texture = |binding, sample_type| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("far body"),
                entries: &[
                    BindGroupLayoutEntry {
                        binding: 0,
                        visibility: ShaderStages::FRAGMENT,
                        ty: BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    texture(1, TextureSampleType::Float { filterable: false }),
                    texture(3, TextureSampleType::Float { filterable: false }),
                    texture(4, TextureSampleType::Depth),
                    texture(7, TextureSampleType::Depth),
                    texture(9, TextureSampleType::Float { filterable: false }),
                    BindGroupLayoutEntry {
                        binding: 8,
                        visibility: ShaderStages::FRAGMENT,
                        ty: BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    BindGroupLayoutEntry {
                        binding: 5,
                        visibility: ShaderStages::FRAGMENT,
                        ty: BindingType::Buffer {
                            ty: BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                ],
            });
            let stages = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("far body"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let make = |label, fragment| far_pipeline(device, &module, &stages, label, fragment);
            Self {
                mask: make("far silhouette", "far_mask"),
                mask_start: 0,
                sky_depth: None,
                faces: make("far body faces", "far_face_fragment"),
                limit: make("far body HDR limit", "far_face_limit"),
                terrain: make("far terrain share", "far_terrain"),
                e5: None,
                eye_hulls: false,
                instances: device.create_buffer(&BufferDescriptor {
                    label: Some("far body faces"),
                    size: (MAX_FACES * size_of::<FaceInstance>()) as u64,
                    usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                hulls: device.create_buffer(&BufferDescriptor {
                    label: Some("projected hulls by light slot"),
                    size: FOOTPRINTS_BYTES as u64,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                layout,
                bodies: Vec::new(),
                weighted: 0,
                count: 0,
                resolved_terrain: false,
                reach: FarTerrainReach::default(),
                groups: Vec::new(),
                active: 0,
            }
        })
    }

    /// Reuse the lighting pass's sky and cloud bindings. No new textures, per-frame
    /// groups or E4 pipelines are allocated by the E5 terrain handover.
    pub(crate) fn enable_e5(
        &mut self,
        gpu: &GpuContext,
        shading: &wgpu::BindGroupLayout,
    ) -> Result<(), RenderError> {
        if self.e5.is_some() {
            return Ok(());
        }
        let module = ShaderLibrary::builtin().create_module(gpu, "universe/far_body.wgsl")?;
        self.e5 = Some(capture(gpu, "E5 far body pipelines", |device| {
            let stages = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("E5 far body"),
                bind_group_layouts: &[Some(&self.layout), None, None, Some(shading)],
                immediate_size: 0,
            });
            [
                far_pipeline(
                    device,
                    &module,
                    &stages,
                    "E5 terrain share",
                    "far_terrain_e5",
                ),
                far_pipeline(
                    device,
                    &module,
                    &stages,
                    "E5 body faces",
                    "far_face_fragment_e5",
                ),
            ]
        })?);
        Ok(())
    }

    pub(crate) fn e5_pipeline_count(&self) -> usize {
        usize::from(self.e5.is_some()) * FAR_BODY_E5_PIPELINES
    }

    pub(crate) fn instance_bytes(&self) -> u64 {
        self.instances.size() + self.hulls.size()
    }

    /// Takes the far faces of the valid slots of an active table; `None` draws nothing.
    pub(crate) fn set(&mut self, table: Option<&UniverseData>) {
        self.eye_hulls = eye_hulls(table);
        self.bodies.clear();
        self.weighted = 0;
        self.resolved_terrain = false;
        let Some(table) = table else {
            return;
        };
        let mut any_drawn = false;
        for (slot, (light, faces)) in table.lights.iter().zip(&table.far_faces).enumerate() {
            self.weighted |= u16::from(light.far[0] > 0. || light.rim[0] > 0.) << slot;
            let hull = 1. - (1. - light.far[0]) * (1. - light.rim[0]);
            // The hull's occlusion fades with the geometry in the 4 → 2 px band only.
            let geometry = if light.far[2] > 0. && light.far[2] < 1. {
                light.far[2]
            } else {
                1.
            };
            // Slot 0 keeps its terrain light: its cube share stays 0 (§6.7).
            let terrain = if slot == 0 { 1. } else { 1. - light.far[0] };
            let backdrop = light.rim[1] * terrain;
            let drawn = hull > 0. || light.far[2] > 0. && light.far[2] < 1.;
            if table.header[1] & (1 << slot) == 0
                || !drawn && backdrop <= 0.
                || !faces.iter().flatten().all(|c| c.is_finite() && *c >= 0.0)
            {
                continue;
            }
            any_drawn |= drawn;
            let [x, y, z, half_edge] = light.centre_radius.map(f64::from);
            let [qx, qy, qz, qw] = light.rotation.map(f64::from);
            let centre = DVec3::new(x, y, z);
            let rotation = DQuat::from_xyzw(qx, qy, qz, qw).normalize();
            let face_light = faces.map(|face| display_face(face, light.rim[2]));
            let to_eye = rotation.conjugate() * -centre.normalize_or_zero();
            let projected = (0..3)
                .map(|axis| {
                    let face = 2 * axis + usize::from(to_eye[axis] < 0.);
                    DVec3::from_array(face_light[face].map(f64::from)) * to_eye[axis].abs()
                })
                .sum::<DVec3>();
            let point = if light.far[2] > 0. && light.far[2] < 1. {
                projected
                    * cp_core::det::powi(2. * half_edge / centre.length(), 2)
                    * f64::from(1. - light.far[2])
            } else {
                DVec3::ZERO
            };
            self.bodies.push(Body {
                centre,
                rotation,
                half_edge,
                faces: face_light.map(|face| face.map(|c| c * light.far[0] * light.far[2])),
                slot,
                point: point.as_vec3().to_array(),
                hull,
                geometry,
                backdrop,
            });
        }
        // A terrain disc alone changes nothing: it only stands behind another body's rim.
        if !any_drawn {
            self.bodies.clear();
        }
    }

    /// Projects this frame's faces and binds the resolved scene and its depth. `views` are
    /// this frame's TAA destination, the material and scene depth of the G-buffer, the HDR
    /// target and the receiver depth; `grids` the light slot, voxel bounds and pose of every
    /// grid of the scene.
    pub(crate) fn prepare(
        &mut self,
        gpu: &GpuContext,
        camera: &Camera,
        size: (u32, u32),
        views: [&wgpu::TextureView; 5],
        uniforms: [&wgpu::Buffer; 2],
        grids: impl IntoIterator<Item = (usize, IAabb, GridPose)>,
    ) -> Result<(), RenderError> {
        let [resolved, material, depth, hdr, receiver] = views;
        self.resolved_terrain = false;
        self.count = 0;
        if self.bodies.is_empty() {
            return Ok(());
        }
        // The same projection as the frame's `ExtrasContext::render_to_clip`.
        let render_to_clip = camera.render_to_clip(size.0 as f32 / size.1 as f32);
        let mut faces = project(&self.bodies, render_to_clip, size);
        // Points, faces, then the hulls that replace terrain, then the mere terrain discs.
        // A point's part joins the part the sky splat drew through T before the far
        // brighter faces are added: the half-float sum then rounds once, not twice.
        let class = |face: &FaceInstance| {
            let [_, kind, _, hull] = face.body;
            if kind == 2. {
                2 + u8::from(hull <= 0.)
            } else {
                u8::from(kind != 1.)
            }
        };
        faces.sort_by_key(class);
        self.mask_start = faces.partition_point(|face| class(face) < 2) as u32;
        let drawn = faces.partition_point(|face| class(face) < 3);
        if drawn == 0 {
            return Ok(());
        }
        self.resolved_terrain = true;
        if self.sky_depth.as_ref() != Some(receiver) {
            self.groups.clear();
            self.sky_depth = Some(receiver.clone());
        }
        if let Some(index) = self
            .groups
            .iter()
            .position(|g| &g.resolved == resolved && &g.depth == depth)
        {
            self.active = index;
        } else {
            let native_depth = depth;
            let terrain_history = resolved;
            let [group, sky] = capture(gpu, "far body bindings", |device| {
                use wgpu::BindingResource::TextureView as View;
                [
                    (resolved, depth),
                    (hdr, self.sky_depth.as_ref().expect("size checked")),
                ]
                .map(|(resolved, depth)| {
                    let entries = [
                        (0, uniforms[0].as_entire_binding()),
                        (1, View(resolved)),
                        (3, View(material)),
                        (4, View(depth)),
                        (5, uniforms[1].as_entire_binding()),
                        (7, View(native_depth)),
                        (8, self.hulls.as_entire_binding()),
                        (9, View(terrain_history)),
                    ]
                    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("far body"),
                        layout: &self.layout,
                        entries: &entries,
                    })
                })
            })?;
            // The two history textures alternate; a resize replaces both.
            if self.groups.len() == 2 {
                self.groups.swap_remove(1 - self.active.min(1));
            }
            self.active = self.groups.len();
            self.groups.push(Group {
                resolved: resolved.clone(),
                depth: depth.clone(),
                group,
                sky,
            });
        }
        gpu.queue
            .write_buffer(&self.instances, 0, bytemuck::cast_slice(&faces));
        let mut hulls = [[[0f32; 4]; 4]; MAX_LIGHT_SLOTS];
        for hull in &faces[self.mask_start as usize..] {
            let [a, b, c, d] = hull.corners;
            let slot = hull.body[0] as usize;
            let body = self
                .bodies
                .iter()
                .find(|body| body.slot == slot)
                .expect("a hull of a listed body");
            hulls[slot] = [
                [a[0], a[1], b[0], b[1]],
                [c[0], c[1], d[0], d[1]],
                [
                    hull.radiance[0],
                    hull.radiance[1],
                    hull.radiance[2],
                    hull.depth,
                ],
                [body.geometry, body.backdrop, hull.body[2], body.hull],
            ];
        }
        // The 3×3 search for a pixel's terrain (`owner` in far_body.wgsl) runs only where the
        // terrain of a body that far_terrain hands over can lie within its reach (§6.6,
        // L32 (8)), one rectangle per light slot: around its hull, and within SEARCH_MARGIN
        // of the projected bounds of its grids. Those bounds hold all of the body's relief
        // (its root set), whatever its height. Beyond them far_terrain keeps the TAA output.
        let regions = regions(
            &faces[self.mask_start as usize..],
            self.weighted,
            grids,
            render_to_clip,
            camera.position,
            size,
        );
        self.reach = FarTerrainReach::of(&regions, self.weighted, size);
        let mut tail = [[0f32; 4]; 2 + MAX_LIGHT_SLOTS];
        tail[0] = regions.region;
        tail[1] = finite(regions.search);
        for (out, rect) in tail[2..].iter_mut().zip(regions.reach) {
            *out = finite(rect);
        }
        gpu.queue
            .write_buffer(&self.hulls, 0, bytemuck::cast_slice(&hulls));
        gpu.queue.write_buffer(
            &self.hulls,
            (MAX_LIGHT_SLOTS * 64) as u64,
            bytemuck::cast_slice(&tail),
        );
        self.count = drawn as u32;
        Ok(())
    }

    pub(crate) fn sky_depth(&self) -> Option<&wgpu::TextureView> {
        self.sky_depth.as_ref().filter(|_| self.resolved_terrain)
    }

    /// What the last frame's `far_terrain` searched, if that frame drew it.
    pub(crate) fn reach(&self) -> Option<&FarTerrainReach> {
        self.resolved_terrain.then_some(&self.reach)
    }

    pub(crate) fn skip_frame(&mut self) {
        self.resolved_terrain = false;
        self.count = 0;
    }

    /// Drops the bind groups and the receiver view: the renderer calls this when it recreates
    /// its transient bindings, so that no view of a replaced target stays alive until the next
    /// frame that draws a far body. `prepare` binds the new views.
    pub(crate) fn release_bindings(&mut self) {
        self.skip_frame();
        self.groups.clear();
        self.sky_depth = None;
        self.active = 0;
    }

    /// True while a bind group or the receiver view of an earlier frame is held.
    #[cfg(test)]
    pub(crate) fn holds_bindings(&self) -> bool {
        !self.groups.is_empty() || self.sky_depth.is_some()
    }

    pub(crate) fn record_terrain(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        shading: Option<&wgpu::BindGroup>,
    ) {
        if let Some(([terrain, _], group)) =
            self.e5.as_ref().zip(shading).filter(|_| self.eye_hulls)
        {
            pass.set_pipeline(terrain);
            pass.set_bind_group(3, group, &[]);
        } else {
            pass.set_pipeline(&self.terrain);
        }
        pass.set_bind_group(0, &self.groups[self.active].group, &[]);
        pass.draw(0..3, 0..1);
        if self.mask_start < self.count {
            pass.set_pipeline(&self.mask);
            pass.set_vertex_buffer(0, self.instances.slice(..));
            pass.draw(0..4, self.mask_start..self.count);
        }
    }

    /// Adds the faces to the sky layer. `limit` bounds additive overlaps where no
    /// full-screen HDR limit follows in the same pass.
    pub(crate) fn record(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        limit: bool,
        shading: Option<&wgpu::BindGroup>,
    ) {
        if self.count == 0 {
            return;
        }
        let Some(bindings) = self.groups.get(self.active) else {
            return;
        };
        pass.set_bind_group(0, &bindings.sky, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        if let Some(([_, faces], group)) = self.e5.as_ref().zip(shading).filter(|_| self.eye_hulls)
        {
            pass.set_pipeline(faces);
            pass.set_bind_group(3, group, &[]);
        } else {
            pass.set_pipeline(&self.faces);
        }
        pass.draw(0..4, 0..self.mask_start);
        if limit {
            pass.set_pipeline(&self.limit);
            pass.draw(0..4, 0..self.mask_start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn e5_far_terrain_only_uses_the_light_group_on_a_non_map_frame() {
        let mut table = UniverseData::zeroed();
        assert!(!eye_hulls(None));
        table.header[3] = 1;
        assert!(!eye_hulls(Some(&table)));
        table.header[3] = 0;
        assert!(eye_hulls(Some(&table)));
        assert_eq!(FAR_BODY_E5_PIPELINES, 2);
    }

    #[test]
    fn e5_far_terrain_and_faces_link_the_sky_and_keep_the_old_groups() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "universe/far_body.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        for (fs, screen, bindings) in [
            ("far_terrain", true, &[][..]),
            ("far_face_fragment", false, &[]),
            ("far_terrain_e5", true, &[0, 2, 3, 4, 8, 14]),
            ("far_face_fragment_e5", false, &[0]),
        ] {
            let vs = if screen {
                "far_screen"
            } else {
                "far_face_vertex"
            };
            let layout = shader.stage_layout(Some((vs, false)), fs, screen, &[HDR_FORMAT]);
            let mut active = Vec::new();
            for (g, entry) in layout {
                assert_eq!(entry.visibility, wgpu::ShaderStages::FRAGMENT);
                if g == 0 {
                    assert!(matches!(entry.binding, 0 | 1 | 3 | 4 | 5 | 7 | 8 | 9));
                } else {
                    assert_eq!(g, 3, "{fs}");
                    active.push(entry.binding);
                }
            }
            active.sort_unstable();
            assert_eq!(active, bindings, "{fs}");
        }
    }

    #[test]
    fn e5_far_rim_partitions_the_pixel_between_terrain_cube_and_open_sky() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "universe/far_body.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let (_, f) = shader
            .module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("e5_rim_weights"))
            .unwrap();
        let wgpu::naga::Expression::Compose { components, .. } = &f.expressions[result(f)] else {
            panic!("expected the three rim weights")
        };
        assert_eq!(components.len(), 3);
        // Reference for LICHT §7.2. The analytic face pass contributes the
        // cube independently. Test all three shares, including cloud opacity.
        for i in 0..=16 {
            let area = i as f32 / 16.;
            for j in 0..=8 {
                let edge = j as f32 / 8.;
                for share in [0., 0.125, 0.5, 0.875, 1.] {
                    for old_t in [0., 0.01, 0.8, 1.] {
                        for geometry in [0.25, 1.] {
                            let cover = geometry * area;
                            let old = (1. - share) * (1. - edge);
                            let terrain = old * (1. - old_t) + (1. - share) * edge * cover;
                            let at =
                                |i: usize| weight(f, components[i], [edge, share, area, cover]);
                            assert_eq!(at(0), old);
                            assert_eq!(at(0) + at(1) + at(2), 1.);
                            assert!((at(0) * (1. - old_t) + at(1) - terrain).abs() < 2e-6);
                            let cube = share * cover;
                            let sky = old * old_t + (1. - old) * (1. - cover);
                            for t in [0., 0.375, 1.] {
                                let total: f32 = t * (terrain + cube + sky) + (1. - t);
                                assert!((total - 1.).abs() < 2e-6);
                            }
                        }
                    }
                }
            }
        }
    }

    // Evaluate the shader's scalar blend factors directly from the validated
    // expression tree. This also catches drift from CPU photometric examples.
    fn weight(
        f: &wgpu::naga::Function,
        id: wgpu::naga::Handle<wgpu::naga::Expression>,
        args: [f32; 4],
    ) -> f32 {
        use wgpu::naga::{BinaryOperator as Op, Expression as E, Literal, MathFunction};
        let read = |id| weight(f, id, args);
        match f.expressions[id] {
            E::Literal(Literal::F32(v)) => v,
            E::FunctionArgument(i) => args[i as usize],
            E::AccessIndex { base, index }
                if matches!(f.expressions[base], E::FunctionArgument(0)) =>
            {
                args[index as usize]
            }
            E::Binary { op, left, right } => match op {
                Op::Add => read(left) + read(right),
                Op::Subtract => read(left) - read(right),
                Op::Multiply => read(left) * read(right),
                Op::Divide => read(left) / read(right),
                _ => panic!("unexpected factor operation"),
            },
            E::Math {
                fun: MathFunction::Min,
                arg,
                arg1: Some(b),
                ..
            } => cp_core::det::min(read(arg), read(b)),
            E::Math {
                fun: MathFunction::Max,
                arg,
                arg1: Some(b),
                ..
            } => cp_core::det::max(read(arg), read(b)),
            _ => panic!("unexpected blend factor: {:?}", f.expressions[id]),
        }
    }

    fn result(f: &wgpu::naga::Function) -> wgpu::naga::Handle<wgpu::naga::Expression> {
        let Some(wgpu::naga::Statement::Return { value: Some(id) }) = f.body.last() else {
            panic!("missing return")
        };
        *id
    }

    #[test]
    fn e5_terminator_projects_both_signs_only_from_the_e5_receivers() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "voxel/lighting_e5.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let global = shader
            .module
            .global_variables
            .iter()
            .find(|(_, v)| v.name.as_deref() == Some("e5_terminator"))
            .unwrap()
            .0;
        for (i, entry) in shader.module.entry_points.iter().enumerate() {
            let usage = shader.info.get_entry_point(i)[global];
            assert_eq!(
                usage.contains(wgpu::naga::valid::GlobalUse::WRITE),
                entry.name.starts_with("fs_e5"),
                "{}",
                entry.name
            );
        }
        let (_, f) = shader
            .module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("e5_face_height"))
            .unwrap();
        let value = result(f);
        for side in [-1., 1.] {
            for distance in [0.25, 1., 1.5, 20.] {
                assert_eq!(
                    weight(f, value, [side, side * distance, 0., 0.]),
                    distance - 1.
                );
                assert!(weight(f, value, [side, -side * distance, 0., 0.]) < 0.);
            }
        }
    }

    #[test]
    fn e5_terminator_does_not_jump_when_reference_coverage_starts() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "voxel/lighting_e5.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let (_, f) = shader
            .module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("e5_sliver_share"))
            .unwrap();
        let value = result(f);
        for i in 0..=64 {
            let t = i as f32 / 64.;
            for args in [[1., t, 0., 0.], [1., 0., t, 0.], [1., t, t, 0.]] {
                assert_eq!(weight(f, value, args), 1. - t);
            }
            assert_eq!(weight(f, value, [t, 0., 0., 0.]), t);
        }
    }

    #[test]
    fn e5_analytic_cube_keeps_the_live_floor_in_an_eclipse() {
        let face = [0.02, 0.02, 0.02, 0.];
        assert_eq!(display_face(face, 0.), [0.; 3]);
        assert_eq!(display_face(face, 0.02), [0.02; 3]);
        let partial = [0.25, 0.5, 1., 0.5];
        assert_eq!(display_face(partial, 0.), [0.125, 0.25, 0.5]);
        assert_eq!(display_face(partial, 0.02), [0.25, 0.5, 1.]);
    }

    #[test]
    fn e5_terminator_sunlight_conserves_area_and_caps_only_live_slivers() {
        let shader = ShaderLibrary::builtin()
            .validate(
                "universe/light.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let (_, f) = shader
            .module
            .functions
            .iter()
            .find(|(_, f)| f.name.as_deref() == Some("e5_sunlit_gain"))
            .unwrap();
        let value = result(f);
        for peak in [0.001, 0.2, 0.7, 1., 40., 6400.] {
            for i in 0..=32 {
                let area = i as f32 / 32.;
                let live = weight(f, value, [area, 1., peak, 0.7]);
                assert!((live * peak - area * cp_core::det::min(peak, 0.7)).abs() < 1e-6);
                let physical = weight(f, value, [area, 1., peak, peak]);
                assert_eq!(physical, area);
                let adjacent = weight(f, value, [1. - area, 1., peak, peak]);
                assert_eq!(physical + adjacent, 1.);
                assert_eq!(weight(f, value, [area, 0., peak, 0.7]), 1.);
            }
        }
    }

    fn area(corners: &[[f32; 2]; 4]) -> f64 {
        let mut sum = 0.0;
        for i in 0..4 {
            let [ax, ay] = corners[i].map(f64::from);
            let [bx, by] = corners[(i + 1) % 4].map(f64::from);
            sum += ax * by - bx * ay;
        }
        0.5 * sum.abs()
    }

    /// The projected faces carry the Lambert cube's far-field flux: the sum of
    /// radiance times pixel area equals radiance times the faces' solid angles.
    #[test]
    fn projected_faces_cover_the_cubes_solid_angle() {
        let camera = super::super::camera::Camera {
            position: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            fov_y: 60f32.to_radians(),
        };
        let size = (1920, 1080);
        let focal = 540.0 / cp_core::det::tan(30f64.to_radians());
        let rotation = DQuat::from_euler(cp_core::math::EulerRot::XYZ, 0.4, 0.7, 0.2);
        let half_edge = 2750.0;
        for distance in [80_000.0, 643_000.0, 2_500_000.0] {
            let body = Body {
                centre: DVec3::new(0.0, 0.0, -distance),
                rotation,
                half_edge,
                faces: [[1.0; 3]; 6],
                slot: 1,
                point: [0.; 3],
                hull: 0.,
                geometry: 1.,
                backdrop: 0.,
            };
            let faces = project(&[body], camera.render_to_clip(16.0 / 9.0), size);
            assert_eq!(faces.len(), 3);
            assert!(
                faces
                    .iter()
                    .all(|f| f.radiance == [1.0; 3] && f.body == [1., 0., 960., 540.])
            );
            let eye = rotation.conjugate() * DVec3::Z;
            let expected: f64 = (0..3)
                .map(|k| eye[k].abs() * cp_core::det::powi(2.0 * half_edge / distance * focal, 2))
                .sum();
            let measured: f64 = faces.iter().map(|f| area(&f.corners)).sum();
            // Perspective foreshortening over the cube's depth is of order R/d.
            assert!(
                (measured / expected - 1.0).abs() < 2.5 * half_edge / distance + 1e-4,
                "{distance}: {measured} against {expected}"
            );
            for face in faces {
                assert!(face.depth > 0.0 && face.depth < 1.0);
                assert!(face.bounds[0] < face.bounds[2] && face.bounds[1] > face.bounds[3]);
            }
        }
    }

    /// The pixels whose centre passes the shader's `inside` test, one by one.
    fn centres_inside(rect: [f32; 4], size: (u32, u32)) -> u64 {
        let mut n = 0;
        for y in 0..size.1 {
            for x in 0..size.0 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                n += u64::from(px >= rect[0] && py >= rect[1] && px <= rect[2] && py <= rect[3]);
            }
        }
        n
    }

    #[test]
    fn pixel_counts_follow_the_shaders_inside_test() {
        let size = (64, 48);
        for rect in [
            [0.5, 0.5, 2.5, 1.5],
            [0.6, 0.5, 2.4, 1.49],
            [-10., -3., 1., 100.],
            [63.5, 47.5, 63.5, 47.5],
            [63.6, 0., 70., 48.],
            [10.25, 7.75, 30.5, 40.],
            // Empty: the hulls' box without a hull, and the rectangles of `finite`.
            [64., 48., 0., 0.],
            finite(EMPTY_RECT),
            finite(EVERYWHERE),
        ] {
            assert_eq!(
                pixels_inside(rect, size),
                centres_inside(rect, size),
                "{rect:?}"
            );
        }
        assert_eq!(pixels_inside(finite(EVERYWHERE), size), 64 * 48);
        assert_eq!(pixels_inside(finite(EMPTY_RECT), size), 0);
    }

    /// `far_terrain`'s reach for a body in the rim band (slot 2) with its own grid, a handed-over
    /// slot whose grid reaches through the near plane (5) and a grid of a slot the pass does not
    /// hand over (7) (UNIVERSUM §8.4, L37 (3)).
    #[test]
    fn reach_counts_each_handed_over_slot_its_box_and_the_hulls_box() {
        let camera = super::super::camera::Camera {
            position: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            fov_y: 60f32.to_radians(),
        };
        let size = (320, 180);
        let clip = camera.render_to_clip(16. / 9.);
        let rotation = DQuat::from_euler(cp_core::math::EulerRot::XYZ, 0.4, 0.7, 0.2);
        let centre = DVec3::new(150., -40., -1000.);
        let body = Body {
            centre,
            rotation,
            half_edge: 64.,
            faces: [[0.; 3]; 6],
            slot: 2,
            point: [0.; 3],
            hull: 0.99,
            geometry: 1.,
            backdrop: 1.,
        };
        let hulls: Vec<_> = project(&[body], clip, size)
            .into_iter()
            .filter(|face| face.body[1] == 2.)
            .collect();
        assert_eq!(hulls.len(), 1);
        let hull = hulls[0];
        let points = [
            hull.corners[0],
            hull.corners[1],
            hull.corners[2],
            hull.corners[3],
            [hull.radiance[0], hull.radiance[1]],
            [hull.radiance[2], hull.depth],
        ]
        .map(|[x, y]| DVec2::new(f64::from(x), f64::from(y)));
        let lo = points.iter().copied().reduce(DVec2::min).unwrap();
        let hi = points.iter().copied().reduce(DVec2::max).unwrap();
        let own = (
            2,
            IAabb {
                min: cp_core::math::IVec3::splat(-64),
                max: cp_core::math::IVec3::splat(64),
            },
            GridPose {
                rotation,
                translation: centre,
            },
        );
        let around_eye = IAabb {
            min: cp_core::math::IVec3::splat(-100),
            max: cp_core::math::IVec3::splat(100),
        };
        let weighted = (1 << 2) | (1 << 5);
        let all = regions(
            &hulls,
            weighted,
            [
                own,
                (5, around_eye, GridPose::IDENTITY),
                (7, around_eye, GridPose::IDENTITY),
            ],
            clip,
            camera.position,
            size,
        );
        // The body's own grid projects onto its hull's box: the reach is that box 2 px wider.
        let rect = all.reach[2];
        for (got, want) in [rect.x, rect.y, rect.z, rect.w].into_iter().zip([
            lo.x - 2.,
            lo.y - 2.,
            hi.x + 2.,
            hi.y + 2.,
        ]) {
            assert!((got - want).abs() < 1e-3, "{rect:?} against {lo:?} {hi:?}");
        }
        let reach = FarTerrainReach::of(&all, weighted, size);
        assert_eq!(reach.slots, weighted);
        assert_eq!(reach.screen_px, 320 * 180);
        assert_eq!(reach.reach_px[2], centres_inside(finite(rect), size));
        assert!(reach.reach_px[2] > 0 && !reach.whole_screen(2));
        // A grid whose box reaches through the near plane makes its slot's reach the screen.
        assert!(reach.whole_screen(5));
        assert_eq!(reach.search_px, reach.screen_px);
        // A slot the pass does not hand over has no reach, whatever its grid.
        assert_eq!(reach.reach_px[7], 0);
        assert!(!reach.whole_screen(7));
        let hulls_box = [lo.x - 2., lo.y - 2., hi.x + 2., hi.y + 2.].map(|v| v as f32);
        assert_eq!(reach.hulls_px, centres_inside(hulls_box, size));
        assert_eq!(reach.hulls_px, reach.reach_px[2]);
        // Without that grid slot 5 is handed over without a reach, and the box around the
        // rectangles is slot 2's.
        let own_only = regions(&hulls, weighted, [own], clip, camera.position, size);
        let reach = FarTerrainReach::of(&own_only, weighted, size);
        assert_eq!(reach.reach_px[5], 0);
        assert!(!reach.whole_screen(5));
        assert_eq!(reach.search_px, reach.reach_px[2]);
        // Without hulls and grids nothing is searched.
        let none = FarTerrainReach::of(
            &regions(&[], weighted, [], clip, camera.position, size),
            weighted,
            size,
        );
        assert_eq!(
            (none.reach_px, none.search_px, none.hulls_px),
            ([0; MAX_LIGHT_SLOTS], 0, 0)
        );
    }

    #[test]
    fn faces_behind_the_eye_or_without_light_are_skipped() {
        let camera = super::super::camera::Camera {
            position: DVec3::ZERO,
            orientation: DQuat::IDENTITY,
            fov_y: 1.0,
        };
        let clip = camera.render_to_clip(1.0);
        let body = |z: f64, faces| Body {
            centre: DVec3::new(0.0, 0.0, z),
            rotation: DQuat::IDENTITY,
            half_edge: 10.0,
            faces,
            slot: 1,
            point: [0.; 3],
            hull: 0.,
            geometry: 1.,
            backdrop: 0.,
        };
        assert!(project(&[body(1000.0, [[1.0; 3]; 6])], clip, (64, 64)).is_empty());
        assert!(project(&[body(-12.0, [[1.0; 3]; 6])], clip, (64, 64)).is_empty());
        assert!(project(&[body(-1000.0, [[0.0; 3]; 6])], clip, (64, 64)).is_empty());
        // Face on: only +Z looks at the eye.
        assert_eq!(
            project(&[body(-1000.0, [[1.0; 3]; 6])], clip, (64, 64)).len(),
            1
        );
    }
}
