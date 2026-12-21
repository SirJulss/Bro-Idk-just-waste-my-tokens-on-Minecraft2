use super::*;
use cp_render::settings::Tier;

#[test]
fn e5_g6_inspection_commands_exclude_e4_and_preserve_explicit_settings() {
    for (name, inspection) in [
        ("transfer", E5Instrument::Transfer),
        ("zoom", E5Instrument::Zoom),
        ("telescope", E5Instrument::Telescope),
        ("observer", E5Instrument::Observer),
        ("resources", E5Instrument::Resources),
    ] {
        assert_eq!(inspection.id(), name);
        assert!(request(&format!("probe {name}")).is_err());
        let args = e5(&format!("probe {name} --e5 --tier ultra"));
        assert_eq!(
            args.command,
            E5Command::Probe(E5Probe::Inspection(inspection))
        );
        assert_eq!(args.settings, E5Settings::Tier(Tier::Ultra));
        assert!(args.command.into_runtime().is_err());
    }
}

#[test]
fn own_scale_is_an_explicit_choice_of_e5_measurements_only() {
    for (input, scale) in [
        ("shot --e5 noon --tier low --out a.png", ScalePolicy::Native),
        (
            "shot --e5 noon --tier low --scale native --out a.png",
            ScalePolicy::Native,
        ),
        (
            "shot --e5 noon --tier low --scale own --out a.png",
            ScalePolicy::Own,
        ),
        (
            "shot --camera 4 --e5 --scale=own --out a.png",
            ScalePolicy::Own,
        ),
        (
            "bench --e5 --route night --scale own --out a.json",
            ScalePolicy::Own,
        ),
        (
            "probe shadows --e5 --settings a.toml --scale own",
            ScalePolicy::Own,
        ),
    ] {
        assert_eq!(e5(input).scale, scale, "{input}");
    }
    for bad in [
        "shot --camera 4 --scale own --out a.png",
        "run --e5 --scale own",
        "shot --e5 noon --scale 0.7 --out a.png",
        "shot --e5 noon --scale --out a.png",
        "bench --e5 --guarded --scale own",
    ] {
        assert!(request(bad).is_err(), "{bad}");
    }
}

#[test]
fn e5_guarded_reader_never_starts_an_acceptance_replay() {
    let args = e5("bench --e5 --guarded");
    assert_eq!(args.command, E5Command::Acceptance);
    assert!(args.command.into_e4().is_err());
    for bad in [
        "bench --guarded",
        "bench --e5 --guarded --route orbit --out file",
        "bench --e5 --guarded --tier high",
        "run --e5 --guarded",
        "bench --e5 --guarded --acceptance",
    ] {
        assert!(request(bad).is_err(), "{bad}");
    }
}

fn request(input: &str) -> Result<ParsedUniverse, UsageError> {
    parse_with_settings(input.split_whitespace().map(OsString::from))
}

fn e5(input: &str) -> E5Args {
    let ParsedUniverse::E5(args) = request(input).unwrap() else {
        panic!("lost E5 selection in {input}");
    };
    args
}

#[test]
fn e5_ui_captures_are_profile_free_and_separate_from_the_section_11_shots() {
    for (name, screen) in [
        ("flight-ui", E5Interface::Flight),
        ("graphics-ui", E5Interface::Graphics),
    ] {
        let args = e5(&format!("shot --e5 {name} --tier high --out view.png"));
        assert_eq!(args.settings, E5Settings::Tier(Tier::High));
        assert_eq!(
            args.command,
            E5Command::Shot {
                source: E5ShotSource::Interface(screen),
                out: "view.png".into(),
            }
        );
        assert_eq!(screen.id(), name);
        assert!(args.command.clone().into_e4().is_err());
        assert!(args.command.into_runtime().is_err());
        assert!(E5Shot::parse(name).is_err());
        assert_eq!(
            e5(&format!("shot --e5={name} --out view.png")).settings,
            E5Settings::Default
        );
        for extra in [
            "--camera 0",
            "--route forest --time 0",
            "--time 0",
            "--settings player.toml",
        ] {
            assert!(request(&format!("shot --e5 {name} {extra} --out view.png")).is_err());
        }
    }
}

