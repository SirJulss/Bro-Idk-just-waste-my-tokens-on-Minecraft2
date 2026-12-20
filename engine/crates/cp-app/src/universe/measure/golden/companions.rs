//! LICHT §11.1 C25 and C26. Active only beside the measured noon camera.
use super::{DVec3, Failure, Json, Path, RouteSample, Session};
#[cfg(test)]
mod tests;

pub(super) mod cloud;
pub(super) mod soft;
use crate::universe::failure;
use cp_render::shader::{ShaderTarget, preprocess};

fn validate(source: &str) -> Result<(), Failure> {
    let program = preprocess("golden.wgsl", |_| Some(source)).map_err(failure)?;
    cp_render::shader::validate(program, &ShaderTarget::baseline()).map_err(failure)?;
    Ok(())
}

use cp_render::{gpu::GpuContext, scope::capture, wgpu};

fn upload(gpu: &GpuContext, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("G1 fixture data"),
        size: bytes.len() as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue.write_buffer(&buffer, 0, bytes);
    buffer
}

fn readback(
    gpu: &GpuContext,
    size: u64,
    encode: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer),
) -> Result<Vec<u8>, Failure> {
    let dest = capture(gpu, "G1 diagnostic readback", |d| {
        let dest = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("G1 fixture staging"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = d.create_command_encoder(&Default::default());
        encode(&mut encoder, &dest);
        gpu.queue.submit([encoder.finish()]);
        dest
    })
    .map_err(failure)?;
    let (tx, rx) = std::sync::mpsc::channel();
    dest.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    gpu.poll(wgpu::PollType::wait_indefinitely())
        .map_err(failure)?;
    rx.try_recv().map_err(failure)?.map_err(failure)?;
    let bytes = dest.get_mapped_range(..).map_err(failure)?.to_vec();
    dest.unmap();
    Ok(bytes)
}

fn artifact(path: &Path, suffix: &str, bytes: &[u8]) -> Result<String, Failure> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    let dest = Path::new(&name);
    crate::write_file(dest, bytes)?;
    Ok(dest
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned())
}
