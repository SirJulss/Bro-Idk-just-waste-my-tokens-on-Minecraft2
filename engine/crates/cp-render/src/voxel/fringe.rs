//! A sliding window of the exposed L0 surface for painted material transitions.
//!
//! The first four words hold the signed origin (relative to the lattice centre)
//! and the grid slot. 125 word offsets follow in x, z, y order. Zero means no
//! page. Each 32³ page packs two u16 material ids per word, low half first.
//! A missing, buried or authored surface has id 0xffff.

use std::collections::BTreeMap;

use cp_core::face::Face;
use cp_core::math::{DVec3, IVec3};
use cp_core::quad::PackedQuad;

use super::layout::UpMode;
use super::scene::ChunkId;
use super::state::SceneState;

const EDGE: i32 = 5;
const PAGES: usize = (EDGE * EDGE * EDGE) as usize;
const CELLS: usize = 32 * 32 * 32;
const HEADER: usize = 4 + PAGES;
const WORDS: usize = HEADER + PAGES * CELLS / 2;
const NO_GRID: u32 = u32::MAX - 1;

/// Keep only regular opaque L0 quads. These are keyed separately from draw
/// items so changing a fade or wall never clones the mesh.
#[derive(Debug)]
struct Source {
    chunk: ChunkId,
    serial: u64,
    up: UpMode,
    quads: Box<[PackedQuad]>,
}

#[derive(Default, Debug)]
pub(super) struct Sources(BTreeMap<(u32, [i32; 3]), Source>);

impl Sources {
    pub(super) fn publish(
        &mut self,
        grid: u32,
        origin: IVec3,
        chunk: ChunkId,
        serial: u64,
        up: UpMode,
        quads: &[PackedQuad],
    ) {
        let key = (grid, origin.to_array());
        if quads.is_empty() {
            self.0.remove(&key);
        } else {
            self.0.insert(
                key,
                Source {
                    chunk,
                    serial,
                    up,
                    quads: quads.into(),
                },
            );
        }
    }

    pub(super) fn remove(&mut self, grid: u32, origin: IVec3, chunk: ChunkId) {
        let key = (grid, origin.to_array());
        if self.0.get(&key).is_some_and(|s| s.chunk == chunk) {
            self.0.remove(&key);
        }
    }

    pub(super) fn set_up(&mut self, grid: u32, origin: IVec3, chunk: ChunkId, up: UpMode) {
        if let Some(s) = self
            .0
            .get_mut(&(grid, origin.to_array()))
            .filter(|s| s.chunk == chunk)
        {
            s.up = up;
        }
    }
}

fn raster(page: &mut [u16], quads: &[PackedQuad], up: UpMode, origin: IVec3) {
    page.fill(u16::MAX);
    for &quad in quads {
        let face = quad.face();
        if quad.is_authored()
            || !match up {
                UpMode::Legacy => face == Face::PosY,
                UpMode::Face(top) => face == top,
                UpMode::PerCell => true,
            }
        {
            continue;
        }
        for cell in quad.covered_cells() {
            if up == UpMode::PerCell {
                let voxel = origin + IVec3::from_array(cell.map(i32::from));
                if Face::from_dominant_axis(voxel.as_dvec3() + DVec3::splat(0.5)) != face {
                    continue;
                }
            }
            let [x, y, z] = cell.map(usize::from);
            page[x + 32 * z + 1024 * y] = quad.material().0;
        }
    }
}

#[derive(Debug)]
struct Cache {
    header: [u32; HEADER],
    // Keep the painted material path, but expose no neighbours in the isolation capture.
    empty_grid: bool,
    // The upload serial is unique across all grids of a scene.
    pages: [Option<(u64, UpMode, i32)>; PAGES],
    scratch: Vec<u16>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            header: [0; HEADER],
            empty_grid: false,
            pages: [None; PAGES],
            scratch: vec![0; CELLS],
        }
    }
}

