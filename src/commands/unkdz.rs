use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::cli::{has_help, parse_options, OptSpec};
use crate::error::{Error, Result};
use crate::format::kdz::{format_version, KdzEntry, KDZ_ENTRY_SIZE};

const HELP: &str = "\
Usage: kdzextractor unkdz -f FILE (-l | -x | -s ID) [-d DIR]

Extract or inspect an LG KDZ container.

Options:
  -f, --file FILE   KDZ file to read
  -l, --list        list embedded files
  -x, --extract     extract all embedded files
  -s, --single ID   extract a single embedded file by ID
  -d, --dir DIR     output directory (default: kdzextracted)
  -o, --out DIR     alias for --dir
  -h, --help        show this help
";

struct KdzArchive {
    path: PathBuf,
    version: u32,
    entries: Vec<KdzEntry>,
    data_start: u64,
    header_end: u64,
    has_extra: bool,
}

pub fn run(args: &[String]) -> Result<()> {
    if has_help(args) {
        print!("{HELP}");
        return Ok(());
    }

    let parsed = parse_options(
        args,
        &[
            OptSpec::value(Some('f'), "file"),
            OptSpec::flag(Some('l'), "list"),
            OptSpec::flag(Some('x'), "extract"),
            OptSpec::value(Some('s'), "single"),
            OptSpec::value(Some('d'), "dir"),
            OptSpec::value(Some('o'), "out"),
        ],
    )?;

    let modes = parsed.has("list") as u8
        + parsed.has("extract") as u8
        + parsed.value("single").is_some() as u8;
    if modes != 1 {
        return Err(Error::Usage(
            "exactly one of --list, --extract or --single is required".into(),
        ));
    }
    if !parsed.positionals.is_empty() {
        return Err(Error::Usage(format!(
            "unexpected positional argument \"{}\"",
            parsed.positionals[0]
        )));
    }

    let kdzfile = parsed.require_value("file")?;
    let outdir = parsed
        .value("dir")
        .or_else(|| parsed.value("out"))
        .unwrap_or("kdzextracted");
    let outdir = Path::new(outdir);

    let archive = KdzArchive::open(Path::new(kdzfile))?;

    if parsed.has("list") {
        println!(
            "[+] KDZ Partition List (format v{})\n=========================================",
            archive.version
        );
        for (index, entry) in archive.entries.iter().enumerate() {
            println!("{:2} : {} ({} bytes)", index, entry.name, entry.length);
        }
        return Ok(());
    }

    if let Some(single) = parsed.value("single") {
        let id = single
            .parse::<usize>()
            .map_err(|_| Error::Usage(format!("bad value \"{single}\" (must be number)")))?;
        if id >= archive.entries.len() {
            eprintln!("[!] Segment {id} is out of range!");
            return Ok(());
        }
        let entry = &archive.entries[id];
        println!(
            "[+] Extracting single partition from v{} file!\n",
            archive.version
        );
        println!(
            "[+] Extracting {} to {}",
            entry.name,
            outdir.join(&entry.name).display()
        );
        fs::create_dir_all(outdir)?;
        archive.extract_entry(id, outdir)?;
        return Ok(());
    }

    println!(
        "[+] Extracting all partitions from v{} file!\n",
        archive.version
    );
    fs::create_dir_all(outdir)?;
    for (index, entry) in archive.entries.iter().enumerate() {
        println!(
            "[+] Extracting {} to {}",
            entry.name,
            outdir.join(&entry.name).display()
        );
        archive.extract_entry(index, outdir)?;
    }
    archive.save_extra(outdir)?;
    archive.save_params(outdir)?;
    Ok(())
}

