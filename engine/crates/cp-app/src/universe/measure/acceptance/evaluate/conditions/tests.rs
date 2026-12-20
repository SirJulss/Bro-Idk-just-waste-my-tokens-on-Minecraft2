use super::*;

#[test]
fn e5_g6_keeps_the_original_centroid_limit_and_missing_suite() {
    let positions = |error: f64| {
        let pose = Json::object()
            .with("centroid_error_px", error)
            .with("area_relative_error", 0.);
        let point = Json::object()
            .with("detected", true)
            .with("brightest_error_px", 0.);
        Json::object().with("probe", "positions").with(
            "data",
            Json::object()
                .with("poses", vec![pose; 8])
                .with("points", vec![point]),
        )
    };
    for (error, expected) in [(1., "not_measurable"), (1.00001, "fail")] {
        let original = positions(error);
        let assessed = with_conditions(original.clone());
        assert_eq!(assessed.get("data"), original.get("data"));
        assert_eq!(assessed.at("G6.gate").and_then(Json::as_str), Some("U12"));
        assert_eq!(
            assessed.at("G6.status").and_then(Json::as_str),
            Some(expected)
        );
        let checks = array(&assessed, "G6.checks");
        assert!(checks.iter().any(|c| c.get("pass") == Some(&Json::Null)));
        assert_eq!(
            checks
                .iter()
                .filter(|c| c.get("pass") == Some(&Json::Bool(false)))
                .count(),
            if error > 1. { 8 } else { 0 }
        );
    }
}

#[test]
fn e5_g6_does_not_infer_a_verdict_from_an_empty_image_probe() {
    for (name, id) in [("phases", "U13"), ("eclipse", "U14"), ("handover", "U15")] {
        let report = with_conditions(Json::object().with("probe", name));
        assert_eq!(report.at("G6.gate").and_then(Json::as_str), Some(id));
        assert_ne!(report.at("G6.status").and_then(Json::as_str), Some("pass"));
        assert!(report.get("all_pass").is_none());
    }
}

fn star() -> Json {
    Json::object()
        .with("kind", "star")
        .with("id", 976_718_160_596_566_017i64)
        .with("frames", 64)
        .with("flux_ratio", 0.000001120789706026587)
        .with("magnitude", 5.834)
        .with("least_chebyshev_px", 4.577)
        .with("still_dx_px", 2.869)
        .with("still_dy_px", -4.577)
}

fn report(stars: Vec<Json>, values: [f64; 4], crowded: bool) -> Json {
    let p = Json::object()
        .with("body", 7)
        .with("key", "cubeplanet:zephyr")
        .with("crowded", crowded)
        .with("pan_class", "c")
        .with("sources_within_reach", stars)
        .with("pan_input_relative_std", values[0])
        .with("pan_input_flux_normalised_relative_std", values[1])
        .with("pan_isolated_relative_std", values[2])
        .with("pan_isolated_flux_normalised_relative_std", values[3]);
    Json::object().with("probe", "shimmer").with(
        "data",
        Json::object()
            .with("planetary_point_tick", 214800)
            .with("planetary_points", vec![p]),
    )
}

#[test]
fn e5_g6_c27_never_overrides_u16_or_accepts_missing_photometry() {
    let original = report(vec![star()], [0.02; 4], true);
    let output = with_conditions(original.clone());
    assert_eq!(output.get("data"), original.get("data"));
    assert_eq!(
        output.at("C27.status").and_then(Json::as_str),
        Some("within_limit")
    );
    assert_ne!(
        output.at("C27.original_U16.status").and_then(Json::as_str),
        Some("pass")
    );
    assert_eq!(output.at("C27.neighbour.id"), star().get("id"));
    for i in 0..4 {
        let mut values = [0.019; 4];
        values[i] = 0.0200001;
        let got = with_conditions(report(vec![star()], values, true));
        assert_eq!(
            got.at("C27.status").and_then(Json::as_str),
            Some("over_limit")
        );
        values[i] = f64::NAN;
        let bad = with_conditions(report(vec![star()], values, true));
        assert_eq!(
            bad.at("C27.status").and_then(Json::as_str),
            Some("unmeasured")
        );
    }
    for bad in [
        report(vec![], [0.; 4], true),
        report(vec![star(), star()], [0.; 4], true),
        report(vec![star()], [0.; 4], false),
    ] {
        assert_ne!(
            with_conditions(bad).at("C27.status").and_then(Json::as_str),
            Some("within_limit")
        );
    }
}

#[test]
fn e5_g6_c28_never_authorises_a_crack_from_a_raw_count() {
    let sample = Json::object().with("pixel", 7);
    let original = Json::object()
        .with("route", "kiesel")
        .with("mode", "check")
        .with(
            "checks",
            Json::object()
                .with("crack_pixels", 3)
                .with("crack_samples", vec![sample]),
        );
    let output = with_conditions(original.clone());
    assert_eq!(output.get("checks"), original.get("checks"));
    assert_eq!(
        output.at("C28.residual_pixels").and_then(Json::as_i64),
        Some(3)
    );
    assert_eq!(
        output.at("C28.all_samples_present"),
        Some(&Json::Bool(false))
    );
    assert_eq!(
        output.at("C28.status").and_then(Json::as_str),
        Some("incomplete")
    );
    assert_eq!(
        output.at("C28.accepted_with_conditions"),
        Some(&Json::Bool(false))
    );
    let bench = Json::object().with("route", "kiesel").with("mode", "route");
    assert_eq!(with_conditions(bench.clone()), bench);
}
