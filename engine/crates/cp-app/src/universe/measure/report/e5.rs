//! LICHT §§3.2 and 9. Aggregate per renderer frame before taking a percentile.
use super::summary;
use crate::settings::Settings;
use crate::{
    bench::schema2::{GpuFrame, RouteRun, p99_counting_missing_as_slowest},
    json::Json,
};

fn series(values: &[f64], requested: usize) -> Json {
    summary(values)
        .with("frames_requested", requested)
        .with("missing_frames", requested.saturating_sub(values.len()))
        .with(
            "p99_all",
            p99_counting_missing_as_slowest(values, requested),
        )
}

/// Include every timestamp once. A frame graph either publishes all the
/// recorded passes for that frame or none. Only genuinely optional paths
/// (limb, eclipse, disabled features) may contribute zero when not recorded.
fn row(frame: &GpuFrame, passes: &[(&str, bool)]) -> Option<f64> {
    let mut total = 0.;
    for &(key, required) in passes {
        let mut found = frame.passes.iter().filter(|(k, _)| k == key);
        match found.next() {
            Some((_, ms)) if ms.is_finite() && *ms >= 0. && found.next().is_none() => total += ms,
            None if !required => {}
            _ => return None,
        }
    }
    total.is_finite().then_some(total)
}

pub(super) fn gpu(run: &RouteRun, map: &[bool], settings: Settings) -> Json {
    let r = settings.render;
    let rt = settings.ray_tracing.enabled;
    let line = |passes: &[(&str, bool)], map_only: bool| {
        let mut requested = 0usize;
        let mut values = Vec::new();
        for (i, s) in run.samples.iter().enumerate() {
            if map_only && map.get(i) != Some(&true) {
                continue;
            }
            requested += 1;
            if let Some(frame) = run.gpu.get(&s.render_frame)
                && let Some(ms) = row(frame, passes)
            {
                values.push(ms);
            }
        }
        let names = passes
            .iter()
            .map(|(name, _)| Json::from(*name))
            .collect::<Vec<_>>();
        series(&values, requested).with("passes", names)
    };
    let raster_shadows = [
        ("shadow_maps", r.cascades > 0),
        ("contact", r.contact_steps > 0),
    ];
    let lighting = [
        ("clipmap", r.clipmap_levels > 0),
        if rt {
            ("rt_diffuse", true)
        } else {
            ("gtao", r.gtao_directions > 0)
        },
        ("lighting", true),
        ("eclipse_tiles", false),
    ];
    let atmosphere = [("atmosphere", true), ("limb", false)];
    let post = [
        ("taa", true),
        ("exposure", true),
        ("bloom", r.bloom),
        ("soft", true),
        ("composite", true),
    ];
    let map_sky = [("sky_layer", true), ("sky_bins", true)];
    let mut details = Json::object();
    for pass in [
        "shadow_cull",
        "shadow_maps",
        "rt_build",
        "rt_shadows",
        "rt_diffuse",
        "eclipse_tiles",
        "clipmap",
        "contact",
        "gtao",
        "atmosphere",
        "limb",
        "lighting",
        "after_lighting",
        "taa",
        "sky_bins",
        "sky_layer",
        "exposure",
        "bloom",
        "soft",
        "composite",
    ] {
        let values: Vec<_> = run
            .samples
            .iter()
            .filter_map(|s| row(run.gpu.get(&s.render_frame)?, &[(pass, true)]))
            .collect();
        details = details.with(pass, (!values.is_empty()).then(|| summary(&values)));
    }
    Json::object()
        .with(
            "shadow_cull",
            (!rt).then(|| line(&[("shadow_cull", r.cascades > 0)], false)),
        )
        .with("rt_build", rt.then(|| line(&[("rt_build", true)], false)))
        .with(
            "rt_total",
            rt.then(|| {
                line(
                    &[
                        ("rt_build", true),
                        ("rt_shadows", true),
                        ("rt_diffuse", true),
                    ],
                    false,
                )
            }),
        )
        .with(
            "shadows",
            line(
                if rt {
                    &[("rt_shadows", true)]
                } else {
                    &raster_shadows
                },
                false,
            ),
        )
        .with("lighting", line(&lighting, false))
        .with("lighting_without_tiles", line(&lighting[..3], false))
        .with("atmosphere", line(&atmosphere, false))
        .with("post", line(&post, false))
        .with("map_sky", line(&map_sky, true))
        .with("map_frames", map.iter().filter(|v| **v).count())
        .with("pass_samples", details)
        .with(
            "lighting_delta_source",
            "separate guarded e4 route replay (G6)",
        )
}

