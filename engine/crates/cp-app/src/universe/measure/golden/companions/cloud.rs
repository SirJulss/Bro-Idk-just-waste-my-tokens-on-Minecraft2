//! C26 receiver points and world-space cloud anchors.
use super::{DVec3, Failure};
use cp_core::det;
use cp_render::shader::ShaderLibrary;

pub(super) fn probe_shader() -> Result<String, Failure> {
    let mut source = ShaderLibrary::builtin()
        .preprocess("atmosphere/clouds.wgsl")
        .map_err(super::failure)?
        .text()
        .to_owned();
    source.push('\n');
    source.push_str(include_str!("cloud_probe.wgsl"));
    Ok(source)
}

use cp_universe::{CubeGravity, CubeGravityShape, GravityField};

/// The body level depends only on the cube shape, independently of its
/// gravity strength. Recheck the two GPU hits against the CPU level.
pub(super) fn anchored(a: DVec3, b: DVec3, radius: f64, height: f64) -> bool {
    let Ok(gravity) = CubeGravity::new(radius, 1., CubeGravityShape::for_half_edge(radius)) else {
        return false;
    };
    a.is_finite()
        && b.is_finite()
        && (a - b).length() <= 1.
        && [a, b]
            .iter()
            .all(|&p| (gravity.level(p) - radius - height).abs() <= 1.)
}

/// Nine independent input points, each with its actual level after rounding
/// to the GPU coordinates. The mark lies on the sun ray. Both eye positions
/// lie at their specified levels. The vertical crossing keeps the mark's XY.
pub(super) type Coordinates = [[f32; 4]; 9];

pub(super) fn coordinates(
    gravity: &GravityField,
    p: DVec3,
    sun: DVec3,
    base: f64,
    top: f64,
) -> Option<Coordinates> {
    let radius = gravity.reference_radius();
    let midpoint = (base + top) * 0.5;
    let sample = |q: DVec3| {
        let v = q.as_vec3();
        v.extend(gravity.altitude(v.as_dvec3()) as f32).to_array()
    };
    let solve = |origin: DVec3, ray: DVec3, height: f64| {
        // On this +Z face, the rounded level never lies below z - R.
        // Bracket it from the receiver to the plane at the requested z.
        if ray.z <= 0. || gravity.altitude(origin) > height {
            return None;
        }
        let mut lo = 0.;
        let mut hi = (radius + height - origin.z) / ray.z;
        if !hi.is_finite() || hi < 0. {
            return None;
        }
        for _ in 0..48 {
            let t = 0.5 * (lo + hi);
            if gravity.altitude(origin + ray * t) < height {
                lo = t;
            } else {
                hi = t;
            }
        }
        let at = sample(origin + ray * hi);
        ((f64::from(at[3]) - height).abs() < 0.01).then_some(at)
    };
    let mark = solve(p, sun, midpoint)?;
    let xy = DVec3::new(mark[0].into(), mark[1].into(), radius);
    let vertical = |height| solve(xy, DVec3::Z, height);
    Some([
        sample(p),
        mark,
        solve(xy + DVec3::new(63., -41., 0.), DVec3::Z, 100.)?,
        solve(xy + DVec3::new(-47., 32., 0.), DVec3::Z, 800.)?,
        vertical(base - 0.5)?,
        vertical(base + 0.5)?,
        vertical(midpoint)?,
        vertical(top - 0.5)?,
        vertical(top + 0.5)?,
    ])
}

pub(super) fn crossing(values: &[f32]) -> bool {
    values.len() >= 5
        && values.iter().all(|v| (0.0..=1.0).contains(v))
        && values[0] == 1.
        && values[values.len() - 1] == 1.
        && values[1..values.len() - 1]
            .iter()
            .copied()
            .fold(1., det::min)
            < 1.
}

mod gpu;
use super::{Json, Path, RouteSample, Session, artifact};
use crate::universe::{ViewMode, clouds::CloudTable, light, worlds::World};
use cp_core::face::Face;
use cp_universe::RefFrame;

