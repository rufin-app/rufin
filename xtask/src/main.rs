//! Development and packaging commands behind the `just` recipes: generated files, lint, Android
//! and package builds, and release checks. Run `cargo run -p xtask -- --help` for the list.
#![allow(clippy::print_stderr, clippy::print_stdout, clippy::string_slice)]

use std::env;
use std::error::Error;

mod android;
mod generate;
mod i18n;
mod lint;
mod media;
mod packaged_playback;
mod process;
mod release;
mod rpm;
mod verify;
mod windows_i18n;
mod windows_installer;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return Err("missing command".into());
    }

    match args.remove(0).as_str() {
        "android" => android::run(args),
        "generate" => generate::run(args),
        "lint" => lint::run(args),
        "release" => release::run(args),
        "verify" => verify::run(args),
        "-h" | "--help" => {
            print_usage();
            Ok(())
        }
        command => Err(format!("unknown command: {command}").into()),
    }
}

fn print_usage() {
    eprintln!(
        "Usage:
  cargo run --locked -p xtask -- android build stable|development|nightly
  cargo run --locked -p xtask -- android install
  cargo run --locked -p xtask -- generate fastlane
  cargo run --locked -p xtask -- generate flatpak-sources [--check]
  cargo run --locked -p xtask -- generate i18n-template [--check] [--output PATH]
  cargo run --locked -p xtask -- generate windows-installer STAGE_DIR LOCALE_DIR MAKENSIS OUTPUT_DIR VERSION PROJECT_NAME DISPLAY_NAME APP_ID COMMAND_NAME
  cargo run --locked -p xtask -- generate windows-uninstaller STAGE_DIR LOCALE_DIR MAKENSIS VERSION PROJECT_NAME DISPLAY_NAME APP_ID COMMAND_NAME
  cargo run --locked -p xtask -- generate media-verification-files OUTPUT
  cargo run --locked -p xtask -- generate rpm-srpm TAG --output PATH
  cargo run --locked -p xtask -- lint BASE
  cargo run --locked -p xtask -- release prepare VERSION SUMMARY
  cargo run --locked -p xtask -- release notes [--base TAG] [--target REV] VERSION SUMMARY
  cargo run --locked -p xtask -- release update-flathub-manifest --manifest PATH TAG
  cargo run --locked -p xtask -- verify package-layout ROOT [PREFIX] [APP_ID]
  cargo run --locked -p xtask -- verify packaged-playback EXECUTABLE
  cargo run --locked -p xtask -- verify release-metadata TAG
  cargo run --locked -p xtask -- verify release-tag TAG"
    );
}

pub(crate) fn parse_check_flag(args: Vec<String>, usage: &str) -> Result<Option<bool>> {
    let mut check = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            "-h" | "--help" => {
                eprintln!("{usage}");
                return Ok(None);
            }
            _ => return Err(format!("unexpected argument: {arg}").into()),
        }
    }
    Ok(Some(check))
}
