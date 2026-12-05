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
