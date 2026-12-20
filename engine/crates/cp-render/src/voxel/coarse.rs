//! Where the G-buffer draws the corners of coarse meshes: the CPU side of `voxel/coarse.wgsl`.
//!
//! Two rules of `gbuffer.wgsl` move corners off the chunk lattice: coarse water goes down to the
//! sea level of the render frame's body (`water_drop`, UNIVERSUM.md U17), and the far levels draw
//! the planes above a body's negative faces further in (`far_mirror`, L29). The ray-query
//! geometry is built on the CPU and must stand where the rays start.

use cp_core::face::Face;
use cp_core::math::{IVec3, Vec3};
use cp_core::quad::PackedQuad;

use super::layout::far_mirror;
#[cfg(any(test, feature = "ray-query"))]
use super::layout::far_mirrored;
use super::{GpuObject, UpMode};

#[cfg(any(test, feature = "ray-query"))]
/// Object flags that move corners: a moving body (bit 4) and the far mirror (bits 20–31).
const FLAGS: u32 = 0xfff0_0010;

/// The inputs of the two rules for one chunk mesh. The default moves nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoarseCorners {
    centre: i32,
    flags: u32,
    up: UpMode,
    /// The last quads of the mesh, those of the fluid layer.
    fluid: usize,
    sea: f32,
}

impl CoarseCorners {
    #[cfg(any(test, feature = "ray-query"))]
    /// The rules for a chunk of `level` whose last `fluid` quads are water, on an object with
    /// the lattice centre `centre` and the object flags `flags`. The sea comes with
    /// [`Self::with_sea`].
    pub(crate) fn new(level: u8, centre: i32, flags: u32, up: UpMode, fluid: usize) -> Self {
        let water = fluid > 0 && level > 0 && up != UpMode::Legacy;
        if !water && !far_mirrored(level, flags) {
            return Self::default();
        }
        Self {
            centre,
            flags: flags & FLAGS,
            up,
            fluid: if water { fluid } else { 0 },
            sea: 0.0,
        }
    }

    #[cfg(any(test, feature = "ray-query"))]
    /// With the sea level (m from the body's centre, 0 for none) of the render frame's body. A
    /// mesh without water keeps its value, so that its acceleration structure stays valid when
    /// the frame changes.
    pub(crate) fn with_sea(mut self, sea: f32) -> Self {
        if self.fluid > 0 && self.flags & 16 == 0 {
            self.sea = sea;
        }
        self
    }

    /// The chunk-local corner positions (m) of quad `index` of `count` in a chunk at `origin`,
    /// in the order of [`PackedQuad::vertices`].
    pub(crate) fn vertices(
        self,
        quad: PackedQuad,
        (index, count): (usize, usize),
        origin: IVec3,
        level: u8,
    ) -> [Vec3; 4] {
        let size = 1_i32 << level;
        let fluid = index >= count - self.fluid.min(count);
        let cell = origin + IVec3::from_array(quad.cell().map(i32::from)) * size;
        quad.vertices().map(|lattice| {
            let local = lattice * size;
            let mirrored = self.mirror(origin + local, level);
            let drop = if fluid {
                self.sea_move(cell, origin + local + mirrored, size)
            } else {
                Vec3::ZERO
            };
            (local + mirrored).as_vec3() + drop
        })
    }

    /// How far (m) the grid point `point` is drawn further in (WGSL `far_mirror`).
    pub(crate) fn mirror(self, point: IVec3, level: u8) -> IVec3 {
        let object = GpuObject {
            flags: self.flags,
            reserved: self.centre as u32,
            ..GpuObject::default()
        };
        far_mirror(point, level, &object)
    }

