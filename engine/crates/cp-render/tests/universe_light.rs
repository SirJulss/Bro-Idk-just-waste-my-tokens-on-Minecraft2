//! Headless shader acceptance before the H-F2 call sites land. The CPU pins
//! below come from cp-universe; cp-render retains its core-only dependency.
#[path = "common/home_umbra.rs"]
mod home_umbra;
use ::cp_render;
use cp_core::{
    det,
    math::{DQuat, DVec3, Mat4},
};
use cp_render::{
    bodies::*,
    gpu::{GpuContext, GpuError, GpuOptions},
    shader::{ShaderFile, ShaderLibrary, ShaderTarget},
    voxel::{GpuFrame, GpuTaa, MIN_BLEND, STILL_BLEND, jitter_pixels},
    wgpu,
};
use std::{mem::offset_of, sync::mpsc};
use wgpu::util::DeviceExt;
#[path = "common/perf.rs"]
mod perf;

#[allow(clippy::print_stderr)] // GPU-dependent acceptance reports its adapter skip.
fn gpu() -> Option<GpuContext> {
    match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => Some(gpu),
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            eprintln!("GPU test skipped: {e}");
            None
        }
        Err(e) => panic!("GPU context: {e}"),
    }
}

macro_rules! shader {
    ($name:literal) => {
        ShaderFile::new(
            concat!("universe/", $name),
            include_str!(concat!("../src/shader/wgsl/universe/", $name)),
        )
    };
}
const LIGHT: &str = "universe/light.wgsl";
const LIB: ShaderLibrary = ShaderLibrary::new(&[
    shader!("body_shape.wgsl"),
    shader!("eclipse.wgsl"),
    shader!("light.wgsl"),
]);

#[test]
fn uniform_mirrors() {
    let v = LIB.validate(LIGHT, &ShaderTarget::baseline()).unwrap();
    macro_rules! layout {
        ($ty:ty,$size:literal,$($field:ident),+) => {{
            let offsets = [ $((stringify!($field), offset_of!($ty, $field))),+ ];
            let (_, ty) = v.module.types.iter()
                .find(|(_, t)| t.name.as_deref() == Some(stringify!($ty))).unwrap();
            let wgpu::naga::TypeInner::Struct { members, span } = &ty.inner else {
                panic!("expected a WGSL struct");
            };
            assert_eq!(size_of::<$ty>(), $size);
            assert_eq!(std::mem::align_of::<$ty>(), 16);
            assert_eq!(*span as usize, $size);
            assert_eq!(members.len(), offsets.len());
            for (member, (name, offset)) in members.iter().zip(offsets) {
                assert_eq!(member.name.as_deref(), Some(name));
                assert_eq!(member.offset as usize, offset, "{name}");
            }
        }};
    }
    layout!(CameraAir, 32, up_column, extinction_day);
    layout!(SelfShadow, 32, outer_shape, inner_slab);
    layout!(
        LightRecord,
        256,
        centre_radius,
        rotation,
        sun_angle,
        solar_rgb,
        shine_dir,
        shine_rgb,
        extinction_top,
        haze,
        shadow,
        occluders,
        far,
        rim,
        reserved
    );
    assert_eq!(offset_of!(LightRecord, far), 176);
    assert_eq!(offset_of!(LightRecord, rim), 192);
    assert_eq!(offset_of!(LightRecord, reserved), 208);
    // The lanes of `rim` (L32 (2), (6), §6.6): x at byte 192 the rim weight, y at byte 196 one
    // while the body's terrain is drawn (a farther disc then keeps a nearer rim's relief; read
    // by `voxel/far_body.rs`), z and w reserved and zero.
    let mut record: LightRecord = bytemuck::Zeroable::zeroed();
    record.rim = [0.25, 1., 0., 0.];
    let bytes = bytemuck::bytes_of(&record);
    let lane = |at: usize| f32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!((lane(192), lane(196)), (0.25, 1.));
    assert!(bytes[200..256].iter().all(|b| *b == 0));
    layout!(OccluderRecord, 64, centre, rotation, half_extents, glow);
    layout!(
        UniverseData,
        8192,
        header,
        star,
        air,
        exposure_fill,
        columns,
        star_rotation,
        reserved_header,
        lights,
        occluders,
        far_faces,
        face_albedo,
        reserved_tail
    );
    assert_eq!(offset_of!(UniverseData, star_rotation), 144);
    assert_eq!(UniverseData::default().bytes(), &[0; 8192]);
    let (_, binding) = v
        .module
        .global_variables
        .iter()
        .find(|(_, b)| b.name.as_deref() == Some("universe"))
        .unwrap();
    assert_eq!(binding.space, wgpu::naga::AddressSpace::Uniform);
    let location = binding.binding.as_ref().unwrap();
    assert_eq!((location.group, location.binding), (0, 5));
    let wgpu::naga::TypeInner::Struct { members, .. } = &v.module.types[binding.ty].inner else {
        panic!("uniform block");
    };
    for (field, offset, stride) in [
        ("lights", 256, 256),
        ("occluders", 4352, 64),
        ("far_faces", 4864, 96),
        ("face_albedo", 6400, 96),
        ("reserved_tail", 7936, 16),
    ] {
        let m = members
            .iter()
            .find(|m| m.name.as_deref() == Some(field))
            .unwrap();
        assert_eq!(m.offset, offset);
        assert!(
            matches!(v.module.types[m.ty].inner, wgpu::naga::TypeInner::Array {stride: s,..} if s == stride)
        );
    }
}

const VERTEX: &str = r"
@vertex fn vertex(@builtin(vertex_index) v:u32)-> @builtin(position) vec4f {
    return vec4f(vec2f(f32((v<<1u)&2u),f32(v&2u))*2.0-1.0,0.0,1.0);
}";
struct Surface {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}
impl Surface {
    fn new(gpu: &GpuContext, w: u32, h: u32, format: wgpu::TextureFormat) -> Self {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("U4 probe"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            dimension: wgpu::TextureDimension::D2,
            format,
            sample_count: 1,
            mip_level_count: 1,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        Self {
            view: texture.create_view(&Default::default()),
            texture,
        }
    }
    fn attachment(&self) -> wgpu::RenderPassColorAttachment<'_> {
        wgpu::RenderPassColorAttachment {
            view: &self.view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                store: wgpu::StoreOp::Store,
            },
        }
    }
    fn read(&self, gpu: &GpuContext) -> Vec<u8> {
        let bytes = self
            .texture
            .format()
            .block_copy_size(None)
            .expect("colour texel size")
            * self.texture.width();
        let stride = bytes.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe readback"),
            size: u64::from(stride) * u64::from(self.texture.height()),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            self.texture.size(),
        );
        gpu.queue.submit([enc.finish()]);
        let (tx, rx) = mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            tx.send(r).expect("readback receiver")
        });
        gpu.poll(wgpu::PollType::wait_indefinitely())
            .expect("wait for GPU readback");
        rx.recv().expect("map callback").expect("readable buffer");
        buf.get_mapped_range(..)
            .expect("mapped readback range")
            .chunks_exact(stride as usize)
            .flat_map(|row| row[..bytes as usize].iter().copied())
            .collect()
    }
}
fn pipeline(
    gpu: &GpuContext,
    source: &str,
    vs: &str,
    fs: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let module =
        cp_render::shader::create_shader_module(gpu, fs, source).expect("valid probe module");
    cp_render::scope::capture(gpu, fs, |d| {
        d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(fs),
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(vs),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(fs),
                targets: &[Some(format.into())],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        })
    })
    .expect("create probe pipeline")
}
fn buffer(gpu: &GpuContext, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("probe inputs"),
            usage: usage | wgpu::BufferUsages::COPY_DST,
            contents: bytes,
        })
}
fn group(
    gpu: &GpuContext,
    p: &wgpu::RenderPipeline,
    bindings: &[(u32, wgpu::BindingResource<'_>)],
) -> wgpu::BindGroup {
    let entries: Vec<_> = bindings
        .iter()
        .map(|(i, r)| wgpu::BindGroupEntry {
            binding: *i,
            resource: r.clone(),
        })
        .collect();
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &p.get_bind_group_layout(0),
        entries: &entries,
    })
}
fn draw(
    enc: &mut wgpu::CommandEncoder,
    target: &Surface,
    p: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(target.attachment())],
        ..Default::default()
    });
    pass.set_pipeline(p);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}
fn source(probe: &str) -> String {
    format!(
        "{}\n{VERTEX}\n{probe}",
        LIB.preprocess(LIGHT)
            .expect("universe shader sources")
            .text()
    )
}
fn table() -> UniverseData {
    let mut u = UniverseData {
        header: [1, 3, 0, 0],
        star_rotation: [0., 0., 0., 1.],
        exposure_fill: [1., 0.03, 0., 0.],
        ..Default::default()
    };
    u.air.extinction_day[3] = 1.;
    let r = 20480.;
    let a = &mut u.lights[0];
    a.centre_radius = [0., 0., 0., r];
    a.rotation = [0., 0., 0., 1.];
    a.sun_angle = [0., 1., 0., 0.009];
    a.solar_rgb = [4., 4., 4., 0.];
    a.shadow = SelfShadow {
        outer_shape: [240., 1024., 6656., 2560.],
        inner_slab: [12800., 0.00254 * r, 0.00366 * r, 0.],
    };
    a.extinction_top = [0.075, 0.14, 0.30, 8000.];
    u.lights[1] = *a;
    u.lights[1].extinction_top = [0.; 4];
    for (i, sample) in u.columns.iter_mut().flatten().enumerate() {
        *sample = 1. - i as f32 / 15.;
    }
    u
}

