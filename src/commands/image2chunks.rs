use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::checksum::{crc32_update, Md5};
use crate::cli::{has_help, parse_options, OptSpec};
use crate::error::{Error, Result};
use crate::ext4::scan_ext4;
use crate::format::dz::{ChunkHeader, DZ_CHUNK_SIZE};
use crate::format::params::Params;
use crate::zlib::ZlibEncoder;

const HELP: &str = "\
Usage: kdzextractor image2chunks [-h] (-e | -s | -p) <image(s)>

Split raw partition images into LG DZ .chunk files.

Options:
  -e, --ext4     read the ext4 block allocation bitmap (recommended for ext4)
  -s, --sparse   use SEEK_DATA/SEEK_HOLE (Unix only)
  -p, --probe    scan for all-zero blocks (portable)
  -h, --help     show this help
";

const MAX_CHUNK_BYTES: u64 = 128 * 1024 * 1024;
const SEEK_DATA: i32 = 3;
const SEEK_HOLE: i32 = 4;

#[derive(Clone)]
struct ImageParams {
    block_shift: u32,
    unit_size: u64,
    start_lba: u64,
    last_wipe: u64,
    dev: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Strategy {
    Ext4,
    Sparse,
    Probe,
}

struct ChunkPlan {
    target_addr: u64,
    data_offset: u64,
    data_len: u64,
    trim_count: u64,
    data_blocks: u64,
}

pub fn run(args: &[String]) -> Result<()> {
    if has_help(args) {
        print!("{HELP}");
        return Ok(());
    }

    let parsed = parse_options(
        args,
        &[
            OptSpec::flag(Some('e'), "ext4"),
            OptSpec::flag(Some('s'), "sparse"),
            OptSpec::flag(Some('p'), "probe"),
        ],
    )?;

    let modes = parsed.has("ext4") as u8 + parsed.has("sparse") as u8 + parsed.has("probe") as u8;
    if modes != 1 {
        return Err(Error::Usage(
            "exactly one of --ext4, --sparse or --probe is required".into(),
        ));
    }
    let strategy = if parsed.has("ext4") {
        Strategy::Ext4
    } else if parsed.has("sparse") {
        Strategy::Sparse
    } else {
        Strategy::Probe
    };
    if parsed.positionals.is_empty() {
        return Err(Error::Usage("no image files specified".into()));
    }

    for name in &parsed.positionals {
        process_image(Path::new(name), strategy)?;
    }
    Ok(())
}

fn process_image(path: &Path, strategy: Strategy) -> Result<()> {
    let params_path = PathBuf::from(format!("{}.params", path.display()));
    let params = Params::load(&params_path).map_err(|err| {
        Error::Io(std::io::Error::new(
            err_kind(&err),
            format!(
                "failed opening parameter file for {}: {err}",
                path.display()
            ),
        ))
    })?;
    if params.u64_or("phantom", 0)? != 0 {
        println!("[!] {} is a phantom slice, skipping!", path.display());
        return Ok(());
    }
    let params = load_params(&params)?;

    let mut source = File::open(path).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed opening image file {}: {err}", path.display()),
        ))
    })?;
    let file_len = source.metadata()?.len();

    let dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| Error::Usage(format!("invalid image path {}", path.display())))?;
    let (stem, base_prefix) = split_name(&file_name);

    let plans = match strategy {
        Strategy::Ext4 => plan_ext4(&mut source, file_len, &params)?,
        Strategy::Sparse => plan_sparse(&mut source, file_len, &params)?,
        Strategy::Probe => plan_probe(&mut source, file_len, &params)?,
    };

    for plan in &plans {
        let chunk_name = format!("{base_prefix}{}.bin", plan.target_addr);
        let empty = plan.trim_count.saturating_sub(plan.data_blocks);
        println!("[+] Compressing {file_name} to {chunk_name} ({empty} empty blocks)");
        write_chunk(
            &mut source,
            &dir,
            &stem,
            &chunk_name,
            plan,
            params.dev,
            params.unit_size,
        )?;
    }
    println!("[+] done\n");
    Ok(())
}

