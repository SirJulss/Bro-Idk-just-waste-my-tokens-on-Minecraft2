use super::*;
use cp_render::settings::Penumbra;
use std::fs;
use toml::Value;

#[test]
fn the_five_presets_match_the_quality_table_and_never_request_rt() {
    use Penumbra::*;
    for (i, tier) in Tier::ALL.into_iter().enumerate() {
        let s = Settings::for_tier(tier).unwrap();
        assert_eq!(
            s.plants.map(|p| (p.radius_m, p.density)),
            [
                None,
                None,
                Some((64., 1.)),
                Some((96., 1.55)),
                Some((192., 2.))
            ][i]
        );
        let r = s.render;
        assert_eq!(r.tier, Some(tier));
        assert!(!r.custom);
        assert_eq!(r.cascades, [1, 2, 3, 4, 5][i]);
        assert_eq!(r.shadow_size, [1024, 1536, 2048, 2048, 4096][i]);
        assert_eq!(r.shadow_range_m, [64., 192., 384., 768., 1536.][i]);
        assert_eq!(r.far_cascade_period, [1, 1, 2, 1, 1][i]);
        assert_eq!(r.penumbra, [Fixed, Fixed, Blocker, Pcss, Pcss][i]);
        assert_eq!(r.contact_steps, [0, 8, 16, 24, 32][i]);
        assert_eq!(r.contact_range_m, 50.);
        assert_eq!(r.gtao_directions, [0, 2, 4, 4, 8][i]);
        assert_eq!(r.gtao_half, [true, true, true, false, false][i]);
        assert_eq!(r.clipmap_levels, [2, 3, 4, 4, 4][i]);
        assert_eq!(r.clipmap_size, [128, 128, 128, 128, 192][i]);
        assert_eq!(
            r.froxels,
            [
                [0; 3],
                [80, 45, 32],
                [160, 90, 64],
                [160, 90, 128],
                [320, 180, 128]
            ][i]
        );
        assert_eq!(r.limb_divisor, [4, 2, 2, 1, 1][i]);
        assert_eq!(r.limb_steps, [24, 32, 48, 48, 96][i]);
        assert_eq!(r.bloom, i > 0);
        assert_eq!(r.render_scale, [0.7, 0.85, 1., 1., 1.33][i]);
        assert!(r.clouds && r.haze_blur && s.vsync);
        assert_eq!((s.frame_limit, s.fov_deg), (0, 60.));
        assert_eq!(
            s.exposure,
            ExposureSettings {
                middle_grey: 0.18,
                max_gain: 1024.,
                enclosed_below: 0.2,
                open_above: 0.3,
                emission: 4.
            }
        );
        assert_eq!(
            s.ray_tracing,
            RayTracing {
                enabled: false,
                rays_per_pixel: 1.,
                bounces: if tier == Tier::Maximum { 2 } else { 1 },
                denoise: Denoise::Spatiotemporal,
                resolution: 0.5,
                range_m: 256.,
                as_update: AsUpdate::OnChange,
                n: None
            }
        );
    }
}

fn parse(source: &str) -> SettingsFile {
    SettingsFile::parse(source, Tier::Medium).unwrap()
}

#[test]
fn omitted_values_follow_the_suggestion_and_custom_overlays_the_selected_tier() {
    let medium = Settings::for_tier(Tier::Medium).unwrap();
    assert_eq!(parse("").settings(), medium);
    let custom = parse("[graphics]\ntier='custom'\n[graphics.custom]\nbloom=false\n").settings();
    assert_eq!(
        custom.render,
        RenderSettings {
            custom: true,
            bloom: false,
            ..medium.render
        }
    );

    let s = parse(
        r#"
        [graphics]
        tier="high"
        shadows="ultra"
        ambient_occlusion="off"
        volumetrics="medium"
        render_scale=1.5
        dynamic_resolution=false
        frame_limit=120
        vsync=false
        fov_deg=90
        clouds=false
        haze_blur=false
        [graphics.custom]
        contact_steps=12
        clipmap_size=192
        penumbra="fixed"
        [graphics.ray_tracing]
        enabled=true
        rays_per_pixel=0.25
        bounces=4
        denoise="temporal"
        resolution=1
        range_m=2048
        as_update="every_n"
        n=3
    "#,
    )
    .settings();
    let r = s.render;
    assert_eq!(r.tier, Some(Tier::High));
    assert!(r.custom);
    assert_eq!(
        (r.cascades, r.shadow_range_m, r.penumbra, r.contact_steps),
        (4, 768., Penumbra::Fixed, 12)
    );
    assert_eq!(
        (r.gtao_directions, r.clipmap_size, r.froxels),
        (0, 192, [80, 45, 32])
    );
    assert_eq!((r.render_scale, s.frame_limit, s.fov_deg), (1.5, 120, 90.));
    assert!(!r.dynamic_resolution && !r.clouds && !r.haze_blur && !s.vsync);
    assert_eq!(
        s.ray_tracing,
        RayTracing {
            enabled: true,
            rays_per_pixel: 0.25,
            bounces: 4,
            denoise: Denoise::Temporal,
            resolution: 1.,
            range_m: 2048.,
            as_update: AsUpdate::EveryN,
            n: Some(3)
        }
    );
}