impl Cache {
    fn update(
        &mut self,
        state: &SceneState,
        eye: DVec3,
        enabled: bool,
        mut write: impl FnMut(usize, &[u8]),
    ) {
        let mut next = [0; HEADER];
        next[3] = if enabled && self.empty_grid {
            NO_GRID
        } else {
            u32::MAX
        };
        if let Some(sources) = state
            .fringe
            .as_ref()
            .filter(|_| enabled && !self.empty_grid)
        {
            next[3] = NO_GRID;
            for (grid, object) in state.object_slots().iter().enumerate() {
                let Some(obj) = object else { continue };
                // A planet can move in the selected reference frame. Look up
                // the eye in its current grid even then.
                let local = obj.desc.pose.frame_to_grid(eye);
                let bounds = obj.desc.bounds.expand(96);
                if local.cmplt(bounds.min.as_dvec3()).any()
                    || local.cmpge(bounds.max.as_dvec3()).any()
                {
                    continue;
                }
                // One window belongs to one terrain body. Its nearest outer
                // edge is at least 64 m away, beyond the fringe fade.
                let base = (local.floor().as_ivec3() >> 5u32) - IVec3::splat(2);
                for index in 0..PAGES {
                    let i = index as i32;
                    let pos = base + IVec3::new(i % EDGE, i / (EDGE * EDGE), i / EDGE % EDGE);
                    let origin = pos * 32;
                    let Some(source) = sources.0.get(&(grid as u32, origin.to_array())) else {
                        continue;
                    };
                    // Modulo the absolute chunk, so sliding one chunk only
                    // needs to fill the newly visible slab.
                    let [x, y, z] = pos.to_array().map(|n| n.rem_euclid(EDGE) as usize);
                    let slot = x + 5 * z + 25 * y;
                    let offset = HEADER + slot * (CELLS / 2);
                    let centre = if source.up == UpMode::Legacy {
                        0
                    } else {
                        obj.lattice_centre
                    };
                    if next[3] == NO_GRID {
                        next[..3].copy_from_slice(
                            &(base * 32 - IVec3::splat(centre)).as_uvec3().to_array(),
                        );
                        next[3] = grid as u32;
                    }
                    next[4 + index] = offset as u32;
                    let stamp = Some((source.serial, source.up, centre));
                    if self.pages[slot] != stamp {
                        raster(
                            &mut self.scratch,
                            &source.quads,
                            source.up,
                            origin - IVec3::splat(centre),
                        );
                        write(offset, bytemuck::cast_slice(&self.scratch));
                        self.pages[slot] = stamp;
                    }
                }
                if next[3] != NO_GRID {
                    break;
                }
            }
        }
        if self.header != next {
            self.header = next;
            write(0, bytemuck::cast_slice(&self.header));
        }
    }
}

// Keep the exact original program for packs with the original five bindings.
// Even an unused branch can change the last bit of other paths on DX12.
// Select the layout once at creation. Both use the same material table and
// the same number of pipelines. The full program is validated by the library.
pub(super) fn stock_gbuffer()
-> Result<crate::shader::PreprocessedSource, crate::shader::ShaderError> {
    use crate::shader::{ShaderLibrary, preprocess};
    const PATH: &str = "voxel/gbuffer.wgsl";
    let library = ShaderLibrary::builtin();
    let mut optional = false;
    let original: String = include_str!("../shader/wgsl/voxel/gbuffer.wgsl")
        .split_inclusive('\n')
        .filter(|line| match line.trim() {
            "// Begin painted layout" => {
                optional = true;
                false
            }
            "// End painted layout" => {
                optional = false;
                false
            }
            _ => !optional,
        })
        .collect();
    preprocess(PATH, |path| {
        if path == PATH {
            Some(original.as_str())
        } else {
            library.file(path).map(|file| file.source)
        }
    })
}

/// Only the painted layout binds the volume.
#[derive(Debug)]
pub(super) struct Volume {
    pub(super) buffer: wgpu::Buffer,
    cache: Box<Cache>,
}

impl Volume {
    pub(super) fn set_empty_grid(&mut self, empty: bool) {
        self.cache.empty_grid = empty;
    }

