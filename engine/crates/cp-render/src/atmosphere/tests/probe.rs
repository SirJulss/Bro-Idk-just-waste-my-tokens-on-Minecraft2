//! Small, read-only transport probes. Each workgroup emits 64 vec4 slots.
use crate::{
    atmosphere::Medium,
    bodies::UniverseData,
    gpu::GpuContext,
    shader::{self, ShaderLibrary, ShaderTarget, ValidatedShader},
};

pub(super) fn module(target: &ShaderTarget, probe: &'static str) -> ValidatedShader {
    const PATH: &str = "test/atmosphere_path.wgsl";
    let library = ShaderLibrary::builtin();
    let source = shader::preprocess(PATH, |path| {
        if path == PATH {
            Some(probe)
        } else {
            library.file(path).map(|file| file.source)
        }
    })
    .unwrap();
    shader::validate(source, target).unwrap()
}

pub(super) type Samples = [[f32; 4]; 64];

pub(super) fn read(
    gpu: &GpuContext,
    scene: &UniverseData,
    probe: &'static str,
    entry: &str,
    medium: Option<Medium>,
) -> Samples {
    const SIZE: u64 = size_of::<Samples>() as u64;
    let source = module(&ShaderTarget::of_device(&gpu.caps), probe);
    let shader = shader::create_shader_module(gpu, entry, source.source.text()).unwrap();
    let device = &gpu.device;
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module: &shader,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    });
    let buffer = |size, usage| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(entry),
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let uniform = buffer(
        size_of::<UniverseData>() as u64,
        wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    );
    gpu.queue.write_buffer(&uniform, 0, scene.bytes());
    let output = buffer(
        SIZE,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
    );
    let read = buffer(
        SIZE,
        wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
    );
    let air = medium.map(|m| {
        let optical = buffer(
            size_of::<Medium>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        gpu.queue.write_buffer(&optical, 0, bytemuck::bytes_of(&m));
        // A zero-initialized table isolates the direct term in the real integrator.
        let table = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(entry),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        (
            optical,
            table.create_view(&Default::default()),
            device.create_sampler(&Default::default()),
        )
    });
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 1,
            resource: output.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 5,
            resource: uniform.as_entire_binding(),
        },
    ];
    if let Some((optical, table, sampler)) = &air {
        entries.extend([
            wgpu::BindGroupEntry {
                binding: 2,
                resource: optical.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(table),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ]);
    }
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(entry),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut compute = encoder.begin_compute_pass(&Default::default());
        compute.set_pipeline(&pipeline);
        compute.set_bind_group(0, &group, &[]);
        compute.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &read, 0, SIZE);
    gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    read.map_async(wgpu::MapMode::Read, .., move |r| tx.send(r).unwrap());
    gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.try_recv().unwrap().unwrap();
    let values = bytemuck::pod_read_unaligned(&read.get_mapped_range(..).unwrap());
    read.unmap();
    values
}