    /// WGSL `sea_move` of the mirrored grid point `point` of a quad on the cell at `cell`.
    fn sea_move(self, cell: IVec3, point: IVec3, size: i32) -> Vec3 {
        let face = match self.up {
            UpMode::Legacy => return Vec3::ZERO,
            UpMode::Face(face) => face,
            UpMode::PerCell => Face::from_dominant_axis(
                (2 * (cell - IVec3::splat(self.centre)) + IVec3::splat(size)).as_dvec3(),
            ),
        };
        if self.sea <= 0.0 || size <= 1 {
            return Vec3::ZERO;
        }
        let edge = size as f32;
        let altitude = (point - IVec3::splat(self.centre)).as_vec3().abs() - Vec3::splat(self.sea);
        let axis = face.axis();
        let others = [altitude[(axis + 1) % 3], altitude[(axis + 2) % 3]];
        let above = altitude[axis];
        let reach = above <= 0.5 * edge || (size >= 16 && above < edge);
        if others.iter().any(|&a| a > -edge) || above <= 0.0 || !reach {
            return Vec3::ZERO;
        }
        face.normal().as_vec3() * -above
    }
}

#[cfg(test)]
mod tests {
    use bytemuck::Zeroable;
    use cp_core::ids::MaterialId;
    use wgpu::util::DeviceExt;

    use super::*;
    use crate::gpu::{GpuContext, GpuError, GpuOptions, testing};
    use crate::shader::ShaderLibrary;
    use crate::voxel::{GpuDrawItem, MeshLayer, WallMask};

    /// Heimat's sea level (m from the centre) and lattice centre, as in `sea_tests.rs`.
    const SEA: f32 = 20_480.0;
    const CENTRE: i32 = 1365;
    /// Heimat's far mirror: the plane -19,200 m and the levels up to 9.
    const MIRROR: u32 = (75 << 20) | (9 << 28);

    fn water(level: u8, flags: u32, up: UpMode) -> CoarseCorners {
        CoarseCorners::new(level, CENTRE, flags, up, 1).with_sea(SEA)
    }

    /// The altitude (m above the sea level) of the water top on lattice plane `plane`, whose
    /// cell lies at `column` on x and y.
    fn altitude(corners: CoarseCorners, level: u8, face: Face, plane: i32, column: i32) -> f32 {
        let size = 1_i32 << level;
        let below = if face.is_negative() { 0 } else { size };
        let min = IVec3::new(column, 0, plane - below);
        let origin = min.map(|c| c.div_euclid(32 * size) * 32 * size);
        let cell = ((min - origin) / size).to_array().map(|c| c as u8);
        let quad = PackedQuad::new(cell, 1, 1, face, MaterialId(0), 0, false).unwrap();
        let corners = corners.vertices(quad, (0, 1), origin, level);
        let z = corners[0].z;
        assert!(corners.iter().all(|c| c.z == z));
        ((origin.z - CENTRE) as f32 + z).abs() - SEA
    }

    /// The same cases and altitudes that `sea_tests.rs` reads from the G-buffer's depth.
    #[test]
    fn coarse_corners_stand_where_the_g_buffer_draws_the_sea() {
        let up = UpMode::Face(Face::PosZ);
        let top = |level, plane| altitude(water(level, 0, up), level, Face::PosZ, plane, 0);
        for (level, plane) in [
            (4, 21_856),
            (5, 21_856),
            (6, 21_888),
            (7, 21_888),
            (8, 22_016),
        ] {
            assert_eq!(top(level, plane), 0.0, "level {level}");
        }
        assert_eq!(top(0, 21_846), 1.0);
        assert_eq!(top(2, 21_848), 3.0);
        assert_eq!(top(3, 21_848), 0.0);
        assert_eq!(top(4, 21_872), 27.0);
        assert_eq!(top(4, 21_840), -5.0);
        let down = UpMode::Face(Face::NegZ);
        for (level, plane) in [(4, -19_120), (5, -19_136), (6, -19_136), (7, -19_200)] {
            let corners = water(level, 0, down);
            assert_eq!(altitude(corners, level, Face::NegZ, plane, 0), 0.0);
        }
        let per_cell = water(4, 0, UpMode::PerCell);
        assert_eq!(altitude(per_cell, 4, Face::PosZ, 21_856, 0), 0.0);
        // An edge of the body, another body's water, no body and a dry mesh stay.
        for (corners, column) in [
            (water(4, 0, up), 21_840),
            (water(4, 16, up), 0),
            (water(4, 0, up).with_sea(0.0), 0),
            (CoarseCorners::new(4, CENTRE, 0, up, 0).with_sea(SEA), 0),
        ] {
            assert_eq!(altitude(corners, 4, Face::PosZ, 21_856, column), 11.0);
        }
    }