    pub(super) fn new(device: &wgpu::Device) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain surface materials"),
            size: WORDS as u64 * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            cache: Box::default(),
        }
    }

    pub(super) fn update(
        &mut self,
        queue: &wgpu::Queue,
        state: &SceneState,
        eye: DVec3,
        enabled: bool,
    ) {
        self.cache.update(state, eye, enabled, |word, bytes| {
            queue.write_buffer(&self.buffer, word as u64 * 4, bytes);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::camera::GridPose;
    use super::super::layout::{POOL_UNIT_QUADS, storage_slot};
    use super::super::scene::{ChunkUpload, LayerCounts, ObjectDesc, SceneLimits};
    use super::*;
    use cp_core::ids::MaterialId;
    use cp_core::math::IAabb;

    #[test]
    fn stock_layout_has_no_volume_or_painted_shading() {
        let source = stock_gbuffer().unwrap();
        assert!(!source.text().contains("painted_color"));
        assert!(!source.text().contains("forest_colour"));
        assert!(!source.text().contains("painted_distance"));
        assert!(!source.text().contains("@group(0) @binding(5)"));
        crate::shader::validate(source, &crate::shader::ShaderTarget::baseline()).unwrap();
    }

    fn quad(face: Face, pos: [u8; 3], material: u16, authored: bool) -> PackedQuad {
        PackedQuad::new(pos, 2, 2, face, MaterialId(material), 0, authored).unwrap()
    }

    #[test]
    fn only_natural_tops_survive_on_all_six_faces() {
        let mut page = vec![0; CELLS];
        for face in Face::ALL {
            let quads = [quad(face, [0; 3], 8, false), quad(face, [2; 3], 10, true)];
            let origin = face.normal() * 128;
            for up in [UpMode::Face(face), UpMode::PerCell] {
                raster(&mut page, &quads, up, origin);
                assert_eq!(page.iter().filter(|&&m| m != u16::MAX).count(), 4);
                for [x, y, z] in quads[0].covered_cells() {
                    assert_eq!(page[x as usize + 32 * z as usize + 1024 * y as usize], 8);
                }
                raster(&mut page, &quads, up, -origin);
                if up == UpMode::PerCell {
                    assert!(page.iter().all(|&m| m == u16::MAX));
                }
            }
        }
    }

    #[test]
    fn a_merged_top_crossing_a_cube_edge_respects_the_axis_tie() {
        let mut page = vec![0; CELLS];
        let quad = quad(Face::PosY, [0; 3], 12, false);
        raster(&mut page, &[quad], UpMode::PerCell, IVec3::new(6, 7, 0));
        // x=6 belongs to +Y, x=7 ties with y=7 and belongs to +X.
        assert_eq!(&page[..2], &[12, u16::MAX]);
        assert_eq!(&page[32..34], &[12, u16::MAX]);
    }

    #[test]
    fn resident_pages_follow_edits_and_slide_without_rewriting_shared_chunks() {
        let mut state = SceneState::new(SceneLimits {
            pool_quads: 64 * u64::from(POOL_UNIT_QUADS),
            max_draw_items: 16,
            max_objects: 2,
        });
        state.fringe = Some(Default::default());
        let object = state
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::splat(-4096), IVec3::splat(4096)),
                pose: GridPose::IDENTITY,
            })
            .unwrap();
        state.set_object_lattice_centre(object, 96).unwrap();
        let mut layers = [LayerCounts::EMPTY; 3];
        layers[0].regular[storage_slot(Face::PosY)] = 1;
        let initial = [quad(Face::PosY, [0; 3], 9, false)];
        let upload = ChunkUpload {
            quads: &initial,
            layers,
            origin: IVec3::ZERO,
            level: 0,
            object,
        };
        let id = state.insert_chunk(&upload).unwrap();
        state.set_up_mode(id, UpMode::Face(Face::PosY)).unwrap();
        let mut cache = Cache::default();
        let mut memory = vec![0u32; WORDS];
        let mut update = |state: &SceneState, x: f64, enabled: bool| {
            let mut writes = 0;
            cache.update(state, DVec3::new(x, 0., 0.), enabled, |word, bytes| {
                let dst = bytemuck::cast_slice_mut::<u32, u8>(&mut memory[word..]);
                dst[..bytes.len()].copy_from_slice(bytes);
                writes += 1;
            });
            let offset = memory[4 + (if x < 0. { 3 } else { 2 }) + 5 * 2 + 25 * 2] as usize;
            let material = if offset == 0 {
                u16::MAX
            } else {
                memory[offset] as u16
            };
            (writes, memory[3], memory[0] as i32, material)
        };
        assert_eq!(update(&state, 0., true).1, NO_GRID);
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(update(&state, 0., true), (2, object.0, -160, 9));
        assert_eq!(update(&state, 4., true).0, 0);
        assert_eq!(update(&state, -1., true), (1, object.0, -192, 9));
        let replacement = [quad(Face::PosY, [0; 3], 7, false)];
        state
            .replace_chunk(
                id,
                &ChunkUpload {
                    quads: &replacement,
                    ..upload
                },
            )
            .unwrap();
        assert_eq!(update(&state, -1., true).3, 9);
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(update(&state, -1., true), (1, object.0, -192, 7));
        let mut isolated = Cache {
            empty_grid: true,
            ..Cache::default()
        };
        isolated.update(&state, DVec3::ZERO, true, |_, _| {});
        assert_eq!(isolated.header[3], NO_GRID);
        assert!(isolated.header[4..].iter().all(|&page| page == 0));
        assert_eq!(update(&state, -1., false).1, u32::MAX);
        assert_eq!(update(&state, -1., true).3, 7);
        state.set_up_mode(id, UpMode::Face(Face::NegY)).unwrap();
        assert_eq!(update(&state, -1., true).3, u16::MAX);
        state.set_up_mode(id, UpMode::Face(Face::PosY)).unwrap();
        assert_eq!(update(&state, -1., true).3, 7);
        // Removing the final opaque surface can produce an empty upload,
        // which completes immediately without a quad-pool write.
        state
            .replace_chunk(
                id,
                &ChunkUpload {
                    quads: &[],
                    layers: [LayerCounts::EMPTY; 3],
                    ..upload
                },
            )
            .unwrap();
        assert_eq!(update(&state, -1., true).1, NO_GRID);
        state.replace_chunk(id, &upload).unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(update(&state, -1., true).3, 9);
        state.remove_chunk(id).unwrap();
        state
            .insert_chunk(&ChunkUpload { level: 1, ..upload })
            .unwrap();
        let cutout = [LayerCounts::EMPTY, layers[0], LayerCounts::EMPTY];
        state
            .insert_chunk(&ChunkUpload {
                layers: cutout,
                ..upload
            })
            .unwrap();
        state.take_uploads(u64::MAX, &mut Vec::new());
        assert_eq!(update(&state, -1., true).1, NO_GRID);
    }
}
