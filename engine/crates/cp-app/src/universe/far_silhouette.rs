//! U12's poses 6 and 7 on the CPU: the silhouette of Heimat from Kiesel, cast through the cells
//! of the desired cut at the places where the renderer draws them. Without meshes, walls and the
//! edge overlap it came within 0.013 px of the centroid error and 90 px of the area that the
//! GPU probe measured on 17 December (1.2035 px, 161,410 px; 0.2327 px, 177,924 px).
use super::{
    tests::home,
    views::{Eyes, VelocityScale, views},
    *,
};
use crate::{scene::generators::CubeSource, stage::Engine};
use cp_core::{
    hash::hash_str,
    ids::BlockStateId,
    math::{DVec3, IAabb, IVec3},
    time::Tick,
};
use cp_stream::{CubeFrame, GridDesc, RootSet, forecast};
use cp_universe::RefFrame;
use cp_voxel::{VoxelWorld, WorldConfig};

const W: usize = 1920;
const H: usize = 1080;

/// The depth raster of one pose in the body's frame.
struct Raster {
    eye: DVec3,
    /// Camera to body axes.
    turn: cp_core::math::DQuat,
    focal: f64,
    /// The principal point with the frame's jitter.
    middle: [f64; 2],
    hit: Vec<bool>,
}

impl Raster {
    fn draw(&mut self, lo: DVec3, hi: DVec3) {
        let (mut a, mut b) = ([f64::MAX; 2], [f64::MIN; 2]);
        for i in 0..8 {
            let corner = DVec3::from_array(std::array::from_fn(|k| {
                if i >> k & 1 == 0 { lo[k] } else { hi[k] }
            }));
            let p = self.turn.conjugate() * (corner - self.eye);
            let at = [-p.x, p.y].map(|v| v * self.focal / p.z);
            for k in 0..2 {
                a[k] = a[k].min(self.middle[k] + at[k]);
                b[k] = b[k].max(self.middle[k] + at[k]);
            }
        }
        for y in a[1].max(0.) as usize..(b[1].ceil() as usize).min(H) {
            for x in a[0].max(0.) as usize..(b[0].ceil() as usize).min(W) {
                if self.hit[y * W + x] {
                    continue;
                }
                let ray = self.turn
                    * DVec3::new(
                        (x as f64 + 0.5 - self.middle[0]) / self.focal,
                        (self.middle[1] - y as f64 - 0.5) / self.focal,
                        -1.,
                    );
                let (p, q) = ((lo - self.eye) / ray, (hi - self.eye) / ray);
                self.hit[y * W + x] = p.min(q).max_element() <= p.max(q).min_element();
            }
        }
    }

    /// The area (px) and the centroid; clears the raster.
    fn take(&mut self) -> (f64, [f64; 2]) {
        let (mut n, mut sum) = (0., [0.; 2]);
        for (i, hit) in self.hit.iter_mut().enumerate() {
            if std::mem::take(hit) {
                n += 1.;
                sum[0] += (i % W) as f64 + 0.5;
                sum[1] += (i / W) as f64 + 0.5;
            }
        }
        (n, sum.map(|v| v / n))
    }
}

