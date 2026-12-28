pub mod gpt;
pub mod image2chunks;
pub mod merge;
pub mod mkdz;
pub mod mkkdz;
pub mod undz;
pub mod unkdz;

use crate::error::{Error, Result};

const MAIN_HELP: &str = "\
kdzextractor - standalone LG KDZ/DZ firmware tools

Usage: kdzextractor <command> [options]

Commands:
  unkdz          list/extract LG KDZ archives
  mkkdz          rebuild LG KDZ archives
  undz           list/extract LG DZ archives and slices
  mkdz           rebuild LG DZ archives
  image2chunks   split raw images into DZ chunk files
  merge          merge numbered image pieces into one file
  gpt            inspect a GPT disk image

Run 'kdzextractor <command> --help' for command-specific options.
";

pub fn run(args: &[String]) -> Result<()> {
    if args.is_empty() {
        print!("{MAIN_HELP}");
        return Ok(());
    }
    let command = args[0].as_str();
    let rest = &args[1..];
    match command {
        "-h" | "--help" | "help" => {
            print!("{MAIN_HELP}");
            Ok(())
        }
        "-V" | "--version" => {
            println!("kdzextractor {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => run_command(other, rest),
    }
}

pub fn command_from_argv0(argv0: &str) -> Option<&'static str> {
    let base = argv0.rsplit(['/', '\\']).next().unwrap_or(argv0);
    let stem = base.strip_suffix(".exe").unwrap_or(base);
    match stem {
        "unkdz" => Some("unkdz"),
        "mkkdz" => Some("mkkdz"),
        "undz" => Some("undz"),
        "mkdz" => Some("mkdz"),
        "image2chunks" => Some("image2chunks"),
        "merge" | "mergerboot" | "mergersystem" => Some("merge"),
        "gpt" => Some("gpt"),
        _ => None,
    }
}

pub fn run_command(command: &str, rest: &[String]) -> Result<()> {
    match command {
        "unkdz" => self::unkdz::run(rest),
        "mkkdz" => self::mkkdz::run(rest),
        "undz" => self::undz::run(rest),
        "mkdz" => self::mkdz::run(rest),
        "image2chunks" => self::image2chunks::run(rest),
        "merge" => self::merge::run(rest),
        "gpt" => self::gpt::run(rest),
        other => Err(Error::Usage(format!("unknown command \"{other}\""))),
    }
}