fn err_kind(err: &Error) -> std::io::ErrorKind {
    match err {
        Error::Io(io) => io.kind(),
        _ => std::io::ErrorKind::InvalidData,
    }
}

fn split_name(file_name: &str) -> (String, String) {
    match file_name.rfind('.') {
        Some(pos) => (
            file_name[..pos].to_string(),
            format!("{}_", &file_name[..pos]),
        ),
        None => (String::new(), "_".to_string()),
    }
}

fn load_params(params: &Params) -> Result<ImageParams> {
    let block_shift = params.require_u64("blockShift")?;
    if block_shift >= 63 {
        return Err(Error::Format(format!(
            "invalid blockShift value: {block_shift}"
        )));
    }
    let block_shift = block_shift as u32;
    let unit_size = 1u64 << block_shift;
    let start_lba = params.require_u64("startLBA")?;
    let end_lba = params.require_u64("endLBA")?;
    let last_wipe = params.require_u64("lastWipe")?;
    let dev = params.require_u64("dev")?;
    if dev > u32::MAX as u64 {
        return Err(Error::Format("dev value is too large".into()));
    }
    if start_lba > end_lba {
        return Err(Error::Format(format!(
            "startLBA ({start_lba}) is greater than endLBA ({end_lba})"
        )));
    }
    let _ = end_lba;
    Ok(ImageParams {
        block_shift,
        unit_size,
        start_lba,
        last_wipe,
        dev: dev as u32,
    })
}

fn check_plan_fields(plan: &ChunkPlan) -> Result<()> {
    for (name, value) in [
        ("targetAddr", plan.target_addr),
        ("trimCount", plan.trim_count),
        ("targetSize", plan.data_len),
    ] {
        if value > u32::MAX as u64 {
            return Err(Error::Format(format!(
                "{name} value {value} does not fit in 32 bits"
            )));
        }
    }
    Ok(())
}

fn write_chunk(
    source: &mut File,
    out_dir: &Path,
    slice_name: &str,
    chunk_name: &str,
    plan: &ChunkPlan,
    dev: u32,
    _unit_size: u64,
) -> Result<()> {
    check_plan_fields(plan)?;
    let out_path = out_dir.join(format!("{chunk_name}.chunk"));
    let mut out = File::create(&out_path)?;
    out.write_all(&[0u8; DZ_CHUNK_SIZE])?;

    source.seek(SeekFrom::Start(plan.data_offset))?;
    let mut md5 = Md5::new();
    let mut crc = 0u32;
    let compressed_size;
    {
        let mut encoder = ZlibEncoder::new(&mut out)?;
        let mut remaining = plan.data_len;
        let mut buffer = vec![0u8; 65536];
        while remaining > 0 {
            let take = (remaining as usize).min(buffer.len());
            source.read_exact(&mut buffer[..take]).map_err(|err| {
                Error::Io(std::io::Error::new(
                    err.kind(),
                    format!("failed reading image data for {chunk_name}: {err}"),
                ))
            })?;
            md5.update(&buffer[..take]);
            crc = crc32_update(crc, &buffer[..take]);
            encoder.write(&buffer[..take])?;
            remaining -= take as u64;
        }
        compressed_size = encoder.finish()?;
    }
    if compressed_size > u32::MAX as u64 {
        return Err(Error::Format(format!(
            "compressed chunk {chunk_name} is too large ({compressed_size} bytes)"
        )));
    }
    let digest = md5.finalize();
    let header = ChunkHeader {
        slice_name: slice_name.to_string(),
        chunk_name: chunk_name.to_string(),
        target_size: plan.data_len as u32,
        data_size: compressed_size as u32,
        md5: digest,
        target_addr: plan.target_addr as u32,
        trim_count: plan.trim_count as u32,
        dev,
        crc32: crc,
    };
    let raw = header.to_bytes()?;
    out.seek(SeekFrom::Start(0))?;
    out.write_all(&raw)?;
    out.flush()?;
    Ok(())
}

