//! Camera-relative map primitives for the read-only reversed-depth overlay.
use std::sync::LazyLock;

use crate::{
    RenderError,
    extension::{ExtrasContext, FrameExtras},
    gpu::GpuContext,
    scope::capture,
    shader::{BUILTIN_FILES, ShaderFile, ShaderLibrary},
};
use bytemuck::{Pod, Zeroable};
use cp_core::math::{DVec2, DVec3, DVec4};

const SHADER: &str = "map/overlay.wgsl";
static LIBRARY: LazyLock<ShaderLibrary> = LazyLock::new(|| {
    let map = ShaderFile::new(SHADER, include_str!("wgsl/overlay.wgsl"));
    ShaderLibrary::new([BUILTIN_FILES, &[map]].concat().leak())
});

/// A polyline in camera-relative metres in F. Repeat the first point to close a ring.
#[derive(Clone, Debug)]
pub struct MapLine {
    pub points: Vec<DVec3>,
    pub rgba: [f32; 4],
    pub dashed: bool,
}
/// Filled, constant-screen-radius icon at a camera-relative centre.
#[derive(Clone, Debug)]
pub struct MapMarker {
    pub centre: DVec3,
    pub radius_px: f32,
    pub rgba: [f32; 4],
}
/// Lines and icons are depth tested; the optional eyepiece is in front of both.
#[derive(Clone, Debug, Default)]
pub struct MapFrame {
    pub lines: Vec<MapLine>,
    pub markers: Vec<MapMarker>,
    pub eyepiece: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MapInstance {
    a: [f32; 4],
    b: [f32; 4],
    rgba: [f32; 4],
    params: [f32; 4],
}

fn buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("map primitives"),
        size,
        mapped_at_creation: false,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
    })
}

/// Draws 1.5 px antialiased polylines, markers and the telescope eyepiece.
pub struct MapOverlay {
    pipeline: wgpu::RenderPipeline,
    buffer: wgpu::Buffer,
    frame: MapFrame,
    instances: Vec<MapInstance>,
}

impl MapOverlay {
    /// Build the overlay for the post-composite output format at startup.
    pub fn new(gpu: &GpuContext, output_format: wgpu::TextureFormat) -> Result<Self, RenderError> {
        use wgpu::*;
        let module = LIBRARY.create_module(gpu, SHADER)?;
        capture(gpu, "create map overlay", |device| {
            const ATTRIBUTES: [VertexAttribute; 4] = vertex_attr_array![
                0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
            ];
            let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("map overlay"),
                layout: None,
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("map_vertex"),
                    compilation_options: Default::default(),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: size_of::<MapInstance>() as u64,
                        step_mode: VertexStepMode::Instance,
                        attributes: &ATTRIBUTES,
                    })],
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("map_fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: output_format,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: TextureFormat::Depth32Float,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            Self {
                pipeline,
                buffer: buffer(device, size_of::<MapInstance>() as u64),
                instances: Vec::new(),
                frame: MapFrame::default(),
            }
        })
    }

    /// Allocated GPU bytes of the growing instance buffer, including unused capacity.
    #[must_use]
    pub fn resident_bytes(&self) -> u64 {
        self.buffer.size()
    }

    /// Replace the geometry for the next prepare on the displayed camera.
    pub fn set_frame(&mut self, frame: &MapFrame) {
        self.frame.clone_from(frame);
    }
}

// Clip at the near plane before dividing by w. Then clip in screen space
// (including one filter radius) before narrowing to f32, even at galaxy scale.
fn project(p: DVec4, half: DVec2) -> DVec3 {
    let ndc = p.truncate() / p.w;
    DVec3::new(ndc.x * half.x, ndc.y * half.y, ndc.z)
}