#[test]
fn e5_night_air_takes_a_height_and_stays_out_of_the_section_11_shots() {
    let args = e5("shot --e5 night-air-3000 --out view.png");
    assert_eq!(
        args.command,
        E5Command::Shot {
            source: E5ShotSource::NightAir(3000),
            out: "view.png".into(),
        }
    );
    assert!(args.command.clone().into_e4().is_err());
    assert!(E5Shot::parse("night-air-3000").is_err());
    for name in [
        "night-air-",
        "night-air-0",
        "night-air-1.5",
        "night-air-200000",
    ] {
        assert!(request(&format!("shot --e5 {name} --out view.png")).is_err());
    }
}

#[test]
fn tree_fixture_pairs_share_a_view_and_keep_the_switch_local() {
    use TreeLeaves::{Bare, Blocks, Instances};
    for (input, leaves, path) in [
        ("shot --e5 trees", Instances, "target/e6-p4/trees.png"),
        (
            "shot --e5 trees --no-leaves",
            Bare,
            "target/e6-p4/trees-bare.png",
        ),
        ("shot --no-leaves --e5=trees --out p.png", Bare, "p.png"),
        (
            "shot --e5 trees --leaf-blocks",
            Blocks,
            "target/e6-p4/trees-blocks.png",
        ),
        ("shot --leaf-blocks --e5=trees --out p.png", Blocks, "p.png"),
    ] {
        let args = e5(input);
        assert_eq!(args.pack(), Pack::Live);
        assert_eq!(
            args.command,
            E5Command::Shot {
                source: E5ShotSource::Trees { leaves },
                out: path.into(),
            }
        );
        assert!(args.command.into_e4().is_err());
    }
    for input in [
        "shot trees",
        "shot --e5 trees --no-leaves=1",
        "shot --e5 trees --no-leaves --no-leaves",
        "shot --e5 trees --no-leaves --leaf-blocks",
        "shot --e5 trees --leaf-blocks=1",
        "shot --e5 trees --leaf-blocks --leaf-blocks",
        "shot --e5 trees --leaf-blocks --pack-set frozen",
        "shot --e5 noon --out p.png --leaf-blocks",
        "shot --camera 0 --out p.png --leaf-blocks",
        "run --e5 --leaf-blocks",
        "shot --e5 trees --camera 0",
        "shot --e5 trees --pack-set frozen",
        "shot --e5 noon --out p.png --no-leaves",
        "shot --camera 0 --out p.png --no-leaves",
        "shot --e5 noon",
        "run --e5 --no-leaves",
    ] {
        assert!(request(input).is_err(), "{input}");
    }
}

