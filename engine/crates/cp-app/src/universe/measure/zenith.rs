//! C15. Companion zenith views after the untouched ground portrait of Relic.

use super::{Session, Settings, failure};
use crate::{
    Failure, image,
    json::Json,
    universe::{RouteSample, ViewMode, camera::look, options::E5Shot, showcase},
    write_file,
};
use cp_core::{det, ids::BodyId, math::DVec3, time::TICK_HZ};
use cp_universe::{RefFrame, SimTime, SystemDef};
use std::path::{Path, PathBuf};

const HALF_ANGLE_DEG: f64 = 2.;
const MAX_RATIO: f64 = 0.15;
const ANGLE_TOLERANCE_DEG: f64 = 1e-7;
const WARM_FRAMES: u32 = 32;

struct Site {
    body: BodyId,
    position: DVec3,
    up: DVec3,
}

impl Site {
    fn new(sys: &SystemDef, pose: &RouteSample) -> Result<Self, Failure> {
        let RefFrame::Body(body) = pose.camera.frame else {
            return Err(failure("a zenith capture requires a body-local eye"));
        };
        if !matches!(pose.view, ViewMode::Eye) || pose.observer.is_some() {
            return Err(failure("the zenith eye cannot have a separate observer"));
        }
        let position = pose.camera.position;
        // The same local up used by light::calculate_e5, also near a rounded edge.
        let up = sys.gravity(body).up(position);
        Ok(Self { body, position, up })
    }

    fn zenith(&self, source: &RouteSample) -> RouteSample {
        let mut pose = source.clone();
        pose.camera.orientation = look(self.up, source.camera.orientation * DVec3::NEG_Z);
        pose
    }

    fn elevation_deg(&self, sys: &SystemDef, time: SimTime) -> f64 {
        let sun = sys
            .body_frame_at(self.body, time)
            .point_to_body(sys.sun_pose(time).centre);
        det::asin(
            self.up
                .dot((sun - self.position).normalize())
                .clamp(-1., 1.),
        )
        .to_degrees()
    }

    fn visible(&self, sys: &SystemDef, time: SimTime) -> f64 {
        sys.insolation(&sys.frames_at(time), self.body, self.position)
            .visible
    }