fn line_instance(
    mut a: DVec4,
    mut b: DVec4,
    half: DVec2,
    line: &MapLine,
    phase: &mut f64,
) -> Option<MapInstance> {
    let da = a.w - a.z;
    let db = b.w - b.z;
    if da < 0.0 && db < 0.0 {
        *phase = 0.0;
        return None;
    }
    if da < 0.0 {
        a = a.lerp(b, da / (da - db));
    }
    if db < 0.0 {
        b = b.lerp(a, db / (db - da));
    }
    let a = project(a, half);
    let b = project(b, half);
    let d = b - a;
    let length = d.truncate().length();
    if length <= f64::EPSILON {
        return None;
    }
    let start = *phase;
    *phase = (start + length).rem_euclid(12.0);
    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    for axis in 0..2 {
        let extent = half[axis] + 2.0;
        if d[axis] == 0.0 {
            if a[axis].abs() > extent {
                return None;
            }
        } else {
            let u = (-extent - a[axis]) / d[axis];
            let v = (extent - a[axis]) / d[axis];
            lo = cp_core::det::max(lo, cp_core::det::min(u, v));
            hi = cp_core::det::min(hi, cp_core::det::max(u, v));
        }
    }
    if hi <= lo {
        return None;
    }
    let p = a.lerp(b, lo).as_vec3();
    let q = a.lerp(b, hi).as_vec3();
    if p.truncate() == q.truncate() {
        return None;
    }
    Some(MapInstance {
        a: p.extend(if line.dashed { 1.0 } else { 0.0 }).to_array(),
        b: q.extend(0.0).to_array(),
        rgba: line.rgba,
        params: [
            (1.0 / half.x) as f32,
            (1.0 / half.y) as f32,
            ((start + lo * length) % 12.0) as f32,
            0.0,
        ],
    })
}

impl FrameExtras for MapOverlay {
    fn prepare(&mut self, gpu: &GpuContext, ctx: &ExtrasContext<'_>) -> Result<(), RenderError> {
        let half = DVec2::new(ctx.size.0 as f64, ctx.size.1 as f64) * 0.5;
        let clip = |p: DVec3| ctx.render_to_clip * p.extend(1.0);
        self.instances.clear();
        for line in &self.frame.lines {
            let mut phase = 0.0;
            let mut points = line.points.iter().copied().map(clip);
            if let Some(mut a) = points.next() {
                for b in points {
                    self.instances
                        .extend(line_instance(a, b, half, line, &mut phase));
                    a = b;
                }
            }
        }
        let params = [(1.0 / half.x) as f32, (1.0 / half.y) as f32, 0.0, 0.0];
        for marker in &self.frame.markers {
            let p = clip(marker.centre);
            if p.w < p.z || marker.radius_px <= 0.0 {
                continue;
            }
            let screen = project(p, half);
            if (screen.truncate().abs() - half).max_element() > f64::from(marker.radius_px) + 0.5 {
                continue;
            }
            let pos = screen.as_vec3();
            self.instances.push(MapInstance {
                a: pos.extend(2.0).to_array(),
                b: pos.extend(marker.radius_px).to_array(),
                rgba: marker.rgba,
                params,
            });
        }
        if self.frame.eyepiece {
            self.instances.push(MapInstance {
                a: [0.0, 0.0, 1.0, 3.0],
                b: [0.0, 0.0, 1.0, half.min_element() as f32],
                rgba: [0.0, 0.0, 0.0, 1.0],
                params,
            });
        }
        let bytes = bytemuck::cast_slice(&self.instances);
        if bytes.len() as u64 > self.buffer.size() {
            self.buffer = capture(gpu, "grow map buffer", |d| {
                buffer(d, bytes.len().next_power_of_two() as u64)
            })?;
        }
        if !bytes.is_empty() {
            gpu.queue.write_buffer(&self.buffer, 0, bytes);
        }
        Ok(())
    }

    fn record_overlay_3d(&mut self, pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {
        if self.instances.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw(0..4, 0..self.instances.len() as u32);
    }

    fn pipeline_count(&self) -> usize {
        1
    }
}