// Each sample is a synthetic G-buffer position/op and normal. The fragment
// invokes the same frozen entry points that H-F2 consumes.
const PROBE: &str = r"
struct Probe {p:vec4f,n:vec4f}
@group(0) @binding(0) var<storage,read> probes:array<Probe>;
@fragment fn probe(@builtin(position) frag:vec4f)->@location(0) vec4f {
    let item=probes[u32(frag.x)+100u*u32(frag.y)];
    let p=item.p.xyz;
    let n=item.n.xyz;
    let rho=vec3f(0.3,0.5,0.7);
    switch u32(item.p.w) {
        case 0u: {return vec4f(universe_sun(p,n),universe_ambient(p));}
        case 1u: {return universe_far_pixel(1u,p,n,rho,vec3f(0));}
        case 2u: {return vec4f(universe_extra(p,n,rho),0);}
        case 3u: {return vec4f(body_level(p,universe.lights[0].centre_radius.w,universe.lights[0].shadow),0,0,0);}
        case 4u: {
            universe_set_foreground(vec3f(0.08,0.1,0.12),vec4f(0.5,0.6,0.7,0.25));
            return universe_far_pixel(1u,p,n,rho,vec3f(0.1));
        }
        case 6u: {
            universe_set_near_face(p,universe_near_face());
            return vec4f(universe_sun(p,n),universe_ambient(p));
        }
        case 7u: {
            universe_set_near_face(p,universe_near_face());
            return vec4f(universe_extra(p,n,rho),0);
        }
        case 8u: {return universe_far_pixel_e5(1u,p,n,rho,vec3f(0),vec3f(1));}
        case 9u, 10u: {
            universe_set_foreground(vec3f(0.08,0.1,0.12),vec4f(0.5,0.6,0.7,0.25));
            let slot = select(1u,0u,u32(item.p.w)==10u);
            return universe_far_pixel_e5(slot,p,n,rho,vec3f(0.1),vec3f(0.8,0.65,0.5));
        }
        default: {return vec4f(universe_eclipse(0u,p),0);}
    }
}";

/// U9 and the U14 lunar mean must exercise the E5 receiver independently of
/// the frozen E4 samples, once in vacuum and once with a foreground layer.
#[test]
fn high_synthetic_slots_and_foreground_use_the_e5_receiver() {
    use wgpu::naga::{
        Expression,
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let module = wgsl::parse_str(&source(PROBE)).expect("parse the body light probe shader");
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .expect("validate the body light probe shader");
    let probe = &module
        .entry_points
        .iter()
        .find(|p| p.name == "probe")
        .expect("locate the probe entry point")
        .function;
    let calls = |name: &str| {
        probe.expressions.iter().filter(|(_, expression)| {
        matches!(expression, Expression::CallResult(f) if module.functions[*f].name.as_deref() == Some(name))
    }).count()
    };
    assert_eq!(calls("universe_far_pixel"), 2);
    assert_eq!(calls("universe_far_pixel_e5"), 2);
}

struct ProbePass {
    data: wgpu::Buffer,
    probes: wgpu::Buffer,
    p: wgpu::RenderPipeline,
    target: Surface,
    group: wgpu::BindGroup,
}
impl ProbePass {
    fn new(gpu: &GpuContext, width: u32, height: u32) -> Self {
        let format = wgpu::TextureFormat::Rgba32Float;
        let p = pipeline(gpu, &source(PROBE), "vertex", "probe", format);
        let data = buffer(
            gpu,
            UniverseData::default().bytes(),
            wgpu::BufferUsages::UNIFORM,
        );
        let probes = buffer(
            gpu,
            &vec![0; 32 * (width * height) as usize],
            wgpu::BufferUsages::STORAGE,
        );
        let group = group(
            gpu,
            &p,
            &[
                (0, probes.as_entire_binding()),
                (5, data.as_entire_binding()),
            ],
        );
        Self {
            p,
            data,
            probes,
            group,
            target: Surface::new(gpu, width, height, format),
        }
    }
    fn run(
        &self,
        gpu: &GpuContext,
        data: &UniverseData,
        samples: &[[[f32; 4]; 2]],
    ) -> Vec<[f32; 4]> {
        gpu.queue.write_buffer(&self.data, 0, data.bytes());
        gpu.queue
            .write_buffer(&self.probes, 0, bytemuck::cast_slice(samples));
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        draw(&mut enc, &self.target, &self.p, &self.group);
        gpu.queue.submit([enc.finish()]);
        bytemuck::cast_slice(&self.target.read(gpu)).to_vec()
    }
}
fn sample(p: DVec3, n: DVec3, op: u8) -> [[f32; 4]; 2] {
    [
        p.as_vec3().extend(f32::from(op)).to_array(),
        n.as_vec3().extend(0.).to_array(),
    ]
}
fn smooth(a: f64, b: f64, e: f64) -> f64 {
    let t = det::clamp((e - a) / (b - a), 0., 1.);
    t * t * (3. - 2. * t)
}
fn approx(actual: f32, want: f64, tolerance: f64) {
    assert!(
        (f64::from(actual) - want).abs() <= tolerance,
        "{actual} vs {want} ± {tolerance}"
    );
}

#[test]
fn u9_body_light() {
    check_body_light(false);
}

#[test]
fn high_slot_light_under_the_gpu_lock() {
    check_body_light(true);
}

#[test]
fn high_upright_sides_seen_from_space_are_slopes_and_take_no_grazing_sun() {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 1);
    let mut u = table();
    let place = DVec3::Y * 20480.;
    // The ground, and the sides of a step towards the sun and away from it.
    let samples = [DVec3::Y, DVec3::X, -DVec3::X].map(|n| sample(place, n, 8));
    let mut light = |degrees: f64, live: f32| {
        let (s, c) = det::sin_cos(degrees.to_radians());
        u.lights[1].sun_angle = [c as f32, s as f32, 0., 0.009];
        u.lights[1].rim[2] = live;
        let result = pass.run(&gpu, &u, &samples);
        [result[0][1], result[1][1], result[2][1]]
    };
    // Frames with a fixed exposure keep the faces of the steps.
    let [ground, _, away] = light(60., 0.);
    assert!(ground > 0.3 && away == 0.);
    // The live eye sees slopes: darker than the ground, but no black line.
    let [shown, towards, away] = light(60., 1e-6);
    assert_eq!(shown, ground);
    assert!(away > 0.4 * ground && away < 0.9 * ground, "{away}");
    assert!(towards > away);
    // With the sun in the plane of the face its crests shade each other.
    let cliff = light(0.2, 0.)[1];
    let slope = light(0.2, 1e-6)[1];
    assert!(cliff > 0.1 && slope < 0.01 * cliff, "{slope} of {cliff}");
}

#[test]
fn high_water_lowering_belongs_to_the_camera_body_under_the_gpu_lock() {
    let Some(gpu) = gpu() else { return };
    let shader = ShaderLibrary::builtin()
        .preprocess("voxel/gbuffer.wgsl")
        .unwrap();
    let probe = r"
@fragment fn sea_test(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    if pixel.x < 1. {
        // The measured seam. The low bits are the light slot, not a frame ID.
        return vec4f(water_drop(11.,16i,0u), water_drop(11.,32i,0u),
                     water_drop(11.,16i,1u), water_drop(15.5,16i,0u));
    }
    if pixel.x < 2. {
        // Thalassa frame with remote Home at level 10. Its bottom vertex
        // is not a water surface relative to the camera's sea radius.
        return vec4f(water_drop(797.,1024i,16u), water_drop(4.,16i,17u),
                     water_drop(8.,16i,0u), water_drop(4.,8i,0u));
    }
    return vec4f(water_drop(16.,16i,0u), water_drop(-1.,16i,0u),
                 water_drop(6.,8i,0u), water_drop(0.,16i,0u));
}";
    let format = wgpu::TextureFormat::Rgba32Float;
    let text = format!("{}\n{VERTEX}\n{probe}", shader.text());
    let p = pipeline(&gpu, &text, "vertex", "sea_test", format);
    let target = Surface::new(&gpu, 3, 1, format);
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(target.attachment())],
            ..Default::default()
        });
        pass.set_pipeline(&p);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([enc.finish()]);
    let result = target.read(&gpu);
    let channels: &[f32] = bytemuck::cast_slice(&result);
    assert_eq!(
        channels,
        [11., 11., 11., 15.5, 0., 0., 8., 4., 0., 0., 0., 0.]
    );
}

/// The texels of the aerial pass around one receiver: the distance in km and the alpha of the
/// transmission target (aerial.wgsl) of each of the four, then the receiver's own distance.
type AirCase = ([[f32; 2]; 4], f32);