    /// The first uneclipsed crossing at the Home site after G1 noon. The canonical
    /// Home solar day lasts 7200 seconds. Subtick bisection changes only the
    /// companion's clock and never uses image brightness to choose the instant.
    fn match_sun(&self, sys: &SystemDef, start: SimTime, target: f64) -> Option<SimTime> {
        if !(target > 0. && target < 90.) {
            return None;
        }
        let time = |offset_s: f64| {
            let ticks = start.frac + offset_s * f64::from(TICK_HZ);
            SimTime::new(start.tick + ticks as u64, ticks.fract())
        };
        let delta = |seconds| self.elevation_deg(sys, time(seconds)) - target;
        let mut left = 0.;
        let mut before = delta(left);
        for seconds in (15..=2 * 7200).step_by(15) {
            let right = f64::from(seconds);
            let after = delta(right);
            if before * after <= 0. {
                let (mut lo, mut hi) = (left, right);
                for _ in 0..52 {
                    let mid = 0.5 * (lo + hi);
                    if before * delta(mid) <= 0. {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let candidate = time(hi);
                if delta(hi).abs() <= ANGLE_TOLERANCE_DEG
                    && self.visible(sys, candidate) >= 1. - 1e-8
                {
                    return Some(candidate);
                }
            }
            left = right;
            before = after;
        }
        None
    }
}

struct Cone {
    count: u32,
    mean_y: f64,
    peak_y: f64,
}

fn linear(code: u8) -> f64 {
    let v = f64::from(code) / 255.;
    if v <= 0.04045 {
        v / 12.92
    } else {
        det::powf((v + 0.055) / 1.055, 2.4)
    }
}

/// Reduce the exact encoded PNG. Equal sample weight per output pixel centre
/// inside the circular cone, including every star, cloud and bright outlier.
fn cone(png: &[u8], fov_y: f64) -> Result<Cone, Failure> {
    if !(fov_y > 2. * HALF_ANGLE_DEG.to_radians() && fov_y < std::f64::consts::PI) {
        return Err(failure("invalid zenith field of view"));
    }
    let (width, height, texels) = image::decode_rgba(png).map_err(failure)?;
    let cx = 0.5 * f64::from(width);
    let cy = 0.5 * f64::from(height);
    let radius = cy * det::tan(HALF_ANGLE_DEG.to_radians()) / det::tan(0.5 * fov_y);
    if radius > cx {
        return Err(failure("zenith cone extends beyond the sensor"));
    }
    let mut count = 0;
    let mut sum = 0.;
    let mut peak_y = 0.;
    for (row, data) in texels.chunks_exact(width as usize).enumerate() {
        let dy = row as f64 + 0.5 - cy;
        if dy.abs() > radius {
            continue;
        }
        for (x, &[r, g, b, _]) in data.iter().enumerate() {
            let dx = x as f64 + 0.5 - cx;
            if dx * dx + dy * dy <= radius * radius {
                let y = 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
                sum += y;
                peak_y = det::max(peak_y, y);
                count += 1;
            }
        }
    }
    if count == 0 {
        return Err(failure("the zenith cone contains no pixel centres"));
    }
    Ok(Cone {
        count,
        mean_y: sum / f64::from(count),
        peak_y,
    })
}

fn ratio(relic: f64, home: f64) -> Option<f64> {
    (home > 0. && relic >= 0.)
        .then(|| relic / home)
        .filter(|r| r.is_finite())
}

fn comparison(relic: f64, home: f64) -> Json {
    let value = ratio(relic, home);
    Json::object()
        .with("relic_over_home", value)
        .with("maximum_ratio", MAX_RATIO)
        .with("within_15_percent", value.map(|v| v <= MAX_RATIO))
}

fn sidecar(path: &Path, name: &str) -> PathBuf {
    let mut dest = path.as_os_str().to_owned();
    dest.push(".zenith");
    dest.push(name);
    PathBuf::from(dest)
}

fn vector(values: &[f64]) -> Vec<Json> {
    values.iter().copied().map(Json::from).collect()
}

fn camera_record(pose: &RouteSample) -> Json {
    Json::object()
        .with("tick", pose.time.tick.0)
        .with("fraction", pose.time.frac)
        .with("reference_frame", format!("{:?}", pose.camera.frame))
        .with("position", vector(&pose.camera.position.to_array()))
        .with("orientation", vector(&pose.camera.orientation.to_array()))
        .with("fov_y", pose.camera.fov_y)
}

fn capture(
    session: &mut Session,
    site: &Site,
    pose: &RouteSample,
    dest: &Path,
) -> Result<(Json, f64), Failure> {
    session.renderer.reset_temporal_history();
    session.settle(pose)?;
    session.warm(pose, WARM_FRAMES)?;
    let pixels = session.image()?;
    if !pixels.srgb {
        return Err(failure("C15 requires the final sRGB camera output"));
    }
    let displayed = session.scene.displayed_camera();
    let png = image::encode_rgba_with(pixels.width, pixels.height, &pixels.pixels, true)
        .map_err(failure)?;
    let result = cone(&png, displayed.fov_y)?;
    write_file(dest, &png)?;
    let sys = session.scene.system();
    let angle = site.elevation_deg(sys, pose.time);
    let record = camera_record(pose)
        .with(
            "png",
            dest.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )
        .with("width", pixels.width)
        .with("height", pixels.height)
        .with("warmup_frames", WARM_FRAMES)
        .with(
            "displayed_system_position",
            vector(&displayed.position.to_array()),
        )
        .with(
            "displayed_system_orientation",
            vector(&displayed.orientation.to_array()),
        )
        .with("displayed_fov_y", displayed.fov_y)
        .with("local_up", vector(&site.up.to_array()))
        .with("sun_elevation_deg", angle)
        .with("sun_visible_fraction", site.visible(sys, pose.time))
        .with("stars_drawn", session.scene.stats().stars_drawn)
        .with(
            "pre_exposure",
            session.renderer.universe_radiance().map(|v| v.3),
        )
        .with("enclosure_gain", session.scene.enclosure_gain)
        .with("sample_count", result.count)
        .with("mean_linear_y", result.mean_y)
        .with("peak_linear_y", result.peak_y);
    Ok((record, result.mean_y))
}

/// Run only after camera 47 has already been read back. The two fixed-time
/// companions provide context. Only an equal-elevation pair tests LICHT §6.1.
pub(super) fn companion(
    session: &mut Session,
    settings: Settings,
    path: &Path,
) -> Result<(), Failure> {
    let original = session
        .scene
        .showcase(47)
        .ok_or_else(|| failure("missing Relic camera 47"))?;
    let noon = showcase::resolve_e5(&mut session.scene, &session.engine, E5Shot::Noon)?.first;
    let sys = session.scene.system();
    let relic = Site::new(sys, &original)?;
    let home = Site::new(sys, &noon)?;
    if sys.find("cubeplanet:relikt") != Some(relic.body) || home.body != session.scene.world.home {
        return Err(failure("unexpected bodies for C15"));
    }
    let angle = relic.elevation_deg(sys, original.time);
    let matched = home.match_sun(sys, noon.time, angle);
    let (relic_png, relic_y) = capture(
        session,
        &relic,
        &relic.zenith(&original),
        &sidecar(path, "-relic.png"),
    )?;
    let mut above = home.zenith(&noon);
    let (home_png, home_y) = capture(session, &home, &above, &sidecar(path, "-home-noon.png"))?;
    let (matching, check) = if let Some(time) = matched {
        above.time = time;
        let (png, y) = capture(session, &home, &above, &sidecar(path, "-home-matched.png"))?;
        let error = (home.elevation_deg(session.scene.system(), time) - angle).abs();
        (
            png,
            comparison(relic_y, y).with("sun_elevation_delta_deg", error),
        )
    } else {
        (
            Json::Null,
            Json::object().with("within_15_percent", Json::Null).with(
                "reason",
                "No uneclipsed equal-elevation daytime crossing at the Home site",
            ),
        )
    };
    let report=Json::object()
        .with("schema",super::REPORT_SCHEMA)
        .with("source","C15")
        .with("adapter",crate::bench::adapter_json(&session.gpu))
        .with("method","Linear Rec.709 Y after sRGB PNG decode. All output pixel centres within 2 degrees of the gravity zenith, including stars. Review daytime star visibility in the PNG.")
        .with("cone_half_angle_deg",HALF_ANGLE_DEG)
        .with("sun_elevation_tolerance_deg",ANGLE_TOLERANCE_DEG)
        .with("original_camera_47",camera_record(&original))
        .with("original_g1_noon",camera_record(&noon))
        .with("relic_zenith",relic_png)
        .with("home_noon_zenith",home_png)
        .with("context_only_relic_over_home_noon",ratio(relic_y,home_y))
        .with("home_equal_sun_zenith",matching)
        .with("equal_sun_comparison",check);
    write_file(
        &sidecar(path, ".json"),
        super::encode::report(&super::e5_report(report, settings, session.pack)).as_bytes(),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        image,
        universe::{RouteSample, ViewMode, route, tour},
    };
    use cp_core::{math::DVec3, time::Tick};
    use cp_universe::{RefFrame, SimTime};

    #[test]
    fn e5_zenith_relic_47_matches_the_real_home_noon_site_in_daylight() {
        use crate::universe::{generators, worlds::surface_point};
        use cp_voxel::{VoxelWorld, WorldConfig};
        let sys = tour::home_system().unwrap();
        let engine = crate::stage::Engine::new().unwrap();
        let id = sys.find("cubeplanet:heimat").unwrap();
        let other = sys.find("cubeplanet:relikt").unwrap();
        let cube = sys.body(id).cube().unwrap();
        let (source, base) = generators::render(&sys, id, &engine).unwrap();
        let (other_source, _) = generators::render(&sys, other, &engine).unwrap();
        let snapshot = VoxelWorld::new(
            base,
            engine.assets.voxel_tables(),
            WorldConfig::for_root_level(cube.root_level()),
        )
        .snapshot();
        let (face, a, b) = source.start_point();
        let start = surface_point(cube, &source, face, a, b, 1.7);
        let epoch = route::forest_test_epoch(&sys, id, start, &source, &snapshot);
        let original = showcase::relic_test_view(&sys, id, start, &|body, face, a, b| {
            assert_eq!(body, other);
            Some(surface_point(
                sys.body(body).cube()?,
                &other_source,
                face,
                a,
                b,
                1.7,
            ))
        });
        let noon = showcase::noon_test_view(&sys, id, epoch, &source, &snapshot);
        let relic = Site::new(&sys, &original).unwrap();
        let home = Site::new(&sys, &noon).unwrap();
        assert_eq!(original.time.seconds(), 1530.);
        let first = relic.elevation_deg(&sys, original.time);
        let second = home.elevation_deg(&sys, noon.time);
        let matched = home
            .match_sun(&sys, noon.time, first)
            .unwrap_or_else(|| panic!("Relic {first} degrees, Home G1 {second} degrees, no match"));
        let angle = home.elevation_deg(&sys, matched);
        assert!(
            (first - angle).abs() <= ANGLE_TOLERANCE_DEG && second >= 60.,
            "C15 Relic 47 {first:.10} deg at {} s | Home G1 {second:.10} deg at {} s | Home matched {angle:.10} deg at {} s",
            original.time.seconds(),
            noon.time.seconds(),
            matched.seconds()
        );
        assert!(first > HALF_ANGLE_DEG && first < 90. - HALF_ANGLE_DEG);
        assert!(second > HALF_ANGLE_DEG && second < 90. - HALF_ANGLE_DEG);
        assert!(second >= 60., "G1 forest stand {second} degrees");
        let s = Site {
            body: id,
            position: start,
            up: sys.gravity(id).up(start),
        };
        assert!(s.elevation_deg(&sys, noon.time) >= 60.);
        assert!(noon.time.tick >= epoch);
        for tick in epoch.0..noon.time.tick.0 {
            let time = SimTime::at(Tick(tick));
            assert!(home.elevation_deg(&sys, time) < 60. || s.elevation_deg(&sys, time) < 60.);
        }
        assert!(relic.visible(&sys, original.time) >= 1. - 1e-8);
        assert!(home.visible(&sys, matched) >= 1. - 1e-8);
        assert!((first - angle).abs() <= ANGLE_TOLERANCE_DEG);
        assert!((relic.up - DVec3::NEG_Z).length() < 1e-8);
        assert!((home.up - DVec3::Z).length() < 1e-8);
    }

    #[test]
    fn e5_zenith_reads_the_png_in_linear_light_without_masking_bright_stars() {
        let mut pixels = vec![[0, 0, 0, 255]; 201 * 101];
        // At 90 degrees, radius = 50.5 * tan(2 degrees) = 1.76 pixels.
        pixels[50 * 201 + 100] = [255; 4];
        pixels[49 * 201 + 99] = [255, 0, 0, 255];
        pixels[51 * 201 + 101] = [128, 128, 128, 255];
        pixels[50 * 201 + 102] = [0, 255, 0, 255]; // outside
        let png = image::encode_rgba_with(201, 101, pixels.as_flattened(), true).unwrap();
        let result = cone(&png, std::f64::consts::FRAC_PI_2).unwrap();
        assert_eq!(result.count, 9);
        assert!((result.mean_y - (1.0 + 0.2126 + 0.215_860_500_113_899_26) / 9.).abs() < 1e-12);
        assert!((result.peak_y - 1.).abs() < 1e-12);
        let even = image::encode_rgba_with(100, 100, &vec![0; 100 * 100 * 4], true).unwrap();
        assert_eq!(cone(&even, std::f64::consts::FRAC_PI_2).unwrap().count, 12);
        assert!(cone(&png, 0.).is_err());
        assert!(cone(&png[..8], 1.).is_err());
    }

    #[test]
    fn e5_zenith_threshold_is_inclusive_and_unlit_reference_is_unavailable() {
        assert_eq!(
            comparison(0.15, 1.)
                .at("within_15_percent")
                .unwrap()
                .as_bool(),
            Some(true)
        );
        assert_eq!(
            comparison(0.150_001, 1.)
                .at("within_15_percent")
                .unwrap()
                .as_bool(),
            Some(false)
        );
        assert_eq!(
            comparison(0., 0.)
                .at("within_15_percent")
                .unwrap()
                .as_bool(),
            None
        );
        assert!(
            (comparison(0.02, 0.2)
                .at("relic_over_home")
                .unwrap()
                .as_f64()
                .unwrap()
                - 0.1)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn e5_zenith_preserves_pose_and_matches_actual_solar_elevation_at_the_same_site() {
        let system = tour::home_system().unwrap();
        let home = system.find("cubeplanet:heimat").unwrap();
        let pose = RouteSample {
            camera: route::camera(RefFrame::Body(home), DVec3::Z * 20500., DVec3::X, DVec3::Z),
            time: SimTime::at(Tick(0)),
            view: ViewMode::Eye,
            observer: None,
        };
        let site = Site::new(&system, &pose).unwrap();
        let zenith = site.zenith(&pose);
        assert_eq!(zenith.time, pose.time);
        assert_eq!(zenith.camera.frame, pose.camera.frame);
        assert_eq!(zenith.camera.position, pose.camera.position);
        assert_eq!(zenith.camera.fov_y, pose.camera.fov_y);
        assert!((zenith.camera.orientation * DVec3::NEG_Z - DVec3::Z).length() < 1e-10);
        let matched = site.match_sun(&system, pose.time, 35.).unwrap();
        assert!((site.elevation_deg(&system, matched) - 35.).abs() < 1e-7);
        assert_eq!(site.match_sun(&system, pose.time, 35.), Some(matched));
        assert_eq!(site.match_sun(&system, pose.time, -1.), None);
    }
}
