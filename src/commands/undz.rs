use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::checksum::{crc32, Md5};
use crate::cli::{has_help, parse_options, OptSpec};
use crate::commands::unkdz::safe_join;
use crate::error::{Error, Result};
use crate::format::dz::{hex, ChunkHeader, DzHeader, DZ_CHUNK_SIZE, DZ_HEADER_SIZE};
use crate::format::gpt::{parse_gpt, Gpt};
use crate::zlib::inflate_zlib;

const HELP: &str = "\
Usage: kdzextractor undz -f FILE (-l | -x | -c | -s | -i) [-d DIR] [ID...]

List or extract an LG DZ archive.

Options:
  -f, --file FILE   DZ file to read
  -l, --list        list slices and chunks
  -x, --extract     extract raw chunk files (.chunk)
  -c, --chunk       extract and decompress selected chunks as data files
  -s, --single      extract whole slices as .image files
  -i, --image       extract everything into image.img
  -d, --dir DIR     output directory (default: dzextracted)
  -o, --out DIR     alias for --dir
  -h, --help        show this help
";

struct UndzChunk {
    slice_name: String,
    chunk_name: String,
    target_addr: u32,
    target_size: u32,
    data_size: u32,
    md5: [u8; 16],
    trim_count: u32,
    dev: u32,
    crc32: u32,
    raw_header: [u8; DZ_CHUNK_SIZE],
    data_offset: u64,
    messages: Vec<String>,
}

impl UndzChunk {
    fn display_name(&self) -> String {
        if self.dev > 0 {
            let prefix = char::from_u32('A' as u32 + self.dev)
                .map(|c| c.to_string())
                .unwrap_or_else(|| format!("{}", self.dev));
            format!("{prefix}.{}", self.chunk_name)
        } else {
            self.chunk_name.clone()
        }
    }

    fn target_start(&self, shift: u32) -> u64 {
        (self.target_addr as u64) << shift
    }

    #[allow(dead_code)]
    fn target_size(&self) -> u32 {
        self.target_size
    }
}

struct UndzSlice {
    index: Option<usize>,
    name: String,
    start: u64,
    end: u64,
    chunks: Vec<usize>,
}

struct UndzFile {
    path: PathBuf,
    header: DzHeader,
    shift_lba: u32,
    chunks: Vec<UndzChunk>,
    slices: Vec<UndzSlice>,
    slice_by_name: HashMap<String, usize>,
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
            OptSpec::flag(Some('c'), "chunk"),
            OptSpec::flag(Some('s'), "single"),
            OptSpec::flag(Some('i'), "image"),
            OptSpec::value(Some('d'), "dir"),
            OptSpec::value(Some('o'), "out"),
        ],
    )?;

    let modes = parsed.has("list") as u8
        + parsed.has("extract") as u8
        + parsed.has("chunk") as u8
        + parsed.has("single") as u8
        + parsed.has("image") as u8;
    if modes != 1 {
        return Err(Error::Usage(
            "exactly one of --list, --extract, --chunk, --single or --image is required".into(),
        ));
    }

    let dzfile = parsed.require_value("file")?;
    let outdir = Path::new(
        parsed
            .value("dir")
            .or_else(|| parsed.value("out"))
            .unwrap_or("dzextracted"),
    );

    let archive = UndzFile::open(Path::new(dzfile))?;

    if parsed.has("list") {
        println!("[+] DZ Partition List\n=========================================");
        archive.display();
        return Ok(());
    }

    let ids = parsed.parse_ids()?;
    if parsed.has("image") && !ids.is_empty() {
        return Err(Error::Usage(
            "cannot specify IDs together with --image".into(),
        ));
    }

    fs::create_dir_all(outdir)?;

    if parsed.has("extract") {
        archive.extract_chunkfiles(outdir, &ids)?;
    } else if parsed.has("chunk") {
        archive.extract_chunks(outdir, &ids)?;
    } else if parsed.has("single") {
        archive.extract_slices(outdir, &ids)?;
    } else if parsed.has("image") {
        archive.extract_image(outdir)?;
    }

    archive.save_params(outdir, dzfile)?;
    Ok(())
}

