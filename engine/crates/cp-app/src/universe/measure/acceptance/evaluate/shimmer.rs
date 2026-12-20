//! U16 after L33 and L36: the dark instant (L33 (1)), the star count and the zenith, the still at
//! both instants (L33 (3)), the pan's uncrowded tracks with the population minima of L36 (2),
//! flux-normalised (L36 (3)), O-U16-T's branch for class (a) on flux-normalised values (L36 (4)),
//! the planetary points at both instants (L33 (4), L36 (6)), and the pins of the 5 px reach, the
//! focal length and the 600-tick margin (L36 (11)). L33's keys stay reported with their meaning.
use super::{Gate, Json};

/// U16's still limit: star pixel temporal std over 32 frames.
const STILL: f64 = 1.0 / 255.0;
/// U16's pan limit: per-track std/mean of the 5 × 5 sums.
const PAN: f64 = 0.02;
/// L36 (2) (A): with fewer uncrowded resolved star tracks the pan is not measurable and U16 fails.
const RESOLVED_MIN: usize = 10;
/// L33 (4), L36 (6): a planetary point with at least 8 codes of on/off contrast is gated.
const POINT_CODES: f64 = 8.;
/// L33 (5), L36 (4): O-U16-T repeats the five worst tracks with the clock held.
const O_U16_T_TRACKS: i64 = 5;
/// L33 (1)'s margin (A): a tick is eligible when the sun stays below −20° and Kiesel below the
/// horizon from it through the following 600 ticks, and every measured frame lies in
/// [t, t + 600]. The evaluator pins it rather than reading the probe's value.
const DARK_MARGIN: i64 = 600;
/// L36 (2): the crowding reach, less than 5 px in x and in y. The evaluator pins it.
const CROWDING_PX: f64 = 5.;
/// L36 (3), (11): the field factor's image, 1080p, whose focal length the evaluator pins.
const IMAGE: [i64; 2] = [1920, 1080];
/// The sensor's pixels, the upper end of the star count's range.
const PIXELS: f64 = 1920. * 1080.;

/// L36 (3), (11): the focal length of the eye's 60° vertical field at 1080p, 540/tan 30° =
/// 935.3 px (`viewport.z`).
fn focal_px() -> f64 {
    540. / 30f64.to_radians().tan()
}

/// What O-U16-T (L33 (5), L36 (4)) decides for class (a).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Occluded {
    /// A flux-normalised T-undone scatter above 2 %: the scatter arises inside the sky pass, and
    /// the uncrowded class (a) tracks join the gate on the flux-normalised composite input.
    Gated,
    /// The clock-held repeat of the five worst uncrowded tracks stays at or below 2 % in the
    /// flux-normalised composite input: the stars' drift against the ground-fixed clouds; class
    /// (a) stays reported.
    Reported,
    /// Neither, or O-U16-T is missing: the lead decides before U16 is judged.
    Undecided,
}

fn number(j: &Json, path: &str) -> Option<f64> {
    j.at(path).and_then(Json::as_f64).filter(|v| v.is_finite())
}

fn integer(j: &Json, path: &str) -> Option<i64> {
    j.at(path).and_then(Json::as_i64)
}

/// Reports a value of the probe under its own path, without a label in front.
fn report(g: &mut Gate, j: &Json, path: &str, note: &str) {
    g.diagnostics.push(
        Json::object()
            .with("metric", path)
            .with("value", j.at(path).cloned().unwrap_or(Json::Null))
            .with("note", note),
    );
}

/// Reports a value the evaluator computed.
fn computed(g: &mut Gate, metric: &str, value: Json, note: &str) {
    g.diagnostics.push(
        Json::object()
            .with("metric", metric)
            .with("value", value)
            .with("note", note),
    );
}

/// O-U16-T at one instant under L36 (4), from its `o_u16_t` report.
fn occluded_at(o: &Json) -> Occluded {
    let Some(tracks) = integer(o, "uncrowded_class_a_tracks") else {
        return Occluded::Undecided;
    };
    if tracks == 0 {
        return Occluded::Reported;
    }
    // Branch 1 reads the largest flux-normalised T-undone value over the uncrowded class (a)
    // tracks whose aperture keeps T > 0 in all 64 frames. Without that count, or with such tracks
    // and no value, branch 1 can be neither taken nor ruled out.
    match (
        integer(o, "flux_normalised_t_undone_tracks"),
        number(o, "flux_normalised_t_undone_relative_std_max"),
    ) {
        (None, _) => return Occluded::Undecided,
        (Some(n), None) if n > 0 => return Occluded::Undecided,
        (_, Some(v)) if v > PAN => return Occluded::Gated,
        _ => {}
    }
    // Branch 2: the clock-held repeat of the five worst uncrowded tracks, or of all of them when
    // there are fewer, each with a defined value.
    let repeated = integer(o, "flux_normalised_clock_held_tracks")
        == Some(tracks.min(O_U16_T_TRACKS))
        && integer(o, "flux_normalised_clock_held_undefined_tracks") == Some(0);
    if repeated
        && number(o, "flux_normalised_clock_held_input_relative_std_max").is_some_and(|v| v <= PAN)
    {
        Occluded::Reported
    } else {
        Occluded::Undecided
    }
}

/// O-U16-T over both instants: a flux-normalised T-undone scatter above 2 % at either puts the
/// uncrowded class (a) tracks into the gate; class (a) stays reported only if the clock-held
/// repeat stays at or below 2 % at both.
fn occluded(j: &Json) -> (Occluded, &'static str) {
    let (Some(dark), Some(start)) = (j.get("o_u16_t"), j.at("night_start.o_u16_t")) else {
        return (Occluded::Undecided, "O-U16-T missing: the lead decides");
    };
    match (occluded_at(dark), occluded_at(start)) {
        (Occluded::Gated, _) | (_, Occluded::Gated) => (
            Occluded::Gated,
            "flux-normalised T-undone above 2 %: uncrowded class (a) gated on the composite input",
        ),
        (Occluded::Reported, Occluded::Reported) => (
            Occluded::Reported,
            "flux-normalised clock-held repeat at or below 2 %: class (a) reported",
        ),
        _ => (
            Occluded::Undecided,
            "flux-normalised clock-held repeat above 2 %, incomplete or undefined: the lead decides",
        ),
    }
}