fn marks(body: &World, sun: DVec3, home: bool) -> Vec<[f32; 4]> {
    if !home {
        return vec![[0., 0., body.cube.half_edge() as f32, 0.]];
    }
    let mut marks = Vec::new();
    if sun.z <= 0. {
        return marks;
    }
    for j in -12..=12 {
        for i in -12..=12 {
            let p = body.surface(
                Face::PosZ,
                f64::from(i * 160) + 0.5,
                f64::from(j * 160) + 0.5,
                0.05,
            );
            if p.z <= body.cube.half_edge() + body.cube.sea_level + 0.5 {
                continue;
            }
            if body
                .snapshot
                .raycast(body.cube.body_to_lattice(p), sun, 128.)
                .is_none()
            {
                marks.push([p.x as f32, p.y as f32, p.z as f32, 1.]);
            }
        }
    }
    marks
}

fn vector(p: &[f32]) -> DVec3 {
    DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))
}

pub(in super::super) fn measure(
    session: &Session,
    pose: &RouteSample,
    path: &Path,
) -> Result<Json, Failure> {
    let probe = gpu::Probe::new(&session.gpu)?;
    let worlds = &session.scene.world;
    let sys = &worlds.sys;
    let table = CloudTable::load(sys)?;
    let frames = sys.frames_at(pose.time);
    let mut reports = Vec::new();
    let mut home_measured = false;
    let mut failed = false;
    for body in &worlds.worlds {
        let id = body.id;
        let home = id == worlds.home;
        let radius = body.cube.half_edge();
        let mut camera = pose.camera;
        camera.frame = RefFrame::Body(id);
        camera.position = DVec3::Z * (radius + 100.);
        let mut light = light::calculate_controlled(
            worlds,
            light::LightInput {
                frames: &frames,
                camera,
                env: Some(id),
                mode: &ViewMode::Eye,
                width: 1920,
                height: 1080,
                old_exposure: 1.,
                dt: 0.,
                isolate: None,
                perception: false,
            },
            &[],
            session.scene.layers.as_ref(),
        );
        table.apply(&mut light, sys, Some(id), true);
        let [base, top, coverage, width] = light.data.reserved_tail[0].map(f32::from_bits);
        if coverage <= 0. {
            continue;
        }
        let key = &sys.body(id).key;
        let mid = 0.5 * (f64::from(base) + f64::from(top));
        let target = if home { 1750. } else { mid };
        let points = marks(body, vector(&light.data.lights[0].sun_angle), home);
        let mut report = Json::object()
            .with("body", key.as_str())
            .with("base_m", base)
            .with("top_m", top)
            .with("coverage", coverage)
            .with("width_m", width)
            .with("seed", light.data.reserved_tail[1][3])
            .with("expected_height_m", target)
            .with("radius_m", radius)
            .with("candidates", points.len());
        if points.is_empty() {
            reports.push(report.with("status", "unmeasured"));
            continue;
        }
        let gravity = sys.gravity(id);
        let sun = if home {
            vector(&light.data.lights[0].sun_angle)
        } else {
            DVec3::Z
        };
        let positions = points
            .iter()
            .map(|p| coordinates(gravity, vector(p), sun, base.into(), top.into()))
            .collect::<Option<Vec<_>>>();
        let Some(positions) = positions else {
            reports.push(
                report
                    .with("status", "unmeasured")
                    .with("reason", "Could not bracket a fixture level."),
            );
            continue;
        };
        let samples = probe.read(&session.gpu, &light.data, &positions)?;
        let mut rows: Vec<u8> = Vec::new();
        let mut mask = Vec::new();
        let mut first = None;
        let mut count = 0usize;
        let mut on = 0.;
        let mut off = 0.;
        let mut zero_diff = 0usize;
        let mut trans_ok = true;
        let mut anchors_ok = true;
        let controls = if home {
            let mut zero = light.data;
            zero.reserved_tail[0][2] = 0;
            table.apply(&mut light, sys, Some(id), false);
            Some((
                probe.read(&session.gpu, &light.data, &positions)?,
                probe.read(&session.gpu, &zero, &positions)?,
            ))
        } else {
            None
        };
        for (i, s) in samples.iter().enumerate() {
            rows.extend(
                points[i]
                    .iter()
                    .chain(s.iter())
                    .copied()
                    .flat_map(f32::to_le_bytes),
            );
            let (clear, empty) = controls
                .as_ref()
                .map_or((0., 0.), |(a, b)| (a[i][14], b[i][14]));
            rows.extend([clear, empty].into_iter().flat_map(f32::to_le_bytes));
            // Select on the independently sampled cloud map. Never use a
            // decrease in measured light as a condition for sample inclusion.
            let covered = !home || (clear > 0. && s[13] >= 0.5);
            let low = vector(s);
            let high = vector(&s[4..]);
            let anchored = anchored(low, high, radius, target)
                && [s[3], s[7]]
                    .into_iter()
                    .all(|h| (f64::from(h) - target).abs() <= 1.);
            let trans = crossing(&s[8..13]);
            mask.extend([
                u8::from(covered) * 255,
                u8::from(anchored) * 255,
                u8::from(trans) * 255,
                255,
            ]);
            if home && (empty != clear || !empty.is_finite()) {
                zero_diff += 1;
            }
            if !covered {
                continue;
            }
            if first.is_none() {
                first = Some(
                    Json::object()
                        .with("sample", i)
                        .with("height_100_m", s[3])
                        .with("height_800_m", s[7])
                        .with("height_100_cpu_m", gravity.altitude(low))
                        .with("height_800_cpu_m", gravity.altitude(high))
                        .with("mark_m", positions[i][1].map(Json::from).to_vec())
                        .with("eye_100_m", positions[i][2].map(Json::from).to_vec())
                        .with("eye_800_m", positions[i][3].map(Json::from).to_vec())
                        .with("separation_m", (low - high).length())
                        .with(
                            "transmittance",
                            s[8..13].iter().copied().map(Json::from).collect::<Vec<_>>(),
                        ),
                );
            }
            count += 1;
            on += f64::from(s[14]);
            off += f64::from(clear);
            anchors_ok &= anchored;
            trans_ok &= trans;
        }
        let stem = format!(".c26.{}", id.index());
        let locations = artifact(
            path,
            &format!("{stem}.positions.bin"),
            &gpu::bytes(&positions),
        )?;
        let file = artifact(path, &format!("{stem}.bin"), &rows)?;
        let png = crate::image::encode_rgba(points.len() as u32, 1, &mask).map_err(Failure::new)?;
        let mask_file = artifact(path, &format!("{stem}.png"), &png)?;
        report = report
            .with("inputs_and_results", file)
            .with("fixture_positions", locations)
            .with("mask_png", mask_file)
            .with("samples", count);
        let Some(first) = first else {
            reports.push(report.with("status", "unmeasured"));
            continue;
        };
        let ok = anchors_ok && (!home || (trans_ok && on < off && zero_diff == 0));
        failed |= !ok;
        report = report
            .with("first_mark", first)
            .with("anchors_passed", anchors_ok);
        if home {
            home_measured = true;
            report = report
                .with("interface_passed", trans_ok)
                .with("mean_direct_clouds", on / count as f64)
                .with("mean_direct_off", off / count as f64)
                .with("zero_coverage_differences", zero_diff);
        }
        reports.push(report.with("status", if ok { "passed" } else { "failed" }));
    }
    let missing = !home_measured
        || reports
            .iter()
            .any(|r| r.at("status").and_then(Json::as_str) == Some("unmeasured"));
    let status = if failed {
        "failed"
    } else if missing {
        "unmeasured"
    } else {
        "passed"
    };
    Ok(Json::object().with("status",status).with("tick",pose.time.tick.0)
        .with("cloud_table_hash",format!("{:016x}",table.fingerprint())).with("fixed_exposure",1.)
        .with("mask_format","R selected, G anchor OK, B interface OK")
        .with("positions_format",concat!(
            "Nine xyz/height f32le vectors per row in body metres. Receiver, mid-layer, eyes at 100 and 800 m, ",
            "base -0.5 and +0.5, middle, top -0.5 and +0.5. Heights use the CPU level after f32 conversion."
        ))
        .with("row_format","22 f32le values: position.xyz, sun_ray, low.xyz/h, high.xyz/h, T[5], coverage, direct, shadow factor, off, zero coverage")
        .with("layers",reports))
}
