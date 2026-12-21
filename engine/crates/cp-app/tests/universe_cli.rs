use cp_app::cli::{Command, Subcommand, parse, usage};
use cp_app::content_check::Pack;
use cp_app::universe::options::UniverseArgs;
use std::ffi::OsString;

#[test]
fn nested_command_reaches_universe_with_all_its_arguments() {
    let command = parse(["universe", "bench", "--acceptance"].map(OsString::from)).unwrap();
    assert_eq!(command, Command::Universe(UniverseArgs::Acceptance.into()));
    let error =
        parse(["universe", "bench", "--acceptance", "extra"].map(OsString::from)).unwrap_err();
    assert_eq!(error.command, Some(Subcommand::Universe));
    assert!(usage(None).contains("cpe universe run|shot|bench|probe"));
}

/// GELAENDE.md §8: the game reads the live pack, E4's renderer the frozen one, and
/// `--pack-set` overrides both.
#[test]
fn universe_commands_choose_their_content_pack() {
    use Pack::{Frozen, Live};
    let pack = |line: &str| {
        let args = line.split_whitespace().map(OsString::from);
        match parse(args).unwrap_or_else(|error| panic!("{line}: {error}")) {
            Command::Universe(args) => args.pack(),
            Command::UniverseE5(args) => args.pack(),
            other => panic!("{line}: {other:?}"),
        }
    };
    for command in [
        "universe run",
        "universe shot --camera 48 --out a.png",
        "universe bench --route night --out a.json",
        "universe probe holes",
    ] {
        assert_eq!(pack(command), Frozen, "{command}");
        assert_eq!(pack(&format!("{command} --pack-set live")), Live);
        assert_eq!(pack(&format!("{command} --pack-set=frozen")), Frozen);
        assert_eq!(pack(&format!("{command} --e5")), Live, "{command}");
        for tier in cp_render::settings::Tier::ALL {
            let e5 = format!("{command} --e5 --tier {}", tier.id());
            assert_eq!(pack(&e5), Live, "{e5}");
            assert_eq!(pack(&format!("{e5} --pack-set frozen")), Frozen);
        }
    }
    assert_eq!(pack("universe"), Frozen);
    assert_eq!(pack("universe bench --acceptance"), Frozen);
    assert_eq!(pack("universe bench --acceptance --pack-set live"), Live);
    for bad in [
        "universe run --pack-set",
        "universe run --pack-set base",
        "universe run --pack-set live --pack-set frozen",
        "universe bench --acceptance --pack-set live --route night",
        "universe bench --e5 --guarded --pack-set live",
        "shot --scene cube --out a.png --pack-set live",
    ] {
        assert!(
            parse(bad.split_whitespace().map(OsString::from)).is_err(),
            "{bad}"
        );
    }
    assert!(usage(Some(Subcommand::Universe)).contains("--pack-set live|frozen"));
}

#[test]
fn tour_defaults_filters_and_errors() {
    let tour = |args: &[&str]| {
        parse(
            ["universe", "tour"]
                .into_iter()
                .chain(args.iter().copied())
                .map(OsString::from),
        )
    };
    let Command::Universe(args) = tour(&[]).unwrap() else {
        panic!("expected a universe command")
    };
    assert_eq!(args.pack(), Pack::Live);
    let UniverseArgs::Tour { bodies, out } = args.command else {
        panic!("expected tour")
    };
    assert!(bodies.is_none());
    assert_eq!(
        out,
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .join("tour")
    );
    assert_eq!(
        tour(&["--out", "my-tour", "--bodies", "cinder,cubeplanet:ignis"]).unwrap(),
        Command::Universe(
            UniverseArgs::Tour {
                bodies: Some(vec!["cinder".into(), "cubeplanet:ignis".into()]),
                out: "my-tour".into()
            }
            .into()
        )
    );
    for args in [
        &["--bodies"][..],
        &["--bodies", "cinder,"],
        &["--out"],
        &["--route", "night"],
        &["--frames", "2"],
        &["--pack-set", "frozen"],
    ] {
        assert!(tour(args).is_err(), "{args:?}");
    }
    assert!(usage(Some(Subcommand::Universe)).contains("tour [--bodies key,key] [--out DIR]"));
    assert_eq!(
        tour(&["--bodies=cinder,cubeplanet:ignis", "--out=my-tour"]),
        tour(&["--out", "my-tour", "--bodies", "cinder,cubeplanet:ignis"])
    );
    for args in [
        &["--out="][..],
        &["--out", ""],
        &["--bodies="],
        &["--out", "--bodies"],
        &["--bodies", "--out"],
        &["--bodies", "a,-b"],
    ] {
        assert!(tour(args).is_err(), "{args:?}");
    }
}

#[test]
fn tour_help_and_unknown_keys_exit_before_gpu_startup() {
    let run = |arg| {
        std::process::Command::new(env!("CARGO_BIN_EXE_cpe"))
            .args(["universe", "tour", arg])
            .output()
            .unwrap()
    };
    let help = run("--help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("universe tour [--bodies"));
    let bad = run("--bodies=missing");
    assert_eq!(bad.status.code(), Some(2));
    let message = String::from_utf8_lossy(&bad.stderr);
    for key in ["missing", "sonne", "kiesel", "glacia", "relikt"] {
        assert!(message.contains(key), "{message}");
    }
    assert!(!message.contains("GPU device ready"));
}
