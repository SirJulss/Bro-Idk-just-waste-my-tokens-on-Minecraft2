//! The Hi-Z pyramid of two-phase occlusion culling (contract §5.3; docs/STREAMING.md §6.6).
//!
//! A persistent `R32Float` texture outside the transient pool (like the history of temporal
//! anti-aliasing), recreated when the output size changes. Mip 0 is `⌈W/2⌉ × ⌈H/2⌉`; each
//! texel holds the minimum (the farthest depth, reversed Z) of the texels of the finer level
//! it covers: texel `i` of a level covers texels `2i` and `2i + 1` of the finer one, and the
//! last texel of a level also every finer texel beyond them (one or two at odd borders of the
//! depth buffer, three at odd borders of a finer mip). Every pixel `p` of the output is
//! therefore covered at level `k` by texel `min(p >> (k + 1), size_k − 1)` per axis. The `hiz`
//! pass builds the levels with one dispatch each, writing through a single-mip storage view.
//!
//! The per-item history of the culling phases lives in a storage buffer of one word per item
//! index (0 visible, 1 occluded), owned by the renderer's frame buffers.

use crate::texture::full_mip_level_count;

/// Format of the pyramid.
pub const HIZ_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// Threads per side of the workgroups of the pyramid's dispatches.
pub(crate) const HIZ_WORKGROUP: u32 = 8;

/// Size of mip 0 of the pyramid of an output of `size` pixels: `⌈W/2⌉ × ⌈H/2⌉`.
#[must_use]
pub fn hiz_base_size(size: (u32, u32)) -> (u32, u32) {
    (size.0.div_ceil(2).max(1), size.1.div_ceil(2).max(1))
}

/// The sizes of every level of the pyramid of an output of `size` pixels, mip 0 first; the
/// GPU's own mip sizes (`max(1, base >> level)`).
#[must_use]
pub fn hiz_level_sizes(size: (u32, u32)) -> Vec<(u32, u32)> {
    let base = hiz_base_size(size);
    let levels = full_mip_level_count(base.0, base.1);
    (0..levels)
        .map(|level| ((base.0 >> level).max(1), (base.1 >> level).max(1)))
        .collect()
}

/// The texels of a finer level (of `source` texels on the axis) that texel `index` of a
/// coarser level of `target` texels covers: `[first, end)`.
#[must_use]
pub fn hiz_cover(index: u32, target: u32, source: u32) -> (u32, u32) {
    let first = 2 * index;
    let end = if index + 1 == target {
        source
    } else {
        (first + 2).min(source)
    };
    (first, end)
}

/// The pyramid of a depth image of `width × height` texels (row-major, reversed Z) computed on
/// the CPU with the rule of the `hiz` pass: the reference of the tests.
#[must_use]
pub fn hiz_reference(width: u32, height: u32, depth: &[f32]) -> Vec<Vec<f32>> {
    assert_eq!(depth.len(), (width as usize) * (height as usize));
    let mut levels: Vec<Vec<f32>> = Vec::new();
    let mut source = (width, height, depth.to_vec());
    for (w, h) in hiz_level_sizes((width, height)) {
        let mut level = vec![0.0_f32; (w as usize) * (h as usize)];
        for y in 0..h {
            let (y0, y1) = hiz_cover(y, h, source.1);
            for x in 0..w {
                let (x0, x1) = hiz_cover(x, w, source.0);
                let mut least = 1.0_f32;
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let value = source.2[(sy * source.0 + sx) as usize];
                        if value < least {
                            least = value;
                        }
                    }
                }
                level[(y * w + x) as usize] = least;
            }
        }
        source = (w, h, level.clone());
        levels.push(level);
    }
    levels
}

/// The pyramid on the GPU for one output size.
#[derive(Debug)]
pub(crate) struct HiZ {
    /// The output size it was made for.
    pub(crate) size: (u32, u32),
    pub(crate) texture: wgpu::Texture,
    /// One view per level (storage for writes, sampled for the next level's reads).
    pub(crate) level_views: Vec<wgpu::TextureView>,
    /// The bind group of the late cull (group 1: the pyramid).
    pub(crate) cull_group: wgpu::BindGroup,
    /// Per level except 0: the bind group that reduces the level above into it.
    pub(crate) reduce_groups: Vec<wgpu::BindGroup>,
    /// The bind group that reduces the depth buffer into level 0, and the depth view it was
    /// made with (a new depth texture needs a new group).
    pub(crate) depth_group: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    /// Bytes of every level.
    pub(crate) bytes: u64,
}

/// The bind group layouts of the pyramid's passes.
#[derive(Debug)]
pub(crate) struct HiZLayouts {
    /// Group 0 of `hiz_depth`: depth texture (binding 0), level 0 (binding 2).
    pub(crate) depth: wgpu::BindGroupLayout,
    /// Group 0 of `hiz_reduce`: the finer level (binding 1), the level written (binding 2).
    pub(crate) reduce: wgpu::BindGroupLayout,
    /// Group 1 of the late cull: the pyramid (binding 0).
    pub(crate) cull: wgpu::BindGroupLayout,
}

impl HiZLayouts {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let storage = wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::WriteOnly,
                format: HIZ_FORMAT,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let texture =
            |binding: u32, sample_type: wgpu::TextureSampleType| wgpu::BindGroupLayoutEntry {
                binding,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
        let layout = |label: &str, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let unfilterable = wgpu::TextureSampleType::Float { filterable: false };
        Self {
            depth: layout(
                "voxel hiz depth",
                &[texture(0, wgpu::TextureSampleType::Depth), storage],
            ),
            reduce: layout("voxel hiz reduce", &[texture(1, unfilterable), storage]),
            cull: layout("voxel hiz cull", &[texture(0, unfilterable)]),
        }
    }
}