/// `sample_air` in the middle of four half-resolution texels per case: the cloud shadow
/// (negative: the pixel looks it up itself), the scattering and the transmission. Every texel
/// scatters 0.5 and transmits 0.75.
fn sampled_air(gpu: &GpuContext, cases: &[AirCase]) -> Vec<[f32; 4]> {
    use cp_render::voxel::light_frame::LightFrame;
    let shader = ShaderLibrary::builtin()
        .preprocess("voxel/lighting_e5.wgsl")
        .expect("preprocess the E5 lighting shader");
    let count = cases.len() as u32;
    let distances: Vec<_> = cases.iter().map(|c| format!("{:?}", c.1)).collect();
    let probe = format!(
        r"
@fragment fn air_test(@builtin(position) pixel: vec4f) -> @location(0) vec4f {{
    var distances = array<f32,{count}>({});
    let i = u32(pixel.x);
    receiver.sun_cloud = -1.;
    let uv = vec2f((f32(i) + 0.5) / {count}., 0.5);
    sample_air(uv, distances[i], vec3f(0.,0.,-1.), false);
    return vec4f(receiver.sun_cloud, receiver.scatter.r, receiver.transmission.r, 1.);
}}",
        distances.join(",")
    );
    let format = wgpu::TextureFormat::Rgba32Float;
    let text = format!("{}\n{VERTEX}\n{probe}", shader.text());
    let p = pipeline(gpu, &text, "vertex", "air_test", format);
    // Exact for the binary fractions used here.
    let half = |x: f32| -> u16 {
        if x == 0. {
            return 0;
        }
        let bits = x.to_bits();
        let exponent = ((bits >> 23) & 255) as i32 - 112;
        assert!((1..31).contains(&exponent), "{x} is no plain half float");
        ((bits >> 16 & 0x8000) | (exponent as u32) << 10 | (bits >> 13 & 1023)) as u16
    };
    let (w, h) = (2 * count, 2);
    let texels = |value: &dyn Fn([f32; 2]) -> [f32; 4]| {
        let mut data = Vec::new();
        for y in 0..2 {
            for case in cases {
                for x in 0..2 {
                    data.extend(value(case.0[2 * y + x]).map(half));
                }
            }
        }
        let texture = gpu.device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("aerial probe"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            bytemuck::cast_slice(&data),
        );
        texture.create_view(&Default::default())
    };
    let scatter = texels(&|[km, _]| [0.5, 0.5, 0.5, km]);
    let loss = texels(&|[_, a]| [0.75, 0.75, 0.75, a]);
    let sky = texels(&|_| [0., 0., 0., 1.]);
    let light = LightFrame {
        sizes: [2 * w, 2 * h, 2 * w, 2 * h],
        limb: [4, 2, 0, 0],
        ..Default::default()
    };
    let mut data = table();
    data.lights[0].centre_radius[2] = -20490.;
    let uniform = |bytes: &[u8]| buffer(gpu, bytes, wgpu::BufferUsages::UNIFORM);
    let (data, light) = (uniform(data.bytes()), uniform(bytemuck::bytes_of(&light)));
    let sampler = gpu.device.create_sampler(&Default::default());
    let set = |index, entries: &[wgpu::BindGroupEntry<'_>]| {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &p.get_bind_group_layout(index),
            entries,
        })
    };
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    use wgpu::BindingResource::{Sampler, TextureView};
    let body = set(0, &[entry(5, data.as_entire_binding())]);
    let air = set(
        3,
        &[
            entry(0, light.as_entire_binding()),
            entry(2, TextureView(&sky)),
            entry(3, TextureView(&scatter)),
            entry(4, TextureView(&loss)),
            entry(8, Sampler(&sampler)),
        ],
    );
    let target = Surface::new(gpu, count, 1, format);
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(target.attachment())],
            ..Default::default()
        });
        pass.set_pipeline(&p);
        pass.set_bind_group(0, &body, &[]);
        pass.set_bind_group(3, &air, &[]);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([enc.finish()]);
    bytemuck::cast_slice(&target.read(gpu)).to_vec()
}

#[test]
fn high_cloud_shadow_never_crosses_a_depth_step() {
    let Some(gpu) = gpu() else { return };
    // Alpha 4.25: no cloud in front, and a quarter of the sun comes through.
    let (near, far) = (0.015625, 0.3125);
    let all = |km: f32| [[km, 4.25]; 4];
    let [own, other, slope, mixed, edge] = sampled_air(
        &gpu,
        &[
            (all(near), near),
            // A leaf at 16 m in front of a slope at 313 m, and the slope behind the crown.
            (all(far), near),
            (all(near), far),
            // One texel of its own is enough while all agree, and none if they do not.
            ([[far, 4.25], [far, 4.25], [near, 4.25], [far, 4.25]], near),
            ([[far, 4.75], [far, 4.75], [near, 4.25], [far, 4.75]], near),
        ],
    )[..] else {
        panic!("five cases")
    };
    assert_eq!(own[0], 0.25);
    assert_eq!(mixed[0], 0.25);
    for probe in [other, slope, edge] {
        assert!(probe[0] < 0., "{probe:?}");
    }
}

#[test]
fn high_thin_receivers_take_no_clouds_from_the_terrain_behind_them() {
    let Some(gpu) = gpu() else { return };
    // Alpha 0.25: the layer in front of the texel lets a quarter through.
    let (near, far) = (0.015625, 12.);
    let behind = [far, 0.25];
    let [thin, mixed, terrain] = sampled_air(
        &gpu,
        &[
            ([behind; 4], near),
            ([behind, behind, [near, 4.25], behind], near),
            ([behind; 4], far),
        ],
    )[..] else {
        panic!("three cases")
    };
    // No texel of its own: the receiver's own sixteen metres of air, without any cloud.
    assert!(thin[1] < 0.01 && thin[2] > 0.99, "{thin:?}");
    assert_eq!(mixed[1..3], [0.5, 0.75]);
    // Terrain behind the layer keeps it.
    assert_eq!(terrain[1..3], [0.5, 0.1875]);
}

// Probe the very small strip of water in view 03. The moon is 45 degrees
// high, the visible sea only a few degrees below the horizon. The brightest
// reflector at the centre deliberately points in a different direction.
const SEA_PROBE: &str = r#"
#include "voxel/lighting_e5.wgsl"
@fragment fn sea_probe(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let up = vec3f(0,1,0);
    let shore = normalize(vec3f(1,0.06,0));
    let sun = universe.lights[0].sun_angle.xyz;
    let i = u32(pixel.x);
    if i == 0u {
        return vec4f(e5_sea_sky(vec3f(0.), up, sun, 0.06, 0.001, 0.,
            vec3f(10.), 1., 1., albedo_texture, 0.), 1.);
    }
    if i <= 6u {
        let ray = select(shore, shore.zyx, i == 2u);
        let slope = select(0.06, -0.06, i == 3u);
        let shadow = select(1., 0., i == 4u);
        let cloud = select(0., 1., i == 5u);
        let width = select(0.001, 0.1, i == 6u);
        return vec4f(e5_sea_sky(vec3f(0.), up, ray, slope, width, e5_sea_night(-0.4),
            vec3f(0.), 0., shadow, albedo_texture, cloud), 1.);
    }
    if i == 7u {
        let water = vec3f(0.01, 0.03, 0.11);
        return vec4f(e5_sea_colour(water, e5_sea_night(-0.4)), e5_sea_night(-0.07));
    }
    let p = vec2f(2., 3.);
    let along = vec2f(1., 0.);
    return vec4f(ripple_tilt(p, 0.01, 1., along), ripple_tilt(p, 4., 1., along));
}"#;

fn sea_probe() -> cp_render::shader::ValidatedShader {
    let library = ShaderLibrary::builtin();
    let source = cp_render::shader::preprocess("sea_probe.wgsl", |path| match path {
        "sea_probe.wgsl" => Some(SEA_PROBE),
        _ => library.file(path).map(|file| file.source),
    })
    .expect("preprocess the sea probe");
    cp_render::shader::validate(source, &ShaderTarget::baseline()).expect("valid sea probe")
}

#[test]
fn high_sea_probe_uses_the_same_path_as_voxel_lighting() {
    let shader = sea_probe();
    let module = &shader.module;
    let calls = |f: &wgpu::naga::Function, name| {
        f.expressions.iter().any(|(_, expr)| {
            matches!(expr, wgpu::naga::Expression::CallResult(h)
                if module.functions[*h].name.as_deref() == Some(name))
        })
    };
    let (_, shade) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("shade_voxel"))
        .unwrap();
    let probe = module
        .entry_points
        .iter()
        .find(|e| e.name == "sea_probe")
        .unwrap();
    for name in ["ripple_tilt", "e5_sea_night", "e5_sea_sky", "e5_sea_colour"] {
        assert!(calls(shade, name) && calls(&probe.function, name), "{name}");
    }
}

#[test]
fn high_sea_path_tracks_the_sky_and_stays_below_its_source() {
    let Some(gpu) = gpu() else { return };
    let shader = sea_probe();
    let format = wgpu::TextureFormat::Rgba32Float;
    let text = format!("{}\n{VERTEX}", shader.source.text());
    let pipeline = pipeline(&gpu, &text, "vertex", "sea_probe", format);
    let target = Surface::new(&gpu, 9, 1, format);
    let closed = Surface::new(&gpu, 1, 1, wgpu::TextureFormat::Rgba8Unorm);
    let uniform = |bytes: &[u8]| buffer(&gpu, bytes, wgpu::BufferUsages::UNIFORM);
    let frame: GpuFrame = bytemuck::Zeroable::zeroed();
    let frame = uniform(bytemuck::bytes_of(&frame));
    let mut u = table();
    u.air.up_column = [0., 1., 0., 1.];
    u.air.extinction_day = [0.075, 0.14, 0.30, 0.];
    u.lights[0].shine_dir = [0., 0.6, 0.8, 0.];
    u.lights[0].shine_rgb = [0.0004; 4];
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    u.reserved_header[1] = [diagonal, diagonal, 0., 0.].map(f32::to_bits);
    u.reserved_header[2] = [0.0004; 4].map(f32::to_bits);
    u.exposure_fill[0] = 2500.;
    for angle in [0_f64, 1., 3., 10., 45., 90.] {
        let (s, c) = det::sin_cos(angle.to_radians());
        u.star = [c as f32, s as f32, 0., 0.0085];
        u.lights[0].sun_angle = [c as f32, s as f32, 0., 0.015];
        let data = uniform(u.bytes());
        let bind = group(
            &gpu,
            &pipeline,
            &[
                (0, frame.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&closed.view)),
                (5, data.as_entire_binding()),
            ],
        );
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        draw(&mut enc, &target, &pipeline, &bind);
        gpu.queue.submit([enc.finish()]);
        let raw = target.read(&gpu);
        let px: &[[f32; 4]] = bytemuck::cast_slice(&raw);
        // Even a beam at maximum dusk gain must respect the visible face
        // after extinction. Compare to the centre of solar_near_view.
        let mass = 1. / det::max(s + 0.50572 * det::powf(angle + 6.07995, -1.6364), 0.02);
        let share = smooth(0.2, 6., 0.017_f64.to_degrees());
        let air = 1. - det::exp(-12. * 0.14);
        let red = det::exp(-0.075 * mass);
        let source = 1.75
            * det::powf(2., 2. * (1. - share))
            * (1. + 7. * air)
            * ((1. - share) * red.sqrt().sqrt() + share * red);
        assert!(
            px[0][0] > 0. && f64::from(px[0][0]) < source,
            "{angle}° {px:?}"
        );
        assert!(px[1][0] > 0.1 && px[1][2] <= 0.8 && px[1][2] > px[1][0]);
        for sample in &px[2..6] {
            assert_eq!(sample[..3], [0.; 3]);
        }
        assert!(px[6][0] > 0. && px[6][0] < px[1][0]);
        approx(px[7][2] - px[7][0], 0.07, 1e-6);
        assert_eq!(px[7][3], 0.);
        assert_ne!(px[8][..2], [0.; 2]);
        assert_eq!(px[8][2..], [0.; 2]);
    }
}