fn make_plan(
    params: &ImageParams,
    target_addr: u64,
    data_offset: u64,
    data_len: u64,
    trim_count: u64,
) -> Result<ChunkPlan> {
    let data_blocks = data_len / params.unit_size;
    let trim_count = trim_count.max(data_blocks);
    let plan = ChunkPlan {
        target_addr,
        data_offset,
        data_len,
        trim_count,
        data_blocks,
    };
    check_plan_fields(&plan)?;
    Ok(plan)
}

fn plan_from_units(units: &[bool], params: &ImageParams, image_len: u64) -> Result<Vec<ChunkPlan>> {
    let total_units = units.len();
    let Some(first_data) = units.iter().position(|&data| data) else {
        return Ok(Vec::new());
    };
    let unit = params.unit_size;
    let max_blocks = (MAX_CHUNK_BYTES / unit).max(1);
    let mut plans = Vec::new();

    let mut cursor = 0usize;
    let mut is_first = true;
    loop {
        if is_first {
            cursor = 0;
        } else {
            while cursor < total_units && !units[cursor] {
                cursor += 1;
            }
            if cursor >= total_units {
                break;
            }
        }
        let data_start = cursor;
        let mut data_end = data_start.max(first_data);
        if is_first {
            data_end = first_data;
        }
        while data_end < total_units && units[data_end] {
            data_end += 1;
        }
        if is_first && data_end == first_data {
            data_end = first_data;
        }
        if data_end <= data_start {
            if cursor >= total_units {
                break;
            }
            cursor += 1;
            is_first = false;
            continue;
        }

        let mut seg_start = data_start;
        while seg_start < data_end {
            let seg_end = (seg_start + max_blocks as usize).min(data_end);
            let data_blocks = (seg_end - seg_start) as u64;
            let data_len = data_blocks * unit;
            let target_addr = params.start_lba + seg_start as u64;
            let data_offset = seg_start as u64 * unit;
            let trim_count = if seg_end < data_end {
                data_blocks
            } else {
                let mut hole_end = seg_end;
                while hole_end < total_units && !units[hole_end] {
                    hole_end += 1;
                }
                if hole_end >= total_units {
                    params
                        .last_wipe
                        .saturating_sub(target_addr)
                        .max(data_blocks)
                } else {
                    data_blocks + (hole_end - seg_end) as u64
                }
            };
            let clamped_len = if data_offset >= image_len {
                0
            } else {
                data_len.min(image_len - data_offset)
            };
            if clamped_len != data_len {
                return Err(Error::Format(format!(
                    "image is shorter than expected for chunk at LBA {target_addr}"
                )));
            }
            plans.push(make_plan(
                params,
                target_addr,
                data_offset,
                data_len,
                trim_count,
            )?);
            seg_start = seg_end;
        }
        if data_end >= total_units {
            break;
        }
        cursor = data_end;
        is_first = false;
    }

    Ok(plans)
}

fn plan_ext4(source: &mut File, file_len: u64, params: &ImageParams) -> Result<Vec<ChunkPlan>> {
    let map = scan_ext4(source, file_len)?;
    if map.block_size % params.unit_size != 0 {
        return Err(Error::Unsupported(format!(
            "ext4 block size {} is not a multiple of device block size {}",
            map.block_size, params.unit_size
        )));
    }
    let ratio = map.block_size / params.unit_size;
    let total_units = map.total_blocks.saturating_mul(ratio);
    let total_units_usize = usize::try_from(total_units)
        .map_err(|_| Error::Unsupported("ext4 image is too large".into()))?;
    let mut units = vec![false; total_units_usize];
    for (index, &allocated) in map.allocated.iter().enumerate() {
        if allocated {
            let start = index as u64 * ratio;
            for offset in 0..ratio {
                if let Some(slot) = units.get_mut((start + offset) as usize) {
                    *slot = true;
                }
            }
        }
    }
    let fs_size = map
        .total_blocks
        .checked_mul(map.block_size)
        .ok_or_else(|| Error::Format("ext4 size overflow".into()))?;
    plan_from_units(&units, params, fs_size.min(file_len))
}

