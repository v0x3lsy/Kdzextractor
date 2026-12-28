use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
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

    const WINDOW: u64 = 8 * 1024 * 1024;
    let read_error = |err: std::io::Error| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed reading image {path}: {err}"),
        ))
    };
    let mut file = File::open(Path::new(path)).map_err(read_error)?;
    let file_len = file.metadata().map_err(read_error)?.len();

    let mut head = vec![0u8; file_len.min(WINDOW) as usize];
    file.read_exact(&mut head).map_err(read_error)?;
    let gpt = match parse_gpt(&head) {
        Ok(gpt) => gpt,
        Err(head_err) => {
            if file_len <= WINDOW {
                return Err(Error::Format(head_err.0));
            }
            let tail_len = WINDOW as usize;
            let mut tail = vec![0u8; tail_len];
            file.seek(SeekFrom::Start(file_len - WINDOW))
                .map_err(read_error)?;
            file.read_exact(&mut tail).map_err(read_error)?;
            parse_gpt(&tail).map_err(|_| Error::Format(head_err.0))?
        }
    };
    print!("{}", gpt.display());
    Ok(())
}
