use super::*;
use crate::universe::tests::home;
use cp_core::face::Face;
use cp_core::math::DVec3;
use cp_render::gpu::{GpuError, GpuOptions};

#[test]
fn incomplete_capture_never_publishes_a_contact_sheet() {
    // Nest a run under the disposable, uniquely named output of this test.
    let temp = sheet::Output::new(&std::env::temp_dir()).unwrap();
    let dir = &temp.staging;
    let index = dir.join("tour.png");
    std::fs::write(&index, b"previous complete sheet").unwrap();
    {
        let stage = sheet::Output::new(dir).unwrap();
        std::fs::write(stage.staging.join("a.png"), b"a").unwrap();
    }
    assert_eq!(std::fs::read(&index).unwrap(), b"previous complete sheet");
    let stage = sheet::Output::new(dir).unwrap();
    std::fs::write(stage.staging.join("tour.png"), b"new sheet").unwrap();
    assert!(stage.publish(dir, &["missing.png".into()]).is_err());
    assert!(!index.exists());
}

#[test]
fn home_system_framing_and_daylight() {
    let (sys, _) = home();
    let engine = Engine::new().unwrap();
    let (time, _) = poses::epoch(&sys, &engine).unwrap();
    let frames = sys.frames_at(time);
    for id in sys.ids() {
        let frame = sys.body_frame_at(id, time);
        let orbit = poses::orbit_view(&sys, id, time);
        let r = sys.body(id).reference_radius();
        let mut y = Vec::new();
        for x in [-r, r] {
            for h in [-r, r] {
                for z in [-r, r] {
                    let local =
                        orbit.orientation.conjugate() * (DVec3::new(x, h, z) - orbit.position);
                    assert!(local.z < 0.);
                    y.push(local.y / -local.z);
                }
            }
        }
        y.sort_by(f64::total_cmp);
        let fraction = (y[7] - y[0]) / (2. * (orbit.fov_y / 2.).tan());
        assert!((fraction - 0.6).abs() < 1e-8);
        if id == sys.root() {
            continue;
        }
        let sun = frame.point_to_body(sys.sun_pose(time).centre).normalize();
        assert!((sun.dot(orbit.position.normalize()).acos().to_degrees() - 45.).abs() < 1e-8);
        let all_lit = Face::ALL
            .iter()
            .map(|f| f.normal().as_dvec3())
            .filter(|n| n.dot(orbit.position) > r)
            .all(|n| n.dot(sun) > 0.);
        assert!(
            all_lit || poses::illumination(orbit, r, sun).0 >= 0.85,
            "{}",
            sys.body(id).key
        );
        let lit_face = Face::ALL.iter().any(|f| {
            let elevation = sun.dot(f.normal().as_dvec3()).asin().to_degrees();
            (25.0..=40.).contains(&elevation)
        });
        assert!(lit_face, "{}", sys.body(id).key);
        let approach = poses::approach(&sys, id, time);
        let nearest = approach.position.clamp(DVec3::splat(-r), DVec3::splat(r));
        assert!((approach.position.distance(nearest) / r - 2.).abs() < 1e-8);
        let normal = Face::from_dominant_axis(sun).normal().as_dvec3();
        let down = approach.orientation * DVec3::NEG_Z;
        assert!((down.dot(normal) + 0.5).abs() < 1e-8);
        let azimuth = |v: DVec3| (v - normal * normal.dot(v)).normalize();
        let separation = azimuth(-down).dot(azimuth(sun)).acos().to_degrees();
        assert!((60.0..=90.0).contains(&separation));

        let ground = ground::choose(&sys, id, time, &engine).unwrap();
        let eye = ground.camera.position;
        let light = sys.insolation(&frames, id, eye);
        let up = sys.gravity(id).up(eye);
        assert!((25.0..=40.).contains(&up.dot(light.direction).asin().to_degrees()));
        assert!(light.visible > 0.99);
        let face = Face::from_dominant_axis(eye);
        let (source, _) = super::super::generators::build(&sys, id, &engine).unwrap();
        let h = source.surface_height(face, eye[face.u_axis()], eye[face.v_axis()]);
        let cube = sys.body(id).cube().unwrap();
        let floor = (h.max(cube.sea_level) - 0.5).ceil();
        assert!((eye.dot(face.normal().as_dvec3()) - r - floor - 1.7).abs() < 1e-8);
        assert!(
            ground.relief >= ground::relief_target(r),
            "flat ground photo on {} at tick {}: {:.1} m",
            sys.body(id).key,
            time.tick.0,
            ground.relief
        );
    }
    assert!(selection(&sys, Some(&["missing".into()])).is_err());
    assert!(selection(&sys, Some(&["heimat".into(), "cubeplanet:heimat".into()])).is_err());
}

#[test]
fn small_ground_and_orbit_pngs_match_after_another_body() {
    let gpu = match GpuContext::new_blocking(&GpuOptions::default(), None) {
        Ok(gpu) => gpu,
        Err(e @ (GpuError::NoAdapter { .. } | GpuError::BackendNotCompiled { .. })) => {
            assert!(std::env::var_os("CP_U5_REQUIRE_GPU").is_none(), "{e}");
            log::info!("GPU test skipped: {e}");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let engine = Engine::new().unwrap();
    let target = HeadlessTarget::new(&gpu, 320, 180, SHOT_FORMAT).unwrap();
    let (sys, _) = home();
    let (time, _) = poses::epoch(&sys, &engine).unwrap();
    let id = sys.find("cubeplanet:cinder").unwrap();
    let render = |ids: &[BodyId]| {
        let mut images = Vec::new();
        for &body in ids {
            capture_body(
                &gpu,
                &engine,
                &target,
                body,
                time,
                &mut Vec::new(),
                |_, _, im| {
                    if body == id {
                        assert!(im.pixels.as_chunks::<4>().0.iter().any(|p| p[0] > 45));
                        images.push(
                            image::encode_rgba_with(im.width, im.height, &im.pixels, im.srgb)
                                .unwrap(),
                        );
                    }
                    Ok(())
                },
            )
            .unwrap();
        }
        images
    };
    let alone = render(&[id]);
    assert_eq!(alone.len(), 3);
    assert!(
        alone == render(&[sys.root(), id]),
        "PNG changed with preceding body"
    );
}
