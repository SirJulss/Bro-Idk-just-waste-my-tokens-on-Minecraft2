//! Local CPU sources for the optional native ray path.

use super::{LayerCounts, MESH_LAYERS, VoxelScene, WallMask};
use crate::ray_query::ResidentMesh;
use crate::voxel::MeshLayer;
use cp_core::quad::PackedQuad;

impl VoxelScene {
    /// Borrow active, resident chunks before view culling, at this frame's clock in ms.
    /// `sea_radius` is the sea level of the render frame's body (m from its centre, 0 for none).
    /// No upload data is retained on devices opened without native queries.
    #[must_use]
    pub fn ray_meshes(&self, clock_ms: u32, sea_radius: f32) -> Vec<ResidentMesh<'_>> {
        if !self.retain_rays {
            return Vec::new();
        }
        let mut meshes = self.state.ray_meshes(clock_ms);
        for mesh in &mut meshes {
            mesh.corners = mesh.corners.with_sea(sea_radius);
        }
        meshes
    }
}

// One uninterrupted regular range and six independently selectable wall ranges per layer.
const GROUPS: usize = 7 * MESH_LAYERS;

/// The upload vector, reused after the queue copied its contents. Active ranges
/// occupy a prefix in upload order. The suffix holds disabled walls for later
/// display changes, so enabling a wall never requires a readback or a second mesh.
#[derive(Clone, Debug)]
pub(in crate::voxel) struct RaySource {
    quads: Vec<PackedQuad>,
    order: [u8; GROUPS],
    active: usize,
    /// Active quads of the fluid layer, the last ones of the active prefix.
    fluid: usize,
    requested: Option<WallMask>,
    revision: u64,
}

impl RaySource {
    pub(in crate::voxel) fn new(quads: Vec<PackedQuad>, serial: u64) -> Self {
        Self {
            quads,
            order: std::array::from_fn(|i| i as u8),
            active: 0,
            fluid: 0,
            requested: None,
            revision: serial << 6,
        }
    }

    pub(in crate::voxel) fn active(&self) -> (&[PackedQuad], u64) {
        (&self.quads[..self.active], self.revision)
    }

    pub(in crate::voxel) fn fluid(&self) -> usize {
        self.fluid
    }

    /// The low six revision bits describe only nonempty wall ranges. A change
    /// of fade, debug colour or pose does not alter the resident BLAS input.
    pub(in crate::voxel) fn set_walls(
        &mut self,
        walls: WallMask,
        layers: [LayerCounts; MESH_LAYERS],
    ) {
        if self.requested == Some(walls) {
            return;
        }
        self.requested = Some(walls);
        let mut lengths = [0usize; GROUPS];
        let mut present = 0u8;
        for (i, layer) in layers.into_iter().enumerate() {
            lengths[7 * i] = layer.regular.iter().sum::<u32>() as usize;
            for (slot, n) in layer.walls.into_iter().enumerate() {
                lengths[7 * i + slot + 1] = n as usize;
                if n != 0 {
                    present |= 1 << slot;
                }
            }
        }
        let enabled = present & walls.bits();
        self.revision = (self.revision & !63) | u64::from(enabled);

        // Stable in-place selection. At most 21 groups, usually one active
        // regular range followed by an inactive tail, with no moves at all.
        self.active = 0;
        self.fluid = 0;
        let mut next = 0;
        for (want, &n) in lengths.iter().enumerate() {
            let slot = want % 7;
            if n == 0 || (slot != 0 && enabled & (1 << (slot - 1)) == 0) {
                continue;
            }
            let mut found = next;
            let mut skip = 0;
            while self.order[found] as usize != want {
                skip += lengths[self.order[found] as usize];
                found += 1;
            }
            if found != next {
                self.order[next..=found].rotate_right(1);
                if skip != 0 {
                    self.quads[self.active..self.active + skip + n].rotate_right(n);
                }
            }
            next += 1;
            self.active += n;
            if want / 7 == MeshLayer::Fluid as usize {
                self.fluid += n;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::voxel::CoarseCorners;
    use crate::voxel::layout::{FACE_STORAGE_ORDER, Fade, FadeRamp, FadeRole, UpMode, WallMask};
    use crate::voxel::scene::{
        ChunkDisplay, GridPose, LayerCounts, ObjectDesc, ObjectId, PreparedChunk, SceneLimits,
        UploadGroup,
    };
    use crate::voxel::state::SceneState;
    use cp_core::ids::MaterialId;
    use cp_core::math::{DVec3, IAabb, IVec3};
    use cp_core::quad::PackedQuad;

    fn start() -> (SceneState, ObjectId) {
        let mut scene = SceneState::new(SceneLimits {
            pool_quads: 4096,
            max_draw_items: 32,
            max_objects: 1,
        });
        let object = scene
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::splat(-4096), IVec3::splat(4096)),
                pose: GridPose::IDENTITY,
            })
            .unwrap();
        (scene, object)
    }

