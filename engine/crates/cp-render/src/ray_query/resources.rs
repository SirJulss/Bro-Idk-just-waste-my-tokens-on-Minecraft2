//! Explicit resource counts. Native BLAS/TLAS internals and build scratch
//! belong to the driver and cannot be inferred from input stride.
use super::{Denoise, RayFrame, RayScene, RaySettings, RayUniform};

/// Known GPU resource bytes of one ray dispatch, before driver padding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RayBudget {
    /// Actual dimensions of both query targets in pixels.
    pub size: (u32, u32),
    /// Raw HDR pair and, when filtered, two ordered history pairs in bytes.
    pub targets: u64,
    /// Per-frame uniform, per-instance offsets and all face metadata in bytes.
    pub tables: u64,
    /// New BLAS vertex and index buffer bytes for this build only.
    pub build_inputs: u64,
    /// TLAS instances referenced by the frame.
    pub instances: u32,
    /// Indexed triangles across all resident BLAS inputs.
    pub triangles: u64,
}
impl RayBudget {
    /// Persistent history bytes that are additional to the graph's two raw targets.
    #[must_use]
    pub fn history_bytes(&self) -> u64 {
        let pixels = u64::from(self.size.0) * u64::from(self.size.1);
        self.targets.saturating_sub(pixels.saturating_mul(16))
    }

    #[cfg(any(test, feature = "ray-query"))]
    pub(super) fn for_graph(
        scene: &RayScene,
        frame: &RayFrame,
        settings: RaySettings,
        render_size: (u32, u32),
        graph_size: (u32, u32),
        limits: &wgpu::Limits,
    ) -> Result<Self, &'static str> {
        let mut budget = Self::for_frame(scene, frame, settings, render_size, limits)?;
        // The graph rounds only once after combining render scale and ray
        // resolution. A source extent r corresponds to x in (r-1,r].
        let scale = (f64::from(settings.resolution) * 10000.).round() as u64;
        let lower = |n: u32| (u64::from(n - 1) * scale / 10000) as u32 + 1;
        if !(lower(render_size.0)..=budget.size.0).contains(&graph_size.0)
            || !(lower(render_size.1)..=budget.size.1).contains(&graph_size.1)
        {
            return Err("ray target does not match the graph scale");
        }
        let bpp = budget.targets / (u64::from(budget.size.0) * u64::from(budget.size.1));
        budget.size = graph_size;
        budget.targets = u64::from(graph_size.0) * u64::from(graph_size.1) * bpp;
        Ok(budget)
    }

    /// Check explicit allocation sizes, indices and AS counts against the
    /// enabled device limits, before creating any native resources.
    ///
    /// # Errors
    /// Invalid settings or geometry, arithmetic overflow or unsupported limits.
    pub fn for_frame(
        scene: &RayScene,
        frame: &RayFrame,
        settings: RaySettings,
        render_size: (u32, u32),
        limits: &wgpu::Limits,
    ) -> Result<Self, &'static str> {
        settings.validate()?;
        let instances =
            u32::try_from(frame.instances.len()).map_err(|_| "too many ray instances")?;
        if instances.max(1) > limits.max_tlas_instance_count
            || instances > 1 << 24
            || limits.max_blas_geometry_count < 1
            || limits.max_acceleration_structures_per_shader_stage < 1
            || limits.max_buffers_and_acceleration_structures_per_shader_stage < 6
            || limits.max_storage_buffers_per_shader_stage < 3
            || limits.max_uniform_buffers_per_shader_stage < 3
            || limits.max_storage_textures_per_shader_stage < 2
            || limits.max_sampled_textures_per_shader_stage < 7
            || limits.max_compute_invocations_per_workgroup < 64
            || limits.max_compute_workgroup_size_x < 8
            || limits.max_compute_workgroup_size_y < 8
            || limits.max_bindings_per_bind_group < 12
        {
            return Err("unsupported ray query limits");
        }
        let scale = (f64::from(settings.resolution) * 10000.).round() as u64;
        let extent = |n: u32| {
            let size = (u64::from(n) * scale).div_ceil(10000) as u32;
            if n == 0
                || n > limits.max_texture_dimension_2d
                || size.div_ceil(8) > limits.max_compute_workgroups_per_dimension
            {
                return Err("invalid ray target extent");
            }
            Ok(size)
        };
        let size = (extent(render_size.0)?, extent(render_size.1)?);
        let bpp = if settings.denoise == Denoise::Off {
            16
        } else {
            48
        };
        let targets = u64::from(size.0)
            .checked_mul(u64::from(size.1))
            .and_then(|n| n.checked_mul(bpp))
            .ok_or("ray targets overflow")?;
        let mut count = 0u32;
        for (slot, instance) in frame.instances.iter().enumerate() {
            let input = scene.geometry(instance.chunk).ok_or("missing ray mesh")?;
            if instance.custom_data != slot as u32
                || frame.quad_offsets.get(slot) != Some(&count)
                || instance.transform.iter().any(|v| !v.is_finite())
            {
                return Err("invalid TLAS table");
            }
            // Uploaded BLASes keep the per-quad surfaces only.
            if 2 * input.surfaces.len() > limits.max_blas_primitive_count as usize {
                return Err("BLAS primitive limit exceeded");
            }
            count = count
                .checked_add(input.surfaces.len() as u32)
                .ok_or("ray surface table overflow")?;
        }
        let surface_bytes = 8 * u64::from(count.max(1));
        let offset_bytes = 4 * u64::from(instances.max(1));
        if surface_bytes.max(offset_bytes)
            > limits
                .max_storage_buffer_binding_size
                .min(limits.max_buffer_size)
        {
            return Err("ray tables exceed storage binding limit");
        }
        let mut build_inputs = 0_u64;
        for id in &frame.builds {
            let input = scene.geometry(*id).ok_or("missing build geometry")?;
            let vertices = size_of_val(input.vertices.as_slice()) as u64;
            let indices = size_of_val(input.indices.as_slice()) as u64;
            if vertices.max(indices) > limits.max_buffer_size {
                return Err("BLAS build buffer exceeds device limit");
            }
            build_inputs = build_inputs
                .checked_add(vertices + indices)
                .ok_or("BLAS input size overflow")?;
        }
        Ok(Self {
            size,
            targets,
            tables: surface_bytes + offset_bytes + size_of::<RayUniform>() as u64,
            build_inputs,
            instances,
            triangles: 2 * u64::from(count),
        })
    }
}