/// L36 (11): the 5 px reach, the focal length and the 1080p image that the probe reports at both
/// instants and for every planetary point; a different value fails, a missing one leaves U16 not
/// measurable, as the 600-tick margin.
fn pins(g: &mut Gate, j: &Json) {
    let focal = |v: f64| (v - focal_px()).abs() <= 1e-9 * focal_px();
    let mut ok = Some(true);
    let mut pin = |value: Option<bool>| {
        ok = ok.zip(value).map(|(a, b)| a && b);
    };
    for instant in ["", "night_start."] {
        pin(number(j, &format!("{instant}crowding_reach_px")).map(|v| v == CROWDING_PX));
        pin(number(j, &format!("{instant}focal_length_px")).map(focal));
        pin((0..2)
            .map(|k| integer(j, &format!("{instant}image_size_px.{k}")))
            .collect::<Option<Vec<_>>>()
            .map(|size| size == IMAGE));
    }
    for key in ["planetary_points", "darkest_planetary_points"] {
        for p in j.get(key).and_then(Json::as_array).unwrap_or_default() {
            pin(number(p, "focal_length_px").map(focal));
        }
    }
    g.flag(
        "L36 pins: crowding reach 5 px, focal length 540/tan 30° = 935.3 px at 1920 x 1080",
        ok,
    );
}

/// One class of the dark instant from its per-track list (L36 (2), (3), (11)): `None` unless the
/// list holds `size` tracks, each with its crowding and, uncrowded, its field-factor data. Then
/// the uncrowded tracks, and their largest flux-normalised gated value (0 without one, `None` if
/// one is undefined).
fn class_data(j: &Json, class: &str) -> Option<(usize, Option<f64>)> {
    let size = usize::try_from(integer(j, &format!("classes.{class}.size"))?).ok()?;
    let tracks = j.at(&format!("classes.{class}.tracks"))?.as_array()?;
    if tracks.len() != size {
        return None;
    }
    let (mut uncrowded, mut largest) = (0, Some(0_f64));
    for t in tracks {
        if t.get("crowded")?.as_bool()? {
            continue;
        }
        number(t, "field_relative_std")?;
        uncrowded += 1;
        largest = largest
            .zip(number(t, "gated_flux_normalised_relative_std"))
            .map(|(a, b)| a.max(b));
    }
    Some((uncrowded, largest))
}

/// L36 (2), (3) at the dark instant: the population minima over the uncrowded tracks, and the
/// largest flux-normalised std/mean of the uncrowded tracks of the gated classes, class (a)
/// included when O-U16-T gates it. Without the crowding and field-factor data of every track
/// the pan is not measurable. L33's population and gated value are reported next to them.
fn pan(g: &mut Gate, j: &Json, branch: Occluded) {
    let data = ["a", "b", "c"].map(|class| class_data(j, class));
    let complete = integer(j, "classes.complete_tracks");
    let known = data.iter().all(Option::is_some) && complete.is_some();
    g.flag(
        "dark instant pan: crowding and field-factor data of every track (L36 (2), (3), (11))",
        known.then_some(true),
    );
    let uncrowded = |k: usize| data[k].map(|(n, _)| n);
    let resolved = uncrowded(1);
    g.check(
        "dark instant pan: uncrowded resolved star tracks, class (b) (L36 (2))",
        resolved.into(),
        ">= 10",
        resolved.map(|n| n >= RESOLVED_MIN),
    );
    let gated = resolved.zip(uncrowded(2)).map(|(b, c)| b + c);
    let half = gated
        .zip(complete)
        .map(|(n, all)| all > 0 && 2 * n as i64 >= all);
    g.check(
        "dark instant pan: uncrowded classes (b) and (c), share of the complete star tracks (L36 (2))",
        gated
            .zip(complete)
            .and_then(|(n, all)| (all > 0).then(|| n as f64 / all as f64))
            .into(),
        ">= 0.5",
        half,
    );
    let measurable = resolved.is_some_and(|n| n >= RESOLVED_MIN) && half == Some(true);
    let classes: &[(usize, &str)] = if branch == Occluded::Gated {
        &[(0, "a"), (1, "b"), (2, "c")]
    } else {
        &[(1, "b"), (2, "c")]
    };
    let mut value = Some(0_f64);
    for (k, _) in classes {
        value = value
            .zip(data[*k].and_then(|(_, largest)| largest))
            .map(|(a, b)| a.max(b));
    }
    let names: Vec<&str> = classes.iter().map(|(_, name)| *name).collect();
    g.check(
        &format!(
            "dark instant pan: largest flux-normalised std/mean of the uncrowded tracks of classes \
             ({}) (L36 (2), (3))",
            names.join(", ")
        ),
        value.into(),
        &format!("<= {PAN}"),
        if measurable {
            value.map(|v| v <= PAN)
        } else {
            None
        },
    );
    // Reported next to it (L36 (3)): L33's value, undivided over all tracks of the same classes,
    // and L33's population; and the flux-normalised composite input of every class (b) track.
    let mut l33 = Some(0_f64);
    for (_, class) in classes {
        let largest = number(j, &format!("classes.{class}.gated_relative_std_max"))
            .filter(|_| integer(j, &format!("classes.{class}.gated_undefined_tracks")) == Some(0));
        l33 = match integer(j, &format!("classes.{class}.size")) {
            Some(0) => l33,
            Some(_) => l33.zip(largest).map(|(a, b)| a.max(b)),
            None => None,
        };
    }
    computed(
        g,
        &format!(
            "L33 dark instant pan: largest undivided std/mean of classes ({}), all tracks",
            names.join(", ")
        ),
        l33.into(),
        "L33 (2)'s gated value; reported, not gated (L36 (3))",
    );
    let b_input = j
        .at("classes.b.tracks")
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|t| number(t, "input_flux_normalised_relative_std"))
        .max_by(f64::total_cmp);
    computed(
        g,
        "dark instant class (b): largest flux-normalised composite input over all its tracks",
        b_input.into(),
        "reported, not gated (L36 (3))",
    );
}

