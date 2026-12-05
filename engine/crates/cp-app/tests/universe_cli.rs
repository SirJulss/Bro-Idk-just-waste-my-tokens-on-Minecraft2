use cp_app::cli::{Command, Subcommand, parse, usage};
use cp_app::universe::options::UniverseArgs;
use std::ffi::OsString;

#[test]
fn nested_command_reaches_universe_with_all_its_arguments() {
    let command = parse(["universe", "bench", "--acceptance"].map(OsString::from)).unwrap();
    assert_eq!(command, Command::Universe(UniverseArgs::Acceptance));
    let error =
        parse(["universe", "bench", "--acceptance", "extra"].map(OsString::from)).unwrap_err();
    assert_eq!(error.command, Some(Subcommand::Universe));
    assert!(usage(None).contains("cpe universe run|shot|bench|probe"));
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
    let Command::Universe(UniverseArgs::Tour { bodies, out }) = tour(&[]).unwrap() else {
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
        Command::Universe(UniverseArgs::Tour {
            bodies: Some(vec!["cinder".into(), "cubeplanet:ignis".into()]),
            out: "my-tour".into()
        })
    );
    for args in [
        &["--bodies"][..],
        &["--bodies", "cinder,"],
        &["--out"],
        &["--route", "night"],
        &["--frames", "2"],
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