#[test]
fn high_grass_response_follows_the_incident_direction() {
    let Some(gpu) = gpu() else { return };
    let shader = ShaderLibrary::builtin()
        .preprocess("voxel/lighting_e5.wgsl")
        .unwrap();
    // The local horizon is independent of the primary star's direction.
    // Exercise both a horizontal step and a riser, then rotate the body.
    let probe = r"
@fragment fn grass_test(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let up = vec3f(0,0,1);
    let side = vec3f(1,0,0);
    if pixel.x < 1. {
        return vec4f(e5_grass_cosine(up,up,up,0.),
                     e5_grass_cosine(side,up,up,0.),
                     e5_grass_cosine(-up,up,up,0.),
                     e5_grass_cosine(up,up,side,0.));
    }
    if pixel.x > 6. {
        // A free wall, a step beside level ground, a wall in a cave and a ceiling.
        return vec4f(e5_sky_access(0.625,1.,0.), e5_sky_access(0.8,0.6,1.),
                     e5_sky_access(0.1,0.9,0.), e5_sky_access(0.5,0.7,-1.));
    }
    if pixel.x > 5. {
        return vec4f(e5_sky_return(0.,vec3f(1.),1.).r,
                     e5_sky_return(0.5,vec3f(0.8),1.).r,
                     e5_sky_return(1.,vec3f(1.),1.).r,
                     e5_sky_return(0.5,vec3f(1.),-1.).r);
    }
    if pixel.x > 4. {
        let point = vec3f(-12.,0.,0.5);
        let aim = vec3f(-11.,0.,-1.7);
        return select(vec4f(0.), vec4f(1.), vec4<bool>(
            e5_floor_match(point,side,up,aim,aim,up),
            e5_floor_match(point,-side,up,aim,aim,up),
            e5_floor_match(point,side,up,aim,aim+vec3f(0,0.6,0),up),
            e5_floor_match(2.*up,-up,up,-up,-up,up)));
    }
    if pixel.x > 3. {
        return vec4f(e5_floor_factor(2.,false),e5_floor_factor(2.,true),
                     e5_floor_factor(3.,true),e5_floor_factor(4.,false));
    }
    if pixel.x > 2. {
        return vec4f(e5_leaf_transmission(0.,-1.,1.),
                     e5_leaf_transmission(1.,-1.,0.),
                     e5_leaf_transmission(0.5,1.,1.),
                     e5_leaf_transmission(0.,0.,1.));
    }
    return vec4f(e5_grass_cosine(side,side,side,1.),
                 e5_grass_cosine(up,side,side,0.),
                 e5_grass_cosine(-side,side,side,0.),
                 e5_grass_cosine(side,side,up,0.));
}";
    let format = wgpu::TextureFormat::Rgba32Float;
    let text = format!("{}\n{VERTEX}\n{probe}", shader.text());
    let p = pipeline(&gpu, &text, "vertex", "grass_test", format);
    let target = Surface::new(&gpu, 7, 1, format);
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(target.attachment())],
            ..Default::default()
        });
        pass.set_pipeline(&p);
        pass.draw(0..3, 0..1);
    }
    gpu.queue.submit([enc.finish()]);
    let result = target.read(&gpu);
    let channels: &[f32] = bytemuck::cast_slice(&result);
    let expected = [
        1.,
        0.375,
        0.,
        0.5,
        0.92,
        0.375,
        0.,
        0.5,
        1. / 3.,
        1.,
        0.5,
        0.,
        (std::f64::consts::PI / 3. - 3_f64.sqrt() / 4.) / std::f64::consts::PI,
        0.75,
        0.4375,
        0.,
        1.,
        0.,
        0.,
        1.,
        0.,
        0.7,
        1.,
        0.5,
        1.,
        0.6,
        0.2,
        0.5,
    ];
    assert_eq!(channels.len(), expected.len());
    for (&actual, want) in channels.iter().zip(expected) {
        approx(actual, want, 1e-5);
    }
}

#[test]
fn high_ground_donor_filters_depth_before_visibility() {
    let Some(gpu) = gpu() else { return };
    // A one-texel caster is enough. At the corner of its projection
    // three of four taps see sky and the remaining tap sees a blocker.
    let shader = include_str!("../src/shader/wgsl/voxel/lighting_e5.wgsl");
    let begin = shader.find("fn e5_donor_shadow(").unwrap();
    let end = shader.find("fn e5_receiver_layer(").unwrap();
    let probe = r"
@group(0) @binding(0) var cascade_depth: texture_depth_2d_array;
@group(0) @binding(1) var cascade_foliage: texture_2d_array<f32>;
@group(0) @binding(2) var texel_sampler: sampler;
fn pcf_tap(p: vec2f, gradient: vec2f, through: f32) -> f32 {
    // At the single texel's centre the shadow plane is z = 0.25
    // plus half of each gradient component. The caster is at 0.5.
    return e5_shadow_tap(cascade_depth, cascade_foliage, texel_sampler, 0u,
                         vec2f(0.), 0.25, gradient, p, through);
}
fn patch_test(offset: vec2f) -> f32 {
    let a = vec4f(0.,1.,2.,3.) / 16.;
    let base = vec2i(12,21);
    let p = vec2f(base) + vec2f(0.5) + offset;
    return e5_shadow_patch_tap(a,a+0.25,a+0.5,a+0.75,base,p);
}
@fragment fn donor_test(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    if pixel.x > 3. {
        return vec4f(patch_test(vec2f(0.)), patch_test(vec2f(0.75,1.5)),
                     patch_test(vec2f(1.5,2.25)), patch_test(vec2f(2.5)));
    }
    if pixel.x > 2. {
        return vec4f(pcf_tap(vec2f(0.5), vec2f(0.), 0.2),
                     pcf_tap(vec2f(0.5), vec2f(0.25), 0.),
                     pcf_tap(vec2f(0.5), vec2f(-0.25), 0.),
                     pcf_tap(vec2f(0.25,0.5), vec2f(0.,0.75), 0.));
    }
    if pixel.x > 1. {
        return vec4f(pcf_tap(vec2f(0.), vec2f(0.), 0.),
                     pcf_tap(vec2f(0.25,0.5), vec2f(0.), 0.2),
                     pcf_tap(vec2f(0.75,0.25), vec2f(0.), 0.),
                     pcf_tap(vec2f(1.5,0.5), vec2f(0.), 0.));
    }
    let c = ShadowCascade(mat4x4f(vec4f(1,0,0,0),vec4f(0,1,0,0),
        vec4f(0,0,1,0),vec4f(0,0,0,1)),vec4f(0,1,0.01,1));
    let normal = vec3f(0,0,1);
    let edge = vec3f(-1,1,0.25);
    return vec4f(e5_donor_shadow(c,0u,edge,normal,0.),
                 e5_donor_shadow(c,0u,edge,normal,0.2),
                 e5_donor_shadow(c,0u,vec3f(0,0,0.25),normal,0.),
                 e5_donor_shadow(c,0u,vec3f(0,0,0.75),normal,0.));
}";
    let source = [
        VERTEX,
        include_str!("../src/shader/wgsl/voxel/shadow_sample.wgsl"),
        &shader[begin..end],
        probe,
    ]
    .join("\n");
    let format = wgpu::TextureFormat::Rgba32Float;
    let p = pipeline(&gpu, &source, "vertex", "donor_test", format);
    let target = Surface::new(&gpu, 4, 1, format);
    let depth = Surface::new(&gpu, 1, 1, wgpu::TextureFormat::Depth32Float);
    let leaves = Surface::new(&gpu, 1, 1, wgpu::TextureFormat::R8Unorm);
    let array_view = |s: &Surface| {
        s.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        })
    };
    let group = group(
        &gpu,
        &p,
        &[
            (0, wgpu::BindingResource::TextureView(&array_view(&depth))),
            (1, wgpu::BindingResource::TextureView(&array_view(&leaves))),
            (
                2,
                wgpu::BindingResource::Sampler(&gpu.device.create_sampler(&Default::default())),
            ),
        ],
    );
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    let mut leaf = leaves.attachment();
    leaf.ops.load = wgpu::LoadOp::Clear(wgpu::Color::WHITE);
    drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(leaf)],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth.view,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0.5),
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    }));
    draw(&mut enc, &target, &p, &group);
    gpu.queue.submit([enc.finish()]);
    let result = target.read(&gpu);
    let channels: &[f32] = bytemuck::cast_slice(&result);
    assert_eq!(channels.len(), 16);
    let (channels, patch) = channels.split_at(12);
    // Bilinear interpolation reproduces the affine field (x + 4y) / 16 exactly.
    assert_eq!(patch, [0., 0.421875, 0.65625, 0.78125]);
    let (channels, pcf) = channels.split_at(4);
    for (&actual, want) in pcf.iter().zip([0.75, 0.4, 0.4375, 1., 0.2, 1., 0., 1.]) {
        approx(actual, want, 1e-5);
    }
    assert_eq!(channels.len(), 4);
    for (&actual, want) in channels.iter().zip([0.75, 0.8, 0., 1.]) {
        approx(actual, want, 1e-5);
    }
}