impl KdzArchive {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).map_err(|err| {
            Error::Io(std::io::Error::new(
                err.kind(),
                format!("failed opening KDZ file {}: {err}", path.display()),
            ))
        })?;
        let _ = file.metadata()?.len();

        let mut magic = [0u8; 8];
        file.read_exact(&mut magic).map_err(|_| {
            Error::Unsupported("Unsupported KDZ file format (file is too short).".into())
        })?;
        let version = format_version(&magic).ok_or_else(|| {
            Error::Unsupported(format!(
                "Unsupported KDZ file format. Received header \"{}\".",
                magic
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ))
        })?;

        let mut entries = Vec::new();
        let mut data_start = u64::MAX;
        let mut last = false;
        let mut cont = true;
        while cont {
            let mut raw = [0u8; KDZ_ENTRY_SIZE];
            file.read_exact(&mut raw)
                .map_err(|_| Error::Format("unexpected end of KDZ header list".into()))?;
            let entry = KdzEntry::parse(&raw)?;
            if entry.offset < data_start {
                data_start = entry.offset;
            }
            entries.push(entry);

            cont = !last;
            let mut next = [0u8; 1];
            let count = file.read(&mut next)?;
            if count == 0 {
                if cont {
                    return Err(Error::Format("unexpected end of KDZ header list".into()));
                }
                break;
            }
            if next[0] == 0x03 {
                last = true;
            } else if next[0] == 0x00 {
                cont = false;
            } else {
                file.seek(SeekFrom::Current(-1))?;
            }
        }
        let header_end = file.stream_position()?;
        if entries.is_empty() || data_start == u64::MAX {
            return Err(Error::Format("KDZ file contains no embedded files".into()));
        }

        let mut has_extra = false;
        if data_start > header_end + 1 {
            let check_len = data_start - header_end - 1;
            file.seek(SeekFrom::Start(header_end))?;
            let mut remaining = check_len;
            let mut buffer = [0u8; 8192];
            while remaining > 0 {
                let take = (remaining as usize).min(buffer.len());
                file.read_exact(&mut buffer[..take])?;
                if buffer[..take].iter().any(|&byte| byte != 0) {
                    has_extra = true;
                    break;
                }
                remaining -= take as u64;
            }
            if has_extra {
                eprintln!(
                    "[!] Warning: Data between headers and payload! (offsets {} to {})",
                    header_end, data_start
                );
            }
        }

        Ok(KdzArchive {
            path: path.to_path_buf(),
            version,
            entries,
            data_start,
            header_end,
            has_extra,
        })
    }

    fn extract_entry(&self, index: usize, outdir: &Path) -> Result<()> {
        let entry = &self.entries[index];
        let out_path = safe_join(outdir, &entry.name)?;
        let mut source = File::open(&self.path)?;
        source.seek(SeekFrom::Start(entry.offset))?;
        let mut output = File::create(&out_path)?;
        copy_exact(&mut source, &mut output, entry.length)?;
        Ok(())
    }

    fn save_extra(&self, outdir: &Path) -> Result<()> {
        if !self.has_extra {
            return Ok(());
        }
        let filename = outdir.join("kdz_extras.bin");
        println!("[+] Extracting extra data to {}", filename.display());
        let mut source = File::open(&self.path)?;
        source.seek(SeekFrom::Start(self.header_end))?;
        let total = self.data_start.saturating_sub(self.header_end);
        let mut output = File::create(&filename)?;
        copy_exact(&mut source, &mut output, total)?;
        Ok(())
    }

    fn save_params(&self, outdir: &Path) -> Result<()> {
        let mut params = String::new();
        params.push_str(&format!(
            "# saved parameters from the file \"{}\"\n",
            self.path.display()
        ));
        params.push_str(&format!("version={}\n", self.version));
        params.push_str(
            "# note, this is actually quite fluid, dataStart just needs to be large enough\n",
        );
        params.push_str(
            "# for headers not to overwrite data; roughly 16 bytes for overhead plus 272\n",
        );
        params.push_str("# bytes per file should be sufficient (but not match original)\n");
        params.push_str(&format!("dataStart={}\n", self.data_start));
        params.push_str("# embedded files\n");

        let mut order: Vec<(u64, usize, &str)> = self
            .entries
            .iter()
            .enumerate()
            .map(|(header, entry)| (entry.offset, header, entry.name.as_str()))
            .collect();
        order.sort_by_key(|&(offset, _, _)| offset);

        for (payload_index, &(_, header, name)) in order.iter().enumerate() {
            params.push_str(&format!("payload{payload_index}={name}\n"));
            params.push_str(&format!("payload{payload_index}head={header}\n"));
        }

        fs::write(outdir.join(".kdz.params"), params)?;
        Ok(())
    }
}

pub fn safe_join(base: &Path, name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.contains('\0')
    {
        return Err(Error::Format(format!(
            "refusing unsafe output name \"{name}\""
        )));
    }
    Ok(base.join(name))
}

pub fn copy_exact<R: Read, W: Write>(reader: &mut R, writer: &mut W, length: u64) -> Result<()> {
    let mut remaining = length;
    let mut buffer = [0u8; 65536];
    while remaining > 0 {
        let take = (remaining as usize).min(buffer.len());
        reader.read_exact(&mut buffer[..take]).map_err(|err| {
            Error::Io(std::io::Error::new(
                err.kind(),
                format!("unexpected end of file while copying: {err}"),
            ))
        })?;
        writer.write_all(&buffer[..take])?;
        remaining -= take as u64;
    }
    Ok(())
}
