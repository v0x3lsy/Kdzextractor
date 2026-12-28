use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use crate::checksum::Md5;
use crate::cli::{has_help, parse_options, OptSpec};
use crate::commands::unkdz::{copy_exact, safe_join};
use crate::error::{Error, Result};
use crate::format::dz::{from_hex, ChunkHeader, DzHeader, DZ_CHUNK_SIZE};
use crate::format::params::Params;

const HELP: &str = "\
Usage: kdzextractor mkdz -f FILE (-m | -l) [-d DIR]

Rebuild an LG DZ archive from .chunk files and .dz.params.

Options:
  -f, --file FILE   output DZ file to create
  -m, --make        create the DZ file
  -l, --list        list chunks in archive order
  -d, --dir DIR     input directory (default: dzextracted)
  -h, --help        show this help
";

struct MkdChunk {
    file_name: String,
    chunk_name: String,
    raw_header: [u8; DZ_CHUNK_SIZE],
    file_size: u64,
    start: u64,
    end: u64,
    dev: u32,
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
            OptSpec::flag(Some('m'), "make"),
            OptSpec::value(Some('d'), "dir"),
        ],
    )?;

    if parsed.has("list") == parsed.has("make") {
        return Err(Error::Usage(
            "exactly one of --list or --make is required".into(),
        ));
    }
    if !parsed.positionals.is_empty() {
        return Err(Error::Usage(format!(
            "unexpected positional argument \"{}\"",
            parsed.positionals[0]
        )));
    }

    let output = parsed.require_value("file")?;
    let indir = Path::new(parsed.value("dir").unwrap_or("dzextracted"));

    let params = Params::load(&indir.join(".dz.params"))?;
    let converted = convert_dz_params(&params);
    let (block_shift, header) = build_header(&converted)?;

    let chunks = load_chunks(indir, block_shift)?;
    check_chunks(&chunks)?;

    let mut md5 = Md5::new();
    for chunk in &chunks {
        md5.update(&chunk.raw_header);
    }
    let header_md5 = md5.finalize();

    if parsed.has("list") {
        println!("[+] Found {} chunks:\n", chunks.len());
        for (index, chunk) in chunks.iter().enumerate() {
            println!("{:2} : {}", index + 1, chunk.chunk_name);
        }
        return Ok(());
    }

    let output_name = Path::new(output)
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| output.to_string());

    let mut file = File::create(output)?;
    println!("[+] Writing {} chunks to {}:\n", chunks.len(), output_name);

    let mut header = header;
    header.chunk_count = chunks.len() as u32;
    header.md5 = header_md5;
    file.write_all(&header.to_bytes()?)?;

    for chunk in &chunks {
        println!(
            "[+] Writing {} to {} ({} bytes)",
            chunk.file_name, output_name, chunk.file_size
        );
        let mut input = File::open(indir.join(&chunk.file_name))?;
        copy_exact(&mut input, &mut file, chunk.file_size)?;
    }
    file.flush()?;
    Ok(())
}

fn camelize(key: &str) -> String {
    let mut parts = key.split('_');
    let mut out = parts.next().unwrap_or("").to_string();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.extend(chars.flat_map(|c| c.to_lowercase()));
        }
    }
    out
}

fn convert_dz_params(params: &Params) -> HashMap<String, String> {
    let mut raw: HashMap<String, String> = params
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(value) = raw.remove("android_version") {
        raw.insert("androidVer".into(), value);
    }
    if let Some(value) = raw.remove("factoryversion") {
        raw.insert("version".into(), value);
    }
    raw.into_iter()
        .map(|(key, value)| (camelize(&key), value))
        .collect()
}

fn require<'a>(map: &'a HashMap<String, String>, key: &str) -> Result<&'a str> {
    map.get(key).map(String::as_str).ok_or_else(|| {
        Error::Format(format!(
            "Parameter value \"{key}\" is missing, unable to continue"
        ))
    })
}

fn parse_u32(map: &HashMap<String, String>, key: &str) -> Result<u32> {
    require(map, key)?
        .parse::<u32>()
        .map_err(|_| Error::Format(format!("parameter value for {key} is not a valid integer")))
}