fn check_body_light(high: bool) {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 1);
    let mut u = table();
    let r = 20480.;
    let surface = DVec3::Y * r;
    let top = sample(surface, DVec3::Y, 0);
    let riser = sample(surface, DVec3::X, 0);
    for e in [-3.0_f64, 0., 2., 8., 30., 70.] {
        let (s, c) = det::sin_cos(e.to_radians());
        u.lights[0].sun_angle = [c as f32, s as f32, 0., 0.009];
        let result = pass.run(&gpu, &u, &[top, riser]);
        let clamped = det::max(e, -2.);
        let mass = 1.
            / det::max(
                det::sin(clamped.to_radians()) + 0.50572 * det::powf(clamped + 6.07995, -1.6364),
                0.02,
            );
        for (i, k) in [0.075, 0.14, 0.30].into_iter().enumerate() {
            let e2 = 4.
                * det::exp(-k * mass)
                * smooth(-1., 3., e)
                * (1. + 1.5 * (1. - smooth(0., 15., e)));
            approx(result[0][i], e2, 1. / 255.);
            assert_eq!(
                result[1][i], result[0][i],
                "incident light is independent of risers"
            );
        }
        if e < -1. {
            assert_eq!(result[1][..3], [0.; 3]);
        }
    }
    u.lights[0].sun_angle = [0., 1., 0., 0.009];
    let shadow = pass.run(
        &gpu,
        &u,
        &[
            top,
            sample(-surface, DVec3::X, 0),
            sample(DVec3::Y * (r - 200.), DVec3::Y, 0),
        ],
    );
    assert!(shadow[1][3] <= 0.05 * shadow[0][3]);
    assert_eq!(
        shadow[2][..3],
        [0.; 3],
        "subsurface cut faces the sun behind the shrunken slab"
    );

    let sun = DVec3::new(0.70, -0.69, 0.2).normalize();
    u.lights[0].sun_angle = sun.as_vec3().extend(0.009).to_array();
    // At 100 m depth, two adjacent pixels of the 1080-line reference view
    // span 100/f metres along the diagonal tangent (1,-1,0)/sqrt(2).
    let half_pixel = 0.5 * 100. / 935.3 / std::f64::consts::SQRT_2;
    let seam = pass.run(
        &gpu,
        &u,
        &[-half_pixel, half_pixel].map(|d| sample(DVec3::new(r + d, r - d, 0.), DVec3::X, 0)),
    );
    for (ch, albedo) in [0.3, 0.5, 0.7].into_iter().enumerate() {
        // U9 bounds the adjacent pixels. universe_sun returns irradiance,
        // so apply the synthetic face's Lambert response before comparing.
        let response = albedo * sun.x as f32 / std::f32::consts::PI;
        assert!((seam[0][ch] - seam[1][ch]).abs() * response <= 2. / 255.);
    }

    // Opposite solar directions in the two slots and a rotated far cube.
    u.lights[1].rotation = DQuat::from_rotation_z(-std::f64::consts::FRAC_PI_2)
        .as_quat()
        .to_array();
    u.lights[1].centre_radius = [0., 0., -100000., r as f32];
    let p = DVec3::new(r, 0., -100000.);
    let n = DVec3::new(0.8, 0.6, 0.);
    let face = sample(p, n, if high { 8 } else { 1 });
    u.lights[1].sun_angle = [1., 0., 0., 0.01];
    u.lights[1].solar_rgb = [2., 4., 8., 0.];
    let check = |v: [f32; 4], energy: [f64; 3], cos: f64| {
        for (i, rho) in [0.3, 0.5, 0.7].into_iter().enumerate() {
            let want = rho * energy[i] * cos / std::f64::consts::PI;
            approx(v[i], want, want * 0.02);
        }
        assert_eq!(v[3], 0.);
    };
    check(pass.run(&gpu, &u, &[face])[0], [2., 4., 8.], 0.8);
    u.lights[1].solar_rgb = [0.; 4];
    assert_eq!(pass.run(&gpu, &u, &[face])[0], [0.; 4]);
    u.lights[1].shine_dir = [0., 1., 0., 0.];
    u.lights[1].shine_rgb = [0.1, 0.2, 0.3, 0.];
    check(pass.run(&gpu, &u, &[face])[0], [0.1, 0.2, 0.3], 0.6);
    u.lights[0].shine_dir = [0., 1., 0., 0.];
    u.lights[0].shine_rgb = [0.1, 0.2, 0.3, 0.];
    check(
        pass.run(&gpu, &u, &[sample(surface, DVec3::Y, 2)])[0],
        [0.1, 0.2, 0.3],
        1.,
    );
    u.header[3] = 1;
    check(
        pass.run(&gpu, &u, &[sample(-surface, DVec3::Y, 2)])[0],
        [0.03; 3],
        1.,
    );

    // Check both atmospheres and the straight-alpha cloud after surface emission.
    u.lights[1].shine_rgb = [0.; 4];
    u.lights[1].extinction_top = [0.1, 0.2, 0.3, 500.];
    u.lights[1].haze = [0.18, 0.21, 0.3, 0.4];
    u.air.up_column = p.normalize().as_vec3().extend(0.5).to_array();
    u.air.extinction_day = [0.2, 0.3, 0.4, 1.];
    if high {
        // At this face the sun is overhead. Use a horizontal normal so
        // emission reaches us through the haze without a diffuse term.
        // The chromaticity comes from the packed palette, independent of
        // the legacy haze RGB. The camera transmission is the Aerial T
        // input of the E5 receiver.
        let tint = [51_u8, 102, 153];
        u.lights[1].solar_rgb = [4., 4., 4., 0.];
        u.lights[1].reserved = tint.map(|byte| [u32::from_le_bytes([byte; 4]); 4]);
        let fog = pass.run(&gpu, &u, &[sample(p, DVec3::Y, 9)])[0];
        for ch in 0..3 {
            let tb = det::exp(-f64::from(u.lights[1].extinction_top[ch]) * 0.4 / 0.05);
            let surface = 0.1 * tb + f64::from(tint[ch]) / 255. * (1. - tb);
            let air = surface * [0.8, 0.65, 0.5][ch] + [0.08, 0.1, 0.12][ch];
            approx(fog[ch], air * 0.75 + [0.5, 0.6, 0.7][ch] * 0.25, 1e-4);
        }
        assert_eq!(fog[3], 0.);
        // U15. Immediately before N is released, its orbital component
        // already includes the body's own haze. It must not pass through
        // a second copy of the medium or the camera's foreground.
        u.header[3] = 0;
        u.lights[0] = u.lights[1];
        u.exposure_fill[2] = 25. * r as f32;
        let own = pass.run(&gpu, &u, &[sample(p, DVec3::Y, 10)])[0];
        for ch in 0..3 {
            let tb = det::exp(-f64::from(u.lights[0].extinction_top[ch]) * 0.4 / 0.05);
            let expect = 0.1 * tb + f64::from(tint[ch]) / 255. * (1. - tb);
            approx(own[ch], expect, 1e-4);
        }
        assert_eq!(own[3], 0.);
        // The unresolved terrain still has a visible line of sight through
        // its true atmosphere at low altitude. Interpolate the two complete
        // solutions once. The artificial foreground cloud must never leak in.
        for (height, w) in [(0., 0.), (8., 0.), (14., 0.5), (20., 1.)] {
            u.exposure_fill[2] = height * r as f32;
            let result = pass.run(&gpu, &u, &[sample(p, DVec3::Y, 10)])[0];
            for ch in 0..3 {
                let shell = 0.1 * [0.8, 0.65, 0.5][ch] + [0.08, 0.1, 0.12][ch];
                approx(result[ch], shell * (1. - w) + f64::from(own[ch]) * w, 1e-4);
            }
            assert_eq!(result[3], 0.);
        }
        return;
    }
    let fog = pass.run(&gpu, &u, &[sample(p, n, 4)])[0];
    for ch in 0..3 {
        let tb = det::exp(-f64::from(u.lights[1].extinction_top[ch]) * 0.4 / 0.05);
        let haze = 0.1 * tb + f64::from(u.lights[1].haze[ch]) * (1. - tb);
        let m = 1. / (1. + 0.50572 * det::powf(96.07995, -1.6364));
        let tc = det::exp(-f64::from(u.air.extinction_day[ch]) * 0.5 * m);
        approx(
            fog[ch],
            (haze * tc + [0.08, 0.1, 0.12][ch]) * 0.75 + [0.5, 0.6, 0.7][ch] * 0.25,
            1e-4,
        );
    }
}