#[test]
fn tree_solo_accepts_only_live_named_templates_and_finite_orbits() {
    let input =
        "shot --e5 tree-solo --species birch --template 19 --distance 2.5 --angle 90 --light noon";
    let args = e5(input);
    assert_eq!(args.pack(), Pack::Live);
    assert!(args.command.clone().into_e4().is_err());
    assert_eq!(
        args.command,
        E5Command::Shot {
            source: E5ShotSource::TreeSolo(TreeSolo {
                species: "birch",
                template: 19,
                distance: 2.5,
                angle: 90.,
                light: TreeLight::Noon,
            }),
            out: "target/tree-solo/birch-19-2.5m-90-noon.png".into(),
        }
    );
    for species in ["oak", "spruce", "birch", "cherry", "bush", "autumn"] {
        for light in ["noon", "evening", "overcast"] {
            let args = e5(&format!(
                "shot --e5=tree-solo --species {species} --template 0 --distance 400 --angle=-90 --light {light} --out view.png"
            ));
            assert!(
                matches!(args.command, E5Command::Shot { out, .. } if out == std::path::Path::new("view.png"))
            );
        }
    }
    for (from, to) in [
        ("--light noon", ""),
        ("noon", "night"),
        ("--species birch", ""),
        ("birch", "ash"),
        ("19", "20"),
        ("2.5", "0"),
        ("2.5", "inf"),
        ("90", "NaN"),
        ("tree-solo", "trees"),
        ("tree-solo", "noon"),
        ("tree-solo", "tree-solo --no-leaves"),
        ("tree-solo", "tree-solo --pack-set frozen"),
    ] {
        let invalid = input.replace(from, to);
        assert!(request(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn e5_colours_is_a_diagnostic_of_its_own() {
    let args = e5("shot --e5 colours --out sheet.png");
    assert_eq!(
        args.command,
        E5Command::Shot {
            source: E5ShotSource::Colours,
            out: "sheet.png".into(),
        }
    );
    assert!(args.command.clone().into_e4().is_err());
    assert!(E5Shot::parse("colours").is_err());
    assert!(request("shot --e5 colours --camera 1 --out sheet.png").is_err());
}

#[test]
fn eclipse_views_are_named_live_eye_captures() {
    for name in [
        "eclipse-from-space",
        "eclipse-from-home",
        "eclipse-from-kiesel",
        "eclipse-ring-far",
        "night-approach",
    ] {
        let command = format!("shot --e5 {name} --out view.png");
        let args = e5(&command);
        assert_eq!(args.pack(), Pack::Live);
        let E5Command::Shot {
            source: E5ShotSource::Named(shot),
            ..
        } = args.command
        else {
            panic!("expected named shot {name}")
        };
        assert_eq!(shot.id(), name);
        assert!(request(&format!("{command} --pack-set frozen")).is_err());
    }
}

#[test]
fn land_diagnostics_are_named_live_only_and_do_not_claim_numbered_views() {
    for view in ["start", "valley", "pass", "cliff", "edge", "space"] {
        let name = format!("land-{view}");
        let command = format!("shot --e5 {name} --out view.png");
        let args = e5(&command);
        assert_eq!(args.pack(), Pack::Live);
        assert_eq!(
            args.command,
            e5(&format!("{command} --pack-set live")).command
        );
        let E5Command::Shot {
            source: E5ShotSource::Named(shot @ E5Shot::Land(_)),
            ..
        } = args.command
        else {
            panic!("expected terrain view {name}")
        };
        assert_eq!(shot.id(), name);
        assert!(request(&format!("{command} --pack-set frozen")).is_err());
        assert!(request(&format!("{command} --camera 0")).is_err());
    }
    assert!(request("shot --e5 land-unknown --out view.png").is_err());
}

#[test]
fn legacy_commands_keep_the_e4_preset_and_their_arguments() {
    for input in [
        "",
        "run --view telescope --route eclipse --warp 10 --start-tick 1",
        "shot --route night --time 2.5 --out a",
        "bench --route kiesel --frames 60 --check --out b",
        "bench --acceptance",
        "probe holes",
        "tour --help",
    ] {
        let legacy = parse(input.split_whitespace().map(OsString::from)).unwrap();
        assert_eq!(request(input).unwrap(), ParsedUniverse::E4(legacy.into()));
    }
    // Both renderers must address the same 49 E4 cameras, including the owner set.
    for camera in 0..49 {
        let input = format!("shot --camera {camera} --out a");
        assert_eq!(
            request(&input).unwrap(),
            ParsedUniverse::E4(
                UniverseArgs::Shot {
                    source: ShotSource::Camera(camera),
                    out: "a".into(),
                }
                .into()
            )
        );
        assert_eq!(
            e5(&format!("{input} --e5")),
            E5Args {
                scale: ScalePolicy::Native,
                pack_set: None,
                command: E5Command::Shot {
                    source: E5ShotSource::Camera(camera),
                    out: "a".into(),
                },
                settings: E5Settings::Default,
            }
        );
    }
    // A caller that only knows E4 must never silently discard the E5 selection.
    assert!(parse(["run", "--e5"].map(OsString::from)).is_err());
}

#[test]
fn g2_routes_are_runtime_names_only_after_explicit_e5_selection() {
    for (selector, runtime) in [
        (E5Route::Forest, RouteName::Forest),
        (E5Route::Orbit, RouteName::Orbit),
    ] {
        let id = selector.id();
        assert_eq!(selector.runtime(), runtime);
        assert_eq!(E5Route::Existing(runtime).id(), id);
        for input in [
            format!("run --route {id}"),
            format!("bench --route {id} --check --frames 17 --out g2.json"),
            format!("shot --route {id} --time 2.5 --out g2.png"),
        ] {
            assert!(request(&input).is_err());
            let command = e5(&format!("{input} --e5")).command;
            assert!(command.clone().into_e4().is_err());
            let resolved = command.into_runtime().unwrap();
            let route = match resolved {
                UniverseArgs::Run {
                    route: Some(route), ..
                } => route,
                UniverseArgs::Bench {
                    route,
                    frames: Some(17),
                    check: true,
                    ..
                } => route,
                UniverseArgs::Shot {
                    source: ShotSource::Route { route, time_s: 2.5 },
                    ..
                } => route,
                _ => panic!("lost G2 route or arguments in {input}"),
            };
            assert_eq!(route, runtime);
        }
        let disguised = E5Command::Bench {
            route: E5Route::Existing(runtime),
            check: false,
            frames: None,
            out: "g2.json".into(),
        };
        assert!(disguised.into_e4().is_err());
    }
    // Both routes have their own names. Neither replaces a named golden.
    assert!(
        e5("shot --e5 orbit --out g1.png")
            .command
            .into_runtime()
            .is_err()
    );
    assert!(e5("probe shadows --e5").command.into_runtime().is_err());
}

#[test]
fn every_named_view_in_section_11_is_addressable_without_a_camera_alias() {
    for id in [
        "noon",
        "dusk",
        "night",
        "cave",
        "orbit",
        "shadow-near",
        "shadow-over",
        "planets-dusk",
        "kiesel-ground",
        "kiesel-high",
        "thalassa-terminator",
        "tele-relief",
        "tele-track",
        "tele-points",
        "interplanetary",
        "map-orbit",
        "map-neighbours",
        "map-galaxy",
    ] {
        let args = e5(&format!("shot --e5 {id} --tier maximum --out f.png"));
        let E5Command::Shot {
            source: E5ShotSource::Named(shot),
            out,
        } = args.command
        else {
            panic!("expected named shot {id}");
        };
        assert_eq!(shot.id(), id);
        assert_eq!(out, PathBuf::from("f.png"));
        assert_eq!(args.settings, E5Settings::Tier(Tier::Maximum));
    }
}

#[test]
fn route_names_and_shot_names_are_separate_namespaces() {
    for id in [
        "kiesel",
        "thalassa",
        "transfer",
        "telescope",
        "zoom",
        "night",
        "eclipse",
        "observer",
        "forest",
        "orbit",
    ] {
        let bench = e5(&format!(
            "bench --route {id} --check --e5 --frames 1 --out b"
        ));
        let E5Command::Bench {
            route,
            check,
            frames,
            out,
        } = bench.command
        else {
            panic!("expected bench");
        };
        assert_eq!(route.id(), id);
        assert!(check);
        assert_eq!(frames, Some(1));
        assert_eq!(out, PathBuf::from("b"));
        assert_eq!(bench.settings, E5Settings::Default);
        assert_eq!(
            e5(&format!("shot --e5 --route {id} --time 2.5 --out f")).command,
            E5Command::Shot {
                source: E5ShotSource::Route { route, time_s: 2.5 },
                out: "f".into(),
            }
        );
    }
}

#[test]
fn omitted_start_time_is_distinct_from_explicit_tick_zero() {
    assert_ne!(
        e5("run --e5").command,
        e5("run --e5 --start-tick 0").command
    );
}

#[test]
fn explicit_high_is_distinct_from_the_viewers_default() {
    assert_eq!(e5("run --e5").settings, E5Settings::Default);
    for (name, tier) in [
        ("low", Tier::Low),
        ("medium", Tier::Medium),
        ("high", Tier::High),
        ("ultra", Tier::Ultra),
        ("maximum", Tier::Maximum),
    ] {
        let args = e5(&format!(
            "run --tier={name} --warp 100 --route forest --e5 --view map --start-tick 22"
        ));
        assert_eq!(
            args,
            E5Args {
                scale: ScalePolicy::Native,
                pack_set: None,
                settings: E5Settings::Tier(tier),
                command: E5Command::Run {
                    route: Some(E5Route::Forest),
                    warp: 100,
                    start_tick: Some(Tick(22)),
                    view: InitialView::Map,
                },
            }
        );
    }
}

#[test]
fn probes_and_measurements_pass_explicit_files_through_without_opening_them() {
    assert_eq!(
        e5("probe shadows --e5"),
        E5Args {
            scale: ScalePolicy::Native,
            pack_set: None,
            command: E5Command::Probe(E5Probe::Shadows),
            settings: E5Settings::Default,
        }
    );
    assert_eq!(
        e5("probe shimmer --settings=probe.toml --e5"),
        E5Args {
            scale: ScalePolicy::Native,
            pack_set: None,
            command: E5Command::Probe(E5Probe::Existing(ProbeName::Shimmer)),
            settings: E5Settings::File("probe.toml".into()),
        }
    );
    let file = "test settings/Überblick.toml";
    let args = [
        "shot",
        "--settings",
        file,
        "--e5=dusk",
        "--out",
        "my file.png",
    ];
    assert_eq!(
        parse_with_settings(args.map(OsString::from)).unwrap(),
        ParsedUniverse::E5(E5Args {
            scale: ScalePolicy::Native,
            pack_set: None,
            command: E5Command::Shot {
                source: E5ShotSource::Named(E5Shot::Dusk),
                out: "my file.png".into(),
            },
            settings: E5Settings::File(file.into()),
        })
    );
}

#[cfg(any(unix, windows))]
#[test]
fn non_unicode_paths_round_trip_but_names_must_be_text() {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0xdc00])
    };
    let mut image = path.clone();
    image.push(".png");
    let args = [
        "shot".into(),
        "--e5".into(),
        "night".into(),
        "--settings".into(),
        path.clone(),
        "--out".into(),
        image.clone(),
    ];
    assert_eq!(
        parse_with_settings(args).unwrap(),
        ParsedUniverse::E5(E5Args {
            scale: ScalePolicy::Native,
            pack_set: None,
            command: E5Command::Shot {
                source: E5ShotSource::Named(E5Shot::Night),
                out: image.into(),
            },
            settings: E5Settings::File(path.clone().into()),
        })
    );
    for option in ["--tier", "--route"] {
        let args = ["run".into(), "--e5".into(), option.into(), path.clone()];
        assert!(parse_with_settings(args).is_err());
    }
}

#[test]
fn a_single_leading_dash_is_valid_in_a_path_but_help_and_flags_are_not_paths() {
    assert_eq!(
        request("shot --camera 0 --out -aufnahme.png").unwrap(),
        ParsedUniverse::E4(
            UniverseArgs::Shot {
                source: ShotSource::Camera(0),
                out: "-aufnahme.png".into(),
            }
            .into()
        )
    );
    assert_eq!(
        e5("bench --e5 --route night --settings -stufe.toml --out -bericht.json"),
        E5Args {
            scale: ScalePolicy::Native,
            pack_set: None,
            command: E5Command::Bench {
                route: E5Route::Existing(RouteName::Night),
                check: false,
                frames: None,
                out: "-bericht.json".into(),
            },
            settings: E5Settings::File("-stufe.toml".into()),
        }
    );
    for bad in ["-h", "--help", "--e5", "--check", "--not-an-option", ""] {
        assert!(request(&format!("shot --camera 0 --out {bad}")).is_err());
        assert!(request(&format!("run --e5 --settings {bad}")).is_err());
    }
}

#[test]
fn invalid_or_ambiguous_measurements_are_usage_errors() {
    for input in [
        "run --tier high",
        "shot --camera 0 --settings f --out p",
        "bench --route orbit --out p",
        "probe shadows",
        "probe holes --tier high",
        "tour --e5",
        "bench --acceptance --e5",
        "bench --acceptance --route zoom --out b",
        "bench --acceptance --e5 --route night --out b",
        "run --e5 --tier low --settings f",
        "probe shadows --settings f --e5 --tier high",
        "bench --e5 --route observer --tier high --tier high --out b",
        "run --e5 --settings a --settings b",
        "shot --e5 dusk --e5 --out p",
        "shot --e5 noon --camera 1 --out p",
        "shot --route orbit --time 1 --e5 night --out p",
        "shot --e5 --camera 0 --route transfer --time 1 --out p",
        "shot --e5 --out p",
        "shot --e5= --camera 0 --out p",
        "shot --e5 orbit",
        "shot --e5 --route forest --out p",
        "shot --e5 noon --time 1 --out p",
        "shot --e5 sunrise --out p",
        "shot --e5 --camera 49 --out p",
        "shot --e5 --route orbit --time NaN --out p",
        "shot --e5 --route forest --time -1 --out p",
        "shot --e5 orbit --out --tier high",
        "shot --camera 0 --out --e5",
        "run --e5 --settings --view eye",
        "run --e5 --tier",
        "run --e5 --tier custom",
        "run --e5 --tier e4",
        "run --e5=night",
        "bench --e5 --route forest --frames 4294967296 --out b",
        "run --e5 --settings=",
        "run --e5 --warp 2",
        "bench --route orbit --frames 0 --out b --e5",
        "probe shadows --e5 --route night",
        "probe shadows --renderer universe --e5",
        "probe --e5 shadows",
        "probe shadows --e5 extra",
    ] {
        let error = request(input).expect_err(input);
        assert_eq!(error.command, Some(Subcommand::Universe), "{input}");
        assert!(!error.message.is_empty(), "{input}");
    }
}
