//! Each template has two index ranges in a shared atlas. Cut crowns use a
//! second, sparse atlas. The rim follows the closed surfaces in one draw.

use super::*;
use crate::shader::ShaderLibrary;
use crate::voxel::{VoxelError, clipmap::Clipmap, shadow::SHADOW_FRAME_BYTES};
use bytemuck::{Pod, Zeroable};
use std::mem::size_of_val;
use wgpu::util::DeviceExt;

const LIMIT: u64 = 24_000_000;
pub(crate) const TREE_PIPELINES: usize = 2;
/// Twenty 256-square R8 masks with a complete mip chain, four per brush.
pub const CROWN_PAINT_BYTES: u64 = 20 * (4 * 256 * 256 - 1) / 3;

/// A template atlas or the additional geometry of pruned crowns.
#[derive(Clone, Copy, Debug)]
pub struct TreeMesh<'a> {
    /// Position and normal, each with a fourth shading component.
    pub vertices: &'a [[f32; 8]],
    /// Triangles, local to this mesh.
    pub indices: &'a [u32],
    /// Simpler closed triangulation of the same vertices, for casters and
    /// fully distant cores. Empty when both sets are already in the atlas.
    pub coarse_indices: &'a [u32],
}

impl TreeMesh<'_> {
    /// No extra allocation when there are no edited trees in the cut.
    pub const EMPTY: Self = Self {
        vertices: &[],
        indices: &[],
        coarse_indices: &[],
    };
}

/// Contiguous copies of one template. Ranges index the chosen atlas.
/// The first instances are near, then distant, then off-screen casters.
#[derive(Clone, Debug)]
pub struct TreeDraw {
    /// Use the edited atlas instead of the persistent growth library.
    pub edited: bool,
    /// Full surface in the atlas.
    pub full: std::ops::Range<u32>,
    /// Contracted surface, also used for shadows.
    pub coarse: std::ops::Range<u32>,
    /// Counts for the three consecutive visibility groups.
    pub copies: [u32; 3],
}

/// All data for one replacement. Only cut trees need new geometry.
pub struct TreeBatch<'a> {
    /// Field lobes, rim cards, then one pose per copy in draw order.
    pub records: &'a [TreeInstance],
    /// Broadleaf lobes, spruce lobes and rim cards.
    pub counts: [u32; 3],
    /// One range per active shape.
    pub draws: &'a [TreeDraw],
    /// Closed envelopes rebuilt after cuts.
    pub edits: Option<TreeMesh<'a>>,
}

/// A light-volume lobe, a flush rim card, or a posed template.
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct TreeInstance {
    /// Integral root with tint and face tag. The other words carry either
    /// the exact posed field (centre, ramp, radii, regional tint), a card
    /// (position, extent, surface normal and parent) or a crown (offset,
    /// signed horizontal basis, centre and first field index).
    pub words: [[f32; 4]; 4],
}

impl TreeInstance {
    /// Encode a running L0 child ramp in a core's kind word. The upper
    /// nibble keeps this a finite normal float, with 13 clock bits for the
    /// 250 and 66 ms transitions. Stable cores and all cards stay unchanged.
    pub fn set_child_ramp(&mut self, start_ms: u32, duration_ms: u16, level: u8, down: bool) {
        let word = &mut self.words[1][3];
        debug_assert!(*word == 0. || *word == 1.);
        *word = f32::from_bits(
            0x9000_0000
                | ((start_ms & 8191) << 15)
                | (u32::from(duration_ms.min(255)) << 7)
                | (u32::from(level.min(16)) << 2)
                | (u32::from(down) << 1)
                | *word as u32,
        );
    }
}

const QUAD: TreeMesh<'static> = TreeMesh {
    vertices: &[
        [0.; 8],
        [1., 0., 0., 0., 0., 0., 0., 0.],
        [1., 1., 0., 0., 0., 0., 0., 0.],
        [0., 1., 0., 0., 0., 0., 0., 0.],
    ],
    indices: &[0, 1, 2, 0, 2, 3],
    coarse_indices: &[],
};

const CLOCK_BYTES: u64 = 16;
const _: () = assert!(size_of::<TreeInstance>() == 64 && LIMIT / 64 < 1 << 24);