// Compare an actual E3 lighting pass with the same pass carrying the standalone
// universe dispatch. The insertion exists only in this test's in-memory module.
#[test]
fn u9_inactive_matches_voxel_lighting_bytes() {
    use wgpu::BindingResource::{Sampler, TextureView};
    let Some(gpu) = gpu() else { return };
    let e3 = ShaderLibrary::builtin()
        .preprocess("voxel/lighting.wgsl")
        .unwrap();
    let mut dispatched = e3.text().to_owned();
    let start = dispatched
        .find("fn fs_lighting(")
        .expect("deferred lighting entry");
    let body = start + dispatched[start..].find('{').unwrap() + 1;
    dispatched.insert_str(
        body,
        r"
        if universe.header.x!=0u {
            let at=vec2i(v.position.xy);
            let d=textureLoad(depth_texture,at,0);
            if d>0.0 {
                let p=unproject(pixel_ndc(v.position.xy),d);
                let b=u32(round(textureLoad(material_texture,at,0).b*255.0));
                let slot=(b&15u)^(b>>4u);
                let n=octahedral_decode(textureLoad(normal_texture,at,0).xy);
                let albedo=textureLoad(albedo_texture,at,0).rgb;
                if slot!=0u {
                    let dir=normalize(p);
                    universe_set_foreground(sky(dir,false),clouds(dir,0.0));
                    return universe_far_pixel(slot,p,n,albedo,vec3f(0));
                }
                return vec4f(universe_sun(p,n)*albedo,0);
            }
        }
    ",
    );
    let integrated = e3.files().iter().any(|f| f == LIGHT);
    if !integrated {
        dispatched.push_str(LIB.preprocess(LIGHT).unwrap().text());
    }
    let fmt = wgpu::TextureFormat::Rgba16Float;
    let target = Surface::new(&gpu, 24, 16, fmt);
    let channels = std::array::from_fn::<_, 3, _>(|_| {
        Surface::new(&gpu, 24, 16, wgpu::TextureFormat::Rgba8Unorm)
    });
    let depth = Surface::new(&gpu, 24, 16, wgpu::TextureFormat::Depth32Float);
    let maps = channels[0]
        .texture
        .create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
    let sampler = gpu.device.create_sampler(&Default::default());
    let f = GpuFrame {
        clip_to_render: Mat4::IDENTITY.to_cols_array_2d(),
        render_to_clip: Mat4::IDENTITY.to_cols_array_2d(),
        viewport: [24., 16., 1. / 24., 1. / 16.],
        light: [1., 0.55, 0., 0.1],
        raster: [16., 16., 16., 0.],
        up: [0., 1., 0., 0.],
        sun_color: [3.1, 2.95, 2.7, 0.],
        sun_direction: [0., 0.8, 0.6, 0.99999],
        sky_zenith: [0.16, 0.34, 0.78, 0.],
        sky_horizon: [0.62, 0.74, 0.92, 0.],
        sky_sunset: [0.66, 0.76, 0.92, 0.],
        sky_light: [0.5; 4],
        ground: [0.3; 4],
        ..Default::default()
    };
    let fb = buffer(&gpu, bytemuck::bytes_of(&f), wgpu::BufferUsages::UNIFORM);
    let ub = buffer(
        &gpu,
        UniverseData::default().bytes(),
        wgpu::BufferUsages::UNIFORM,
    );
    let passes = [(e3.text(), integrated), (&dispatched, true)].map(|(src, has_uniform)| {
        let p = pipeline(&gpu, src, "vs_fullscreen", "fs_lighting", fmt);
        let mut bindings = vec![
            (0, fb.as_entire_binding()),
            (1, TextureView(&channels[0].view)),
            (2, TextureView(&channels[1].view)),
            (3, TextureView(&channels[2].view)),
            (4, TextureView(&depth.view)),
        ];
        if has_uniform {
            bindings.push((5, ub.as_entire_binding()));
        }
        let scene = group(&gpu, &p, &bindings);
        let terrain = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &p.get_bind_group_layout(1),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: TextureView(&maps),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: TextureView(&maps),
                },
            ],
        });
        (p, scene, terrain)
    });
    for z in [0., 0.02] {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        let attachments: Vec<_> = channels
            .iter()
            .zip([
                [0.3, 0.5, 0.7, 1.],
                [0.5, 0.5, 0.6, 1.],
                [0., 0.2, 1. / 255., 1.],
            ])
            .map(|(s, [r, g, b, a])| {
                let mut att = s.attachment();
                att.ops.load = wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a });
                Some(att)
            })
            .collect();
        drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &attachments,
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(z),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        }));
        gpu.queue.submit([enc.finish()]);
        let render =
            |(p, scene, terrain): &(wgpu::RenderPipeline, wgpu::BindGroup, wgpu::BindGroup)| {
                let mut enc = gpu.device.create_command_encoder(&Default::default());
                {
                    let mut r = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(target.attachment())],
                        ..Default::default()
                    });
                    r.set_pipeline(p);
                    r.set_bind_group(0, scene, &[]);
                    r.set_bind_group(1, terrain, &[]);
                    r.draw(0..3, 0..1);
                }
                gpu.queue.submit([enc.finish()]);
                target.read(&gpu)
            };
        let legacy = render(&passes[0]);
        assert!(
            legacy
                .as_chunks::<8>()
                .0
                .iter()
                .all(|px| px[6..] == [0, 60])
        );
        assert_eq!(legacy, render(&passes[1]));
        if z > 0. {
            let mut u = table();
            u.lights[1].centre_radius = [0., -20480., 0., 20480.];
            gpu.queue.write_buffer(&ub, 0, u.bytes());
            let active = render(&passes[1]);
            assert!(active.as_chunks::<8>().0.iter().all(|px| px[6..] == [0, 0]));
        }
    }
}

#[path = "common/solar_rows.rs"]
mod solar_rows;
fn half_value(raw: &[u8]) -> f64 {
    let h = u16::from_le_bytes([raw[0], raw[1]]);
    assert_eq!(h >> 15, 0);
    let exp = i32::from(h >> 10);
    let mant = f64::from(h & 1023);
    if exp == 0 {
        mant / 16777216.
    } else {
        (1. + mant / 1024.) * det::exp2(f64::from(exp - 15))
    }
}

#[test]
#[allow(clippy::print_stderr)]
fn u10_eclipse_after_32_taa_frames() {
    let Some(gpu) = gpu() else { return };
    let format = wgpu::TextureFormat::Rgba16Float;
    #[repr(C)]
    #[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
    struct Configuration {
        rotation: [f32; 4],
        boxes: [OccluderRecord; 2],
    }
    let boxes: Vec<_> = (0..30)
        .map(|k| {
            let (rotation, boxes, _) = solar_rows::geometry(k);
            Configuration {
                rotation,
                boxes: boxes.map(|(c, q, h)| OccluderRecord {
                    centre: c.as_vec3().extend(0.).to_array(),
                    rotation: q.as_quat().to_array(),
                    half_extents: h.as_vec3().extend(0.).to_array(),
                    glow: [0.; 4],
                }),
            }
        })
        .collect();
    let bx = buffer(
        &gpu,
        bytemuck::cast_slice(&boxes),
        wgpu::BufferUsages::STORAGE,
    );
    let offset = buffer(&gpu, &[0; 16], wgpu::BufferUsages::UNIFORM);
    let shader = source(
        r"
        struct Configuration {rotation:vec4f,boxes:array<OccluderRecord,2>}
        @group(0) @binding(0) var<storage,read> cases:array<Configuration>;
        @group(0) @binding(1) var<uniform> jitter:vec4f;
        @fragment fn visibility(@builtin(position) pixel:vec4f)->@location(0) vec4f {
            let x=(pixel.x+jitter.x-500.0)*0.16;
            let f=sun_silhouette_visibility(vec3f(x,x*0.11,0),vec4f(0,0,1200,9),cases[u32(pixel.y)].rotation,cases[u32(pixel.y)].boxes,1u+u32(pixel.y)%2u);
            return vec4f(vec3f(f),1);
        }",
    );
    let eclipse = pipeline(&gpu, &shader, "vertex", "visibility", format);
    let eg = group(
        &gpu,
        &eclipse,
        &[(0, bx.as_entire_binding()), (1, offset.as_entire_binding())],
    );
    let current = Surface::new(&gpu, 1000, 30, format);
    let history = [
        Surface::new(&gpu, 1000, 30, format),
        Surface::new(&gpu, 1000, 30, format),
    ];
    let depth = Surface::new(&gpu, 1000, 30, wgpu::TextureFormat::Depth32Float);
    let shader = ShaderLibrary::builtin()
        .preprocess("voxel/taa.wgsl")
        .unwrap();
    let taa = pipeline(&gpu, shader.text(), "vs_fullscreen", "fs_taa", format);
    let frame = GpuFrame {
        viewport: [1000., 30., 0.001, 1. / 30.],
        ..Default::default()
    };
    let fb = buffer(
        &gpu,
        bytemuck::bytes_of(&frame),
        wgpu::BufferUsages::UNIFORM,
    );
    let mut params = GpuTaa {
        clip_to_render: Mat4::IDENTITY.to_cols_array_2d(),
        render_to_prev_clip: Mat4::IDENTITY.to_cols_array_2d(),
        params: [MIN_BLEND, 0., 0., STILL_BLEND],
    };
    let tb = buffer(
        &gpu,
        bytemuck::bytes_of(&params),
        wgpu::BufferUsages::UNIFORM,
    );
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let groups = history.each_ref().map(|h| {
        group(
            &gpu,
            &taa,
            &[
                (0, fb.as_entire_binding()),
                (1, tb.as_entire_binding()),
                (2, wgpu::BindingResource::TextureView(&current.view)),
                (3, wgpu::BindingResource::TextureView(&depth.view)),
                (4, wgpu::BindingResource::TextureView(&h.view)),
                (5, wgpu::BindingResource::Sampler(&sampler)),
            ],
        )
    });
    let references: Vec<_> = include_bytes!("common/solar_rows.bin")
        .chunks_exact(1000)
        .collect();
    assert_eq!(references.len(), 30);
    // Check analytic endpoints in binary32 before any filtering or conversion.
    let raw = Surface::new(&gpu, 1000, 30, wgpu::TextureFormat::Rgba32Float);
    let raw_p = pipeline(
        &gpu,
        &source(
            r"
        struct Configuration {rotation:vec4f,boxes:array<OccluderRecord,2>}
        @group(0) @binding(0) var<storage,read> cases:array<Configuration>;
        @fragment fn endpoint(@builtin(position) p:vec4f)->@location(0) vec4f {
            let x=(p.x-500.0)*0.16;
            return vec4f(sun_silhouette_visibility(vec3f(x,x*0.11,0),vec4f(0,0,1200,9),cases[u32(p.y)].rotation,cases[u32(p.y)].boxes,1u+u32(p.y)%2u));
        }",
        ),
        "vertex",
        "endpoint",
        raw.texture.format(),
    );
    let rg = group(&gpu, &raw_p, &[(0, bx.as_entire_binding())]);
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    draw(&mut enc, &raw, &raw_p, &rg);
    gpu.queue.submit([enc.finish()]);
    for (i, p) in raw.read(&gpu).as_chunks::<16>().0.iter().enumerate() {
        let code = references[i / 1000][i % 1000];
        let f = f32::from_le_bytes(p[..4].try_into().unwrap());
        if code == 0 || code == 255 {
            assert_eq!(f, f32::from(code) / 255., "endpoint {i}");
        }
    }
    for i in 0..32 {
        params.params[1] = if i == 0 { 0. } else { 1. };
        params.params[2] = i as f32;
        gpu.queue.write_buffer(&tb, 0, bytemuck::bytes_of(&params));
        gpu.queue.write_buffer(
            &offset,
            0,
            bytemuck::bytes_of(&[jitter_pixels(i as u64)[0], 0., 0., 0.]),
        );
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        draw(&mut enc, &current, &eclipse, &eg);
        draw(&mut enc, &history[(i + 1) % 2], &taa, &groups[i % 2]);
        gpu.queue.submit([enc.finish()]);
    }
    let pixels = history[0].read(&gpu);
    let mut worst = 0.;
    for (k, row) in references.iter().enumerate() {
        let mut error = 0.;
        for (x, &code) in row.iter().enumerate() {
            let val = half_value(&pixels[(k * 1000 + x) * 8..]);
            error += match code {
                0 => val.abs(),
                255 => (1. - val).abs(),
                _ => (val - f64::from(code - 1) / 253.).abs() + 0.5 / 253.,
            };
        }
        let mae = error / 1000.;
        assert!(mae <= 0.02, "configuration {k}: {mae}");
        worst = det::max(worst, mae);
    }
    eprintln!("U10 worst per-configuration MAE (including oracle quantisation) {worst:.6}");
}

