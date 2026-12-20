//! GPU fixtures use the production sky pass on a transparent HDR target.
use super::{ExtrasContext, FrameExtras, GpuContext, SkyRenderer};

pub(super) fn image(
    gpu: &GpuContext,
    size: (u32, u32),
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    gpu.device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("E5 sky test"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

pub(super) fn output(
    sky: &mut SkyRenderer,
    ctx: &ExtrasContext<'_>,
    hdr: &wgpu::TextureView,
) -> Vec<u8> {
    let gpu = ctx.gpu;
    let (width, height) = ctx.size;
    assert!((width * 8).is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("E5 sky readback"),
        size: u64::from(width * height * 8),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = gpu.device.create_command_encoder(&Default::default());
    let attachment = |view, color| wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(color),
            store: wgpu::StoreOp::Store,
        },
    };
    drop(enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(attachment(ctx.resolved, wgpu::Color::WHITE))],
        ..Default::default()
    }));
    sky.prepare(gpu, ctx).unwrap();
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        sky.record_sky_bins(&mut pass, ctx);
    }
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(attachment(hdr, wgpu::Color::TRANSPARENT))],
            ..Default::default()
        });
        sky.record_sky(&mut pass, ctx);
    }
    enc.copy_texture_to_buffer(
        hdr.texture().as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: None,
            },
        },
        hdr.texture().size(),
    );
    gpu.queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging.map_async(wgpu::MapMode::Read, .., move |r| tx.send(r).unwrap());
    gpu.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    staging.get_mapped_range(..).unwrap().to_vec()
}