/// Persistent geometry, wind clock and active instance bytes, excluding
/// the streaming allocation's headroom. Both obey the same storage ceiling.
pub fn tree_bytes([templates, edits]: [TreeMesh<'_>; 2], count: usize) -> u64 {
    let base = [templates, edits, QUAD]
        .iter()
        .fold(CLOCK_BYTES, |n, mesh| {
            n + (size_of_val(mesh.vertices)
                + size_of_val(mesh.indices)
                + size_of_val(mesh.coarse_indices)) as u64
        });
    base.saturating_add((count as u64).saturating_mul(size_of::<TreeInstance>() as u64))
}

#[derive(Debug)]
struct Mesh {
    vertex: wgpu::Buffer,
    index: wgpu::Buffer,
}

#[derive(Debug)]
struct Batch {
    list: wgpu::Buffer,
    group: wgpu::BindGroup,
    edits: Option<Mesh>,
    counts: [u32; 3],
    draws: Vec<TreeDraw>,
    object: u32,
}

#[derive(Debug)]
pub(crate) struct Trees {
    colour: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    cascades: wgpu::Buffer,
    meshes: [Mesh; 2],
    ink: wgpu::TextureView,
    filter: wgpu::Sampler,
    clock: wgpu::Buffer,
    time: f32,
    batch: Option<Batch>,
}

fn invalid(reason: &'static str) -> VoxelError {
    VoxelError::InvalidConfig { reason }
}

fn ranges(
    base: u64,
    list: &[TreeInstance],
    [broad, spruce]: [u32; 2],
) -> Result<[u32; 3], VoxelError> {
    if base + size_of_val(list) as u64 > LIMIT {
        return Err(invalid("tree data exceeds 24 MB"));
    }
    let Some(cores) = broad
        .checked_add(spruce)
        .filter(|&n| n <= list.len() as u32)
    else {
        return Err(invalid("tree core count exceeds instance count"));
    };
    for (i, tree) in list.iter().enumerate() {
        if tree.words[0][3].to_bits() >> 24 > 6 {
            return Err(invalid("invalid tree chart"));
        }
        let mut kind = tree.words[1][3];
        if kind.to_bits() >> 28 == 9 {
            kind = (kind.to_bits() & 1) as f32;
        }
        let valid = if i < broad as usize {
            kind == 0.
        } else if i < cores as usize {
            kind == 1.
        } else {
            let parent = tree.words[3][3];
            (2.0..=6.0).contains(&kind)
                && kind.fract() == 0.
                && (0.0..cores as f32).contains(&parent)
                && parent.fract() == 0.
        };
        if !valid {
            return Err(invalid(
                "expected broadleaf cores, spruce tiers, then leaves with valid core indices",
            ));
        }
    }
    Ok([broad, spruce, list.len() as u32 - cores])
}

#[cfg(test)]
// Keep leaf parent indices and caster ranges intact. If a batch is not
// sorted by detail, the full mesh still covers every nearby crown.
fn detail_prefix(list: &[TreeInstance], [broad, spruce]: [u32; 2]) -> [u32; 2] {
    let (a, rest) = list.split_at(broad as usize);
    [a, &rest[..spruce as usize]].map(|items| {
        items
            .iter()
            .rposition(|i| i.words[3][3] < 1.)
            .map_or(0, |i| i as u32 + 1)
    })
}

fn reserve(base: u64, bytes: u64) -> u64 {
    (bytes + bytes / 4)
        .next_multiple_of(256 * 1024)
        .min(LIMIT - base)
}

impl Trees {
    pub(crate) fn new(
        gpu: &GpuContext,
        opaque: &wgpu::RenderPipeline,
        cascades: &wgpu::Buffer,
        atlas: TreeMesh<'_>,
        paint: &[u8],
    ) -> Result<Self, RenderError> {
        if paint.len() as u64 != CROWN_PAINT_BYTES
            || tree_bytes([atlas, TreeMesh::EMPTY], 0) + CROWN_PAINT_BYTES > LIMIT
            || atlas.indices.is_empty()
            || !atlas.indices.len().is_multiple_of(3)
            || !atlas.coarse_indices.is_empty()
            || atlas
                .indices
                .iter()
                .any(|&i| i as usize >= atlas.vertices.len())
        {
            return Err(invalid("invalid tree meshes or geometry exceeds 24 MB").into());
        }
        let library = ShaderLibrary::builtin();
        let colour = library.create_e5_module(gpu, "voxel/trees.wgsl")?;
        let shadow = library.create_e5_module(gpu, "voxel/tree_shadow.wgsl")?;
        capture(gpu, "tree crowns", |device| {
            let vertex = wgpu::ShaderStages::VERTEX;
            let group = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("crowns, wind and cascades"),
                entries: &[
                    storage_entry(0, vertex, true),
                    uniform_entry::<[u32; 4]>(1, vertex),
                    uniform_entry::<[u32; SHADOW_FRAME_BYTES as usize / 4]>(2, vertex),
                    texture_entry(
                        3,
                        wgpu::TextureSampleType::Float { filterable: true },
                        wgpu::TextureViewDimension::D2Array,
                    ),
                    wgpu::BindGroupLayoutEntry {
                        binding: 4,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("tree crowns"),
                bind_group_layouts: &[
                    Some(&opaque.get_bind_group_layout(0)),
                    Some(&opaque.get_bind_group_layout(1)),
                    Some(&group),
                ],
                immediate_size: 0,
            });
            let pipeline = |module: &wgpu::ShaderModule,
                            vs: &str,
                            fs: &str,
                            targets: &[Option<wgpu::ColorTargetState>]| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(vs),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module,
                        entry_point: Some(vs),
                        compilation_options: Default::default(),
                        buffers: &[Some(wgpu::VertexBufferLayout {
                            array_stride: size_of::<[f32; 8]>() as u64,
                            step_mode: wgpu::VertexStepMode::Vertex,
                            attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
                        })],
                    },
                    primitive: wgpu::PrimitiveState {
                        unclipped_depth: targets.len() == 1
                            && device
                                .features()
                                .contains(wgpu::Features::DEPTH_CLIP_CONTROL),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::Greater),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module,
                        entry_point: Some(fs),
                        compilation_options: Default::default(),
                        targets,
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            };
            let buffer = |usage, contents: &[u8]| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tree mesh"),
                    contents,
                    usage,
                })
            };
            Self {
                colour: pipeline(
                    &colour,
                    "vs_tree",
                    "fs_tree",
                    &[
                        Some(ALBEDO_FORMAT.into()),
                        Some(NORMAL_FORMAT.into()),
                        Some(MATERIAL_FORMAT.into()),
                        Some(wgpu::TextureFormat::Rg16Float.into()),
                    ],
                ),
                shadow: pipeline(
                    &shadow,
                    "vs_tree_shadow",
                    "fs_tree_shadow",
                    &[Some(wgpu::TextureFormat::R8Unorm.into())],
                ),
                cascades: cascades.clone(),
                meshes: [atlas, QUAD].map(|mesh| Mesh {
                    vertex: buffer(
                        wgpu::BufferUsages::VERTEX,
                        bytemuck::cast_slice(mesh.vertices),
                    ),
                    index: buffer(
                        wgpu::BufferUsages::INDEX,
                        bytemuck::cast_slice(mesh.indices),
                    ),
                }),
                ink: device
                    .create_texture_with_data(
                        &gpu.queue,
                        &wgpu::TextureDescriptor {
                            label: Some("crown pigment"),
                            size: wgpu::Extent3d {
                                width: 256,
                                height: 256,
                                depth_or_array_layers: 20,
                            },
                            mip_level_count: 9,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::R8Unorm,
                            usage: wgpu::TextureUsages::TEXTURE_BINDING,
                            view_formats: &[],
                        },
                        wgpu::util::TextureDataOrder::LayerMajor,
                        paint,
                    )
                    .create_view(&Default::default()),
                filter: device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("crown pigment"),
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    mipmap_filter: wgpu::MipmapFilterMode::Linear,
                    ..Default::default()
                }),
                clock: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("tree wind"),
                    size: CLOCK_BYTES,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                batch: None,
                time: 0.,
            }
        })
    }

    fn base_bytes(&self) -> u64 {
        self.meshes
            .iter()
            .fold(self.clock.size() + CROWN_PAINT_BYTES, |n, mesh| {
                n + mesh.vertex.size() + mesh.index.size()
            })
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.base_bytes()
            + self.batch.as_ref().map_or(0, |batch| {
                batch.list.size()
                    + batch
                        .edits
                        .as_ref()
                        .map_or(0, |m| m.vertex.size() + m.index.size())
            })
    }

    pub(crate) fn counts(&self) -> [u32; 3] {
        self.batch.as_ref().map_or([0; 3], |b| b.counts)
    }

    pub(crate) fn drawable(&self) -> bool {
        self.batch.is_some()
    }

    pub(crate) fn tick(&mut self, gpu: &GpuContext, time: f32) {
        if let Some(b) = &self.batch {
            gpu.queue.write_buffer(
                &self.clock,
                0,
                bytemuck::bytes_of(&[b.object, 0, time.to_bits(), self.time.to_bits()]),
            );
        }
        self.time = time;
    }

    pub(crate) fn clear(
        &mut self,
        gpu: &GpuContext,
        clipmap: &mut Clipmap,
    ) -> Result<(), RenderError> {
        if self.batch.is_some() {
            clipmap.set_trees(gpu, None)?;
            self.batch = None;
        }
        Ok(())
    }

    pub(crate) fn update(
        &mut self,
        gpu: &GpuContext,
        clipmap: &mut Clipmap,
        object: u32,
        time: f32,
        data: TreeBatch<'_>,
    ) -> Result<(), RenderError> {
        let TreeBatch {
            records: list,
            counts,
            draws,
            edits,
        } = data;
        let [broad, spruce, rim] = counts;
        let prefix = u64::from(broad) + u64::from(spruce) + u64::from(rim);
        let base = self.base_bytes()
            + edits.map_or(0, |m| {
                (size_of_val(m.vertices) + size_of_val(m.indices)) as u64
            });
        if base + size_of_val(list) as u64 > LIMIT || prefix > list.len() as u64 {
            return Err(invalid("invalid crown batch or data exceeds 24 MB").into());
        }
        ranges(base, &list[..prefix as usize], [broad, spruce])?;
        let mut start = prefix;
        for draw in draws {
            let end = if draw.edited {
                edits.map_or(0, |m| m.indices.len() as u64)
            } else {
                self.meshes[0].index.size() / 4
            };
            for r in [&draw.full, &draw.coarse] {
                if r.is_empty() || u64::from(r.end) > end || !r.len().is_multiple_of(3) {
                    return Err(invalid("invalid crown index range").into());
                }
            }
            start += draw.copies.iter().map(|&n| u64::from(n)).sum::<u64>();
        }
        if start != list.len() as u64
            || list[prefix as usize..].iter().any(|r| {
                !(7. ..=11.).contains(&r.words[1][3])
                    || !(0. ..(broad + spruce) as f32).contains(&r.words[3][3])
            })
        {
            return Err(invalid("invalid crown pose range").into());
        }
        if list.is_empty() {
            return self.clear(gpu, clipmap);
        }
        let edits = if let Some(m) = edits {
            if m.indices.iter().any(|&i| i as usize >= m.vertices.len())
                || !m.coarse_indices.is_empty()
            {
                return Err(invalid("invalid edited envelope").into());
            }
            Some(capture(gpu, "edited crowns", |device| {
                let buffer = |usage, contents: &[u8]| {
                    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("cut crown"),
                        usage,
                        contents,
                    })
                };
                Mesh {
                    vertex: buffer(wgpu::BufferUsages::VERTEX, bytemuck::cast_slice(m.vertices)),
                    index: buffer(wgpu::BufferUsages::INDEX, bytemuck::cast_slice(m.indices)),
                }
            })?)
        } else {
            None
        };
        let bytes = bytemuck::cast_slice(list);
        let n = bytes.len() as u64;
        if let Some(b) = &mut self.batch
            && b.list.size() >= n
            && base + b.list.size() <= LIMIT
        {
            // Camera movement usually changes only the active prefix.
            // Reuse both bindings and perform one contiguous upload.
            clipmap.set_trees(gpu, Some((&b.list, counts[0] + counts[1], object)))?;
            gpu.queue.write_buffer(&b.list, 0, bytes);
            b.edits = edits;
            b.counts = counts;
            b.draws.clear();
            b.draws.extend_from_slice(draws);
            b.object = object;
            self.tick(gpu, time);
            return Ok(());
        }
        // The fixed study has one upload only. Keep its measured bytes exact.
        let size = if list[0].words[0][3].to_bits() >> 24 == 0 {
            n
        } else {
            reserve(base, n)
        };
        let batch = capture(gpu, "tree instances", |device| {
            let list = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("tree instances"),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let group = bind_group(
                device,
                "crowns, wind and cascades",
                &self.colour.get_bind_group_layout(2),
                &[
                    list.as_entire_binding(),
                    self.clock.as_entire_binding(),
                    self.cascades.as_entire_binding(),
                    wgpu::BindingResource::TextureView(&self.ink),
                    wgpu::BindingResource::Sampler(&self.filter),
                ],
            );
            Batch {
                list,
                group,
                edits,
                counts,
                draws: draws.to_vec(),
                object,
            }
        })?;
        clipmap.set_trees(gpu, Some((&batch.list, counts[0] + counts[1], object)))?;
        gpu.queue.write_buffer(&batch.list, 0, bytes);
        if self.batch.is_none() {
            self.time = time;
        }
        self.batch = Some(batch);
        self.tick(gpu, time);
        Ok(())
    }

    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cascade: Option<u32>) {
        let Some(batch) = &self.batch else { return };
        pass.set_pipeline(if cascade.is_some() {
            &self.shadow
        } else {
            &self.colour
        });
        pass.set_bind_group(2, &batch.group, &[]);
        // The upper byte selects the cascade in the direct draw. At the
        // memory limit the largest local index still fits in 19 bits.
        let [a, b, rim] = batch.counts;
        let mut first = (cascade.unwrap_or(0) << 24) + a + b + rim;
        let mut bound = None;
        for d in &batch.draws {
            let [near, far, hidden] = d.copies;
            if bound != Some(d.edited) {
                let mesh = if d.edited {
                    batch.edits.as_ref().expect("validated edit range")
                } else {
                    &self.meshes[0]
                };
                pass.set_vertex_buffer(0, mesh.vertex.slice(..));
                pass.set_index_buffer(mesh.index.slice(..), wgpu::IndexFormat::Uint32);
                bound = Some(d.edited);
            }
            let end = first + near + far + hidden;
            if cascade.is_some() {
                pass.draw_indexed(d.coarse.clone(), 0, first..end);
            } else {
                if near > 0 {
                    pass.draw_indexed(d.full.clone(), 0, first..first + near);
                }
                if far > 0 {
                    pass.draw_indexed(d.coarse.clone(), 0, first + near..first + near + far);
                }
            }
            first = end;
        }
        if cascade.is_none() && rim > 0 {
            let quad = &self.meshes[1];
            pass.set_vertex_buffer(0, quad.vertex.slice(..));
            pass.set_index_buffer(quad.index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..6, 0, a + b..a + b + rim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_the_original_instance_indices_across_detail_ranges() {
        let list = [0., 0.4, 1., 1., 0.9, 1.].map(|detail| {
            let mut item = TreeInstance::zeroed();
            item.words[3][3] = detail;
            item
        });
        assert_eq!(detail_prefix(&list, [4, 2]), [2, 1]);
        assert_eq!(detail_prefix(&list, [6, 0]), [5, 0]);
        assert_eq!(detail_prefix(&list[2..], [2, 0]), [0, 0]);
        let mut bad = [TreeInstance::zeroed()];
        for face in 0..=7 {
            bad[0].words[0][3] = f32::from_bits(face << 24);
            assert_eq!(ranges(0, &bad, [1, 0]).is_ok(), face <= 6);
        }
    }

    #[test]
    fn a_running_ramp_keeps_the_caster_kind_and_clock_across_wrap() {
        for kind in [0, 1] {
            let mut item = TreeInstance::zeroed();
            item.words[1][3] = kind as f32;
            item.set_child_ramp(u32::MAX - 19, 250, 13, true);
            let word = item.words[1][3];
            assert!(word.is_normal() && word < 0.);
            let bits = word.to_bits();
            assert_eq!(bits & 1, kind);
            assert_eq!((bits >> 1) & 1, 1);
            assert_eq!((bits >> 2) & 31, 13);
            assert_eq!((bits >> 7) & 255, 250);
            assert_eq!(30u32.wrapping_sub(bits >> 15) & 8191, 50);
            assert!(ranges(0, &[item], [1 - kind, kind]).is_ok());
        }
    }

    #[test]
    fn active_ring_grows_in_bounded_slabs() {
        let base = tree_bytes([QUAD; 2], 0);
        let cap = LIMIT - base;
        for n in [64, 4096, 32_000, 98_304, 9_000_000, cap - 64, cap] {
            let bytes = reserve(base, n);
            assert!(n <= bytes && bytes <= cap);
            assert_eq!(bytes % 4, 0);
        }
    }

    #[test]
    fn exact_allocation_and_caster_ranges() {
        let base = tree_bytes([QUAD; 2], 0);
        assert_eq!(base, 16 + 3 * (4 * 32 + 6 * 4));
        let list = [0., 1., 1., 2., 6.].map(|kind| {
            let mut item = TreeInstance::zeroed();
            item.words[1][3] = kind;
            item
        });
        assert_eq!(tree_bytes([QUAD; 2], list.len()), base + 5 * 64);
        assert_eq!(ranges(base, &list, [1, 2]).unwrap(), [1, 2, 2]);
        assert_eq!(ranges(base, &[], [0, 0]).unwrap(), [0; 3]);
        assert!(ranges(base, &list, [2, 1]).is_err());
        assert!(ranges(base, &list, [u32::MAX, 1]).is_err());
        assert!(ranges(LIMIT - 5 * 64, &list, [1, 2]).is_ok());
        assert!(ranges(LIMIT - 5 * 64 + 1, &list, [1, 2]).is_err());
        for parent in [-1., 0.5, 3., f32::NAN] {
            let mut detached = list;
            detached[4].words[3][3] = parent;
            assert!(ranges(base, &detached, [1, 2]).is_err());
        }
    }
}