impl HiZ {
    /// The pyramid of an output of `size` pixels, its views and the bind groups that do not
    /// depend on the depth texture.
    pub(crate) fn new(device: &wgpu::Device, layouts: &HiZLayouts, size: (u32, u32)) -> Self {
        let levels = hiz_level_sizes(size);
        let base = levels[0];
        // At most 32 levels.
        let count = levels.len() as u32;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("voxel.hiz"),
            size: wgpu::Extent3d {
                width: base.0,
                height: base.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: HIZ_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let full_view = texture.create_view(&wgpu::TextureViewDescriptor {
            label: Some("voxel.hiz all levels"),
            ..Default::default()
        });
        let level_views: Vec<wgpu::TextureView> = (0..count)
            .map(|level| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("voxel.hiz level"),
                    base_mip_level: level,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        let cull_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("voxel hiz cull"),
            layout: &layouts.cull,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&full_view),
            }],
        });
        let reduce_groups = (1..level_views.len())
            .map(|level| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("voxel hiz reduce"),
                    layout: &layouts.reduce,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&level_views[level - 1]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&level_views[level]),
                        },
                    ],
                })
            })
            .collect();
        let bytes = levels
            .iter()
            .map(|&(w, h)| u64::from(w) * u64::from(h) * 4)
            .sum();
        Self {
            size,
            texture,
            level_views,
            cull_group,
            reduce_groups,
            depth_group: None,
            bytes,
        }
    }

    /// The bind group that reduces `depth` into level 0, made anew when the depth texture
    /// changed.
    pub(crate) fn depth_group(
        &mut self,
        device: &wgpu::Device,
        layouts: &HiZLayouts,
        depth: &wgpu::TextureView,
    ) -> &wgpu::BindGroup {
        let stale = self
            .depth_group
            .as_ref()
            .is_none_or(|(view, _)| view != depth);
        if stale {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("voxel hiz depth"),
                layout: &layouts.depth,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(depth),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&self.level_views[0]),
                    },
                ],
            });
            self.depth_group = Some((depth.clone(), group));
        }
        &self.depth_group.as_ref().expect("made above").1
    }

    /// Records the dispatches that build every level from `depth_group` (the depth buffer).
    pub(crate) fn encode(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        pipelines: [&wgpu::ComputePipeline; 2],
        depth_group: &wgpu::BindGroup,
    ) {
        let sizes = hiz_level_sizes(self.size);
        let groups = |side: u32| side.div_ceil(HIZ_WORKGROUP);
        pass.set_pipeline(pipelines[0]);
        pass.set_bind_group(0, depth_group, &[]);
        pass.dispatch_workgroups(groups(sizes[0].0), groups(sizes[0].1), 1);
        pass.set_pipeline(pipelines[1]);
        for (level, group) in self.reduce_groups.iter().enumerate() {
            let (w, h) = sizes[level + 1];
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(groups(w), groups(h), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shader_uses_the_workgroup_and_format_of_this_module() {
        let source = crate::shader::ShaderLibrary::builtin()
            .file("voxel/hiz.wgsl")
            .expect("the pyramid shader is in the library")
            .source;
        assert!(source.contains(&format!("const HIZ_GROUP: u32 = {HIZ_WORKGROUP}u;")));
        assert!(source.contains("texture_storage_2d<r32float, write>"));
        assert_eq!(HIZ_FORMAT, wgpu::TextureFormat::R32Float);
    }

    #[test]
    fn level_sizes_halve_down_to_one_texel() {
        assert_eq!(hiz_base_size((1920, 1080)), (960, 540));
        assert_eq!(hiz_base_size((1919, 1079)), (960, 540));
        assert_eq!(hiz_base_size((1, 1)), (1, 1));
        let sizes = hiz_level_sizes((1920, 1080));
        assert_eq!(sizes.len(), 10);
        assert_eq!(sizes[0], (960, 540));
        assert_eq!(sizes[6], (15, 8));
        assert_eq!(sizes[7], (7, 4));
        assert_eq!(*sizes.last().unwrap(), (1, 1));
    }

    #[test]
    fn every_texel_of_a_finer_level_is_covered_once() {
        for source in 1..200_u32 {
            for target in [source.div_ceil(2), (source / 2).max(1)] {
                let mut covered = vec![0; source as usize];
                for index in 0..target {
                    let (first, end) = hiz_cover(index, target, source);
                    for texel in first..end {
                        covered[texel as usize] += 1;
                    }
                }
                assert!(
                    covered.iter().all(|&count| count == 1),
                    "{source} -> {target}"
                );
            }
        }
    }

    #[test]
    fn every_pixel_lies_under_its_texel_on_every_level() {
        // 1919 x 1079: odd at every level.
        let (width, height) = (37_u32, 23_u32);
        let depth: Vec<f32> = (0..width * height)
            .map(|i| ((i * 7919) % 1000) as f32 / 1000.0)
            .collect();
        let levels = hiz_reference(width, height, &depth);
        let sizes = hiz_level_sizes((width, height));
        for (k, (level, &(w, h))) in levels.iter().zip(&sizes).enumerate() {
            for y in 0..height {
                for x in 0..width {
                    let tx = (x >> (k + 1)).min(w - 1);
                    let ty = (y >> (k + 1)).min(h - 1);
                    let texel = level[(ty * w + tx) as usize];
                    assert!(
                        texel <= depth[(y * width + x) as usize],
                        "level {k} ({x}, {y})"
                    );
                }
            }
        }
        // The last level is the minimum of everything.
        let least = depth
            .iter()
            .copied()
            .fold(1.0_f32, |a, b| if b < a { b } else { a });
        assert_eq!(levels.last().unwrap(), &vec![least]);
    }
}
