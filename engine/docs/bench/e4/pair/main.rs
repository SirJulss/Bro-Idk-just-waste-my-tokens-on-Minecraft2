//! Both releases use their production CLI and renderer in one process (L15).
use std::{ffi::OsString, path::PathBuf};

fn main() {
    let mut args = std::env::args_os().skip(1);
    let output = PathBuf::from(args.next().expect("paired output directory"));
    std::fs::create_dir_all(&output).expect("create output directory");
    let args: Vec<_> = args.collect();
    for (name, old) in [
        ("old-1", true),
        ("new-1", false),
        ("new-2", false),
        ("old-2", true),
    ] {
        let path = output.join(format!("{name}.json"));
        let command = args
            .iter()
            .cloned()
            .chain([OsString::from("--out"), path.into_os_string()]);
        let mut writer = std::io::stdout();
        if old {
            reference::run(&reference::cli::parse(command).unwrap(), &mut writer).unwrap();
        } else {
            current::run(&current::cli::parse(command).unwrap(), &mut writer).unwrap();
        }
    }
}