    #[test]
    fn only_the_water_at_the_end_of_a_mesh_goes_down() {
        let corners = water(4, 0, UpMode::Face(Face::PosZ));
        let origin = IVec3::new(0, 0, 21_504);
        let quad = PackedQuad::new([0, 0, 21], 1, 1, Face::PosZ, MaterialId(0), 0, false).unwrap();
        let z = |index| corners.vertices(quad, (index, 3), origin, 4)[0].z;
        assert_eq!([z(0), z(1), z(2)], [352.0, 352.0, 341.0]);
    }

    #[test]
    fn a_mesh_that_no_rule_moves_keeps_the_neutral_value() {
        let up = UpMode::Face(Face::PosZ);
        let neutral = CoarseCorners::default();
        // Neither level 0 nor a coarse mesh without water depends on the frame's body or on the
        // object's light slot and fade: its acceleration structure is built once.
        let place =
            |level, flags, fluid| CoarseCorners::new(level, CENTRE, flags, up, fluid).with_sea(SEA);
        assert_eq!(place(0, MIRROR | 0xf, 3), neutral);
        assert_eq!(place(5, MIRROR | 0x1f0f, 0), neutral);
        assert_eq!(place(5, 0x1f0f, 2), place(5, 0, 2));
        assert_ne!(place(8, MIRROR, 0), neutral);
    }

    fn function<'a>(shader: &'a str, name: &str) -> Vec<&'a str> {
        let (_, body) = shader.split_once(name).unwrap();
        body.split_once("\n}")
            .unwrap()
            .0
            .split_ascii_whitespace()
            .collect()
    }

    /// The modules cannot include each other, their bindings differ.
    #[test]
    fn the_shaders_share_the_helpers_and_the_moved_place() {
        let gbuffer = include_str!("../shader/wgsl/voxel/gbuffer.wgsl");
        let coarse = include_str!("../shader/wgsl/voxel/coarse.wgsl");
        for name in [
            "fn water_drop(",
            "fn dominant_face(",
            "fn axis_component_i(",
        ] {
            assert_eq!(function(coarse, name), function(gbuffer, name), "{name}");
        }
        for caster in [
            include_str!("../shader/wgsl/voxel/shadow.wgsl"),
            include_str!("../shader/wgsl/voxel/clipmap.wgsl"),
        ] {
            assert!(caster.contains("far_mirror(item.origin + lattice*item_cell_size(item)"));
            assert!(caster.contains("lattice,mirrored,frame.body.w)"));
        }
    }

    const PROBE: &str = r"
