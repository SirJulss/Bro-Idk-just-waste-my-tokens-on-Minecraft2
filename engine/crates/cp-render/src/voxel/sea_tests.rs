//! The sea of a cube body on the coarse levels (UNIVERSUM.md U17, L29): the depth that the
//! G-buffer pass writes for the tops of coarse water, on Heimat's lattice.

use super::*;

/// Heimat: half edge and sea level (m from the centre) and lattice centre.
const SEA: i32 = 20_480;
const CENTRE: i32 = 1365;

/// The top of one water cell: its level, the cube face it lies on (`+Z` or `-Z`), the lattice
/// plane of the top and the cell's min corner on x and y.
#[derive(Clone, Copy, Debug)]
struct Top {
    level: u8,
    face: Face,
    plane: i32,
    column: [i32; 2],
    up: UpMode,
}

impl Top {
    fn new(level: u8, face: Face, plane: i32) -> Self {
        Self {
            level,
            face,
            plane,
            column: [0, 0],
            up: UpMode::Face(face),
        }
    }
}

struct Sea {
    gpu: GpuContext,
    renderer: VoxelRenderer,
    target: HeadlessTarget,
    grid: ObjectId,
}

impl Sea {
    fn new(test: &str) -> Option<Self> {
        let gpu = context_or_skip(test)?;
        let mut renderer = renderer(&gpu, 64);
        let grid = renderer
            .scene_mut()
            .add_object(ObjectDesc {
                bounds: IAabb::new(IVec3::splat(-32_768), IVec3::splat(32_768)),
                pose: GridPose {
                    translation: DVec3::splat(-f64::from(CENTRE)),
                    ..GridPose::IDENTITY
                },
            })
            .unwrap();
        renderer
            .scene_mut()
            .set_object_lattice_centre(grid, CENTRE)
            .unwrap();
        renderer
            .scene_mut()
            .set_object_covered_sea(grid, true)
            .unwrap();
        renderer.set_cube_body(Some(SEA as f32));
        let target =
            HeadlessTarget::new(&gpu, 64, 48, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
        Some(Self {
            gpu,
            renderer,
            target,
            grid,
        })
    }

    /// The altitude (m above the sea level) at which `top` stands in the depth image of an eye
    /// `height` metres above the sea level, looking straight down at it; `None` where nothing
    /// is drawn. The same in every draw mode of the device.
    fn altitude(&mut self, top: Top, height: f64) -> Option<f64> {
        let size = 1_i32 << top.level;
        let below = if top.face.is_negative() { 0 } else { size };
        let min = IVec3::new(top.column[0], top.column[1], top.plane - below);
        let origin = min.map(|c| c.div_euclid(32 * size) * 32 * size);
        let cell = ((min - origin) / size).to_array().map(|c| c as u8);
        let quad = PackedQuad::new(cell, 1, 1, top.face, MaterialId(0), 0, false).unwrap();
        let mut counts = [0; 12];
        counts[storage_slot(top.face)] = 1;
        let mut layers = [LayerCounts::EMPTY; 3];
        layers[MeshLayer::Fluid as usize] = LayerCounts::from_slots(counts);
        let scene = self.renderer.scene_mut();
        let chunk = scene
            .insert_chunk(&ChunkUpload {
                object: self.grid,
                quads: &[quad],
                origin,
                level: top.level,
                layers,
            })
            .unwrap();
        scene.set_up_mode(chunk, top.up).unwrap();
        scene.flush_all_uploads(&self.gpu);

        let out = top.face.normal().as_dvec3();
        let mut eye = (min.as_dvec3() + 0.5 * f64::from(size)) - f64::from(CENTRE);
        eye.z = out.z * (f64::from(SEA) + height);
        let camera = Camera::look_at(eye, eye - out, DVec3::Y, 0.02);
        let mut seen = Vec::new();
        for mode in self.renderer.available_draw_modes().to_vec() {
            self.renderer.set_draw_mode(mode).unwrap();
            self.renderer.request_depth_readback();
            self.renderer
                .render(
                    &self.gpu,
                    &FrameInput {
                        camera: &camera,
                        lighting: &Lighting::default(),
                        target: self.target.view(),
                        target_size: self.target.size(),
                        overlay: None,
                    },
                )
                .unwrap();
            let depth = self.renderer.take_depth(&self.gpu).unwrap().unwrap();
            let depth = f64::from(depth.at(32, 24));
            seen.push((depth > 0.0).then(|| height - f64::from(cp_core::math::Z_NEAR) / depth));
        }
        self.renderer.scene_mut().remove_chunk(chunk).unwrap();
        assert!(
            seen.iter().all(|s| *s == seen[0]),
            "{top:?}: the draw modes differ: {seen:?}"
        );
        seen[0]
    }

    #[track_caller]
    fn check(&mut self, top: Top, expected: f64) {
        let altitude = self.altitude(top, 900.0);
        assert!(
            altitude.is_some_and(|a| (a - expected).abs() < 0.01),
            "{top:?}: drawn at {altitude:?} m, not {expected} m"
        );
    }
}

#[test]
fn coarse_seas_of_the_camera_s_body_meet_at_the_sea_level() {
    let Some(mut sea) = Sea::new("coarse_seas_of_the_camera_s_body_meet_at_the_sea_level") else {
        return;
    };
    // The tops of the cells that hold the sea level (L29 fills them with water from level 4
    // on): 11, 11, 43, 43 and 171 m too high on +Z, 5, 21, 21 and 85 m on -Z. Kiesel's check
    // route saw the 11 m step between levels 4 and 5 at frame 390.
    for (level, plane) in [
        (4, 21_856),
        (5, 21_856),
        (6, 21_888),
        (7, 21_888),
        (8, 22_016),
    ] {
        sea.check(Top::new(level, Face::PosZ, plane), 0.0);
    }
    for (level, plane) in [(4, -19_120), (5, -19_136), (6, -19_136), (7, -19_200)] {
        sea.check(Top::new(level, Face::NegZ, plane), 0.0);
    }
    let seam = Top::new(4, Face::PosZ, 21_856);
    sea.check(
        Top {
            up: UpMode::PerCell,
            ..seam
        },
        0.0,
    );

    // Level 0 stays on its lattice, and levels 1 to 3 keep the half-cell rule.
    sea.check(Top::new(0, Face::PosZ, 21_846), 1.0);
    sea.check(Top::new(2, Face::PosZ, 21_848), 3.0);
    sea.check(Top::new(3, Face::PosZ, 21_848), 0.0);
    // Water a whole cell higher, and the top of the cell below, are not this sea's top.
    sea.check(Top::new(4, Face::PosZ, 21_872), 27.0);
    sea.check(Top::new(4, Face::PosZ, 21_840), -5.0);
    // Nothing moves within a cell of an edge of the body.
    sea.check(
        Top {
            column: [21_840, 0],
            ..seam
        },
        11.0,
    );

    // The sea level is that of the render frame's body: another body's water stays.
    let grid = sea.grid;
    sea.renderer
        .scene_mut()
        .set_object_moving(grid, true)
        .unwrap();
    for level in [4, 5] {
        sea.check(Top::new(level, Face::PosZ, 21_856), 11.0);
    }
}

/// A top that the vertex shader lowers faces an eye that stands below its lattice plane but
/// above the sea: the cull must not drop it as a back face.
#[test]
fn a_lowered_sea_shows_to_an_eye_below_its_lattice_plane() {
    let Some(mut sea) = Sea::new("a_lowered_sea_shows_to_an_eye_below_its_lattice_plane") else {
        return;
    };
    for (level, face, plane) in [
        (4, Face::PosZ, 21_856),
        (5, Face::PosZ, 21_856),
        (6, Face::PosZ, 21_888),
        (5, Face::NegZ, -19_136),
    ] {
        let top = Top::new(level, face, plane);
        let altitude = sea.altitude(top, 5.0);
        assert!(
            altitude.is_some_and(|a| a.abs() < 0.01),
            "{top:?}: drawn at {altitude:?} m"
        );
    }
}

/// The far levels draw the planes above the negative faces further in (UNIVERSUM.md L29, U12):
/// Heimat's top water cell there moves by 170 m before its top is lowered, so its sea lies 85 m
/// outside the cell's lattice place on level 8. It stands at the sea level all the same, and
/// the cull knows where the cell is drawn.
#[test]
fn a_mirrored_far_sea_lies_at_the_sea_level_and_shows_to_a_low_eye() {
    let Some(mut sea) = Sea::new("a_mirrored_far_sea_lies_at_the_sea_level") else {
        return;
    };
    let grid = sea.grid;
    sea.renderer
        .scene_mut()
        .set_object_far_mirror(grid, Some((75, 9)))
        .unwrap();
    for height in [900.0, 5.0] {
        for level in [8, 9] {
            let top = Top::new(level, Face::NegZ, -19_456);
            let altitude = sea.altitude(top, height);
            assert!(
                altitude.is_some_and(|a| a.abs() < 0.01),
                "{top:?} from {height} m: drawn at {altitude:?} m"
            );
        }
    }
}

/// Without the covered sea of the universe the cull goes by the lattice planes of the water, as
/// in the E3 images (I14).
#[test]
fn an_uncovered_sea_is_culled_by_its_lattice_plane() {
    let Some(mut sea) = Sea::new("an_uncovered_sea_is_culled_by_its_lattice_plane") else {
        return;
    };
    let grid = sea.grid;
    sea.renderer
        .scene_mut()
        .set_object_covered_sea(grid, false)
        .unwrap();
    let lowered = Top::new(5, Face::PosZ, 21_856);
    sea.check(lowered, 0.0);
    assert_eq!(sea.altitude(lowered, 5.0), None);
}

/// The Holes view shrinks back faces, at most by half their size. Between the planes that a far
/// level draws further in and the others lies a cell of 86 m instead of 256 m, and by half of
/// 256 m its back faces turned inside out and stuck out by 42 m: U18's magenta pixel of
/// 19 December, beside Heimat's crest at 109 km, frame 10,410 of the transfer.
#[test]
fn a_back_face_of_a_squeezed_far_cell_stays_inside_it() {
    let Some(mut sea) = Sea::new("a_back_face_of_a_squeezed_far_cell_stays_inside_it") else {
        return;
    };
    let grid = sea.grid;
    let scene = sea.renderer.scene_mut();
    scene.set_object_far_mirror(grid, Some((75, 9))).unwrap();
    // The top (x = 22,272) of eight of the crest's cells between the planes -19,200, drawn at
    // -19,030, and -18,944 on z.
    let quad = PackedQuad::new([22, 16, 21], 8, 1, Face::PosX, MaterialId(0), 0, false).unwrap();
    let mut counts = [0; 12];
    counts[storage_slot(Face::PosX)] = 1;
    let mut layers = [LayerCounts::EMPTY; 3];
    layers[MeshLayer::Opaque as usize] = LayerCounts::from_slots(counts);
    let chunk = scene
        .insert_chunk(&ChunkUpload {
            object: grid,
            quads: &[quad],
            origin: IVec3::new(16_384, -8192, -24_576),
            level: 8,
            layers,
        })
        .unwrap();
    scene.set_up_mode(chunk, UpMode::Face(Face::PosX)).unwrap();
    scene.flush_all_uploads(&sea.gpu);
    sea.renderer
        .debug_view_mut()
        .select(crate::debug_view::DebugView::Holes)
        .unwrap();
    // The Holes view is a view of draw path A.
    if sea.renderer.set_draw_mode(DrawMode::A).is_err() {
        return;
    }
    // An odd size has a pixel centre on the axis of view. From the far eye a pixel is 117 m wide
    // at the crest, from the near one, on the same line, 12 m.
    let target =
        HeadlessTarget::new(&sea.gpu, 65, 49, wgpu::TextureFormat::Rgba8UnormSrgb).unwrap();
    let centre = f64::from(CENTRE);
    let crest = DVec3::new(22_272.0, -2921.7, -18_987.0) - centre;
    let far = DVec3::new(19_276.9, 60_291.2, -107_824.9) - centre;
    let (mut inside, mut outside) = (0, Vec::new());
    for nearer in [1.0, 0.1] {
        let eye = crest + (far - crest) * nearer;
        for z in (-19_280..=-18_700).step_by(5) {
            let aim = DVec3::new(crest.x, crest.y, f64::from(z) - centre);
            let camera = Camera::look_at(eye, aim, DVec3::Y, 0.0524);
            sea.renderer.request_depth_readback();
            sea.renderer
                .render(
                    &sea.gpu,
                    &FrameInput {
                        camera: &camera,
                        lighting: &Lighting::default(),
                        target: target.view(),
                        target_size: target.size(),
                        overlay: None,
                    },
                )
                .unwrap();
            let depth = sea.renderer.take_depth(&sea.gpu).unwrap().unwrap();
            if depth.at(32, 24) > 0.0 {
                if (-19_030..=-18_944).contains(&z) {
                    inside += 1;
                } else {
                    outside.push((nearer, z));
                }
            }
        }
    }
    assert!(outside.is_empty(), "back face seen outside it: {outside:?}");
    assert!(inside > 0, "the back face is seen nowhere");
}