/// L33 (4), L36 (2), (6): the planetary points of both instants. A point with at least 8 codes of
/// on/off contrast, the larger of the Rec. 709 step and the largest channel step, is gated: its
/// still under the clipped-centre rule, crowded or not, and, uncrowded, its pan by its class on
/// flux-normalised values (the shot for (b), the composite input for (c), and for (a) only when
/// O-U16-T gates the class). A crowded point's pan is reported, and it does not count as the
/// gated point that the night start needs. Points below 8 codes are reported.
fn points(g: &mut Gate, j: &Json, branch: Occluded) {
    for (key, instant) in [
        ("planetary_points", "night start"),
        ("darkest_planetary_points", "dark instant"),
    ] {
        let Some(points) = j.get(key).and_then(Json::as_array) else {
            g.missing(&format!("{instant} planetary points"));
            continue;
        };
        let (mut gated, mut unknown) = (0, 0);
        for p in points {
            let body = p.get("body").and_then(Json::as_i64);
            let label = format!(
                "{instant} point {}",
                body.map_or_else(|| "?".to_owned(), |b| b.to_string())
            );
            for (path, note) in [
                (
                    "source_contrast_codes",
                    "largest channel step on/off (round 2)",
                ),
                (
                    "on_off_codes",
                    "Rec. 709-weighted step on/off, L33 (4)'s 8-code rule",
                ),
                ("still_std", "centre pixel; reported (L33 (4))"),
                (
                    "still_read_offset_px",
                    "pixel of the still under the clipped-centre rule",
                ),
                (
                    "pan_raw_relative_std",
                    "raw 5 x 5 shot sum, gated in round 2",
                ),
                ("pan_ring_relative_std", "9 x 9 ring inside the glare (L30)"),
                ("pan_class", "L33 (2) class"),
                ("pan_shot_relative_std", "shot, undivided (L33)"),
                ("pan_input_relative_std", "composite input, undivided (L33)"),
                (
                    "pan_isolated_relative_std",
                    "the point's isolated splat, undivided (L36 (2); L39 (3))",
                ),
                (
                    "pan_isolated_flux_normalised_relative_std",
                    "the point's isolated splat, flux-normalised (L36 (2), (3); L39 (3))",
                ),
                ("field_relative_std", "the field factor's own std/mean"),
                (
                    "sources_within_reach",
                    "drawn sources within 5 px (L36 (2))",
                ),
                ("mean_shot", "mean 17-20 px ring-subtracted shot sum"),
                ("peak_code", "largest code in the aperture"),
                ("t_min", "least T over the aperture"),
                ("t_max", "largest T over the aperture"),
            ] {
                g.diagnostic(&label, p, path, note);
            }
            let Some(codes) = number(p, "on_off_codes_max") else {
                g.missing(&format!("{label}.on_off_codes_max"));
                unknown += 1;
                continue;
            };
            if codes < POINT_CODES {
                g.diagnostic(
                    &label,
                    p,
                    "pan_input_flux_normalised_relative_std",
                    "below 8 codes: reported (L33 (4), L36 (6))",
                );
                continue;
            }
            g.upper(&label, p, "still_read_std", STILL);
            let crowded = p.get("crowded").and_then(Json::as_bool);
            let field = number(p, "field_relative_std");
            let (Some(crowded), Some(_)) = (crowded, field) else {
                g.missing(&format!(
                    "{label}: crowding and field-factor data (L36 (2), (3))"
                ));
                unknown += 1;
                continue;
            };
            if crowded {
                for path in [
                    "pan_shot_flux_normalised_relative_std",
                    "pan_input_flux_normalised_relative_std",
                ] {
                    g.diagnostic(
                        &label,
                        p,
                        path,
                        "crowded: pan reported, not gated (L36 (2))",
                    );
                }
                continue;
            }
            gated += 1;
            match p.get("pan_class").and_then(Json::as_str) {
                Some("b") => g.upper(&label, p, "pan_shot_flux_normalised_relative_std", PAN),
                Some("c") => g.upper(&label, p, "pan_input_flux_normalised_relative_std", PAN),
                Some("a") if branch == Occluded::Gated => {
                    g.upper(&label, p, "pan_input_flux_normalised_relative_std", PAN)
                }
                Some("a") => g.diagnostic(
                    &label,
                    p,
                    "pan_input_flux_normalised_relative_std",
                    "class (a): reported until O-U16-T gates it (L33 (5), L36 (4))",
                ),
                _ => g.missing(&format!("{label}.pan_class")),
            }
        }
        if key == "planetary_points" {
            // A point of unknown contrast or crowding might be the gated one.
            g.check(
                "night start: uncrowded points with at least 8 codes on/off (L33 (4), L36 (2))",
                gated.into(),
                ">= 1",
                (gated >= 1 || unknown == 0).then_some(gated >= 1),
            );
        }
    }
}

/// The probe's other values: the search of L33 (1), the values gated until round 2, L33's classes
/// and O-U16-T values with their meaning, L36's crowding, field-factor and O-U16-T values, and
/// the night start.
fn diagnostics(g: &mut Gate, j: &Json) {
    for path in [
        "darkest_tick",
        "darkest_sun_elevation_deg",
        "darkest_kiesel_altitude_deg",
        "evening_crossing_tick",
        "morning_crossing_tick",
        "night_first_tick",
        "night_last_tick",
        "first_eligible_tick",
        "last_eligible_tick",
        "eligibility_margin_ticks",
        "next_sunrise_tick",
        "reflector_horizontal_darkest",
        "reflector_horizontal_start",
        "reflectors_darkest",
        "reflectors_start",
        "search_model_pre_exposure_darkest",
        "search_model_pre_exposure_start",
    ] {
        report(g, j, path, "L33 (1) search");
    }
    for instant in ["", "night_start."] {
        let note = if instant.is_empty() {
            "dark instant"
        } else {
            "night start"
        };
        for path in [
            "tick",
            "first_frame_tick",
            "last_frame_tick",
            "night_pre_exposure",
            "night_e_eff",
            "pan_first_pre_exposure",
            "pan_last_pre_exposure",
            "catalogue_stars_in_frame",
            "night_candidate_peaks",
            "night_detections",
            "still_std_max",
            "still_clipped_centres",
            "pan_display_relative_std_max",
            "pan_display_raw_relative_std_max",
            "pan_relative_std_max",
            "pan_tracks",
            "classes.complete_tracks",
            "classes.a.size",
            "classes.b.size",
            "classes.c.size",
            "classes.a.gated_relative_std_max",
            "classes.b.gated_relative_std_max",
            "classes.c.gated_relative_std_max",
            "classes.a.shot_relative_std_max",
            "classes.b.shot_relative_std_max",
            "classes.c.shot_relative_std_max",
            "classes.a.input_relative_std_max",
            "classes.b.input_relative_std_max",
            "classes.c.input_relative_std_max",
            "classes.a.isolated_relative_std_max",
            "classes.b.isolated_relative_std_max",
            "classes.c.isolated_relative_std_max",
            "classes.a.t_undone_relative_std_max",
            "classes.a.depth_touched_tracks",
            "classes.a.worst_track",
            "classes.b.worst_track",
            "classes.c.worst_track",
            "o_u16_t.class_a_tracks",
            "o_u16_t.t_undone_tracks",
            "o_u16_t.t_undone_relative_std_max",
            "o_u16_t.clock_held_tracks",
            "o_u16_t.clock_held_input_relative_std_max",
            "o_u16_t.clock_held_undefined_tracks",
        ] {
            report(g, j, &format!("{instant}{path}"), &format!("{note}; L33"));
        }
        let l36 = format!("{note}; L36 (2)-(4): crowding, field factor, O-U16-T");
        for class in ["a", "b", "c"] {
            for key in [
                "crowding_tested_tracks",
                "crowded_tracks",
                "uncrowded_tracks",
                "flux_normalised_relative_std_max",
                "flux_normalised_undefined_tracks",
                "flux_normalised_worst_track",
                "uncrowded_relative_std_max",
                "crowded_relative_std_max",
                "crowded_flux_normalised_relative_std_max",
                "crowded_isolated_relative_std_max",
                "crowded_above_2_percent_tracks",
                "gated_above_2_percent_tracks",
                "field_relative_std_max",
            ] {
                report(g, j, &format!("{instant}classes.{class}.{key}"), &l36);
            }
        }
        for key in [
            "classes.uncrowded_resolved_tracks",
            "classes.uncrowded_gated_tracks",
            "classes.uncrowded_gated_share",
            "o_u16_t.uncrowded_class_a_tracks",
            "o_u16_t.crowding_untested_tracks",
            "o_u16_t.flux_normalised_t_undone_tracks",
            "o_u16_t.flux_normalised_t_undone_relative_std_max",
            "o_u16_t.flux_normalised_clock_held_tracks",
            "o_u16_t.flux_normalised_clock_held_input_relative_std_max",
            "o_u16_t.flux_normalised_clock_held_undefined_tracks",
            "o_u16_t.flux_normalised_clock_held_undivided_input_relative_std_max",
            "crowding_reach_px",
            "body_span_px",
            "focal_length_px",
            "image_size_px",
            "field_factor_centre_px",
            "drawn_stars_in_reach",
            "bodies_in_view",
        ] {
            report(g, j, &format!("{instant}{key}"), &l36);
        }
    }
    for (path, note) in [
        ("night_start_zenith_radiance", "zenith at the night start"),
        (
            "planet_free_zenith_radiance",
            "first -20° crossing with every reflector down (L26 diagnostic)",
        ),
    ] {
        report(g, j, path, note);
    }
}