impl UndzFile {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path).map_err(|err| {
            Error::Io(std::io::Error::new(
                err.kind(),
                format!("failed opening DZ file {}: {err}", path.display()),
            ))
        })?;
        let file_len = file.metadata()?.len();
        if file_len < DZ_HEADER_SIZE as u64 {
            return Err(Error::Format("DZ file is too short for a header".into()));
        }
        let mut raw_header = [0u8; DZ_HEADER_SIZE];
        file.read_exact(&mut raw_header)
            .map_err(|_| Error::Format("Bad DZ file header!".into()))?;
        let header = DzHeader::parse(&raw_header)?;
        if header.format_major > 2 {
            return Err(Error::Format(
                "DZ format version too high! (please report)".into(),
            ));
        }
        if header.format_minor > 1 {
            eprintln!(
                "[!] Warning: DZ format more recent than previous versions, output unreliable"
            );
        }

        let mut chunks = Vec::new();
        let mut md5_headers = Md5::new();
        loop {
            let mut raw = [0u8; DZ_CHUNK_SIZE];
            file.read_exact(&mut raw)
                .map_err(|_| Error::Format("Bad DZ chunk header!".into()))?;
            let parsed = ChunkHeader::parse(&raw)?;
            md5_headers.update(&raw);
            let data_offset = file.stream_position()?;
            let end = data_offset
                .checked_add(parsed.data_size as u64)
                .ok_or_else(|| Error::Format("DZ chunk size overflow".into()))?;
            if end > file_len {
                return Err(Error::Format(format!(
                    "DZ chunk {} extends beyond end of file",
                    parsed.chunk_name
                )));
            }

            let mut messages = Vec::new();
            if parsed.target_size & 0x1FF != 0 {
                messages.push(format!(
                    "[?] Warning: uncompressed size is {}, not a multiple of 512 (please report!)",
                    parsed.target_size
                ));
            }
            let slice_name = parsed.slice_name.clone();
            let chunk_name = parsed.chunk_name.clone();
            if !chunk_name.ends_with(".img") {
                let prefix_len = slice_name.len() + 1;
                let parsed_addr = if chunk_name.len() > prefix_len + 4
                    && chunk_name.is_char_boundary(prefix_len)
                    && chunk_name.is_char_boundary(chunk_name.len() - 4)
                {
                    chunk_name[prefix_len..chunk_name.len() - 4]
                        .parse::<u32>()
                        .ok()
                } else {
                    None
                };
                match parsed_addr {
                    Some(addr) if addr != parsed.target_addr => messages
                        .push("[!] Uncompressed starting offset differs from chunk name!".into()),
                    Some(_) => {}
                    None => messages.push(format!(
                        "[?] Warning: unable to parse target address from chunk name \"{chunk_name}\""
                    )),
                }
            }

            chunks.push(UndzChunk {
                slice_name,
                chunk_name: parsed.chunk_name,
                target_addr: parsed.target_addr,
                target_size: parsed.target_size,
                data_size: parsed.data_size,
                md5: parsed.md5,
                trim_count: parsed.trim_count,
                dev: parsed.dev,
                crc32: parsed.crc32,
                raw_header: raw,
                data_offset,
                messages,
            });

            if end >= file_len {
                break;
            }
            file.seek(SeekFrom::Start(end))?;
            if chunks.len() > header.chunk_count as usize {
                return Err(Error::Format(
                    "too many chunk headers in DZ file (header count mismatch)".into(),
                ));
            }
        }

        if chunks.len() != header.chunk_count as usize {
            return Err(Error::Format(
                "chunks in header differs from chunks found (please report)".into(),
            ));
        }

        let computed = md5_headers.finalize();
        if computed != header.md5 {
            return Err(Error::Format(format!(
                "MD5 of chunk headers doesn't match header ({} vs {})",
                hex(&computed),
                hex(&header.md5)
            )));
        }

        let mut archive = UndzFile {
            path: path.to_path_buf(),
            header,
            shift_lba: 9,
            chunks,
            slices: Vec::new(),
            slice_by_name: HashMap::new(),
        };
        archive.initialize_slices()?;
        Ok(archive)
    }

    fn initialize_slices(&mut self) -> Result<()> {
        if self.chunks.is_empty() {
            return Ok(());
        }

        let first_data = {
            let first = &self.chunks[0];
            self.decode_chunk(first)?
        };
        let gpt: Option<Gpt> = match parse_gpt(&first_data) {
            Ok(gpt) => Some(gpt),
            Err(err) => {
                println!("[!] Unable to find GPT in DZ file: {err}");
                None
            }
        };

        if let Some(gpt) = gpt {
            self.shift_lba = gpt.shift_lba;
            let shift = self.shift_lba;
            let mut unallocated = 0usize;

            let first_name = self.chunks[0].slice_name.clone();
            self.push_slice(Some(0), first_name, 0, gpt.data_start_lba << shift);

            let mut live_slices = Vec::new();
            for slice in &gpt.slices {
                if !slice.is_empty() {
                    live_slices.push(slice.clone());
                }
            }

            let mut next = gpt.data_start_lba;
            for (index, slice) in live_slices.iter().enumerate() {
                if slice.start_lba != next {
                    let name = format!(
                        "_unallocated_{}_{}",
                        unallocated,
                        (slice.start_lba - next) << shift
                    );
                    let start = next << shift;
                    let end = slice.start_lba.saturating_sub(1) << shift;
                    self.push_slice(None, name, start, end);
                    unallocated += 1;
                }
                self.push_slice(
                    Some(index + 1),
                    slice.name.clone(),
                    slice.start_lba << shift,
                    (slice.end_lba + 1) << shift,
                );
                next = slice.end_lba + 1;
            }

            if next != gpt.data_end_lba + 1 {
                let name = format!("_unallocated_{unallocated}");
                self.push_slice(None, name, next << shift, gpt.data_end_lba << shift);
            }

            let last_name = self.chunks[self.chunks.len() - 1].slice_name.clone();
            self.push_slice(
                Some(live_slices.len() + 1),
                last_name,
                gpt.data_end_lba << shift,
                (gpt.alt_lba + 1) << shift,
            );
        }

        self.chunks
            .sort_by_key(|chunk| chunk.target_start(self.shift_lba) + ((chunk.dev as u64) << 48));

        for chunk_id in 0..self.chunks.len() {
            let slice_name = self.chunks[chunk_id].slice_name.clone();
            let slice_id = if let Some(&id) = self.slice_by_name.get(&slice_name) {
                id
            } else {
                let next_index = self
                    .slices
                    .last()
                    .and_then(|slice| slice.index)
                    .map(|index| index + 1);
                let target_start = self.chunks[chunk_id].target_start(self.shift_lba);
                let id = self.slices.len();
                self.slices.push(UndzSlice {
                    index: next_index,
                    name: slice_name.clone(),
                    start: target_start,
                    end: target_start,
                    chunks: Vec::new(),
                });
                self.slice_by_name.insert(slice_name, id);
                id
            };
            let target_start = self.chunks[chunk_id].target_start(self.shift_lba);
            if target_start < self.slices[slice_id].start {
                eprintln!(
                    "[!] Warning: Chunk is part of \"{}\", but starts in front of slice?!",
                    self.slices[slice_id].name
                );
            }
            self.slices[slice_id].chunks.push(chunk_id);
        }

        Ok(())
    }

    fn push_slice(&mut self, index: Option<usize>, name: String, start: u64, end: u64) {
        let slice_id = self.slices.len();
        self.slice_by_name.insert(name.clone(), slice_id);
        self.slices.push(UndzSlice {
            index,
            name,
            start,
            end,
            chunks: Vec::new(),
        });
    }

    fn display(&self) {
        let mut chunk_idx = 0usize;
        let mut slice_idx = 0usize;
        for slice in &self.slices {
            if let Some(next_chunk) = slice.display(slice_idx, chunk_idx, &self.chunks) {
                chunk_idx = next_chunk;
                slice_idx += 1;
            }
        }
    }

    fn decode_chunk(&self, chunk: &UndzChunk) -> Result<Vec<u8>> {
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(chunk.data_offset))?;
        let mut compressed = vec![0u8; chunk.data_size as usize];
        file.read_exact(&mut compressed).map_err(|_| {
            Error::Format(format!(
                "short read while loading chunk {}",
                chunk.chunk_name
            ))
        })?;
        let mut output = Vec::new();
        inflate_zlib(&compressed, |block| {
            output.extend_from_slice(block);
            Ok(())
        })?;
        if chunk.crc32 != 0 {
            let crc = crc32(&output);
            if crc != chunk.crc32 {
                return Err(Error::Data(format!(
                    "CRC32 of data doesn't match header ({crc:08X} vs {:08X})",
                    chunk.crc32
                )));
            }
        }
        if chunk.md5 != [0u8; 16] {
            let mut md5 = Md5::new();
            md5.update(&output);
            let digest = md5.finalize();
            if digest != chunk.md5 {
                return Err(Error::Data(format!(
                    "MD5 of data doesn't match header ({} vs {})",
                    hex(&digest),
                    hex(&chunk.md5)
                )));
            }
        }
        Ok(output)
    }

    fn write_chunk_to_file(
        &self,
        chunk: &UndzChunk,
        file: &mut File,
        name: Option<&str>,
    ) -> Result<()> {
        if let Some(name) = name {
            println!("[+] Extracting {} to {name}", chunk.chunk_name);
        }
        let current = file.stream_position()?;
        let target = current + ((chunk.trim_count as u64) << self.shift_lba);
        file.set_len(target)?;
        let data = self.decode_chunk(chunk)?;
        file.write_all(&data)?;
        for message in &chunk.messages {
            println!("{message}");
        }
        Ok(())
    }

    fn extract_chunkfiles(&self, outdir: &Path, ids: &[usize]) -> Result<()> {
        let indices: Vec<usize> = if ids.is_empty() {
            println!("[+] Extracting all chunkfiles!\n");
            (0..self.chunks.len()).collect()
        } else if ids.len() == 1 {
            println!("[+] Extracting single chunkfile!\n");
            ids.to_vec()
        } else {
            println!("[+] Extracting {} chunkfiles!\n", ids.len());
            ids.to_vec()
        };
        for idx in indices {
            if idx >= self.chunks.len() {
                return Err(Error::Usage(format!(
                    "Cannot extract out of range chunkfile {idx} (min=0 max={})",
                    self.chunks.len().saturating_sub(1)
                )));
            }
            let chunk = &self.chunks[idx];
            let name = chunk.display_name() + ".chunk";
            let path = safe_join(outdir, &name)?;
            println!("[+] Extracting {} to {name}", chunk.chunk_name);
            let mut file = File::create(&path)?;
            file.write_all(&chunk.raw_header)?;
            let mut source = File::open(&self.path)?;
            source.seek(SeekFrom::Start(chunk.data_offset))?;
            let mut remaining = chunk.data_size as u64;
            let mut buffer = [0u8; 65536];
            while remaining > 0 {
                let take = (remaining as usize).min(buffer.len());
                source.read_exact(&mut buffer[..take])?;
                file.write_all(&buffer[..take])?;
                remaining -= take as u64;
            }
            for message in &chunk.messages {
                println!("{message}");
            }
        }
        Ok(())
    }

    fn extract_chunks(&self, outdir: &Path, ids: &[usize]) -> Result<()> {
        let indices: Vec<usize> = if ids.is_empty() {
            println!("[+] Extracting all chunks!\n");
            (0..self.chunks.len()).collect()
        } else if ids.len() == 1 {
            println!("[+] Extracting single chunk!\n");
            ids.to_vec()
        } else {
            println!("[+] Extracting {} chunks!\n", ids.len());
            ids.to_vec()
        };
        for idx in indices {
            if idx >= self.chunks.len() {
                return Err(Error::Usage(format!(
                    "Cannot extract out of range chunk {idx} (min=0 max={})",
                    self.chunks.len().saturating_sub(1)
                )));
            }
            let chunk = &self.chunks[idx];
            let name = chunk.display_name();
            let path = safe_join(outdir, &name)?;
            println!("[+] Extracting {} to {name}", chunk.chunk_name);
            let data = self.decode_chunk(chunk)?;
            fs::write(&path, &data)?;
            for message in &chunk.messages {
                println!("{message}");
            }
        }
        Ok(())
    }

    fn max_slice_index(&self) -> usize {
        self.slices
            .iter()
            .filter_map(|slice| slice.index)
            .max()
            .unwrap_or(0)
    }

    fn extract_slices(&self, outdir: &Path, ids: &[usize]) -> Result<()> {
        let max_idx = self.max_slice_index();
        let indices: Vec<usize> = if ids.is_empty() {
            println!("[+] Extracting all slices^Wpartitions\n");
            (0..=max_idx).collect()
        } else if ids.len() == 1 {
            println!("[+] Extracting single slice^Wpartition!\n");
            ids.to_vec()
        } else {
            println!("[+] Extracting {} slices^Wpartitions!\n", ids.len());
            ids.to_vec()
        };
        for idx in indices {
            if idx > max_idx {
                return Err(Error::Usage(format!(
                    "Cannot extract out of range slice {idx} (min=0 max={max_idx})"
                )));
            }
            let Some(slice_pos) = self
                .slices
                .iter()
                .position(|slice| slice.index == Some(idx))
            else {
                return Err(Error::Usage(format!(
                    "Cannot extract out of range slice {idx} (min=0 max={max_idx})"
                )));
            };
            let slice = &self.slices[slice_pos];
            let name = format!("{}.image", slice.name);
            let path = safe_join(outdir, &name)?;
            println!("[+] Extracting {} to {name}", slice.name);
            let mut file = File::create(&path)?;

            for &chunk_id in &slice.chunks {
                let chunk = &self.chunks[chunk_id];
                let cur = chunk.target_start(self.shift_lba);
                if cur < slice.start {
                    let data = self.decode_chunk(chunk)?;
                    file.set_len(0)?;
                    file.seek(SeekFrom::Start(0))?;
                    let skip = (slice.start - cur).min(data.len() as u64) as usize;
                    file.write_all(&data[skip..])?;
                } else {
                    file.seek(SeekFrom::Start(cur - slice.start))?;
                    self.write_chunk_to_file(chunk, &mut file, Some(&name))?;
                }
            }
            if slice.end > slice.start {
                file.set_len(slice.end - slice.start)?;
            }
            drop(file);
            self.save_slice_params(outdir, &name, slice)?;
        }
        Ok(())
    }

    fn extract_image(&self, outdir: &Path) -> Result<()> {
        let name = "image.img";
        let path = outdir.join(name);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        for chunk in &self.chunks {
            let target_start = chunk.target_start(self.shift_lba);
            file.seek(SeekFrom::Start(target_start))?;
            self.write_chunk_to_file(chunk, &mut file, Some(name))?;
        }
        Ok(())
    }

    fn save_slice_params(&self, outdir: &Path, name: &str, slice: &UndzSlice) -> Result<()> {
        let mut params = String::new();
        params.push_str(&format!("# saved parameters for the file \"{name}\"\n"));
        params.push_str(&format!("startLBA={}\n", slice.start >> self.shift_lba));
        params.push_str(&format!("startAddr={}\n", slice.start));
        params.push_str(&format!("endLBA={}\n", slice.end >> self.shift_lba));
        params.push_str(&format!("endAddr={}\n", slice.end));
        params.push_str("# this value may be crucial for success and dangerous to modify\n");
        if let Some(&last_id) = slice.chunks.last() {
            let last = &self.chunks[last_id];
            let last_wipe =
                (last.target_start(self.shift_lba) >> self.shift_lba) + last.trim_count as u64;
            params.push_str(&format!("lastWipe={last_wipe}\n"));
            params.push_str("# Indicates which flash device this should be written in\n");
            params.push_str(&format!("dev={}\n", self.chunks[slice.chunks[0]].dev));
            params.push_str("# the block size is important!\n");
            params.push_str(&format!("blockSize={}\n", 1u64 << self.shift_lba));
            params.push_str(&format!("blockShift={}\n", self.shift_lba));
        } else {
            params.push_str("phantom=1\n");
            params.push_str("# this is a phantom slice, no writes are done\n");
            params.push_str("# (though it could be getting wiped)\n");
        }
        let path = safe_join(outdir, &format!("{name}.params"))?;
        fs::write(path, params)?;
        Ok(())
    }

    fn save_params(&self, outdir: &Path, source: &str) -> Result<()> {
        let mut params = String::new();
        params.push_str(&format!("# saved parameters from the file \"{source}\"\n"));
        params.push_str(&format!("format_major={}\n", self.header.format_major));
        params.push_str(&format!("format_minor={}\n", self.header.format_minor));
        params.push_str(&format!("device={}\n", self.header.device));
        params.push_str("# the property: ro.lge.factoryversion\n");
        params.push_str(&format!("factoryversion={}\n", self.header.version));
        params.push_str("# the block size is needed for some sanity checks\n");
        params.push_str(&format!(
            "blockShift={}\nblockSize={}\n",
            self.shift_lba,
            1u64 << self.shift_lba
        ));
        params.push_str("# this is unknown, perhaps indicating block size?\n");
        params.push_str(&format!("unknown0={}\n", self.header.unknown0));
        params.push_str("# this is suspected to be a build type indicator of some flavor\n");
        params.push_str(&format!("build_type={}\n", self.header.build_type));
        params.push_str(&format!(
            "# {} chunks were in original file\n",
            self.header.chunk_count
        ));
        params.push_str("# guessing this is a date code, perhaps anti-rollback?\n");
        params.push_str(&format!("old_date_code={}\n", self.header.old_date_code));
        params.push_str("# Appears to indicate Android version, if present\n");
        params.push_str(&format!(
            "android_version={}\n",
            self.header.android_version
        ));
        params.push_str("# right size for an MD5 of /something/\n");
        params.push_str(&format!("unknown1={}\n", hex(&self.header.unknown1)));
        params.push_str(
            "# some sort of values for /something/; absent from H901, present on ALL others\n",
        );
        params.push_str(&format!("unknown2={}\n", self.header.unknown2));
        params.push_str("# date code?  CRC32 of thing with MD5?\n");
        params.push_str(&format!("unknown3={}\n", hex(&self.header.unknown3)));
        params.push_str("# flagging something?\n");
        params.push_str(&format!("unknown4={}\n", self.header.unknown4));
        params.push_str("# this almost looks like a bar-code of bytes?\n");
        params.push_str(&format!("unknown5={}\n", self.header.unknown5));
        fs::write(outdir.join(".dz.params"), params)?;
        Ok(())
    }
}

impl UndzSlice {
    fn display(
        &self,
        slice_idx: usize,
        mut chunk_idx: usize,
        chunks: &[UndzChunk],
    ) -> Option<usize> {
        if self.chunks.is_empty() {
            let shown = match self.index {
                None | Some(0) => -1i64,
                Some(_) => slice_idx as i64,
            };
            println!("{:2}/?? : {} (<empty>)", shown, self.name);
            return None;
        }
        for &chunk_id in &self.chunks {
            let chunk = &chunks[chunk_id];
            println!(
                "{:2}/{:2} : {} ({} bytes)",
                slice_idx, chunk_idx, chunk.chunk_name, chunk.data_size
            );
            for message in &chunk.messages {
                println!("{message}");
            }
            chunk_idx += 1;
        }
        Some(chunk_idx)
    }
}