#[test]
fn feature_overrides_do_not_switch_the_whole_preset() {
    let s = parse("[graphics]\nshadows='off'\nambient_occlusion='maximum'\nvolumetrics='off'")
        .settings();
    let r = s.render;
    assert_eq!(r.tier, Some(Tier::Medium));
    assert_eq!((r.cascades, r.contact_steps, r.froxels), (0, 0, [0; 3]));
    assert_eq!((r.gtao_directions, r.gtao_half), (8, false));
    assert_eq!((r.clipmap_levels, r.limb_steps), (3, 32));
}

#[test]
fn invalid_options_are_rejected_even_when_their_feature_is_disabled() {
    for bad in [
        "version=2",
        "version='1'",
        "graphics=1",
        "graphics.custom=1",
        "graphics.ray_tracing=1",
        "graphics.tier='e4'",
        "graphics.shadows='custom'",
        "graphics.volumetrics=true",
        "graphics.render_scale=0.49",
        "graphics.render_scale=2.1",
        "graphics.render_scale=nan",
        "graphics.fov_deg=inf",
        "graphics.fov_deg=49",
        "graphics.fov_deg=101",
        "graphics.frame_limit=-1",
        "graphics.frame_limit=4294967296",
        "graphics.custom.cascades=6",
        "graphics.custom.shadow_size=0",
        "graphics.custom.shadow_range_m=nan",
        "graphics.custom.contact_range_m=-1",
        "graphics.custom.far_cascade_period=0",
        "graphics.custom.penumbra='bad'",
        "graphics.custom.gtao_directions=9",
        "graphics.custom.clipmap_levels=5",
        "graphics.custom.clipmap_size=193",
        "graphics.custom.froxels=[0,1,1]",
        "graphics.custom.froxels=[160,90]",
        "graphics.custom.limb_divisor=3",
        "graphics.custom.contact_steps=33",
        "graphics.custom.limb_steps=97",
        "graphics.ray_tracing.rays_per_pixel=0.24",
        "graphics.ray_tracing.rays_per_pixel=4.01",
        "graphics.ray_tracing.bounces=5",
        "graphics.ray_tracing.denoise='bad'",
        "graphics.ray_tracing.resolution=0.24",
        "graphics.ray_tracing.resolution=1.1",
        "graphics.ray_tracing.range_m=31",
        "graphics.ray_tracing.range_m=2049",
        "graphics.ray_tracing.as_update='every_n'",
        "graphics.ray_tracing.n=0",
        "graphics.ray_tracing.as_update='never'",
    ] {
        assert!(
            SettingsFile::parse(bad, Tier::High).is_err(),
            "accepted {bad}"
        );
    }
}

#[test]
fn player_and_explicit_measurement_use_different_error_policies() {
    let path = std::env::temp_dir().join(format!("cp-settings-test-{}.toml", std::process::id()));
    let high = Settings::for_tier(Tier::High).unwrap();
    let low = Settings::for_tier(Tier::Low).unwrap();
    assert_eq!(
        Settings::measurement(None, None).unwrap(),
        Settings {
            render: RenderSettings {
                dynamic_resolution: false,
                ..high.render
            },
            ..high
        }
    );
    assert_eq!(
        Settings::measurement(Some(Tier::Low), None)
            .unwrap()
            .render
            .render_scale,
        1.
    );
    assert!(Settings::measurement(Some(Tier::High), Some(&path)).is_err());
    for bad in ["bad toml", "graphics.fov_deg=-5"] {
        fs::write(&path, bad).unwrap();
        assert_eq!(
            SettingsFile::load_player_from(&path, Tier::Low)
                .unwrap()
                .settings(),
            low
        );
        let err = Settings::measurement(None, Some(&path)).unwrap_err();
        assert!(err.contains(&path.display().to_string()));
        assert_eq!(fs::read_to_string(&path).unwrap(), bad);
    }
    fs::write(
        &path,
        "[graphics]\ntier='maximum'\nframe_limit=144\ndynamic_resolution=true\n",
    )
    .unwrap();
    let measured = Settings::measurement(None, Some(&path)).unwrap();
    assert_eq!(measured.render.tier, Some(Tier::Maximum));
    assert_eq!(measured.render.render_scale, 1.);
    assert!(!measured.render.dynamic_resolution);
    fs::remove_file(&path).unwrap();
    assert!(Settings::measurement(None, Some(&path)).is_err());
    assert_eq!(
        SettingsFile::load_player_from(&path, Tier::Low)
            .unwrap()
            .settings(),
        low
    );
}