pub(super) fn cpu(run: &RouteRun, e4: &[f64], e5: &[f64]) -> Json {
    let valid =
        |series: &[f64], i: usize| series.get(i).copied().filter(|x| x.is_finite() && *x >= 0.);
    let mut extra = Vec::new();
    let mut combined = Vec::new();
    let frames = run
        .samples
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let a = valid(e4, i);
            let b = valid(e5, i);
            let total = a.zip(b).map(|(x, y)| x + y);
            extra.extend(b);
            combined.extend(total);
            Json::object()
                .with("frame", i)
                .with("render_frame", s.render_frame)
                .with("t", s.t)
                .with("e4_us", a)
                .with("e5_us", b)
                .with("total_us", total)
        })
        .collect::<Vec<_>>();
    series(&extra, frames.len())
        .with("combined", series(&combined, frames.len()))
        .with("per_frame", frames)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bench::schema2::{FrameSample, GpuFrame, RouteRun},
        json::Json,
    };

    fn sample(ms: &[(&str, f64)]) -> GpuFrame {
        GpuFrame {
            total_ms: ms.iter().map(|p| p.1).sum(),
            passes: ms.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }

    fn run(n: usize) -> RouteRun {
        RouteRun {
            samples: (0..n)
                .map(|i| FrameSample {
                    render_frame: i as u64 + 40,
                    t: i as f64 / 60.,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn g2_rt_timing_reports_the_build_and_only_the_selected_light_paths() {
        let mut settings = Settings::measurement(None, None).unwrap();
        settings.ray_tracing.enabled = true;
        let mut r = run(1);
        r.gpu.insert(
            40,
            sample(&[
                ("rt_build", 0.125),
                ("rt_shadows", 0.25),
                ("rt_diffuse", 0.375),
                ("clipmap", 0.5),
                ("lighting", 1.),
            ]),
        );
        let rt = gpu(&r, &[false], settings);
        for (path, v) in [
            ("rt_build", 0.125),
            ("shadows", 0.25),
            ("lighting", 1.875),
            ("rt_total", 0.75),
        ] {
            assert_eq!(
                rt.at(&format!("{path}.p99_all")).and_then(Json::as_f64),
                Some(v)
            );
        }
        assert_eq!(rt.get("shadow_cull"), Some(&Json::Null));
        r.gpu.get_mut(&40).unwrap().passes.remove(2);
        let incomplete = gpu(&r, &[false], settings);
        assert_eq!(incomplete.at("rt_total.p99_all"), Some(&Json::Null));
        assert_eq!(incomplete.at("lighting.p99_all"), Some(&Json::Null));
    }

    #[test]
    fn g2_rows_sum_matching_timestamps_before_taking_p99_without_overlap() {
        let mut r = run(4);
        for (i, s) in r.samples.iter().enumerate() {
            let (maps, contact) = if i % 2 == 0 {
                (1.75, 0.25)
            } else {
                (0.25, 1.75)
            };
            let mut frame = sample(&[
                ("shadow_maps", maps),
                ("shadow_cull", 0.125),
                ("contact", contact),
                ("clipmap", 0.25),
                ("gtao", 0.25),
                ("lighting", 1.),
                ("atmosphere", 0.5),
                ("taa", 0.5),
                ("bloom", 0.25),
                ("exposure", 0.125),
                ("soft", 0.125),
                ("composite", 0.25),
            ]);
            if i == 1 {
                frame.passes.extend([
                    ("eclipse_tiles".to_owned(), 0.25),
                    ("limb".to_owned(), 0.375),
                ]);
            }
            r.gpu.insert(s.render_frame, frame);
        }
        let settings = Settings::measurement(None, None).unwrap();
        let data = gpu(&r, &[false; 4], settings);
        for (name, y) in [
            ("shadows", 2.),
            ("shadow_cull", 0.125),
            ("lighting", 1.75),
            ("lighting_without_tiles", 1.5),
            ("atmosphere", 0.875),
            ("post", 1.25),
        ] {
            assert_eq!(
                data.at(&format!("{name}.p99_all")).and_then(Json::as_f64),
                Some(y),
                "{name}"
            );
        }
        assert_eq!(
            data.at("map_sky.frames_requested").and_then(Json::as_i64),
            Some(0)
        );
        assert_eq!(data.at("map_sky.p99_all"), Some(&Json::Null));
    }

    #[test]
    fn g2_map_sky_counts_missing_bins_and_excludes_non_map_frames() {
        let mut r = run(101);
        let mut maps = vec![true; 101];
        maps[0] = false;
        for (i, s) in r.samples.iter().enumerate() {
            let sky = if i == 0 { 40. } else { 0.5 };
            r.gpu.insert(
                s.render_frame,
                sample(&[("sky_layer", sky), ("sky_bins", 0.25)]),
            );
        }
        let settings = Settings::measurement(None, None).unwrap();
        r.gpu.remove(&41);
        r.gpu.insert(0, sample(&[("sky_layer", 100.)]));
        let first = gpu(&r, &maps, settings);
        assert_eq!(
            first.at("map_sky.frames_requested").and_then(Json::as_i64),
            Some(100)
        );
        assert_eq!(
            first.at("map_sky.p99_all").and_then(Json::as_f64),
            Some(0.75)
        );
        r.gpu.get_mut(&42).unwrap().passes.pop();
        let second = gpu(&r, &maps, settings);
        assert_eq!(
            second.at("map_sky.missing_frames").and_then(Json::as_i64),
            Some(2)
        );
        assert_eq!(second.at("map_sky.p99_all"), Some(&Json::Null));
    }

    #[test]
    fn g2_duplicate_negative_and_invalid_measurements_never_make_a_fast_row() {
        let mut r = run(3);
        r.gpu
            .insert(40, sample(&[("shadow_cull", 0.1), ("shadow_cull", 0.1)]));
        r.gpu.insert(41, sample(&[("shadow_cull", -1.)]));
        r.gpu.insert(42, sample(&[("shadow_cull", f64::NAN)]));
        let settings = Settings::measurement(None, None).unwrap();
        let data = gpu(&r, &[false; 3], settings);
        assert_eq!(data.at("shadow_cull.p99_all"), Some(&Json::Null));
        assert_eq!(
            data.at("shadow_cull.missing_frames").and_then(Json::as_i64),
            Some(3)
        );
    }

    #[test]
    fn g2_cpu_timers_remain_disjoint_and_aligned_per_frame() {
        let r = run(2);
        let data = cpu(&r, &[500., 100.], &[100., 200.]);
        assert_eq!(data.at("p99_all").and_then(Json::as_f64), Some(200.));
        assert_eq!(
            data.at("combined.p99_all").and_then(Json::as_f64),
            Some(600.)
        );
        let frames = data.at("per_frame").and_then(Json::as_array).unwrap();
        assert_eq!(frames[1].at("e4_us").and_then(Json::as_f64), Some(100.));
        assert_eq!(frames[1].at("e5_us").and_then(Json::as_f64), Some(200.));
        assert_eq!(frames[1].at("total_us").and_then(Json::as_f64), Some(300.));
        let missing = cpu(&r, &[500., 100.], &[100.]);
        assert_eq!(missing.at("combined.p99_all"), Some(&Json::Null));
        assert_eq!(missing.at("p99_all"), Some(&Json::Null));
    }
}