#[test]
fn eclipse_clipping_glow_and_two_indexed_occluders() {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 1);
    let mut u = table();
    u.star = [0., 0., 1000., 5.];
    u.header[2] = 8;
    let test = sample(DVec3::ZERO, DVec3::Y, 5);
    u.lights[0].occluders = [1, 7, 0, 0];
    let b = OccluderRecord {
        centre: [1., 0., 0., 0.],
        rotation: [0., 0., 0., 1.],
        half_extents: [1., 1., 1., 0.],
        glow: [0.; 4],
    };
    u.occluders[7] = b;
    approx(pass.run(&gpu, &u, &[test])[0][0], 0.5, 1e-4);
    u.occluders[2] = b;
    u.lights[0].occluders = [2, 2, 7, 0];
    approx(pass.run(&gpu, &u, &[test])[0][0], 0.5, 1e-4);
    u.lights[0].occluders = [1, 7, 0, 0];
    u.occluders[7].centre = [0., 0., 100., 0.];
    u.occluders[7].glow = [1., 0.2, 0.05, 0.];
    let umbra = pass.run(&gpu, &u, &[test])[0];
    for (value, want) in umbra.into_iter().zip([0.01, 0.002, 0.0005]) {
        approx(value, want, 1e-7);
    }
    u.occluders[7].centre = [0., 0., 1010., 0.];
    assert_eq!(pass.run(&gpu, &u, &[test])[0][..3], [1.; 3]);
    // The silhouette straddles the star plane. Only the portion before it counts.
    u.occluders[7].centre = [0., 0., 996., 0.];
    u.occluders[7].half_extents = [8., 8., 1., 0.];
    // Exactly coincident entry and emitting faces: no hit strictly before the
    // star. Move the same box just in front and it covers the entire face.
    let glow = u.occluders[7].glow;
    u.occluders[7].glow = [0.; 4];
    assert_eq!(pass.run(&gpu, &u, &[test])[0][..3], [1.; 3]);
    u.occluders[7].centre[2] -= 0.01;
    assert_eq!(pass.run(&gpu, &u, &[test])[0][..3], [0.; 3]);
    u.occluders[7].centre[2] = 996.;
    u.occluders[7].glow = glow;
    u.occluders[7].rotation = DQuat::from_rotation_y(std::f64::consts::FRAC_PI_4)
        .as_quat()
        .to_array();
    let partial = pass.run(&gpu, &u, &[test])[0][0];
    assert!(partial > 0.1 && partial < 0.7, "star-plane clip {partial}");
}

#[test]
fn prepared_face_matches_general_light_on_plateau_edges_and_buried_surfaces() {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 1);
    let mut u = table();
    let r = 20480.;
    let centre = DVec3::new(0., -22000., 0.);
    u.lights[0].centre_radius = centre.as_vec3().extend(r as f32).to_array();
    u.lights[0].shine_rgb = [0.1; 4];
    u.lights[0].shine_dir = [0., 1., 0., 0.];
    let mut probes = Vec::new();
    for angle in [-2.0_f64, -0.5, 2., 35.] {
        let (s, c) = det::sin_cos(angle.to_radians());
        u.lights[0].sun_angle = [c as f32, s as f32, 0., 0.00855];
        probes.clear();
        for local in [
            DVec3::Y * r,
            DVec3::new(0., r + 500., 0.),
            DVec3::new(0., r - 100., 0.),
            DVec3::new(r - 10., r, 0.),
            DVec3::X * r,
        ] {
            for op in [0, 6, 2, 7] {
                probes.push(sample(centre + local, DVec3::Y, op));
            }
        }
        let pixels = pass.run(&gpu, &u, &probes);
        for pair in pixels[..probes.len()].as_chunks::<2>().0 {
            for (a, b) in pair[0].iter().zip(pair[1]) {
                assert!((a - b).abs() < 2e-6, "{angle}: {a} vs {b}");
            }
        }
    }
}

/// Standalone delta on the same synthetic view: one near cube fills the lower
/// half and a 48 px far face crosses the sky. U22 replays the integrated scene.
#[test]
#[ignore = "explicit release GPU measurement"]
#[allow(clippy::print_stderr)]
fn lighting_timing() {
    use cp_render::frame_graph::{FrameGraph, FrameGraphDesc};
    let Some(gpu) = gpu() else { return };
    let shade = r"
        @fragment fn shade(input:TimingVertex)->@location(0) vec4f {
            let frag=input.position;
            let uv=frag.xy/vec2f(1920,1080);
            let xy=(uv-0.5)*vec2f(40000,22500);
            let far=all(abs(frag.xy-vec2f(1420,300))<vec2f(24));
            if !far && uv.y<0.5 {return vec4f(0.08,0.12,0.2,1);}
            let n=vec3f(0,1,0);
            let pos=vec3f(xy.x,-50.0,xy.y);
            let rho=vec3f(0.3,0.5,0.7)*(0.95+0.05*fract(frag.x*0.17));
            let sun=vec3f(0.6,0.8,0);
            var direct=vec3f(3.2,3.0,2.7);
            var extra=vec3f(0);
            var ambient=1.0;
            if universe.header.x!=0u {
                if far {
                    let centre=universe.lights[1].centre_radius;
                    return universe_far_pixel(1u,centre.xyz+vec3f(xy.x*0.01,centre.w,xy.y*0.01),n,rho,vec3f(0));
                }
                let light=fixture_light(pos,n,rho,input);
                direct=light.sun;
                extra=light.extra;
                ambient=light.ambient;
            }
            return vec4f(rho*(direct*(dot(sun,n)/3.14159265)+0.4*ambient)+extra,0);
        }";
    let uniform = buffer(
        &gpu,
        UniverseData::default().bytes(),
        wgpu::BufferUsages::UNIFORM,
    );
    let fixture = |library: &str| {
        let inputs = r"struct TimingVertex {
            @builtin(position) position:vec4f, @location(0) @interpolate(flat) axis:vec4f,
            @location(1) @interpolate(flat) curve:vec4f
        }
        struct FixtureLight { sun:vec3f, extra:vec3f, ambient:f32 }";
        let (prepare, light) = if library.contains("fn universe_near_face(") {
            (
                "if universe.header.x!=0u { let f=universe_near_face(); out.axis=f.axis; out.curve=f.curve; }",
                "universe_set_near_face(p,NearFace(input.axis,input.curve)); return FixtureLight(universe_sun(p,n),universe_extra(p,n,rho),universe_ambient(p));",
            )
        } else {
            (
                "",
                "return FixtureLight(universe_sun(p,n),universe_extra(p,n,rho),universe_ambient(p));",
            )
        };
        format!(
            "{library}\n{inputs}\n@vertex fn vertex(@builtin(vertex_index) v:u32)->TimingVertex {{
            var out:TimingVertex; out.position=vec4f(vec2f(f32((v<<1u)&2u),f32(v&2u))*2.-1.,0,1);
            {prepare} return out;
        }}
        fn fixture_light(p:vec3f,n:vec3f,rho:vec3f,input:TimingVertex)->FixtureLight {{ {light} }}
        {shade}"
        )
    };
    let p = pipeline(
        &gpu,
        &fixture(LIB.preprocess(LIGHT).unwrap().text()),
        "vertex",
        "shade",
        wgpu::TextureFormat::Rgba16Float,
    );
    let bg = group(&gpu, &p, &[(5, uniform.as_entire_binding())]);
    let mut variants = vec![("current", p, bg)];
    if let Some(src) = perf::reference(LIGHT) {
        let p = perf::fullscreen(&gpu, &fixture(&src), "vertex", "shade", &[]);
        let bg = group(&gpu, &p, &[(5, uniform.as_entire_binding())]);
        variants.insert(0, ("reference", p, bg));
    }
    let target = Surface::new(&gpu, 1920, 1080, wgpu::TextureFormat::Rgba16Float);
    let mut desc = FrameGraphDesc::new();
    let id = desc.render_pass("lighting", &[], &[]);
    let mut graph = FrameGraph::new(&gpu, desc, (1920, 1080)).unwrap();
    if !graph.gpu_timing_enabled() {
        eprintln!("no timestamp queries");
        return;
    }
    let mut u = table();
    u.star = [4915200., 6553600., 0., 70000.];
    u.lights[0].centre_radius = [0., -20530., 0., 20480.];
    u.lights[0].sun_angle = [0.6, 0.8, 0., 0.00855];
    u.lights[0].shine_dir = [0., 1., 0., 0.];
    u.lights[0].shine_rgb = [0.001; 4];
    u.lights[1].centre_radius = [4000., 8000., -100000., 2750.];
    u.occluders[0] = OccluderRecord {
        centre: [72000., 95950., 0., 0.],
        rotation: [0., 0., 0., 1.],
        half_extents: [2750., 2750., 2750., 0.],
        glow: [0.; 4],
    };
    let mut runs = vec![[Vec::new(), Vec::new(), Vec::new()]; variants.len()];
    for frame in 0..105 {
        for ((_, p, bg), times) in variants.iter().zip(&mut runs) {
            for (case, samples) in times.iter_mut().enumerate() {
                u.header[0] = u32::from(case != 0);
                u.header[2] = u32::from(case == 2);
                u.lights[0].occluders[0] = u.header[2];
                gpu.queue.write_buffer(&uniform, 0, u.bytes());
                let mut work = graph.begin_frame(&gpu).unwrap();
                {
                    let mut pass = work
                        .begin_render_pass(
                            id,
                            &wgpu::RenderPassDescriptor {
                                color_attachments: &[Some(target.attachment())],
                                ..Default::default()
                            },
                        )
                        .unwrap();
                    pass.set_pipeline(p);
                    pass.set_bind_group(0, bg, &[]);
                    pass.draw(0..3, 0..1);
                }
                work.submit().unwrap();
                gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                graph.collect_timings();
                if frame >= 5 {
                    samples.push(
                        graph
                            .latest_timings()
                            .unwrap()
                            .pass("lighting")
                            .unwrap()
                            .gpu_ms,
                    );
                }
            }
        }
    }
    for ((label, _, _), times) in variants.iter().zip(runs) {
        let [base, active, eclipsed] = times.map(perf::summary);
        eprintln!(
            "{label} {:?} 1080p n=100 median/P99 ms: inactive {base:.4?}, active {active:.4?}, eclipse {eclipsed:.4?}",
            gpu.caps.adapter.backend
        );
        if *label == "current" && std::env::var_os("CP_U4_PROVISIONAL").is_none() {
            assert!(active[1] - base[1] <= 0.20 && eclipsed[1] - base[1] <= 0.35);
        }
    }
}