#[test]
fn exact_unedited_round_trip_and_unknowns_survive_menu_changes() {
    let source = "# Grüße\r\nversion=1\r\nextra=2026-12-17\r\n[graphics]\r\nvsync=true  # default\r\nfuture=19\r\n[graphics.custom]\r\nother={x=2}\r\n[graphics.ray_tracing]\r\nunknown=[1,2]";
    let mut profile = parse(source);
    assert_eq!(profile.to_toml().unwrap(), source);
    assert!(profile.set_graphics("fov_deg", Value::Float(101.)).is_err());
    assert_eq!(profile.to_toml().unwrap(), source);
    profile
        .set_graphics("vsync", Value::Boolean(false))
        .unwrap();
    profile
        .set_graphics("ray_tracing.enabled", Value::Boolean(true))
        .unwrap();
    let encoded = profile.to_toml().unwrap();
    let table = encoded.parse::<toml::Table>().unwrap();
    assert_eq!(
        table["extra"].as_datetime().unwrap().to_string(),
        "2026-12-17"
    );
    assert_eq!(table["graphics"]["future"].as_integer(), Some(19));
    assert_eq!(
        table["graphics"]["custom"]["other"]["x"].as_integer(),
        Some(2)
    );
    assert_eq!(
        table["graphics"]["ray_tracing"]["unknown"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let edited = parse(&encoded);
    assert_eq!(edited.settings(), profile.settings());
    assert!(!edited.settings().vsync && edited.settings().ray_tracing.enabled);
    assert_eq!(edited.to_toml().unwrap(), encoded);
}

#[test]
fn fingerprint_depends_on_effective_values_only() {
    let base = parse("").settings();
    assert_eq!(
        base.fingerprint(),
        parse("future=1\n# comment").settings().fingerprint()
    );
    for input in [
        "fov_deg=51",
        "vsync=false",
        "frame_limit=60",
        "haze_blur=false",
        "clouds=false",
        "tier='ultra'",
        "ray_tracing.denoise='off'",
        "ray_tracing.enabled=true",
        "ray_tracing.n=3\nray_tracing.as_update='every_n'",
    ] {
        let alternate = parse(&format!("[graphics]\n{input}")).settings();
        assert_ne!(base.fingerprint(), alternate.fingerprint(), "{input}");
    }
}

#[test]
fn bundle_rejects_bad_rows_even_if_they_are_not_selected() {
    let source = include_str!("../../../../content/base/render/tiers.toml");
    let base = Tiers::parse(source).unwrap();
    let high = base.resolve(Tier::High, &toml::Table::new()).unwrap();
    for (old, new) in [
        ("[tiers.low]", "[tiers.unknown]"),
        ("radius_m = 64.0", "radius_m = 12.0"),
        ("density = 1.55", "density = nan"),
        ("shadow_size = 4096", "shadow_size = 0"),
        ("enabled = false", "enabled = true"),
        ("bounces = 2", "bounces = 7"),
        ("denoise = \"spatiotemporal\"", "denoise = 1"),
        ("middle_grey = 0.18", "middle_grey = 0.0"),
        ("open_above = 0.3", "open_above = 0.2"),
        ("emission = 4.0", "emission = nan"),
        ("max_gain = 1024.0", "max_gain = inf"),
        ("clipmap_size = 192", "misspelled_size = 192"),
    ] {
        let changed = source.replacen(old, new, 1);
        assert!(Tiers::parse(&changed).is_err(), "accepted {new}");
    }
    let different = Tiers::parse(&source.replace("emission = 4.0", "emission = 2.5")).unwrap();
    let adjusted = different.resolve(Tier::High, &toml::Table::new()).unwrap();
    assert_eq!(adjusted.exposure.emission, 2.5);
    assert_ne!(adjusted.fingerprint(), high.fingerprint());
}

#[test]
fn menu_overwrites_the_selected_group_without_erasing_other_preferences() {
    let mut profile = parse(
        r#"
        [graphics]
        tier="high"
        shadows="off"
        frame_limit=60
        [graphics.custom]
        contact_steps=2
        bloom=false
        future=true
        [graphics.ray_tracing]
        enabled=true
    "#,
    );
    profile
        .set_graphics("shadows", Value::String("ultra".into()))
        .unwrap();
    let changed = profile.settings();
    assert_eq!(changed.render.contact_steps, 24);
    assert_eq!(changed.render.cascades, 4);
    assert!(!changed.render.bloom);
    profile
        .set_graphics("tier", Value::String("maximum".into()))
        .unwrap();
    let selected = profile.settings();
    assert_eq!(
        selected.render,
        Settings::for_tier(Tier::Maximum).unwrap().render
    );
    assert!(selected.ray_tracing.enabled);
    assert_eq!(selected.frame_limit, 60);
    let output = profile.to_toml().unwrap();
    assert_eq!(
        output.parse::<toml::Table>().unwrap()["graphics"]["custom"]["future"].as_bool(),
        Some(true)
    );
    assert_eq!(parse(&output).settings(), selected);
}

#[test]
fn menu_accepts_all_rows_and_saves_the_result_to_disk() {
    let mut profile = parse("");
    for (key, value) in [
        ("tier", Value::String("low".into())),
        ("render_scale", Value::Float(0.5)),
        ("dynamic_resolution", Value::Boolean(false)),
        ("frame_limit", Value::Integer(120)),
        ("vsync", Value::Boolean(false)),
        ("fov_deg", Value::Float(100.)),
        ("shadows", Value::String("ultra".into())),
        ("ambient_occlusion", Value::String("medium".into())),
        ("volumetrics", Value::String("high".into())),
        ("clouds", Value::Boolean(false)),
        ("haze_blur", Value::Boolean(false)),
        ("ray_tracing.enabled", Value::Boolean(true)),
    ] {
        let before = profile.settings();
        profile.set_graphics(key, value).unwrap();
        assert_ne!(before, profile.settings(), "{key}");
    }
    let path = std::env::temp_dir().join(format!("cp-settings-menu-{}.toml", std::process::id()));
    profile.save(&path).unwrap();
    let loaded = SettingsFile::load_player_from(&path, Tier::High).unwrap();
    assert_eq!(loaded.settings(), profile.settings());
    assert_eq!(loaded.to_toml().unwrap(), profile.to_toml().unwrap());
    fs::remove_file(path).unwrap();
}

#[test]
fn all_interval_endpoints_and_remaining_ray_query_modes_are_valid() {
    let s = parse(
        r#"
        [graphics]
        render_scale=2
        fov_deg=50
        [graphics.ray_tracing]
        rays_per_pixel=4
        bounces=0
        denoise='off'
        resolution=0.25
        range_m=32
        as_update='every_frame'
    "#,
    )
    .settings();
    assert_eq!(s.render.render_scale, 2.);
    assert_eq!(s.fov_deg, 50.);
    let rt = s.ray_tracing;
    assert!(!rt.enabled);
    assert_eq!(
        (rt.rays_per_pixel, rt.bounces, rt.resolution, rt.range_m),
        (4., 0, 0.25, 32.)
    );
    assert_eq!(rt.denoise.id(), "off");
    assert_eq!(rt.as_update.id(), "every_frame");
}

#[test]
fn numerically_equivalent_profile_spellings_have_one_effective_hash() {
    let high = Settings::for_tier(Tier::High).unwrap();
    for value in ["1", "1.0", "1.00000000001"] {
        let s = parse(&format!("[graphics]\ntier='high'\nrender_scale={value}\n")).settings();
        assert_eq!(s.fingerprint(), high.fingerprint(), "{value}");
        assert_eq!(s, high);
    }
}

#[test]
fn own_scale_shows_each_tier_as_live_play_starts_and_never_matches_a_native_report() {
    use crate::universe::governor::{Governor, Mode};
    let own = |tier| Settings::measurement_at(Some(tier), None, ScalePolicy::Own).unwrap();
    for (tier, scale) in Tier::ALL.into_iter().zip([0.7, 0.85, 1., 1., 1.33]) {
        let native = Settings::measurement(Some(tier), None).unwrap();
        let kept = own(tier);
        assert_eq!(native.render.render_scale, 1.);
        assert_eq!(kept.render.render_scale, scale);
        assert!(!kept.render.dynamic_resolution);
        let live = Governor::new(Settings::for_tier(tier).unwrap().render, Mode::Live);
        assert_eq!(live.current().settings.render_scale, scale);
        for mode in [Mode::Measurement, Mode::Deterministic] {
            let governor = Governor::new(kept.render, mode).at_requested_scale();
            assert_eq!(governor.current().settings, kept.render);
        }
        // Only the scale and its policy differ, in the report and in the fingerprint.
        assert_ne!(native.fingerprint(), kept.fingerprint());
        assert_eq!(native.report().at("scale_policy"), None);
        assert_eq!(
            kept.report().at("scale_policy").and_then(Json::as_str),
            Some("own")
        );
        let mut back = kept;
        back.render.render_scale = 1.;
        back.scale = ScalePolicy::Native;
        assert_eq!(back, native);
    }
    // A player file above 100 % with dynamic resolution starts at 100 %, as in live play.
    let path = std::env::temp_dir().join(format!("cp-own-scale-{}.toml", std::process::id()));
    for (dynamic, scale) in [(true, 1.), (false, 1.5)] {
        let text = format!("[graphics]\nrender_scale=1.5\ndynamic_resolution={dynamic}\n");
        fs::write(&path, text).unwrap();
        let s = Settings::measurement_at(None, Some(&path), ScalePolicy::Own).unwrap();
        assert_eq!(s.render.render_scale, scale);
    }
    fs::remove_file(&path).unwrap();
}

#[test]
fn invalid_known_fields_are_errors_even_if_a_second_table_overrides_them() {
    for source in [
        "graphics.render_scale='bad'\ngraphics.custom.render_scale=1.0",
        "graphics.clouds=1\ngraphics.custom.clouds=true",
        "graphics.custom.bounces=5\ngraphics.ray_tracing.bounces=1",
    ] {
        assert!(SettingsFile::parse(source, Tier::High).is_err(), "{source}");
    }
}

#[test]
fn report_round_trips_every_resolved_field_and_ray_update_policy() {
    use crate::json::Json;
    for tier in Tier::ALL {
        let s = Settings::measurement(Some(tier), None).unwrap();
        let text = s.report().render();
        let json = Json::parse(&text).unwrap();
        assert_eq!(json.render(), text);
        assert_eq!(json.at("tier").and_then(Json::as_str), Some(tier.id()));

        let expected = format!("{:016x}", s.clouds_hash);
        assert_eq!(
            json.at("clouds_hash").and_then(Json::as_str),
            Some(expected.as_str())
        );
        let mut different = s;
        different.clouds_hash ^= 1;
        assert_ne!(s.fingerprint(), different.fingerprint());
        assert_eq!(json.at("ray_tracing.n"), Some(&Json::Null));
        assert_eq!(json.at("render_scale").and_then(Json::as_f64), Some(1.));
        assert_eq!(
            json.at("dynamic_resolution").and_then(Json::as_bool),
            Some(false)
        );
        assert_eq!(
            json.at("froxels.2").and_then(Json::as_i64),
            Some(i64::from(s.render.froxels[2]))
        );
        assert_eq!(
            json.at("exposure.middle_grey")
                .and_then(Json::as_f64)
                .unwrap() as f32,
            s.exposure.middle_grey
        );
        for (root, keys) in [
            (
                "",
                "tier custom render_scale dynamic_resolution cascades shadow_size shadow_range_m far_cascade_period penumbra contact_steps contact_range_m gtao_directions gtao_half clipmap_levels clipmap_size froxels limb_divisor limb_steps bloom clouds clouds_hash haze_blur exposure ray_tracing frame_limit vsync fov_deg",
            ),
            (
                "exposure",
                "middle_grey max_gain enclosed_below open_above emission",
            ),
            (
                "ray_tracing",
                "enabled rays_per_pixel bounces denoise resolution range_m as_update n",
            ),
        ] {
            let object = json.at(root).unwrap();
            assert_eq!(
                object.as_object().unwrap().len(),
                keys.split_whitespace().count()
            );
            for key in keys.split_whitespace() {
                assert!(object.get(key).is_some(), "missing {root}.{key}");
            }
        }
    }
    let rt = parse("[graphics.ray_tracing]\nas_update='every_n'\nn=3\nenabled=true").settings();
    let json = Json::parse(&rt.report().render()).unwrap();
    assert_eq!(
        json.at("ray_tracing.enabled").and_then(Json::as_bool),
        Some(true)
    );
    assert_eq!(
        json.at("ray_tracing.as_update").and_then(Json::as_str),
        Some("every_n")
    );
    assert_eq!(json.at("ray_tracing.n").and_then(Json::as_i64), Some(3));
}
