//! Cargo's rustc wrapper for the separately linked reference release.
//! Keep Cargo's crate, version and feature distinction, including transitive crates.
use std::process::Command;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let mut compiler = Command::new(args.next().expect("rustc path from Cargo"));
    for mut arg in args {
        if arg
            .to_str()
            .is_some_and(|s| s.starts_with("metadata=") || s.starts_with("-Cmetadata="))
        {
            arg.push("_paired_reference");
        }
        compiler.arg(arg);
    }
    let status = compiler.status().expect("run reference rustc");
    std::process::exit(status.code().unwrap_or(1));
}
