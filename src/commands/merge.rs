use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::cli::{has_help, parse_options, OptSpec};
use crate::error::{Error, Result};

const HELP: &str = "\
Usage: kdzextractor merge -f FILE -p PREFIX [-d DIR] [-b BYTES]

Merge numbered <PREFIX>_<LBA>.bin files into a single raw image.

Options:
  -f, --file FILE        output image file
  -p, --prefix PREFIX    file name prefix (e.g. system, boot)
  -d, --dir DIR          directory containing files (default: .)
  -b, --block-size N     bytes per LBA block (default: 512)
  -h, --help             show this help
";

pub fn run(args: &[String]) -> Result<()> {
    if has_help(args) {
        print!("{HELP}");
        return Ok(());
    }

    let parsed = parse_options(
        args,
        &[
            OptSpec::value(Some('f'), "file"),
            OptSpec::value(Some('p'), "prefix"),
            OptSpec::value(Some('d'), "dir"),
            OptSpec::value(Some('b'), "block-size"),
        ],
    )?;
    if !parsed.positionals.is_empty() {
        return Err(Error::Usage(format!(
            "unexpected positional argument \"{}\"",
            parsed.positionals[0]
        )));
    }
    let output = parsed.require_value("file")?;
    let prefix = parsed.require_value("prefix")?;
    let dir = Path::new(parsed.value("dir").unwrap_or("."));
    let block_size = match parsed.value("block-size") {
        Some(raw) => raw
            .parse::<u64>()
            .map_err(|_| Error::Usage(format!("bad block size \"{raw}\"")))?,
        None => 512,
    };
    if block_size == 0 {
        return Err(Error::Usage("block size must be non-zero".into()));
    }

    let mut files: Vec<(u64, PathBuf)> = Vec::new();
    let scan_prefix = format!("{prefix}_");
    for entry in fs::read_dir(dir).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed reading directory {}: {err}", dir.display()),
        ))
    })? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix(&scan_prefix) else {
            continue;
        };
        let Some(number) = rest.strip_suffix(".bin") else {
            continue;
        };
        let Ok(lba) = number.parse::<u64>() else {
            continue;
        };
        files.push((lba, entry.path()));
    }
    if files.is_empty() {
        return Err(Error::Format(format!(
            "no {prefix}_<LBA>.bin files found in {}",
            dir.display()
        )));
    }
    files.sort_by_key(|(lba, _)| *lba);

    let min_lba = files[0].0;
    let mut out = File::create(output)?;
    let mut max_end = 0u64;
    for (lba, path) in &files {
        let offset = lba
            .checked_sub(min_lba)
            .and_then(|delta| delta.checked_mul(block_size))
            .ok_or_else(|| Error::Format("offset overflow while merging".into()))?;
        let mut input = File::open(path)?;
        let length = input.metadata()?.len();
        println!(
            "[+] Writing {} to {} at offset {}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            output,
            offset
        );
        out.seek(SeekFrom::Start(offset))?;
        let mut remaining = length;
        let mut buffer = [0u8; 65536];
        while remaining > 0 {
            let take = (remaining as usize).min(buffer.len());
            input.read_exact(&mut buffer[..take])?;
            out.write_all(&buffer[..take])?;
            remaining -= take as u64;
        }
        max_end = max_end.max(
            offset
                .checked_add(length)
                .ok_or_else(|| Error::Format("size overflow while merging".into()))?,
        );
    }
    out.set_len(max_end)?;
    out.flush()?;
    Ok(())
}