    fn chunk(object: ObjectId, layers: [LayerCounts; 3], material: u16) -> PreparedChunk {
        let mut quads = Vec::new();
        for layer in layers {
            for (slot, count) in layer.slots().into_iter().enumerate() {
                for _ in 0..count {
                    quads.push(
                        PackedQuad::new(
                            [slot as u8; 3],
                            1,
                            1,
                            FACE_STORAGE_ORDER[slot % 6],
                            MaterialId(material),
                            0,
                            false,
                        )
                        .unwrap(),
                    );
                }
            }
        }
        PreparedChunk::from_vec(quads, layers, IVec3::new(-64, 0, 0), 1, object).unwrap()
    }

    fn single(object: ObjectId, material: u16) -> PreparedChunk {
        let mut layers = [LayerCounts::EMPTY; 3];
        layers[0].regular[0] = 1;
        chunk(object, layers, material)
    }

    fn flush(scene: &mut SceneState, enabled: bool) {
        let mut writes = Vec::new();
        scene.take_uploads(u64::MAX, &mut writes);
        if enabled {
            for write in writes {
                scene.retain_ray_upload(write);
            }
        }
    }

    #[test]
    fn ray_source_owns_only_opted_in_resident_uploads() {
        let (mut scene, object) = start();
        let mesh = single(object, 3);
        let id = scene.insert_prepared(mesh).unwrap();
        flush(&mut scene, false);
        assert!(scene.ray_meshes(0).is_empty());
        scene.remove_chunk(id).unwrap();

        let mesh = single(object, 5);
        let original = mesh.quads().as_ptr();
        let id = scene.insert_prepared(mesh).unwrap();
        assert!(scene.ray_meshes(0).is_empty());
        flush(&mut scene, true);
        let active = scene.ray_meshes(0);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].chunk, id);
        assert_eq!(active[0].origin, IVec3::new(-64, 0, 0));
        assert_eq!(active[0].level, 1);
        assert_eq!(active[0].quads.as_ptr(), original);
        let first = active[0].revision;
        scene.replace_prepared(id, single(object, 7)).unwrap();
        assert_eq!(scene.ray_meshes(0)[0].revision, first);
        flush(&mut scene, true);
        let replaced = scene.ray_meshes(0);
        assert_eq!(replaced[0].quads[0].material(), MaterialId(7));
        assert_ne!(replaced[0].revision, first);

        let empty = chunk(object, [LayerCounts::EMPTY; 3], 0);
        scene.replace_prepared(id, empty).unwrap();
        flush(&mut scene, true);
        assert!(scene.ray_meshes(0).is_empty());
        scene.remove_chunk(id).unwrap();
        let next = scene.insert_prepared(single(object, 9)).unwrap();
        flush(&mut scene, true);
        assert_eq!(next.index(), id.index());
        assert_ne!(next.generation(), id.generation());
        assert_eq!(scene.ray_meshes(0)[0].chunk, next);
        scene
            .apply_group(UploadGroup {
                removes: vec![next],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(scene.ray_meshes(0).len(), 1);
        flush(&mut scene, true);
        assert!(scene.ray_meshes(0).is_empty());
    }

    #[test]
    fn ray_source_tracks_all_wall_masks_in_each_layer_without_a_new_upload() {
        let (mut scene, object) = start();
        let mut layers = [LayerCounts::EMPTY; 3];
        for (i, layer) in layers.iter_mut().enumerate() {
            layer.regular[i] = i as u32 + 1;
            layer.walls = [1, 2, 0, 3, 5, 1];
        }
        let mesh = chunk(object, layers, 0);
        let reference = mesh.quads().to_vec();
        let original = mesh.quads().as_ptr();
        let id = scene.insert_prepared(mesh).unwrap();
        flush(&mut scene, true);
        let up = UpMode::Face(FACE_STORAGE_ORDER[0]);
        scene.set_up_mode(id, up).unwrap();
        let mut before = None;
        for mask in (0..64).chain((0..64).rev()) {
            let walls = WallMask::from_bits(mask);
            scene.set_wall_mask(id, walls).unwrap();
            let meshes = scene.ray_meshes(0);
            assert_eq!(meshes.len(), 1);
            let mut cursor = 0;
            let mut expected = Vec::new();
            let mut fluid = 0;
            for layer in layers {
                fluid = expected.len();
                for (slot, count) in layer.slots().into_iter().enumerate() {
                    let end = cursor + count as usize;
                    if slot < 6 || (mask & (1 << (slot - 6))) != 0 {
                        expected.extend_from_slice(&reference[cursor..end]);
                    }
                    cursor = end;
                }
            }
            assert_eq!(meshes[0].quads, expected);
            let water = CoarseCorners::new(1, 0, 0, up, expected.len() - fluid);
            assert_eq!(meshes[0].corners, water, "the fluid layer ends the mesh");
            assert_eq!(meshes[0].quads.as_ptr(), original);
            if let Some((old_mask, revision)) = before {
                assert_eq!(
                    meshes[0].revision == revision,
                    (mask & !4) == (old_mask & !4)
                );
            }
            before = Some((mask, meshes[0].revision));
        }
    }

    #[test]
    fn ray_source_uses_current_pose_and_complementary_dynamic_fades() {
        let (mut scene, object) = start();
        let child = scene.insert_prepared(single(object, 1)).unwrap();
        let parent = scene.insert_prepared(single(object, 2)).unwrap();
        flush(&mut scene, true);
        let display = |role| ChunkDisplay {
            fade: Fade::ramp(role, FadeRamp::Up, 0, 100, 160),
            ..Default::default()
        };
        scene
            .apply_group(UploadGroup {
                displays: vec![
                    (child, display(FadeRole::Child)),
                    (parent, display(FadeRole::Parent)),
                ],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(scene.ray_meshes(100).len(), 2);
        flush(&mut scene, true);
        for (clock, id) in [(100, parent), (180, parent), (190, child), (260, child)] {
            let meshes = scene.ray_meshes(clock);
            assert_eq!(meshes.len(), 1);
            assert_eq!(meshes[0].chunk, id);
        }
        let revision = scene.ray_meshes(260)[0].revision;
        let pose = GridPose {
            translation: DVec3::new(1e10, 2., -3.),
            ..GridPose::IDENTITY
        };
        scene.set_object_pose(object, pose).unwrap();
        scene.set_object_fade(object, 8).unwrap();
        assert!(scene.ray_meshes(260).is_empty());
        scene.set_object_fade(object, 9).unwrap();
        let meshes = scene.ray_meshes(260);
        assert_eq!(meshes[0].pose, pose);
        assert_eq!(meshes[0].revision, revision);
    }
}
