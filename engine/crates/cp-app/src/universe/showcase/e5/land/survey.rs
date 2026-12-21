//! Preflight the diagnostic cameras on live terrain, including the resting crown meshes.
use super::*;
use crate::universe::plants::foliage::forest::sight::{Hit, Sight};
use cp_voxel::{VoxelSnapshot, VoxelWorld, WorldConfig};

struct Site {
    cube: CubeDef,
    source: CubeSource,
    snap: VoxelSnapshot,
    sys: SystemDef,
    id: BodyId,
}

impl Site {
    fn new(name: &str) -> Self {
        let sys = tour::home_system().unwrap();
        let id = sys.find(name).unwrap();
        let cube = sys.body(id).cube().unwrap().clone();
        let engine = Engine::new().unwrap();
        let (source, base) = crate::universe::generators::render(&sys, id, &engine).unwrap();
        let snap = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        Self {
            cube,
            source,
            snap,
            sys,
            id,
        }
    }

    fn view(&self, view: LandView) -> (UniverseCamera, DVec3, DVec3) {
        let sample = review(view, self.id, &self.cube, &self.source);
        let c = sample.camera;
        let eye = self.cube.body_to_lattice(c.position);
        assert!(self.snap.cell_state(eye.floor().as_ivec3()).is_air());
        assert_eq!(c.frame, RefFrame::Body(self.id));
        let star = self
            .sys
            .body_frame_at(self.sys.root(), sample.time)
            .position;
        let sun = self
            .sys
            .body_frame_at(self.id, sample.time)
            .point_to_body(star)
            - c.position;
        (c, eye, sun.normalize())
    }
}

#[test]
fn ridge_occludes_the_low_sun_on_a_meadow() {
    let site = Site::new("cubeplanet:heimat");
    let (c, eye, sun) = site.view(LandView::SunBehindRidge);
    let palette = site.source.palettes().unwrap().faces[Face::PosZ.index()];
    let floor = site.snap.raycast(eye, DVec3::NEG_Z, 2.).unwrap();
    assert_eq!(floor.state, palette.grass);
    assert!((5.0..10.0).contains(&det::asin(sun.z).to_degrees()));
    assert!((c.orientation * DVec3::NEG_Z).dot(sun) > 0.99);
    let hit = site.snap.raycast(eye, sun, 400.).unwrap();
    assert!(hit.distance > 300.);
    assert_eq!(hit.state, palette.stone);
}

#[test]
fn forest_cameras_frame_a_shaded_riser_and_a_canopy() {
    let site = Site::new("cubeplanet:heimat");
    let sight = Sight::new(&site.source, Face::PosZ, &site.snap).unwrap();
    let (c, eye, sun) = site.view(LandView::ForestStep);
    let forward = c.orientation * DVec3::NEG_Z;
    let hit = site.snap.raycast(eye, forward, 4.).unwrap();
    assert_eq!(hit.face, Face::NegX);
    assert!((2.9..3.1).contains(&(hit.distance * forward.x)));
    let step = eye + forward * (hit.distance - 0.01);
    assert!(sun.z > 0.999);
    assert!(matches!(sight.cast(step, sun, 20.), Some(Hit::Crown(_))));
    let (c, eye, _) = site.view(LandView::UnderCrown);
    let forward = c.orientation * DVec3::NEG_Z;
    assert!(matches!(sight.cast(eye, forward, 4.), Some(Hit::Crown(d)) if d > 1.));
    assert!(matches!(sight.cast(eye, DVec3::Z, 8.), Some(Hit::Crown(_))));
    assert!(sight.cast(eye, DVec3::X, 5.).is_none());
}

#[test]
fn glacia_steps_face_the_eye_and_relikt_looks_into_the_sun() {
    let site = Site::new("cubeplanet:glacia");
    let (c, eye, sun) = site.view(LandView::GlaciaWall);
    let hit = site
        .snap
        .raycast(eye, c.orientation * DVec3::NEG_Z, 4.)
        .unwrap();
    assert_eq!(hit.face, Face::NegY);
    assert!(sun.x < -0.4);

    let site = Site::new("cubeplanet:relikt");
    let (c, eye, sun) = site.view(LandView::ReliktGround);
    assert!(sun.z < -0.4);
    assert!((c.orientation * DVec3::NEG_Z).dot(sun) > det::cos(c.fov_y * 0.45));
    assert!(site.snap.raycast(eye, sun, 500.).is_none());
}