fn build_header(map: &HashMap<String, String>) -> Result<(u32, DzHeader)> {
    let format_major = parse_u32(map, "formatMajor")?;
    let format_minor = parse_u32(map, "formatMinor")?;
    if format_major != 2 {
        return Err(Error::Unsupported(
            "File format version not 2, cannot continue".into(),
        ));
    }
    if format_minor != 1 {
        eprintln!(
            "[!] Warning: File appears to be a v{}.{} format file, compatibility uncertain!",
            format_major, format_minor
        );
    }

    let unknown1_vec = from_hex(require(map, "unknown1")?)?;
    if unknown1_vec.len() != 16 {
        return Err(Error::Format(
            "parameter value for unknown1 must be 32 hex characters".into(),
        ));
    }
    let unknown3_vec = from_hex(require(map, "unknown3")?)?;
    if unknown3_vec.len() != 4 {
        return Err(Error::Format(
            "parameter value for unknown3 must be 8 hex characters".into(),
        ));
    }
    let mut unknown1 = [0u8; 16];
    unknown1.copy_from_slice(&unknown1_vec);
    let mut unknown3 = [0u8; 4];
    unknown3.copy_from_slice(&unknown3_vec);

    let block_shift = parse_u32(map, "blockShift")?;
    if block_shift >= 63 {
        return Err(Error::Format(format!(
            "invalid blockShift value: {block_shift}"
        )));
    }

    let unknown5 = require(map, "unknown5")?
        .parse::<u64>()
        .map_err(|_| Error::Format("parameter value for unknown5 is not a valid integer".into()))?;

    let header = DzHeader {
        format_major,
        format_minor,
        device: require(map, "device")?.to_string(),
        version: require(map, "version")?.to_string(),
        chunk_count: 0,
        md5: [0u8; 16],
        unknown0: parse_u32(map, "unknown0")?,
        unknown1,
        unknown2: require(map, "unknown2")?.to_string(),
        build_type: require(map, "buildType")?.to_string(),
        unknown3,
        android_version: require(map, "androidVer")?.to_string(),
        old_date_code: require(map, "oldDateCode")?.to_string(),
        unknown4: parse_u32(map, "unknown4")?,
        unknown5,
    };
    Ok((block_shift, header))
}

fn load_chunks(indir: &Path, block_shift: u32) -> Result<Vec<MkdChunk>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(indir).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed reading directory {}: {err}", indir.display()),
        ))
    })? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".chunk") && entry.file_type()?.is_file() {
            names.push(name);
        }
    }
    names.sort();

    let mut chunks = Vec::with_capacity(names.len());
    for file_name in names {
        let path = safe_join(indir, &file_name)?;
        let mut file = File::open(&path)?;
        let file_size = file.metadata()?.len();
        if file_size < DZ_CHUNK_SIZE as u64 {
            return Err(Error::Format(format!(
                "chunk file {file_name} is too short to contain a DZ chunk header"
            )));
        }
        let mut raw = [0u8; DZ_CHUNK_SIZE];
        file.read_exact(&mut raw)?;
        let header = ChunkHeader::parse(&raw)?;
        let start = header.target_addr as u64;
        let data_blocks = (header.target_size as u64) >> block_shift;
        if data_blocks > header.trim_count as u64 {
            return Err(Error::Format(
                "target size is more than number of blocks to wipe?!  Inconceivable!".into(),
            ));
        }
        chunks.push(MkdChunk {
            file_name,
            chunk_name: header.chunk_name,
            raw_header: raw,
            file_size,
            start,
            end: start + header.trim_count as u64,
            dev: header.dev,
        });
    }

    chunks.sort_by_key(|chunk| {
        chunk.start
            + ((chunk.dev as u64) << 48)
            + if chunk.chunk_name.ends_with(".img") {
                1u64 << 56
            } else {
                0
            }
    });
    Ok(chunks)
}

fn check_chunks(chunks: &[MkdChunk]) -> Result<()> {
    let mut dev = -1i64;
    let mut last = 0u64;
    for chunk in chunks {
        if chunk.dev as i64 != dev {
            dev = chunk.dev as i64;
            last = 0;
        }
        if chunk.start < last {
            return Err(Error::Format(format!(
                "chunk {} overlaps!",
                chunk.chunk_name
            )));
        }
        last = chunk.end;
    }
    Ok(())
}
