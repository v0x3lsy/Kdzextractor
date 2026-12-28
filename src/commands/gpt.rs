use std::fs;
use std::path::Path;

use crate::cli::{has_help, parse_options, OptSpec};
use crate::error::{Error, Result};
use crate::format::gpt::parse_gpt;

const HELP: &str = "\
Usage: kdzextractor gpt -f FILE

Inspect the GPT (GUID partition table) of a disk image.

Options:
  -f, --file FILE   image file to inspect
  -h, --help        show this help
";

pub fn run(args: &[String]) -> Result<()> {
    if has_help(args) {
        print!("{HELP}");
        return Ok(());
    }
    let parsed = parse_options(args, &[OptSpec::value(Some('f'), "file")])?;
    let path = match parsed.value("file") {
        Some(path) => path,
        None => parsed
            .positionals
            .first()
            .map(String::as_str)
            .ok_or_else(|| Error::Usage("missing required option --file".into()))?,
    };
    if parsed.positionals.len() > 1
        || (parsed.value("file").is_some() && !parsed.positionals.is_empty())
    {
        return Err(Error::Usage("unexpected extra positional argument".into()));
    }

    let data = fs::read(Path::new(path)).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed reading image {path}: {err}"),
        ))
    })?;
    let gpt = parse_gpt(&data).map_err(|err| Error::Format(err.0))?;
    print!("{}", gpt.display());
    Ok(())
}