#[test]
fn relikt_daylight_outshines_the_catalogue_and_panorama() {
    use crate::universe::{ViewMode, Worlds, exposure::Meter, light};
    let engine = Engine::load(crate::content_check::Pack::Live).unwrap();
    let world = Worlds::without_scene(&engine).unwrap();
    let haze = light::FarHaze::load(&world).unwrap();
    let site = Site::new("cubeplanet:relikt");
    let shot = review(LandView::ReliktGround, site.id, &site.cube, &site.source);
    let frames = world.sys.frames_at(shot.time);
    let settings = crate::settings::Settings::for_tier(cp_render::settings::Tier::High).unwrap();
    let view = |camera, perception| {
        let mut frame = light::calculate_e5(
            &world,
            light::LightInput {
                frames: &frames,
                camera,
                env: Some(site.id),
                mode: &ViewMode::Eye,
                width: 1920,
                height: 1080,
                old_exposure: 0.,
                dt: 0.,
                isolate: None,
                perception,
            },
            Some(&haze),
            &mut 0.,
        );
        Meter::new(settings.exposure).apply(&mut frame, None, None, perception, true, || 0.);
        frame
    };
    let day = view(shot.camera, true);
    let gains = day.data.reserved_header[3].map(|g| 1. + f32::from_bits(g));
    let medium = light::medium(&world, Some(site.id)).unwrap();
    let scattering = DVec3::from_array(medium.rayleigh_per_m())
        * medium.column_m()
        * DVec3::new(gains[0].into(), gains[1].into(), gains[2].into());
    // At right angles to the beam the gas phase function is at its
    // minimum. Even there the warm component must clear the night floor.
    let side = scattering * f64::from(day.sky.sun_flux_rgb[0] * day.sky.exposure) * 0.0596831;
    assert!(side.x > 0.015 && side.y > 0.008, "{side}");
    assert!(gains[3] > 1., "forward dust lobe");
    assert_eq!(day.sky.aperture_gain, 1.);
    assert_eq!(day.diffuse_gain, 1.);
    assert!(scattering.x > scattering.y && scattering.y > scattering.z);
    let fixed = view(shot.camera, false);
    assert_eq!(fixed.data.reserved_header[3], [0; 4]);
    let mut opposite = shot.camera;
    opposite.position = -opposite.position;
    let night = view(opposite, true);
    assert_eq!(night.data.reserved_header[3], [0; 4]);
    assert!(night.sky.exposure * night.sky.aperture_gain > 1000. * day.sky.exposure);
}

#[test]
fn same_open_patches_and_forest_at_low_sun_and_noon() {
    let site = Site::new("cubeplanet:heimat");
    let (c, eye, low) = site.view(LandView::Backlight);
    let (other, _, high) = site.view(LandView::BacklightNoon);
    assert_eq!(c, other);
    assert!(high.z > 0.999);
    assert!((15.0..25.0).contains(&det::asin(low.z).to_degrees()));
    assert!((c.orientation * DVec3::NEG_Z).dot(low) > det::cos(c.fov_y * 0.47));
    let f = Face::PosZ;
    let [x, y, _] = c.position.to_array();
    let ground = |a, b| surface_point(&site.cube, &site.source, f, a, b, 0.);
    assert_eq!(c.position.z - ground(x, y).z, 60.);
    let grass = site.source.palettes().unwrap().faces[f.index()].grass;
    for (offset, half) in [(110., 10.), (560., 40.)] {
        for dy in [-half, 0., half] {
            let p = ground(x + offset, y + dy);
            let dir = p - c.position;
            let local = c.orientation.conjugate() * dir;
            assert!(local.y.abs() < -local.z * det::tan(c.fov_y * 0.5));
            assert!(site.source.tint(f, p.x, p.y)[1] < 25);
            let ray = dir + 0.2 * DVec3::Z;
            assert!(
                site.snap
                    .raycast(eye, ray.normalize(), ray.length() - 2.)
                    .is_none()
            );
        }
        let cell = site
            .cube
            .body_to_lattice(ground(x + offset, y) - 0.5 * DVec3::Z);
        assert_eq!(site.snap.cell_state(cell.floor().as_ivec3()), grass);
    }
    assert!([120., 240., 480., 680.].iter().any(|&d| {
        [-0.6, 0.6]
            .iter()
            .any(|&s| site.source.tint(f, x + d, y + s * d)[1] > 70)
    }));
}