fn plan_probe(source: &mut File, file_len: u64, params: &ImageParams) -> Result<Vec<ChunkPlan>> {
    let unit = params.unit_size;
    let total_units = file_len.div_ceil(unit);
    let total_units_usize = usize::try_from(total_units)
        .map_err(|_| Error::Unsupported("image is too large to probe".into()))?;
    let padded_len = align_up(file_len, unit);
    source.seek(SeekFrom::Start(0))?;
    let mut units = vec![false; total_units_usize];
    let mut buffer = vec![0u8; unit as usize];
    for slot in units.iter_mut() {
        let mut filled = 0usize;
        while filled < buffer.len() {
            let count = source.read(&mut buffer[filled..])?;
            if count == 0 {
                break;
            }
            filled += count;
        }
        buffer[filled..].fill(0);
        *slot = buffer.iter().any(|&byte| byte != 0);
    }
    plan_from_units(&units, params, padded_len)
}

#[cfg(unix)]
fn lseek_raw(file: &File, offset: u64, whence: i32) -> i64 {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
    }
    unsafe { lseek(file.as_raw_fd(), offset as i64, whence) }
}

#[cfg(not(unix))]
fn lseek_raw(_file: &File, _offset: u64, _whence: i32) -> i64 {
    -1
}

fn align_up(value: u64, unit: u64) -> u64 {
    if unit == 0 {
        return value;
    }
    value
        .checked_add(unit - 1)
        .map(|sum| sum & !(unit - 1))
        .unwrap_or(value)
}

fn plan_sparse(source: &mut File, file_len: u64, params: &ImageParams) -> Result<Vec<ChunkPlan>> {
    if !cfg!(unix) {
        return Err(Error::Unsupported(
            "SEEK_DATA/SEEK_HOLE is not available on this platform; use --ext4 or --probe".into(),
        ));
    }
    let unit = params.unit_size;
    let shift = params.block_shift;
    let eof = file_len;
    let mut plans = Vec::new();
    let mut current = 0u64;
    let mut target_addr = params.start_lba;

    while current < eof {
        let hole_raw = lseek_raw(source, current, SEEK_HOLE);
        let mut hole = if hole_raw < 0 {
            eof
        } else {
            align_up(hole_raw as u64, unit)
        };
        hole = hole.min(eof);
        if hole < current {
            hole = current;
        }

        let mut next;
        let mut trim_count;
        let capped = hole.saturating_sub(current) >= MAX_CHUNK_BYTES;
        if capped {
            hole = current + MAX_CHUNK_BYTES;
            next = hole;
            trim_count = (next - current) >> shift;
        } else {
            let next_raw = if hole >= eof {
                -1
            } else {
                lseek_raw(source, hole, SEEK_DATA)
            };
            if next_raw < 0 {
                next = eof;
                trim_count = params.last_wipe.saturating_sub(target_addr);
            } else {
                next = (next_raw as u64) & !(unit - 1);
                if next < current {
                    next = current;
                }
                trim_count = (next - current) >> shift;
            }
        }

        let data_len = hole - current;
        let data_blocks = data_len >> shift;
        if trim_count < data_blocks {
            trim_count = data_blocks;
        }
        plans.push(make_plan(
            params,
            target_addr,
            current,
            data_len,
            trim_count,
        )?);

        if next <= current {
            if capped {
                current = hole;
                target_addr = params.start_lba + (current >> shift);
                continue;
            }
            break;
        }
        let _ = data_blocks;
        current = next;
        target_addr = params.start_lba + (current >> shift);
        if target_addr > u32::MAX as u64 {
            return Err(Error::Format("LBA exceeds 32-bit target address".into()));
        }
    }

    Ok(plans)
}