#[test]
fn a_far_body_stays_centred_on_its_reference_cube() {
    let (s, h) = home();
    let engine = Engine::new().unwrap();
    let m = s.find("cubeplanet:kiesel").unwrap();
    // The probe's eye, 1.7 m over the flat ground that Kiesel had on 17 December. Craters have
    // moved the ground there since, and the reference belongs to the place, not to the ground.
    let landing = DVec3::new(-2751.7, 0.5, 0.5);
    let cube = s.body(h).cube().unwrap();
    let (source, base) = generators::render(&s, h, &engine).unwrap();
    let CubeSource::Hills(hills) = &source else {
        unreachable!("Heimat is hills")
    };
    let mirror = hills.far_mirror();
    let root = cube.root_level();
    let (o, r) = (f64::from(cube.grid_offset), cube.half_edge());
    let desc = GridDesc {
        grid: GridId::Body(h),
        roots: RootSet::body(root),
        cache_salt: Some(hash_str(&s.body(h).key)),
        cube: Some(CubeFrame {
            centre: DVec3::splat(o),
            half_edge: r,
        }),
    };
    let snapshot = VoxelWorld::new(
        base.clone(),
        engine.assets.voxel_tables(),
        WorldConfig::for_root_level(root),
    )
    .snapshot();
    // Tick, depth jitter and reference area of the probe's report.
    for (tick, jitter, pixels) in [
        (216_000, [-0.25, 0.166_666_671_633_720_4], 157_289.),
        (252_000, [0.0625, -0.462_962_955_236_434_94], 174_268.),
    ] {
        let f = s.frames_at(SimTime::at(Tick(tick)));
        let eye = f[m.index()].point_to_parent(landing);
        let mut c = route::camera(RefFrame::System, eye, f[h.index()].position - eye, DVec3::Y);
        c.fov_y = 60f64.to_radians();
        let v = views(c, c, &ViewMode::Eye, None, (W as u32, H as u32), 1.);
        let descs = v.iter().map(|v| v.desc).collect::<Vec<_>>();
        let mut eyes = Eyes::default();
        let grids = v
            .iter()
            .map(|v| {
                eyes.grid(&s, &f, v, h, cube, None, VelocityScale::REAL_TIME)
                    .0
            })
            .collect::<Vec<_>>();
        let cut = forecast(
            &frame::stream_config(StreamMode::Inline),
            &desc,
            &snapshot,
            &descs,
            &grids,
            &|k| base.classify(k),
            &|k| base.subtree_empty(k),
        );
        let mut raster = Raster {
            eye: f[h.index()].point_to_body(eye),
            turn: f[h.index()].orientation.conjugate() * c.orientation,
            focal: 0.5 * H as f64 / (0.5 * c.fov_y).tan(),
            middle: [0.5 * W as f64 + jitter[0], 0.5 * H as f64 + jitter[1]],
            hit: vec![false; W * H],
        };
        raster.draw(DVec3::splat(-r), DVec3::splat(r));
        let (want, centre) = raster.take();
        assert_eq!(want, pixels, "tick {tick}: not the probe's reference");
        let mut cells = vec![BlockStateId::AIR; 32 * 32 * 32];
        for key in &cut.keys {
            let start = key.pos * 32;
            base.fill(
                key.level,
                IAabb::from_min_size(start, IVec3::splat(32)),
                &mut cells,
                &|| false,
            )
            .unwrap();
            let place = |p: IVec3| {
                let plane = p << u32::from(key.level);
                plane
                    .map(|v| mirror.map_or(v, |m| m.place(key.level, v)))
                    .as_dvec3()
                    - o
            };
            for (row, cells) in (0..).zip(cells.as_chunks::<32>().0) {
                let at = |x: usize| start + IVec3::new(x as i32, row / 32, row % 32);
                let mut x = 0;
                while x < 32 {
                    let run = cells[x..].iter().take_while(|c| !c.is_air()).count();
                    if run > 0 {
                        raster.draw(place(at(x)), place(at(x + run) + IVec3::new(0, 1, 1)));
                    }
                    x += run + 1;
                }
            }
        }
        let (area, at) = raster.take();
        let error = (at[0] - centre[0]).hypot(at[1] - centre[1]);
        // U12 allows 1 px and 10 %. The level-0 ground alone lies 0.65 and 0.03 px off.
        assert!(
            error < 0.9 && (area / want - 1.).abs() < 0.03,
            "tick {tick}: centroid {error:.4} px off, {area} px against {want}, levels {:?}",
            cut.by_level
        );
        log::info!("tick {tick}: centroid {error:.4} px off, {area} px against {want}");
    }
}
