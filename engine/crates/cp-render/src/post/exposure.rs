//! Asynchronous enclosure histogram of the resolved, pre-exposed HDR image.

use crate::{
    RenderError,
    frame_graph::{Frame, FrameGraphError, PassId},
    gpu::GpuContext,
    scope::capture,
    shader::ShaderLibrary,
};
use bytemuck::{Pod, Zeroable};
use cp_core::det;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const MAX_WEIGHT: u64 = 16;
#[cfg(test)]
const HISTOGRAM_BYTES: u64 = size_of::<Histogram>() as u64;
const RESULT_BYTES: u64 = size_of::<EnclosureResult>() as u64;
const SLOTS: usize = 4;
const WAITING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

/// The actual source frame's enclosure correction, before the two-frame delay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureInput {
    /// Sky visibility at and above which no reduction is needed.
    pub open_above: f32,
    /// P / P_live for this frame, in (0,1].
    pub base_to_live: f32,
    /// Changed by the viewer on a cut or a change of exposure settings.
    pub epoch: u64,
}

/// Mean of the middle 80 % of the centre-weighted samples, in units of P.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExposureReading {
    /// Mean of the eight clipmap cells surrounding the source frame's eye.
    pub visibility: f32,
    pub middle_mean: f32,
    pub epoch: u64,
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Params {
    base_to_live: f32,
    quantization: u32,
    open_above: f32,
    pad: u32,
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct Histogram {
    count: [u32; 64],
    sum: [u32; 64],
}

#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C)]
struct EnclosureResult {
    histogram: Histogram,
    visibility: f32,
}

impl Default for Histogram {
    fn default() -> Self {
        Self::zeroed()
    }
}

// All samples could fall in the same bin. Even in that worst case use no
// wider atomics than u32 and bound quantization before recording the frame.
fn quantization(width: u32, height: u32) -> Option<u32> {
    let count = u64::from(width.div_ceil(4)) * u64::from(height.div_ceil(4));
    let full = count.checked_mul(MAX_WEIGHT)?;
    let q = u64::from(u32::MAX).checked_div(full)?.min(65535);
    (q > 0).then_some(q as u32)
}

fn upper(bin: usize) -> f64 {
    det::exp2(0.5 * (bin + 1) as f64 - 16.)
}

impl Histogram {
    #[cfg(test)]
    fn add(&mut self, l: f64, weight: u32, q: u32) {
        let bin = det::clamp(2. * det::log2(det::max(l, 1. / 65536.)) + 32., 0., 63.) as usize;
        self.count[bin] += weight;
        let fraction = det::clamp(l / upper(bin), 0., 1.);
        self.sum[bin] += weight * (fraction * f64::from(q) + 0.5) as u32;
    }

    fn middle_mean(&self, q: u32) -> Option<f32> {
        let total: u64 = self.count.iter().map(|&v| u64::from(v)).sum();
        if total == 0 || q == 0 {
            return None;
        }
        // Integer tenths keep partial bins at each 10 % boundary, including
        // images with fewer than ten effective samples.
        let mut start = 0;
        let mut weighted = 0.;
        for (i, &count) in self.count.iter().enumerate() {
            if count == 0 {
                continue;
            }
            let end = start + 10 * u64::from(count);
            let kept = end.min(9 * total).saturating_sub(start.max(total));
            if kept > 0 {
                let fraction = f64::from(self.sum[i]) / (f64::from(count) * f64::from(q));
                weighted += kept as f64 * upper(i) * fraction;
            }
            start = end;
            if start >= 9 * total {
                break;
            }
        }
        Some((weighted / (8 * total) as f64) as f32)
    }
}

fn eligible(source: u64, current: u64, newest: Option<u64>) -> bool {
    current.saturating_sub(source) >= 2 && newest.is_none_or(|n| source > n)
}

#[derive(Debug)]
struct Pending {
    serial: u64,
    epoch: u64,
    quantization: u32,
    state: Arc<AtomicU8>,
}

#[derive(Debug)]
struct Slot {
    buffer: wgpu::Buffer,
    pending: Option<Pending>,
}

// If the command buffer is dropped before submission, the mapping callback
// is discarded too. Do not lose that ring slot permanently.
struct Completion(Arc<AtomicU8>);

impl Completion {
    fn finish(&self, ok: bool) {
        self.0
            .store(if ok { READY } else { FAILED }, Ordering::Release);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(WAITING, FAILED, Ordering::Release, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct Binding {
    hdr: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// GPU reduction and async readback, independent of timestamp-query support.
#[derive(Debug)]
pub struct ExposurePass {
    pipeline: wgpu::ComputePipeline,
    histogram: wgpu::Buffer,
    params: wgpu::Buffer,
    slots: [Slot; SLOTS],
    bindings: Vec<Binding>,
    clipmap: Option<(wgpu::Buffer, wgpu::TextureView)>,
    disabled: Option<ExposureReading>,
    serial: u64,
    newest: Option<u64>,
}

impl ExposurePass {
    /// Storage plus uniform bytes. Staging is reported separately.
    pub const DEVICE_BYTES: u64 = RESULT_BYTES + size_of::<Params>() as u64;
    /// Four independent map-read slots.
    pub const STAGING_BYTES: u64 = SLOTS as u64 * RESULT_BYTES;

    /// Create once. The serial follows recorded frames across graph changes.
    ///
    /// # Errors
    /// Invalid shader, buffer allocation failure or lost device.
    pub fn new(gpu: &GpuContext) -> Result<Self, RenderError> {
        let shader = ShaderLibrary::builtin().create_e5_module(gpu, "post/exposure.wgsl")?;
        capture(gpu, "E5 enclosure histogram", |device| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("E5 enclosure meter"),
                layout: None,
                module: &shader,
                entry_point: Some("cs_exposure"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            let buffer = |name, size, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(name),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            use wgpu::BufferUsages as Usage;
            let params = buffer(
                "E5 enclosure params",
                size_of::<Params>() as u64,
                Usage::UNIFORM | Usage::COPY_DST,
            );
            let histogram = buffer(
                "E5 enclosure histogram",
                RESULT_BYTES,
                Usage::STORAGE | Usage::COPY_DST | Usage::COPY_SRC,
            );
            let slots = std::array::from_fn(|_| Slot {
                buffer: buffer(
                    "E5 enclosure readback",
                    RESULT_BYTES,
                    Usage::COPY_DST | Usage::MAP_READ,
                ),
                pending: None,
            });
            Self {
                pipeline,
                histogram,
                params,
                slots,
                bindings: Vec::with_capacity(3),
                clipmap: None,
                disabled: None,
                serial: 0,
                newest: None,
            }
        })
    }

    /// Release cached pool views when the graph changes. Completed and pending
    /// histogram readbacks retain their original source epoch and exposure.
    pub fn invalidate(&mut self) {
        self.bindings.clear();
        self.clipmap = None;
    }
    /// Bind the latest finest-level visibility, or None to keep the open-sky
    /// exposure. Cached groups retain resources only until a clipmap change.
    pub fn set_clipmap(&mut self, clipmap: Option<(&wgpu::Buffer, &wgpu::TextureView)>) {
        if self.clipmap.as_ref().map(|(buffer, view)| (buffer, view)) != clipmap {
            self.bindings.clear();
            self.clipmap = clipmap.map(|(buffer, view)| (buffer.clone(), view.clone()));
        }
    }

    fn binding(&mut self, gpu: &GpuContext, hdr: &wgpu::TextureView) -> Result<usize, RenderError> {
        if let Some(i) = self.bindings.iter().position(|b| &b.hdr == hdr) {
            return Ok(i);
        }
        let Some((clipmap, volume)) = &self.clipmap else {
            return Err(FrameGraphError::InvalidSettings {
                reason: "missing clipmap for enclosure meter",
            }
            .into());
        };
        let group = capture(gpu, "E5 enclosure inputs", |device| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("E5 enclosure inputs"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(hdr),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.histogram.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: clipmap.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(volume),
                    },
                ],
            })
        })?;
        if self.bindings.len() == 3 {
            self.bindings.clear();
        }
        let i = self.bindings.len();
        self.bindings.push(Binding {
            hdr: hdr.clone(),
            group,
        });
        Ok(i)
    }

    /// Encode between the resolved HDR image and bloom. No input or a busy
    /// readback ring records an empty pass, never a wait.
    ///
    /// # Errors
    /// An invalid graph, gain, source texture or lost device.
    pub fn record(
        &mut self,
        gpu: &GpuContext,
        frame: &mut Frame<'_>,
        pass: PassId,
        hdr: &wgpu::TextureView,
        input: Option<ExposureInput>,
    ) -> Result<(), RenderError> {
        let serial = self.serial;
        self.serial = self.serial.wrapping_add(1);
        if self.clipmap.is_none() {
            // A disabled or missing map immediately restores the base meter.
            // Results still in flight no longer belong to an active map.
            self.newest = Some(serial);
            self.disabled = input.map(|source| ExposureReading {
                epoch: source.epoch,
                visibility: 1.,
                middle_mean: 0.,
            });
            drop(frame.begin_compute_pass(pass)?);
            return Ok(());
        }
        let free = self.slots.iter().position(|s| s.pending.is_none());
        let (Some(input), Some(index)) = (input, free) else {
            drop(frame.begin_compute_pass(pass)?);
            return Ok(());
        };
        let size = hdr.texture().size();
        let quantization =
            quantization(size.width, size.height).ok_or(FrameGraphError::InvalidSettings {
                reason: "HDR dimensions exceed histogram capacity",
            })?;
        if !(input.base_to_live > 0. && input.base_to_live <= 1.) {
            return Err(FrameGraphError::InvalidSettings {
                reason: "invalid source exposure ratio",
            }
            .into());
        }
        let params = Params {
            base_to_live: input.base_to_live,
            quantization,
            open_above: input.open_above,
            pad: 0,
        };
        let binding = self.binding(gpu, hdr)?;
        gpu.queue
            .write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        frame.encoder().clear_buffer(&self.histogram, 0, None);
        {
            let mut compute = frame.begin_compute_pass(pass)?;
            compute.set_pipeline(&self.pipeline);
            compute.set_bind_group(0, &self.bindings[binding].group, &[]);
            compute.dispatch_workgroups(size.width.div_ceil(32), size.height.div_ceil(32), 1);
        }
        let slot = &mut self.slots[index];
        let state = Arc::new(AtomicU8::new(WAITING));
        let done = Completion(state.clone());
        frame
            .encoder()
            .copy_buffer_to_buffer(&self.histogram, 0, &slot.buffer, 0, RESULT_BYTES);
        frame.encoder().map_buffer_on_submit(
            &slot.buffer,
            wgpu::MapMode::Read,
            ..,
            move |result| done.finish(result.is_ok()),
        );
        slot.pending = Some(Pending {
            serial,
            epoch: input.epoch,
            quantization,
            state,
        });
        Ok(())
    }

    /// Collect the newest completed sample once, at least two recorded frames
    /// after its source. Call before each frame, also outside the enclosure.
    /// No polling, mapping wait, device lock or fallback read of live GPU data.
    pub fn reading(&mut self) -> Option<ExposureReading> {
        let mut result = self.disabled.take();
        for slot in &mut self.slots {
            let Some(pending) = &slot.pending else {
                continue;
            };
            let state = pending.state.load(Ordering::Acquire);
            if state == WAITING || self.serial.saturating_sub(pending.serial) < 2 {
                continue;
            }
            if state == READY {
                if eligible(pending.serial, self.serial, self.newest)
                    && let Ok(mapped) = slot.buffer.get_mapped_range(..)
                    && let Ok(data) = bytemuck::try_pod_read_unaligned::<EnclosureResult>(&mapped)
                    && (0. ..=1.).contains(&data.visibility)
                {
                    self.newest = Some(pending.serial);
                    result = Some(ExposureReading {
                        epoch: pending.epoch,
                        middle_mean: data
                            .histogram
                            .middle_mean(pending.quantization)
                            .unwrap_or_default(),
                        visibility: data.visibility,
                    });
                }
                slot.buffer.unmap();
            }
            slot.pending = None;
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eye_visibility_and_histogram_share_one_nonblocking_result() {
        let shader = crate::shader::ShaderLibrary::builtin()
            .validate(
                "post/exposure.wgsl",
                &crate::shader::ShaderTarget::baseline(),
            )
            .unwrap();
        let layout = shader
            .module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("EnclosureResult"))
            .unwrap()
            .1;
        let wgpu::naga::TypeInner::Struct { members, span } = &layout.inner else {
            panic!("expected result")
        };
        assert_eq!(*span as u64, RESULT_BYTES);
        assert_eq!(members[1].offset as u64, HISTOGRAM_BYTES);
        let mut bindings = shader
            .module
            .global_variables
            .iter()
            .filter_map(|(_, var)| var.binding.as_ref().map(|b| b.binding))
            .collect::<Vec<_>>();
        bindings.sort_unstable();
        assert_eq!(bindings, [0, 1, 2, 3, 4]);
    }

    #[test]
    fn baseline_shader_and_histogram_storage_agree() {
        use crate::shader::{ShaderLibrary, ShaderTarget};
        let shader = ShaderLibrary::builtin()
            .validate("post/exposure.wgsl", &ShaderTarget::baseline())
            .unwrap();
        assert!(
            shader
                .module
                .entry_points
                .iter()
                .any(|e| e.name == "cs_exposure" && e.workgroup_size == [8, 8, 1])
        );
        let layout = shader
            .module
            .types
            .iter()
            .find(|(_, ty)| ty.name.as_deref() == Some("EnclosureHistogram"))
            .unwrap()
            .1;
        let wgpu::naga::TypeInner::Struct { span, .. } = &layout.inner else {
            panic!("expected histogram")
        };
        assert_eq!(*span as u64, HISTOGRAM_BYTES);
        assert_eq!(HISTOGRAM_BYTES, 2 * 64 * 4);
    }

    #[test]
    fn middle_eighty_percent_ignore_a_bright_opening_and_black_edges() {
        let mut h = Histogram::default();
        assert_eq!(h.middle_mean(4096), None);
        h.add(0., 10, 4096);
        assert_eq!(h.middle_mean(4096), Some(0.));
        h.add(0.012, 80, 4096);
        h.add(100., 10, 4096);
        assert!((h.middle_mean(4096).unwrap() - 0.012).abs() < 0.00001);
    }

    #[test]
    fn trimming_splits_partial_bins_and_uses_arithmetic_rather_than_log_means() {
        let mut h = Histogram::default();
        h.add(0.0625, 3, 1024);
        h.add(0.125, 7, 1024);
        let expected = (0.0625 * 2. + 0.125 * 6.) / 8.;
        assert!((h.middle_mean(1024).unwrap() - expected).abs() < 1e-4);
    }

    #[test]
    fn centre_weights_and_highlights_cannot_overflow_a_bin() {
        for (w, h) in [
            (1, 1),
            (1920, 1080),
            (3840, 2160),
            (7680, 4320),
            (16384, 16384),
        ] {
            let q = quantization(w, h).unwrap();
            let samples = u64::from(w.div_ceil(4)) * u64::from(h.div_ceil(4));
            assert!(q > 0 && samples * MAX_WEIGHT * u64::from(q) <= u64::from(u32::MAX));
        }
    }

    #[test]
    fn a_readback_must_be_two_frames_old_and_newer_than_previous_results() {
        assert!(!eligible(19, 20, None));
        assert!(eligible(19, 21, None));
        assert!(eligible(19, 23, Some(18)));
        assert!(!eligible(19, 23, Some(20)));
    }
}