fn level_point(i: usize) -> DVec3 {
    let r = 20480.0;
    let t = (i as f64 + 0.5) / 250.0;
    let a = (0.03 + 1.65 * t) * r;
    let b = match i % 4 {
        0 => a + 37.0,
        1 => 0.4 * a,
        _ => 0.96 * a,
    };
    let c = if i.is_multiple_of(3) {
        a - 19.0
    } else {
        0.17 * a
    };
    DVec3::new(a, b, c).as_vec3().as_dvec3()
}

#[test]
fn shape_relative_error_on_ten_thousand_points() {
    let Some(gpu) = gpu() else { return };
    let pass = ProbePass::new(&gpu, 100, 100);
    let mut samples = Vec::new();
    for i in 0..250 {
        let v = level_point(i).to_array();
        for perm in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [0, 2, 1], [2, 0, 1]] {
            for sign in 0..8 {
                let p = std::array::from_fn(|j: usize| {
                    if sign & (1 << j) == 0 {
                        v[perm[j]]
                    } else {
                        -v[perm[j]]
                    }
                });
                samples.push(sample(DVec3::from_array(p), DVec3::Y, 3));
            }
        }
    }
    for (i, v) in pass.run(&gpu, &table(), &samples).iter().enumerate() {
        let reference = f32::from_bits(LEVEL_BITS[i / 40]);
        assert!(
            (v[0] - reference).abs() <= 1e-5 * reference.abs(),
            "level {i}: {} vs {reference}",
            v[0]
        );
    }
}

// GravityField::Cube(CubeGravity::new(R,9.81,CubeGravityShape::for_half_edge(R)))
// .level(level_point(i)) rounded to binary32. Cubic symmetry supplies forty
// distinct points per pin, including the inner/outer blends and rounded edges.
#[rustfmt::skip]
const LEVEL_BITS:[u32;250]=[
    0xc63a5830,0xc63f0d6c,0xc638315a,0xc6301a5f,0xc6315a89,0xc635d74c,0xc62545fb,0xc62971d4,0xc6255240,0xc6219424,
    0xc6209884,0xc61da56a,0xc60e7471,0xc6236b0d,0xc614cc1a,0xc604c8ae,0xc60d416a,0xc61a34ed,0xc5f3e876,0xc6060c94,
    0xc60138f3,0xc5f8a97a,0xc5fa6689,0xc5f48053,0xc5c51e3d,0xc607c8ae,0xc5e2cdb3,0xc5b2edbe,0xc5d24ff4,0xc5fd251d,
    0xc59d44d5,0xc5c54ea9,0xc5ba3ef5,0xc5ae2a6e,0xc5b39a63,0xc5adab9c,0xc55a44c1,0xc5d7fc4a,0xc59b81f3,0xc536eaf3,
    0xc588828d,0xc5c3ac93,0xc5088496,0xc57622a9,0xc559e4c4,0xc53b8b5c,0xc54ba18b,0xc53cc923,0xc3c7cd6d,0xc5924806,
    0xc50e2245,0x4376b0df,0xc4b77f4c,0xc56832e3,0x448c60ef,0xc46564f5,0xc3a48392,0x4372d21b,0xc220a10d,0x4382f48c,
    0x4546b717,0xc4b14361,0x4495382a,0x4572c04d,0x450723b0,0xc2d19cdb,0x4596c426,0x453003fa,0x45599dce,0x457e259d,
    0x456ea378,0x4581d831,0x45d81794,0x452cb344,0x45a189f9,0x45ed67b0,0x45c0cbfd,0x45857667,0x460480e4,0x45d6230a,
    0x45ea3dfe,0x45fa2273,0x45f51dcf,0x45ff49ff,0x46217a75,0x45e42598,0x460e9c67,0x462ab633,0x461c82bd,0x460904cd,
    0x46363004,0x46265865,0x462eae58,0x463479fa,0x4633b6b1,0x46380222,0x464d15b4,0x46338af5,0x46446175,0x46548c77,
    0x464f1e95,0x464680eb,0x465d5f85,0x46573984,0x465d3b58,0x4660c22d,0x466172f2,0x4664adfb,0x466e8ec6,0x4666d9c0,
    0x466ddb82,0x4674ab47,0x46755d91,0x4674251a,0x467b9fdc,0x467b9253,0x467fa507,0x4680d5af,0x46817deb,0x4682abb5,
    0x4684d30c,0x4684d652,0x468611fc,0x46879b9f,0x4688e232,0x46894fbe,0x468ac809,0x468b709f,0x468d1ed4,0x468df311,
    0x468e9ba6,0x468fa9fc,0x46918491,0x4691c6a8,0x4692d4fe,0x46944915,0x46959184,0x46960000,0x46977417,0x46981cac,
    0x4699cadc,0x469a9f19,0x469b47ae,0x469c5604,0x469e3099,0x469e72b0,0x469f8106,0x46a0f51d,0x46a23d8c,0x46a2ac08,
    0x46a4201f,0x46a4c8b4,0x46a676e4,0x46a74b21,0x46a7f3b6,0x46a90343,0x46ab0d30,0x46ab2685,0x46ac7d0a,0x46aef0e7,
    0x46b05057,0x46afb37e,0x46b5679a,0x46b49e21,0x46b85cec,0x46bafab7,0x46bb80f2,0x46be2ac1,0x46cd0252,0x46ba950f,
    0x46c73c2c,0x46d9985b,0x46d1842b,0x46c0f8fd,0x46eae37d,0x46d97523,0x46e1d174,0x46e921b6,0x46e5ae8c,0x46e9dedb,
    0x470b51b8,0x46cee8ac,0x46f682af,0x4712dbc3,0x47025a0b,0x46d5f0ae,0x471c5387,0x470553d2,0x470a5adc,0x470fca9b,
    0x470ab338,0x470c55e3,0x472f0081,0x46e2ce77,0x4710b64d,0x47321910,0x471664c6,0x46e84fed,0x47368f50,0x471637c7,
    0x471a3e3b,0x471fcffa,0x4718ab50,0x471969f9,0x473f37ae,0x46f1da23,0x471ba053,0x473f538a,0x4720542c,0x46f67533,
    0x474208a8,0x471f5034,0x4723564e,0x47292705,0x47218688,0x4722434f,0x474a3118,0x46ffab53,0x472479a3,0x474a2800,
    0x47295a90,0x47022331,0x474cdd1e,0x47282984,0x472c5cb1,0x473276e3,0x472a5fd8,0x472b1c9f,0x47552a81,0x4706be41,
    0x472d52f3,0x4754fc77,0x473260f5,0x47090bc9,0x4757b194,0x473102d5,0x47356316,0x473bc6c1,0x47333928,0x4733f5ef,
    0x476023ec,0x470da6d9,0x47362c43,0x475fd0ed,0x473b6758,0x470ff461,0x4762860a,0x4739dc24,0x473e697a,0x4745169f,
];