/// U16 from the `probe shimmer` report `j`.
pub(super) fn gate(g: &mut Gate, j: &Json) {
    // L33 (1): the measured tick is the chosen dark instant, an eligible tick of the night with the
    // sun below -20° and Kiesel below the horizon, and every measured frame lies in [t, t + 600].
    // The margin is L33's 600 ticks, not the probe's parameter: the eligible ticks run from the
    // night's first tick to 600 ticks before its last (round 3 review, F2).
    let tick = |key| integer(j, key);
    let margin = || tick("eligibility_margin_ticks").map(|m| m == DARK_MARGIN);
    let eligible = || {
        let (measured, chosen) = (tick("tick")?, tick("darkest_tick")?);
        let (first, last) = (tick("first_eligible_tick")?, tick("last_eligible_tick")?);
        let (night_first, night_last) = (tick("night_first_tick")?, tick("night_last_tick")?);
        let sun = number(j, "darkest_sun_elevation_deg")?;
        let kiesel = number(j, "darkest_kiesel_altitude_deg")?;
        Some(
            margin()?
                && first == night_first
                && last + DARK_MARGIN == night_last
                && measured == chosen
                && (first..=last).contains(&chosen)
                && sun < -20.
                && kiesel < 0.,
        )
    };
    g.flag(
        "L33 dark instant: measured tick is the chosen eligible tick (sun below -20°, Kiesel down)",
        eligible(),
    );
    let within = || {
        let t = tick("tick")?;
        let (first, last) = (tick("first_frame_tick")?, tick("last_frame_tick")?);
        Some(margin()? && first >= t && last <= t + DARK_MARGIN)
    };
    g.flag(
        "L33 dark instant: measured frames within [t, t + 600]",
        within(),
    );
    pins(g, j);
    let count = number(j, "night_detections");
    g.check(
        "dark instant.night_detections",
        count.into(),
        &format!("[300, {PIXELS}]"),
        count.map(|n| (300.0..=PIXELS).contains(&n)),
    );
    g.upper("noon", j, "noon_detections", 0.0);
    g.upper("night", j, "zenith_radiance", 1e-8);
    // L33 (3): the still at both instants; the larger value counts. Crowding never removes a star
    // from the still (L36 (2)).
    let still = number(j, "still_std_max")
        .zip(number(j, "night_start.still_std_max"))
        .map(|(dark, start)| dark.max(start));
    g.check(
        "star still std, larger of the dark instant and the night start (L33 (3))",
        still.into(),
        &format!("<= {STILL}"),
        still.map(|v| v <= STILL),
    );
    let (branch, decision) = occluded(j);
    g.check(
        "O-U16-T at both instants, uncrowded tracks, flux-normalised (L33 (5), L36 (4))",
        decision.into(),
        "T-undone > 2 %: class (a) gated; clock-held <= 2 %: reported; else the lead decides",
        (branch != Occluded::Undecided).then_some(true),
    );
    pan(g, j, branch);
    points(g, j, branch);
    diagnostics(g, j);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy of `j` with `value` at the dotted `path`, created where it is missing.
    fn set(j: &Json, path: &str, value: Json) -> Json {
        let (key, rest) = path
            .split_once('.')
            .map_or((path, None), |(k, r)| (k, Some(r)));
        let inner = |old: &Json| match rest {
            Some(rest) => set(old, rest, value.clone()),
            None => value.clone(),
        };
        match j {
            Json::Array(items) => {
                let i: usize = key.parse().unwrap();
                let mut items = items.clone();
                items[i] = inner(&items[i]);
                Json::Array(items)
            }
            Json::Object(entries) => {
                let mut entries = entries.clone();
                match entries.iter_mut().find(|(k, _)| k == key) {
                    Some((_, v)) => *v = inner(v),
                    None => entries.push((key.to_owned(), inner(&Json::object()))),
                }
                Json::Object(entries)
            }
            _ => panic!("{path} under a scalar"),
        }
    }

    /// A class's report: its uncrowded tracks with these flux-normalised values (and as many
    /// undivided ones), then its crowded tracks; L33's undivided maximum over all of them.
    fn class(uncrowded: &[f64], crowded: &[f64]) -> Json {
        let track = |value: f64, crowded: bool| {
            Json::object()
                .with("crowded", crowded)
                .with("field_relative_std", 0.012)
                .with("gated_relative_std", value)
                .with("gated_flux_normalised_relative_std", value)
                .with("input_flux_normalised_relative_std", value / 2.)
        };
        let tracks: Vec<Json> = uncrowded
            .iter()
            .map(|&v| track(v, false))
            .chain(crowded.iter().map(|&v| track(v, true)))
            .collect();
        Json::object()
            .with("size", tracks.len())
            .with(
                "gated_relative_std_max",
                uncrowded.iter().chain(crowded).copied().fold(0., f64::max),
            )
            .with("gated_undefined_tracks", 0)
            .with("tracks", tracks)
    }

    fn o_u16_t(undone: f64, held: f64) -> Json {
        Json::object()
            .with("class_a_tracks", 6)
            .with("uncrowded_class_a_tracks", 5)
            .with("flux_normalised_t_undone_tracks", 4)
            .with("flux_normalised_t_undone_relative_std_max", undone)
            .with("flux_normalised_clock_held_tracks", 5)
            .with("flux_normalised_clock_held_input_relative_std_max", held)
            .with("flux_normalised_clock_held_undefined_tracks", 0)
            // L33's undivided values: above 2 %, reported only.
            .with("t_undone_relative_std_max", 0.0179)
            .with("clock_held_input_relative_std_max", 0.0178)
    }

    fn point(body: i64, codes: f64, class: &str, still: f64, pan: f64) -> Json {
        Json::object()
            .with("body", body)
            .with("source_contrast_codes", codes.min(255.) as i64)
            .with("on_off_codes", codes)
            .with("on_off_codes_max", codes)
            .with("focal_length_px", focal_px())
            .with("crowded", false)
            .with("field_relative_std", 0.0001)
            .with("still_std", 0.)
            .with("still_read_std", still)
            .with("pan_raw_relative_std", 0.001)
            .with("pan_ring_relative_std", 0.03)
            .with("pan_class", class)
            .with("pan_shot_relative_std", 0.5)
            .with("pan_input_relative_std", 0.5)
            .with("pan_shot_flux_normalised_relative_std", pan)
            .with("pan_input_flux_normalised_relative_std", pan)
            .with("pan_isolated_relative_std", 0.0004)
            .with("pan_isolated_flux_normalised_relative_std", 0.0002)
    }

    /// The pins an instant reports.
    fn pinned(j: Json) -> Json {
        j.with("crowding_reach_px", 5.)
            .with("focal_length_px", focal_px())
            .with("image_size_px", vec![Json::from(1920), 1080.into()])
    }

    /// A report that meets every condition of L33 and L36: 300 stars; at the dark instant class
    /// (a) 6 tracks (one crowded), (b) 10 uncrowded and 2 crowded, (c) 8 uncrowded and 2 crowded,
    /// of 28 complete tracks; a crowded (c) track at round 3's 10.906 % and L33's undivided values
    /// above 2 %, all reported only; both stills under 1/255; O-U16-T in branch 2; at the night
    /// start a clipped point (class (c)) gated, at the dark instant one gated point (b) and one
    /// below 8 codes.
    fn passing() -> Json {
        let classes = Json::object()
            .with("complete_tracks", 28)
            .with("a", class(&[0.05, 0.03, 0.04, 0.02, 0.01], &[0.07]))
            .with("b", class(&[0.0104; 10], &[0.0199, 0.03]))
            .with(
                "c",
                class(
                    &[0.0014, 0.0019, 0.001, 0.001, 0.001, 0.001, 0.001, 0.001],
                    &[0.10906, 0.0488],
                ),
            );
        pinned(Json::object())
            .with("tick", 8)
            .with("darkest_tick", 8)
            .with("darkest_sun_elevation_deg", -22.88)
            .with("darkest_kiesel_altitude_deg", -64.67)
            .with("first_eligible_tick", 6)
            .with("last_eligible_tick", 9)
            .with("night_first_tick", 6)
            .with("night_last_tick", 609)
            .with("eligibility_margin_ticks", 600)
            .with("first_frame_tick", 8)
            .with("last_frame_tick", 71)
            .with("night_detections", 300)
            .with("still_std_max", 0.002)
            .with("pan_display_relative_std_max", 0.18674)
            .with("pan_relative_std_max", 0.05141)
            .with("classes", classes.clone())
            .with("o_u16_t", o_u16_t(0.0009, 0.0049))
            .with("noon_detections", 0)
            .with("zenith_radiance", 2e-9)
            .with(
                "night_start",
                pinned(Json::object())
                    .with("night_detections", 245)
                    .with("still_std_max", 0.003)
                    .with("pan_display_relative_std_max", 0.12354)
                    .with("classes", classes)
                    .with("o_u16_t", o_u16_t(0.001, 0.0036)),
            )
            .with("planetary_points", vec![point(7, 255., "c", 0.003, 0.019)])
            .with(
                "darkest_planetary_points",
                vec![
                    point(3, 46., "b", 0.001, 0.015),
                    point(8, 2., "c", 0.5, 0.5),
                ],
            )
    }

    fn evaluated(j: &Json) -> Gate {
        let mut g = Gate::default();
        gate(&mut g, j);
        g
    }

    fn status(j: &Json) -> &'static str {
        evaluated(j).status()
    }

    fn metrics(rows: &[Json]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| r.get("metric").and_then(Json::as_str).map(str::to_owned))
            .collect()
    }

    /// The check row whose metric starts with `prefix`.
    fn row(g: &Gate, prefix: &str) -> Json {
        g.checks
            .iter()
            .find(|r| {
                r.get("metric")
                    .and_then(Json::as_str)
                    .is_some_and(|m| m.starts_with(prefix))
            })
            .cloned()
            .unwrap_or_else(|| panic!("{prefix}"))
    }

    #[test]
    fn u16_passes_when_every_l33_and_l36_condition_holds() {
        let j = passing();
        assert_eq!(status(&j), "pass");
        // The gate runs through the evaluator's U16 arm on the recorded probe.
        let r = super::super::Records::from([(
            "probe-shimmer".into(),
            Json::object().with("data", j.clone()),
        )]);
        assert_eq!(super::super::gate(16, &r, &[]).status(), "pass");
        let g = evaluated(&j);
        let checks = metrics(&g.checks);
        for metric in [
            "L36 pins: crowding reach 5 px, focal length 540/tan 30° = 935.3 px at 1920 x 1080",
            "night start point 7.still_read_std",
            "night start point 7.pan_input_flux_normalised_relative_std",
            "dark instant point 3.still_read_std",
            "dark instant point 3.pan_shot_flux_normalised_relative_std",
            "dark instant pan: crowding and field-factor data of every track (L36 (2), (3), (11))",
            "dark instant pan: uncrowded resolved star tracks, class (b) (L36 (2))",
            "dark instant pan: largest flux-normalised std/mean of the uncrowded tracks of classes \
             (b, c) (L36 (2), (3))",
        ] {
            assert!(checks.iter().any(|m| m == metric), "{metric}: {checks:?}");
        }
        let pan = row(&g, "dark instant pan: largest");
        assert_eq!(pan.get("value"), Some(&0.0104.into()));
        // Point 8 lies below 8 codes: reported only. No label repeats its prefix.
        assert!(!checks.iter().any(|m| m.contains("point 8")));
        let reported = metrics(&g.diagnostics);
        for metric in [
            "pan_display_relative_std_max",
            "pan_relative_std_max",
            "night_start.pan_display_relative_std_max",
            "night_start.night_detections",
            "night_start.classes.b.size",
            "classes.c.gated_relative_std_max",
            "o_u16_t.clock_held_input_relative_std_max",
            "o_u16_t.flux_normalised_clock_held_input_relative_std_max",
            "classes.c.crowded_tracks",
            "classes.c.crowded_relative_std_max",
            "night_start.classes.b.flux_normalised_relative_std_max",
            "classes.b.field_relative_std_max",
            "focal_length_px",
            "night_start.bodies_in_view",
            "dark instant point 8.source_contrast_codes",
            "night start point 7.still_std",
            "night start point 7.pan_input_relative_std",
            "night start point 7.pan_isolated_relative_std",
            "dark instant point 3.pan_isolated_flux_normalised_relative_std",
            "L33 dark instant pan: largest undivided std/mean of classes (b, c), all tracks",
            "dark instant class (b): largest flux-normalised composite input over all its tracks",
        ] {
            assert!(reported.iter().any(|m| m == metric), "{metric}");
        }
        // L33's value, 10.906 % on the crowded track, stands next to the gate.
        let l33 = g
            .diagnostics
            .iter()
            .find(|r| {
                r.get("metric").and_then(Json::as_str)
                    == Some("L33 dark instant pan: largest undivided std/mean of classes (b, c), all tracks")
            })
            .unwrap();
        assert_eq!(l33.get("value"), Some(&0.10906.into()));
        for m in checks.iter().chain(&reported) {
            assert!(!m.contains("night start.night_start"), "{m}");
            assert!(!m.contains("point.") && !m.contains("point ?"), "{m}");
        }
    }

    #[test]
    fn u16_dark_instant_flag_frames_and_count() {
        let j = passing();
        // L33 (1): the measured tick must be the chosen tick, eligible, with the sun below -20°
        // and Kiesel down, and every frame in [t, t + 600]; 300 stars are needed there.
        for (path, value) in [
            ("tick", Json::from(9)),
            ("darkest_tick", 9.into()),
            ("first_eligible_tick", 9.into()),
            ("last_eligible_tick", 7.into()),
            ("darkest_sun_elevation_deg", (-19.99).into()),
            ("darkest_kiesel_altitude_deg", 0.5.into()),
            ("first_frame_tick", 7.into()),
            ("last_frame_tick", 609.into()),
            ("night_detections", 299.into()),
            ("noon_detections", 1.into()),
            ("zenith_radiance", 1.1e-8.into()),
        ] {
            assert_eq!(status(&set(&j, path, value)), "fail", "{path}");
        }
        assert_eq!(status(&set(&j, "last_frame_tick", 608.into())), "pass");
        // The margin is L33's 600 ticks, not the probe's parameter, and the eligible ticks run
        // from the night's first tick to 600 ticks before its last (round 3 review, F2): a probe
        // built with another margin fails both flags, even when its report is consistent.
        for (path, value) in [
            ("eligibility_margin_ticks", Json::from(599)),
            ("eligibility_margin_ticks", 1.into()),
            ("eligibility_margin_ticks", 601.into()),
            ("night_first_tick", 5.into()),
            ("night_last_tick", 608.into()),
            ("night_last_tick", 610.into()),
        ] {
            assert_eq!(status(&set(&j, path, value)), "fail", "{path}");
        }
        let short = set(
            &set(&j, "eligibility_margin_ticks", 599.into()),
            "night_last_tick",
            608.into(),
        );
        let g = evaluated(&short);
        assert_eq!(g.status(), "fail");
        let failed: Vec<_> = g
            .checks
            .iter()
            .filter(|r| r.get("pass") == Some(&false.into()))
            .filter_map(|r| r.get("metric").and_then(Json::as_str))
            .collect();
        assert_eq!(
            failed,
            [
                "L33 dark instant: measured tick is the chosen eligible tick (sun below -20°, \
                 Kiesel down)",
                "L33 dark instant: measured frames within [t, t + 600]",
            ]
        );
        for path in [
            "first_eligible_tick",
            "darkest_kiesel_altitude_deg",
            "last_frame_tick",
            "night_detections",
            "night_first_tick",
            "night_last_tick",
            "eligibility_margin_ticks",
        ] {
            assert_eq!(
                status(&set(&j, path, Json::Null)),
                "not_measurable",
                "{path}"
            );
        }
    }

    #[test]
    fn u16_pins_the_reach_the_focal_length_and_the_image() {
        let j = passing();
        // L36 (11): the evaluator pins the 5 px reach and f = 540/tan 30° = 935.3 px at 1080p,
        // at both instants and for every planetary point, as it pins the 600-tick margin.
        assert!((focal_px() - 935.307_436_087).abs() < 1e-6);
        for prefix in ["", "night_start."] {
            for (key, value) in [
                ("crowding_reach_px", Json::from(4.99)),
                ("crowding_reach_px", 5.01.into()),
                ("focal_length_px", 935.3.into()),
                ("focal_length_px", (focal_px() * 2.).into()),
                ("image_size_px.1", 720.into()),
                ("image_size_px.0", 1080.into()),
            ] {
                let path = format!("{prefix}{key}");
                assert_eq!(status(&set(&j, &path, value)), "fail", "{path}");
            }
            for key in ["crowding_reach_px", "focal_length_px", "image_size_px"] {
                let path = format!("{prefix}{key}");
                assert_eq!(
                    status(&set(&j, &path, Json::Null)),
                    "not_measurable",
                    "{path}"
                );
            }
        }
        for path in [
            "planetary_points.0.focal_length_px",
            "darkest_planetary_points.1.focal_length_px",
        ] {
            assert_eq!(status(&set(&j, path, 900.into())), "fail", "{path}");
            assert_eq!(
                status(&set(&j, path, Json::Null)),
                "not_measurable",
                "{path}"
            );
        }
        // The value as the probe computes it, to rounding.
        let probe = 0.5 * 1080. / (std::f64::consts::FRAC_PI_3 * 0.5).tan();
        assert_eq!(status(&set(&j, "focal_length_px", probe.into())), "pass");
    }

    #[test]
    fn u16_still_counts_the_larger_of_both_instants() {
        let j = passing();
        let limit = 1. / 255.;
        assert_eq!(status(&set(&j, "still_std_max", limit.into())), "pass");
        for path in ["still_std_max", "night_start.still_std_max"] {
            assert_eq!(
                status(&set(&j, path, (limit + 1e-6).into())),
                "fail",
                "{path}"
            );
            assert_eq!(
                status(&set(&j, path, Json::Null)),
                "not_measurable",
                "{path}"
            );
        }
    }

    #[test]
    fn u16_population_minima_count_the_uncrowded_tracks() {
        let j = passing();
        // Fewer than 10 uncrowded resolved tracks: the pan is not measurable and U16 fails, even
        // with 12 class (b) tracks in all.
        let few = set(&j, "classes.b", class(&[0.0104; 9], &[0.01, 0.01, 0.01]));
        assert_eq!(status(&few), "fail");
        let g = evaluated(&few);
        assert_eq!(
            row(&g, "dark instant pan: largest").get("pass"),
            Some(&Json::Null)
        );
        assert_eq!(
            row(&g, "dark instant pan: uncrowded resolved").get("value"),
            Some(&9.into())
        );
        // Uncrowded (b) and (c) together need half of the complete star tracks: 18 of 36 is enough,
        // 18 of 37 not; the crowded tracks do not count towards it.
        for (all, expected) in [(36, "pass"), (37, "fail"), (0, "fail")] {
            assert_eq!(
                status(&set(&j, "classes.complete_tracks", all.into())),
                expected,
                "{all}"
            );
        }
        // Without the classes nothing is measured.
        assert_eq!(status(&set(&j, "classes", Json::Null)), "not_measurable");
    }

    #[test]
    fn u16_pan_gates_the_uncrowded_tracks_flux_normalised() {
        let j = passing();
        // An uncrowded track above 2 % fails the pan; exactly 2 % passes.
        for class in ["b", "c"] {
            for (value, expected) in [(0.02, "pass"), (0.0201, "fail")] {
                let path = format!("classes.{class}.tracks.0.gated_flux_normalised_relative_std");
                assert_eq!(status(&set(&j, &path, value.into())), expected, "{class}");
            }
            // An undefined value of an uncrowded track leaves the largest one unknown.
            let path = format!("classes.{class}.tracks.0.gated_flux_normalised_relative_std");
            assert_eq!(
                status(&set(&j, &path, Json::Null)),
                "not_measurable",
                "{class}"
            );
        }
        // A crowded track is reported, not gated, whatever its value or an undefined one; so is
        // L33's undivided value of the class.
        for path in [
            "classes.c.tracks.8.gated_flux_normalised_relative_std",
            "classes.b.tracks.11.gated_flux_normalised_relative_std",
        ] {
            assert_eq!(status(&set(&j, path, 0.5.into())), "pass", "{path}");
            assert_eq!(status(&set(&j, path, Json::Null)), "pass", "{path}");
        }
        assert_eq!(
            status(&set(&j, "classes.b.gated_relative_std_max", 0.5.into())),
            "pass"
        );
        // An uncrowded track becomes crowded: its value leaves the gate.
        let moved = set(
            &set(
                &j,
                "classes.c.tracks.1.gated_flux_normalised_relative_std",
                0.03.into(),
            ),
            "classes.c.tracks.1.crowded",
            true.into(),
        );
        assert_eq!(status(&moved), "pass");
        // An empty class (c) gates nothing; class (a) is reported in branch 2.
        let empty = set(&j, "classes.c", class(&[], &[]));
        assert_eq!(
            status(&set(&empty, "classes.complete_tracks", 18.into())),
            "pass"
        );
        assert_eq!(
            status(&set(
                &j,
                "classes.a.tracks.0.gated_flux_normalised_relative_std",
                0.5.into()
            )),
            "pass"
        );
    }

    #[test]
    fn u16_pan_is_not_measurable_without_crowding_and_field_factor_data() {
        let j = passing();
        for (path, value) in [
            // A track without its crowding, in any class.
            ("classes.b.tracks.3.crowded", Json::Null),
            ("classes.a.tracks.0.crowded", Json::Null),
            ("classes.c.tracks.9.crowded", "no".into()),
            // An uncrowded track without the field factor's data.
            ("classes.c.tracks.2.field_relative_std", Json::Null),
            ("classes.a.tracks.1.field_relative_std", f64::NAN.into()),
            // A list that does not hold every track of its class.
            ("classes.b.size", 13.into()),
            ("classes.c.tracks", Json::Null),
        ] {
            let g = evaluated(&set(&j, path, value));
            assert_eq!(g.status(), "not_measurable", "{path}");
            assert_eq!(
                row(&g, "dark instant pan: crowding").get("pass"),
                Some(&Json::Null),
                "{path}"
            );
        }
        // A crowded track needs no field-factor data.
        assert_eq!(
            status(&set(
                &j,
                "classes.c.tracks.9.field_relative_std",
                Json::Null
            )),
            "pass"
        );
        // A round-3 report, with L33's keys only, is not measurable under L36.
        let mut round_3 = passing();
        for class in ["a", "b", "c"] {
            round_3 = set(&round_3, &format!("classes.{class}.tracks"), Json::Null);
        }
        assert_eq!(status(&round_3), "not_measurable");
    }

    #[test]
    fn u16_o_u16_t_branches_decide_class_a_on_uncrowded_flux_normalised_values() {
        let j = passing();
        // Branch 1 at either instant: the flux-normalised T-undone value above 2 % puts the
        // uncrowded class (a) tracks into the gate on the composite input; the crowded (a) track
        // at 7 % stays reported.
        for path in [
            "o_u16_t.flux_normalised_t_undone_relative_std_max",
            "night_start.o_u16_t.flux_normalised_t_undone_relative_std_max",
        ] {
            let gated = set(&j, path, 0.0201.into());
            assert_eq!(status(&gated), "fail", "{path}");
            let calm = set(
                &gated,
                "classes.a.tracks.0.gated_flux_normalised_relative_std",
                0.019.into(),
            );
            let calm = set(
                &calm,
                "classes.a.tracks.1.gated_flux_normalised_relative_std",
                0.019.into(),
            );
            let calm = set(
                &calm,
                "classes.a.tracks.2.gated_flux_normalised_relative_std",
                0.019.into(),
            );
            assert_eq!(status(&calm), "pass", "{path}");
            let point = set(&calm, "planetary_points.0.pan_class", "a".into());
            assert_eq!(
                status(&set(
                    &point,
                    "planetary_points.0.pan_input_flux_normalised_relative_std",
                    0.03.into()
                )),
                "fail",
                "{path}"
            );
        }
        // L33's undivided values above 2 % decide nothing.
        for path in [
            "o_u16_t.t_undone_relative_std_max",
            "o_u16_t.clock_held_input_relative_std_max",
        ] {
            assert_eq!(status(&set(&j, path, 0.05.into())), "pass", "{path}");
        }
        // Branch 3: the clock-held repeat above 2 %, incomplete, undefined or missing at either
        // instant; or O-U16-T missing: the lead decides, U16 is not judged.
        for (path, value) in [
            (
                "o_u16_t.flux_normalised_clock_held_input_relative_std_max",
                Json::from(0.0201),
            ),
            (
                "night_start.o_u16_t.flux_normalised_clock_held_input_relative_std_max",
                0.0201.into(),
            ),
            (
                "o_u16_t.flux_normalised_clock_held_undefined_tracks",
                1.into(),
            ),
            (
                "night_start.o_u16_t.flux_normalised_clock_held_tracks",
                4.into(),
            ),
            ("o_u16_t.flux_normalised_clock_held_tracks", 6.into()),
            (
                "o_u16_t.flux_normalised_clock_held_input_relative_std_max",
                Json::Null,
            ),
            ("o_u16_t.uncrowded_class_a_tracks", Json::Null),
            ("o_u16_t", Json::Null),
            ("night_start.o_u16_t", Json::Null),
            // Uncrowded class (a) tracks that keep T > 0 but no T-undone value, or no count of
            // them: branch 1 can be neither taken nor ruled out.
            (
                "o_u16_t.flux_normalised_t_undone_relative_std_max",
                Json::Null,
            ),
            (
                "night_start.o_u16_t.flux_normalised_t_undone_relative_std_max",
                f64::NAN.into(),
            ),
            ("o_u16_t.flux_normalised_t_undone_tracks", Json::Null),
        ] {
            assert_eq!(status(&set(&j, path, value)), "not_measurable", "{path}");
        }
        // Fewer than five uncrowded class (a) tracks: all of them are repeated.
        let three = set(
            &set(&j, "o_u16_t.uncrowded_class_a_tracks", 3.into()),
            "o_u16_t.flux_normalised_clock_held_tracks",
            3.into(),
        );
        assert_eq!(status(&three), "pass");
        assert_eq!(
            status(&set(
                &three,
                "o_u16_t.flux_normalised_clock_held_tracks",
                2.into()
            )),
            "not_measurable"
        );
        // No uncrowded class (a) track keeps T > 0 in all frames: the clock-held repeat decides.
        let opaque = set(
            &set(&j, "o_u16_t.flux_normalised_t_undone_tracks", 0.into()),
            "o_u16_t.flux_normalised_t_undone_relative_std_max",
            Json::Null,
        );
        assert_eq!(status(&opaque), "pass");
        assert_eq!(
            status(&set(
                &opaque,
                "o_u16_t.flux_normalised_clock_held_input_relative_std_max",
                0.0201.into()
            )),
            "not_measurable"
        );
        // Without uncrowded class (a) tracks at both instants there is nothing to decide.
        let none = Json::object()
            .with("uncrowded_class_a_tracks", 0)
            .with("flux_normalised_t_undone_relative_std_max", Json::Null)
            .with(
                "flux_normalised_clock_held_input_relative_std_max",
                Json::Null,
            );
        let j = set(
            &set(&j, "o_u16_t", none.clone()),
            "night_start.o_u16_t",
            none,
        );
        assert_eq!(status(&j), "pass");
    }

    #[test]
    fn u16_points_follow_the_8_code_rule_their_class_and_their_crowding() {
        let j = passing();
        for (path, value) in [
            // A gated point's still under the clipped-centre rule and its gated pan value.
            (
                "planetary_points.0.still_read_std",
                Json::from(1. / 255. + 1e-6),
            ),
            (
                "planetary_points.0.pan_input_flux_normalised_relative_std",
                0.0201.into(),
            ),
            (
                "darkest_planetary_points.0.still_read_std",
                (1. / 255. + 1e-6).into(),
            ),
            (
                "darkest_planetary_points.0.pan_shot_flux_normalised_relative_std",
                0.0201.into(),
            ),
            // At least one uncrowded point gated at the night start: the 8 codes are the larger
            // of both steps (L36 (6)), and a crowded point does not count.
            ("planetary_points.0.on_off_codes_max", 7.99.into()),
            ("planetary_points.0.crowded", true.into()),
            ("planetary_points", Json::Array(Vec::new())),
        ] {
            assert_eq!(status(&set(&j, path, value)), "fail", "{path}");
        }
        for (path, value) in [
            // The centre value of a clipped core, the undivided values and the shot of a class (c)
            // point are reported; so is the input of a class (b) point.
            ("planetary_points.0.still_std", Json::from(0.5)),
            ("planetary_points.0.pan_input_relative_std", 0.5.into()),
            (
                "planetary_points.0.pan_shot_flux_normalised_relative_std",
                0.5.into(),
            ),
            (
                "darkest_planetary_points.0.pan_input_flux_normalised_relative_std",
                0.5.into(),
            ),
            // L33's Rec. 709 step below 8 codes with a channel step of 46: still gated.
            ("darkest_planetary_points.0.on_off_codes", 2.into()),
            // Class (a) stays reported in branch 2.
            ("darkest_planetary_points.0.pan_class", "a".into()),
            // A crowded point keeps its still gate and reports its pan.
            ("darkest_planetary_points.0.crowded", true.into()),
        ] {
            assert_eq!(status(&set(&j, path, value)), "pass", "{path}");
        }
        let crowded = set(&j, "darkest_planetary_points.0.crowded", true.into());
        for (path, expected) in [
            (
                "darkest_planetary_points.0.pan_shot_flux_normalised_relative_std",
                "pass",
            ),
            ("darkest_planetary_points.0.still_read_std", "fail"),
        ] {
            assert_eq!(status(&set(&crowded, path, 0.5.into())), expected, "{path}");
        }
        // Point 8 (2 codes, still 0.5, pan 50 %) is reported; with exactly 8 codes it is gated.
        let eight = set(&j, "darkest_planetary_points.1.on_off_codes_max", 8.into());
        assert_eq!(status(&eight), "fail");
        let calm = set(
            &eight,
            "darkest_planetary_points.1.still_read_std",
            0.into(),
        );
        assert_eq!(status(&calm), "fail");
        let calm = set(
            &calm,
            "darkest_planetary_points.1.pan_input_flux_normalised_relative_std",
            0.02.into(),
        );
        assert_eq!(status(&calm), "pass");
        for (path, value) in [
            ("planetary_points", Json::Null),
            ("darkest_planetary_points", Json::Null),
            // The only night start point of unknown contrast or crowding: the minimum is not
            // measurable.
            ("planetary_points.0.on_off_codes_max", Json::Null),
            ("planetary_points.0.crowded", Json::Null),
            ("planetary_points.0.field_relative_std", Json::Null),
            ("darkest_planetary_points.0.on_off_codes_max", Json::Null),
            ("darkest_planetary_points.0.pan_class", Json::Null),
            ("darkest_planetary_points.0.still_read_std", Json::Null),
        ] {
            assert_eq!(status(&set(&j, path, value)), "not_measurable", "{path}");
        }
        // A gated point next to one of unknown contrast meets the minimum.
        let two = set(
            &j,
            "planetary_points",
            Json::Array(vec![
                point(7, 255., "c", 0.003, 0.019),
                Json::object()
                    .with("body", 5)
                    .with("focal_length_px", focal_px()),
            ]),
        );
        let g = evaluated(&two);
        assert_eq!(
            row(&g, "night start: uncrowded points").get("pass"),
            Some(&true.into())
        );
        assert_eq!(g.status(), "not_measurable");
    }
}