@group(0) @binding(0) var<storage, read> items: array<DrawItem>;
@group(0) @binding(1) var<storage, read> objects: array<Object>;
@group(0) @binding(2) var<storage, read> places: array<array<vec4i, 2>>;
@group(0) @binding(3) var<storage, read_write> result: array<vec4f>;
@compute @workgroup_size(64) fn probe(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&items) { return; }
    let item = items[id.x];
    let object = objects[id.x];
    let cell = places[id.x][0].xyz;
    let lattice = places[id.x][1].xyz;
    let mirrored = far_mirror(item.origin + lattice * item_cell_size(item), item_level(item), object);
    let moved = sea_move(item, object, cell, lattice, mirrored, 20480.0);
    result[id.x] = vec4f(vec3f(mirrored) + moved, 1.0);
}
";

    /// The shader and the CPU move the same corners, on chunks around all six faces and edges of
    /// Heimat, at every level and up mode.
    #[test]
    fn the_shader_moves_corners_as_the_cpu_does_under_the_gpu_lock() {
        testing::init_logging();
        let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
            Ok(gpu) => gpu,
            Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
                testing::skip("coarse corners", &e);
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: u32| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 32) % u64::from(n)) as i32
        };
        let (mut items, mut objects, mut places, mut expected) = (vec![], vec![], vec![], vec![]);
        let mut moved = [0; 2];
        for _ in 0..40_000 {
            let level = next(11) as u8;
            let size = 1_i32 << level;
            // A cell near the sea of some face, anywhere on it, also on the body's edges.
            let face = Face::from_index(next(6) as usize).unwrap();
            let mut point = IVec3::from_array([0; 3].map(|_| next(43_000) - 21_500 + CENTRE));
            let sign = if face.is_negative() { -1 } else { 1 };
            point[face.axis()] = CENTRE + sign * (SEA as i32 + next(4 * size as u32) - 2 * size);
            let origin = point.map(|c| c.div_euclid(32 * size) * 32 * size);
            let cell = (point - origin) / size;
            let side = Face::from_index(next(6) as usize).unwrap();
            let quad = PackedQuad::new(
                cell.to_array().map(|c| c as u8),
                1,
                1,
                side,
                MaterialId(0),
                0,
                false,
            )
            .unwrap();
            let up = [UpMode::Face(face), UpMode::PerCell, UpMode::Legacy][next(3) as usize];
            let flags = [0, MIRROR, 16, MIRROR | 0x10f][next(4) as usize];
            let layer = [MeshLayer::Fluid, MeshLayer::Opaque][next(2) as usize];
            let fluid = usize::from(layer == MeshLayer::Fluid);
            let corner = next(4) as usize;
            let lattice = quad.vertices()[corner];
            let place = CoarseCorners::new(level, CENTRE, flags, up, fluid)
                .with_sea(SEA)
                .vertices(quad, (0, 1), origin, level)[corner];
            let by = place - (lattice * size).as_vec3();
            moved[0] += usize::from(by != Vec3::ZERO && flags & MIRROR == 0);
            moved[1] += usize::from(by != Vec3::ZERO && layer == MeshLayer::Opaque);
            items.push(GpuDrawItem {
                origin: origin.to_array(),
                lod_flags: GpuDrawItem::pack_lod_flags_up(level, layer, WallMask::ALL, up),
                ..GpuDrawItem::zeroed()
            });
            objects.push(GpuObject {
                flags,
                reserved: CENTRE as u32,
                ..GpuObject::zeroed()
            });
            places.push([cell.extend(0).to_array(), lattice.extend(0).to_array()]);
            expected.push(by);
        }
        assert!(moved.iter().all(|&n| n > 100), "both rules act: {moved:?}");

        let shared = ShaderLibrary::builtin()
            .preprocess("voxel/coarse.wgsl")
            .unwrap();
        let device = &gpu.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("coarse corners"),
            source: wgpu::ShaderSource::Wgsl([shared.text(), PROBE].join("\n").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("probe"),
            compilation_options: Default::default(),
            cache: None,
        });
        use wgpu::BufferUsages as U;
        let input = |contents: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage: U::STORAGE,
            })
        };
        let bytes = expected.len() as u64 * 16;
        let output = |usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: bytes,
                usage,
                mapped_at_creation: false,
            })
        };
        let result = output(U::STORAGE | U::COPY_SRC);
        let readback = output(U::MAP_READ | U::COPY_DST);
        let buffers = [
            &input(bytemuck::cast_slice(&items)),
            &input(bytemuck::cast_slice(&objects)),
            &input(bytemuck::cast_slice::<[[i32; 4]; 2], u8>(&places)),
            &result,
        ];
        let entries: [_; 4] = std::array::from_fn(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: buffers[i].as_entire_binding(),
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups((items.len() as u32).div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&result, 0, &readback, 0, bytes);
        gpu.queue.submit([encoder.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, Result::unwrap);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let view = readback.slice(..).get_mapped_range().unwrap();
        let seen: &[[f32; 4]] = bytemuck::cast_slice(&view);
        for (i, (got, want)) in seen.iter().zip(&expected).enumerate() {
            let got = Vec3::new(got[0], got[1], got[2]);
            assert_eq!(
                got, *want,
                "{:?} {:x} {:?}",
                items[i], objects[i].flags, places[i]
            );
        }
    }
}
