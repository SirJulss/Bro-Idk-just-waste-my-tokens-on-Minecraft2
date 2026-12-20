//! Test-only compute entry, linked against the same receiver as fs_e5.
//! No copied shading code and no change to the live binding layouts.
use super::AtmospherePass;
use crate::gpu::GpuContext;
use crate::shader::{self, ShaderLibrary, ShaderTarget, ValidatedShader};

const QUERY: &str = r#"
#include "voxel/lighting_e5.wgsl"
@group(1) @binding(1) var<uniform> test_axes: array<vec4f,3>;
@group(2) @binding(2) var<storage,read_write> test_faces: array<vec4f,3>;

@compute @workgroup_size(3,1,1)
fn cs_night_faces(@builtin(local_invocation_index) i: u32) {
    let cr = universe.lights[0].centre_radius;
    let point = cr.xyz + test_axes[i].xyz*(cr.w+test_axes[i].w);
    // Keep the RGB irradiance probe. Use its spare channel for the luminance of
    // three materials of equal area on the same night face under the live floor.
    let reflectance = 0.1 + 0.3 * f32(i);
    let detail = e5_night_face(0u, vec3f(-1.,0.,0.), vec3f(reflectance), vec3f(0.), 1.);
    let luma = dot(detail,vec3f(0.2126,0.7152,0.0722));
    test_faces[i] = vec4f(e5_sky_diffuse(point),luma);
}
"#;

pub(super) fn module(target: &ShaderTarget) -> ValidatedShader {
    const PATH: &str = "test/night_faces.wgsl";
    let library = ShaderLibrary::builtin();
    let source = shader::preprocess(PATH, |path| {
        if path == PATH {
            Some(QUERY)
        } else {
            library.file(path).map(|file| file.source)
        }
    })
    .unwrap();
    shader::validate(source, target).unwrap()
}

pub(super) type Samples = [[f32; 4]; 3];
pub(super) const BYTES: u64 = size_of::<Samples>() as u64;

pub(super) fn dispatch(
    gpu: &GpuContext,
    pass: &AtmospherePass,
    uniform: &wgpu::Buffer,
    encoder: &mut wgpu::CommandEncoder,
    read: &wgpu::Buffer,
    offset: u64,
) {
    let source = module(&ShaderTarget::of_device(&gpu.caps));
    let shader =
        shader::create_shader_module(gpu, "test night faces", source.source.text()).unwrap();
    let device = &gpu.device;
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("test night faces"),
        layout: None,
        module: &shader,
        entry_point: Some("cs_night_faces"),
        compilation_options: Default::default(),
        cache: None,
    });
    let axes: Samples = [[0., 0., 1., 2.], [0., 0., -1., 2.], [-1., 0., 0., 2.]];
    let buffer = |usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test night faces"),
            size: BYTES,
            usage,
            mapped_at_creation: false,
        })
    };
    let input = buffer(wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
    gpu.queue.write_buffer(&input, 0, bytemuck::bytes_of(&axes));
    let output = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
    let bind = |i, entries: &[wgpu::BindGroupEntry<'_>]| {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("test night faces"),
            layout: &pipeline.get_bind_group_layout(i),
            entries,
        })
    };
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let scene = bind(0, &[entry(5, uniform.as_entire_binding())]);
    let samples = bind(1, &[entry(1, input.as_entire_binding())]);
    let results = bind(2, &[entry(2, output.as_entire_binding())]);
    let table = bind(
        3,
        &[
            entry(8, wgpu::BindingResource::Sampler(&pass.sampler)),
            entry(12, wgpu::BindingResource::TextureView(&pass.table_view)),
        ],
    );
    {
        let mut compute = encoder.begin_compute_pass(&Default::default());
        compute.set_pipeline(&pipeline);
        compute.set_bind_group(0, &scene, &[]);
        compute.set_bind_group(1, &samples, &[]);
        compute.set_bind_group(2, &results, &[]);
        compute.set_bind_group(3, &table, &[]);
        compute.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, read, offset, BYTES);
}
