use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use kdzextractor_rs::checksum::{adler32, crc32, Md5};
use kdzextractor_rs::format::dz::{ChunkHeader, DZ_CHUNK_SIZE};
use kdzextractor_rs::format::gpt::parse_gpt;
use kdzextractor_rs::format::params::Params;
use kdzextractor_rs::zlib::{compress_zlib, decompress_zlib};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_kdzextractor")
}

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "kdzextractor-rs-test-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TestDir { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str]) -> String {
    let output = Command::new(bin()).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "command failed: {:?}\nstdout:\n{}\nstderr:\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn checksum_vectors() {
    assert_eq!(
        Md5::new().finalize_hex(),
        "d41d8cd98f00b204e9800998ecf8427e"
    );
    let mut md5 = Md5::new();
    md5.update(b"abc");
    assert_eq!(md5.finalize_hex(), "900150983cd24fb0d6963f7d28e17f72");

    let mut md5 = Md5::new();
    md5.update(b"The quick brown fox ");
    md5.update(b"jumps over the lazy dog");
    assert_eq!(md5.finalize_hex(), "9e107d9d372bb6826bd81d3542a419d6");

    let mut md5 = Md5::new();
    md5.update(&[b'a'; 1000]);
    assert_eq!(md5.finalize_hex(), "cabe45dcc9ae5b66ba86600cca6b8ba8");

    assert_eq!(crc32(b"123456789"), 0xCBF43926);
    assert_eq!(adler32(b"hello"), 0x062C0215);
    assert_eq!(adler32(b"Wikipedia"), 0x11E60398);
}

#[test]
fn zlib_known_streams() {
    assert_eq!(
        decompress_zlib(&[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]).unwrap(),
        b""
    );

    let stored = [
        0x78, 0x01, 0x01, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o', 0x06, 0x2C, 0x02,
        0x15,
    ];
    assert_eq!(decompress_zlib(&stored).unwrap(), b"hello");

    let garbage = [0x78u8; 10];
    assert!(decompress_zlib(&garbage).is_err());
}

#[test]
fn zlib_roundtrip() {
    let cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"hello".to_vec(),
        b"a".repeat(1000),
        (0..70000u32).map(|i| (i % 251) as u8).collect(),
        {
            let mut data = Vec::new();
            for i in 0..2000u32 {
                data.extend_from_slice(format!("pattern-{}-", i % 37).as_bytes());
            }
            data
        },
    ];
    for case in cases {
        let compressed = compress_zlib(&case).unwrap();
        assert_eq!(decompress_zlib(&compressed).unwrap(), case);
    }
}

struct DzChunkSpec {
    slice: &'static str,
    chunk: String,
    target_addr: u32,
    trim_count: u32,
    data: Vec<u8>,
}

fn write_chunk_file(dir: &Path, spec: &DzChunkSpec, dev: u32) {
    let compressed = compress_zlib(&spec.data).unwrap();
    let mut md5 = Md5::new();
    md5.update(&spec.data);
    let header = ChunkHeader {
        slice_name: spec.slice.to_string(),
        chunk_name: spec.chunk.clone(),
        target_size: spec.data.len() as u32,
        data_size: compressed.len() as u32,
        md5: md5.finalize(),
        target_addr: spec.target_addr,
        trim_count: spec.trim_count,
        dev,
        crc32: crc32(&spec.data),
    };
    let mut raw = header.to_bytes().unwrap();
    assert_eq!(raw.len(), DZ_CHUNK_SIZE);
    raw.extend_from_slice(&compressed);
    fs::write(dir.join(format!("{}.chunk", spec.chunk)), raw).unwrap();
}

fn write_dz_params(dir: &Path) {
    let text = "\
# saved parameters
format_major=2
format_minor=1
device=testdev
factoryversion=TEST_1.0
blockShift=9
blockSize=512
unknown0=256
build_type=user
old_date_code=122142720
android_version=10
unknown1=00112233445566778899aabbccddeeff
unknown2=A00-M00-C00-U00-0
unknown3=deadbeef
unknown4=256
unknown5=0
";
    fs::write(dir.join(".dz.params"), text).unwrap();
}

fn build_primary_gpt(entries: &[(&str, u64, u64)]) -> Vec<u8> {
    let lba = 512usize;
    let entry_count = 4usize;
    let entry_size = 128usize;
    let alt_lba = 127u64;
    let data_start = 34u64;
    let data_end = 100u64;

    let mut table = vec![0u8; entry_count * entry_size];
    for (i, (name, start, end)) in entries.iter().enumerate() {
        let entry = &mut table[i * entry_size..(i + 1) * entry_size];
        entry[0..16].copy_from_slice(&[0x11u8; 16]);
        entry[16..32].copy_from_slice(&[(0x20 + i) as u8; 16]);
        entry[32..40].copy_from_slice(&start.to_le_bytes());
        entry[40..48].copy_from_slice(&end.to_le_bytes());
        entry[48..56].copy_from_slice(&0u64.to_le_bytes());
        for (j, unit) in name.encode_utf16().enumerate() {
            entry[56 + j * 2..58 + j * 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    let entry_crc = crc32(&table);

    let mut header = vec![0u8; 92];
    header[0..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[16..20].copy_from_slice(&0u32.to_le_bytes());
    header[20..24].copy_from_slice(&0u32.to_le_bytes());
    header[24..32].copy_from_slice(&1u64.to_le_bytes());
    header[32..40].copy_from_slice(&alt_lba.to_le_bytes());
    header[40..48].copy_from_slice(&data_start.to_le_bytes());
    header[48..56].copy_from_slice(&data_end.to_le_bytes());
    header[56..72].copy_from_slice(&[0x33u8; 16]);
    header[72..80].copy_from_slice(&2u64.to_le_bytes());
    header[80..84].copy_from_slice(&(entry_count as u32).to_le_bytes());
    header[84..88].copy_from_slice(&(entry_size as u32).to_le_bytes());
    header[88..92].copy_from_slice(&entry_crc.to_le_bytes());
    let crc = crc32(&header);
    header[16..20].copy_from_slice(&crc.to_le_bytes());

    let total = 34 * lba;
    let mut image = vec![0u8; total];
    image[lba..lba + header.len()].copy_from_slice(&header);
    image[2 * lba..2 * lba + table.len()].copy_from_slice(&table);
    image
}

#[test]
fn gpt_parse_display_and_command() {
    let dir = TestDir::new("gpt");
    let mut image = build_primary_gpt(&[("boot", 34, 50), ("system", 60, 99)]);
    image.resize(128 * 512, 0);
    let path = dir.path.join("gpt.img");
    fs::write(&path, &image).unwrap();

    let gpt = parse_gpt(&image).unwrap();
    assert_eq!(gpt.shift_lba, 9);
    assert_eq!(gpt.slices.iter().filter(|s| !s.is_empty()).count(), 2);
    assert_eq!(gpt.slices[0].name, "boot");

    let output = run(&["gpt", "-f", &path_str(&path)]);
    assert!(output.contains("Name(1): \"boot\" start=34 end=50 count=17"));
    assert!(output.contains("Name(2): \"system\" start=60 end=99 count=40"));
}

#[test]
fn kdz_roundtrip() {
    let dir = TestDir::new("kdz");
    let src = dir.path.join("src");
    fs::create_dir_all(&src).unwrap();
    let dz_data: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    let tool_data = b"LG tool bytes\x00\x01\x02".to_vec();
    fs::write(src.join("TEST_1.0.dz"), &dz_data).unwrap();
    fs::write(src.join("LGUP_c.dll"), &tool_data).unwrap();
    fs::write(
        src.join(".kdz.params"),
        "version=2\ndataStart=4096\npayload0=TEST_1.0.dz\npayload0head=0\npayload1=LGUP_c.dll\npayload1head=1\n",
    )
    .unwrap();

    let kdz_path = dir.path.join("out.kdz");
    run(&[
        "mkkdz",
        "-f",
        &path_str(&kdz_path),
        "-m",
        "-d",
        &path_str(&src),
    ]);

    let listing = run(&["unkdz", "-f", &path_str(&kdz_path), "-l"]);
    assert!(listing.contains("TEST_1.0.dz (5000 bytes)"));
    assert!(listing.contains("LGUP_c.dll (16 bytes)"));

    let extracted = dir.path.join("extracted");
    run(&[
        "unkdz",
        "-f",
        &path_str(&kdz_path),
        "-x",
        "-d",
        &path_str(&extracted),
    ]);
    assert_eq!(fs::read(extracted.join("TEST_1.0.dz")).unwrap(), dz_data);
    assert_eq!(fs::read(extracted.join("LGUP_c.dll")).unwrap(), tool_data);
    assert!(extracted.join(".kdz.params").exists());

    let rebuilt = dir.path.join("rebuilt.kdz");
    run(&[
        "mkkdz",
        "-f",
        &path_str(&rebuilt),
        "-m",
        "-d",
        &path_str(&extracted),
    ]);
    assert_eq!(fs::read(&kdz_path).unwrap(), fs::read(&rebuilt).unwrap());

    let single = dir.path.join("single");
    run(&[
        "unkdz",
        "-f",
        &path_str(&kdz_path),
        "-s",
        "1",
        "-d",
        &path_str(&single),
    ]);
    assert_eq!(fs::read(single.join("LGUP_c.dll")).unwrap(), tool_data);
}

fn setup_dz_fixture(dir: &Path) -> PathBuf {
    let chunks = dir.join("chunks");
    fs::create_dir_all(&chunks).unwrap();
    write_dz_params(&chunks);

    let mut primary = build_primary_gpt(&[("boot", 34, 50), ("system", 60, 99)]);
    primary.resize(34 * 512, 0);
    let boot_data: Vec<u8> = (0..17 * 512).map(|i| ((i / 512 + 1) % 251) as u8).collect();
    let system1: Vec<u8> = (0..10 * 512).map(|i| (i % 251) as u8).collect();
    let system2: Vec<u8> = (0..20 * 512).map(|i| ((i * 3) % 251) as u8).collect();
    let backup = vec![0x5Au8; 512];

    let specs = vec![
        DzChunkSpec {
            slice: "PrimaryGPT",
            chunk: "PrimaryGPT_0.bin".into(),
            target_addr: 0,
            trim_count: 34,
            data: primary,
        },
        DzChunkSpec {
            slice: "boot",
            chunk: "boot_34.bin".into(),
            target_addr: 34,
            trim_count: 17,
            data: boot_data,
        },
        DzChunkSpec {
            slice: "system",
            chunk: "system_60.bin".into(),
            target_addr: 60,
            trim_count: 20,
            data: system1,
        },
        DzChunkSpec {
            slice: "system",
            chunk: "system_80.bin".into(),
            target_addr: 80,
            trim_count: 20,
            data: system2,
        },
        DzChunkSpec {
            slice: "BackupGPT",
            chunk: "BackupGPT_127.bin".into(),
            target_addr: 127,
            trim_count: 1,
            data: backup,
        },
    ];
    for spec in &specs {
        write_chunk_file(&chunks, spec, 0);
    }

    let dz_path = dir.join("test.dz");
    run(&[
        "mkdz",
        "-f",
        &path_str(&dz_path),
        "-m",
        "-d",
        &path_str(&chunks),
    ]);
    dz_path
}

#[test]
fn dz_roundtrip_and_extraction() {
    let dir = TestDir::new("dz");
    let dz_path = setup_dz_fixture(&dir.path);

    let listing = run(&["undz", "-f", &path_str(&dz_path), "-l"]);
    assert!(listing.contains("PrimaryGPT_0.bin"));
    assert!(listing.contains("boot_34.bin"));
    assert!(listing.contains("system_60.bin"));
    assert!(listing.contains("system_80.bin"));
    assert!(listing.contains("BackupGPT_127.bin"));
    assert!(listing.contains("_unallocated_0_"));
    assert!(!listing.contains("A00-M00"));

    let out = dir.path.join("out");
    run(&[
        "undz",
        "-f",
        &path_str(&dz_path),
        "-x",
        "-d",
        &path_str(&out),
    ]);
    assert!(out.join("PrimaryGPT_0.bin.chunk").exists());
    assert!(out.join("boot_34.bin.chunk").exists());
    assert!(out.join("system_80.bin.chunk").exists());
    assert!(out.join(".dz.params").exists());
    let params = Params::load(&out.join(".dz.params")).unwrap();
    assert_eq!(params.require("blockShift").unwrap(), "9");
    assert_eq!(params.require("format_major").unwrap(), "2");

    let rebuilt = dir.path.join("rebuilt.dz");
    run(&[
        "mkdz",
        "-f",
        &path_str(&rebuilt),
        "-m",
        "-d",
        &path_str(&out),
    ]);
    assert_eq!(fs::read(&dz_path).unwrap(), fs::read(&rebuilt).unwrap());

    let slices = dir.path.join("slices");
    run(&[
        "undz",
        "-f",
        &path_str(&dz_path),
        "-s",
        "-d",
        &path_str(&slices),
    ]);
    let boot = fs::read(slices.join("boot.image")).unwrap();
    assert_eq!(boot.len(), 17 * 512);
    for (i, byte) in boot.iter().enumerate() {
        assert_eq!(*byte, ((i / 512 + 1) % 251) as u8);
    }
    let system = fs::read(slices.join("system.image")).unwrap();
    assert_eq!(system.len(), 40 * 512);
    for (i, byte) in system.iter().enumerate().take(10 * 512) {
        assert_eq!(*byte, (i % 251) as u8);
    }
    assert!(system[10 * 512..20 * 512].iter().all(|&b| b == 0));
    for (i, byte) in system[20 * 512..].iter().enumerate() {
        assert_eq!(*byte, ((i * 3) % 251) as u8);
    }
    assert!(slices.join("system.image.params").exists());
    assert!(slices.join("PrimaryGPT.image").exists());
    let p = Params::load(&slices.join("system.image.params")).unwrap();
    assert_eq!(p.require("lastWipe").unwrap(), "100");

    let chunks_out = dir.path.join("chunks_out");
    run(&[
        "undz",
        "-f",
        &path_str(&dz_path),
        "-c",
        "0",
        "-d",
        &path_str(&chunks_out),
    ]);
    let primary = fs::read(chunks_out.join("PrimaryGPT_0.bin")).unwrap();
    assert_eq!(primary.len(), 34 * 512);
    assert_eq!(&primary[512..520], b"EFI PART");

    let image_out = dir.path.join("image_out");
    run(&[
        "undz",
        "-f",
        &path_str(&dz_path),
        "-i",
        "-d",
        &path_str(&image_out),
    ]);
    let image = fs::read(image_out.join("image.img")).unwrap();
    assert_eq!(&image[512..520], b"EFI PART");
    let boot_off = 34 * 512;
    assert_eq!(image[boot_off], 1);
    assert_eq!(image[boot_off + 512], 2);
    assert_eq!(image[80 * 512], 0);
}

#[test]
fn dz_unset_checksums_are_skipped() {
    let dir = TestDir::new("dz-zero");
    let _ = setup_dz_fixture(&dir.path);
    let chunk_path = dir.path.join("chunks").join("boot_34.bin.chunk");
    let raw = fs::read(&chunk_path).unwrap();
    let mut header = ChunkHeader::parse(&raw[..DZ_CHUNK_SIZE]).unwrap();
    header.crc32 = 0;
    header.md5 = [0u8; 16];
    let mut patched = header.to_bytes().unwrap();
    patched.extend_from_slice(&raw[DZ_CHUNK_SIZE..]);
    fs::write(&chunk_path, patched).unwrap();

    let dz_path = dir.path.join("zero.dz");
    run(&[
        "mkdz",
        "-f",
        &path_str(&dz_path),
        "-m",
        "-d",
        &path_str(&dir.path.join("chunks")),
    ]);
    let listing = run(&["undz", "-f", &path_str(&dz_path), "-l"]);
    assert!(listing.contains("boot_34.bin"));

    let out = dir.path.join("out");
    run(&[
        "undz",
        "-f",
        &path_str(&dz_path),
        "-c",
        "-d",
        &path_str(&out),
    ]);
    let boot = fs::read(out.join("boot_34.bin")).unwrap();
    assert_eq!(boot[0], 1);
    assert_eq!(boot[512], 2);
}

fn write_ext4_fixture(path: &Path) {
    const BLOCK_SIZE: usize = 4096;
    const TOTAL_BLOCKS: usize = 64;
    let mut image = vec![0u8; BLOCK_SIZE * TOTAL_BLOCKS];

    let sb = &mut image[1024..2048];
    sb[0x04..0x08].copy_from_slice(&(TOTAL_BLOCKS as u32).to_le_bytes());
    sb[0x14..0x18].copy_from_slice(&0u32.to_le_bytes());
    sb[0x18..0x1C].copy_from_slice(&2u32.to_le_bytes());
    sb[0x20..0x24].copy_from_slice(&32768u32.to_le_bytes());
    sb[0x28..0x2C].copy_from_slice(&16u32.to_le_bytes());
    sb[0x38..0x3A].copy_from_slice(&0xEF53u16.to_le_bytes());
    sb[0x4C..0x50].copy_from_slice(&1u32.to_le_bytes());
    sb[0x58..0x5A].copy_from_slice(&256u16.to_le_bytes());
    sb[0x5C..0x60].copy_from_slice(&0u32.to_le_bytes());
    sb[0x60..0x64].copy_from_slice(&0x80u32.to_le_bytes());
    sb[0x64..0x68].copy_from_slice(&1u32.to_le_bytes());
    sb[0xCE..0xD0].copy_from_slice(&0u16.to_le_bytes());
    sb[0xFE..0x100].copy_from_slice(&64u16.to_le_bytes());

    let gdt = &mut image[BLOCK_SIZE..BLOCK_SIZE + 64];
    gdt[0x00..0x04].copy_from_slice(&2u32.to_le_bytes());
    gdt[0x04..0x08].copy_from_slice(&3u32.to_le_bytes());
    gdt[0x08..0x0C].copy_from_slice(&4u32.to_le_bytes());
    gdt[0x20..0x24].copy_from_slice(&0u32.to_le_bytes());
    gdt[0x24..0x28].copy_from_slice(&0u32.to_le_bytes());
    gdt[0x28..0x2C].copy_from_slice(&0u32.to_le_bytes());

    let bitmap = &mut image[2 * BLOCK_SIZE..3 * BLOCK_SIZE];
    for block in [0usize, 1, 2, 3, 4, 10, 11, 20] {
        bitmap[block / 8] |= 1 << (block % 8);
    }

    for block in [10usize, 11, 20] {
        for (i, byte) in image[block * BLOCK_SIZE..(block + 1) * BLOCK_SIZE]
            .iter_mut()
            .enumerate()
        {
            *byte = ((block * 31 + i) % 251) as u8;
        }
    }
    fs::write(path, image).unwrap();
}

#[test]
fn image2chunks_ext4_and_probe() {
    let dir = TestDir::new("i2c");
    let ext4_path = dir.path.join("sys.image");
    write_ext4_fixture(&ext4_path);
    fs::write(
        format!("{}.params", path_str(&ext4_path)),
        "blockShift=9\nstartLBA=100\nendLBA=612\nlastWipe=612\ndev=0\n",
    )
    .unwrap();

    run(&["image2chunks", "--ext4", &path_str(&ext4_path)]);
    let read_header = |name: &str| -> ChunkHeader {
        let raw = fs::read(dir.path.join(name)).unwrap();
        assert!(raw.len() > 512);
        ChunkHeader::parse(&raw[..512]).unwrap()
    };
    let c1 = read_header("sys_100.bin.chunk");
    assert_eq!(c1.slice_name, "sys");
    assert_eq!(c1.chunk_name, "sys_100.bin");
    assert_eq!(c1.target_addr, 100);
    assert_eq!(c1.target_size, 40 * 512);
    assert_eq!(c1.trim_count, 80);
    let c2 = read_header("sys_180.bin.chunk");
    assert_eq!(c2.target_addr, 180);
    assert_eq!(c2.target_size, 16 * 512);
    assert_eq!(c2.trim_count, 80);
    let c3 = read_header("sys_260.bin.chunk");
    assert_eq!(c3.target_addr, 260);
    assert_eq!(c3.target_size, 8 * 512);
    assert_eq!(c3.trim_count, 352);

    let image = fs::read(&ext4_path).unwrap();
    for (name, header, offset) in [
        ("sys_100.bin.chunk", &c1, 0usize),
        ("sys_180.bin.chunk", &c2, 80 * 512),
        ("sys_260.bin.chunk", &c3, 160 * 512),
    ] {
        let raw = fs::read(dir.path.join(name)).unwrap();
        let data = decompress_zlib(&raw[512..]).unwrap();
        assert_eq!(data.len(), header.target_size as usize);
        assert_eq!(data, image[offset..offset + data.len()]);
        assert_eq!(crc32(&data), header.crc32);
        let mut md5 = Md5::new();
        md5.update(&data);
        assert_eq!(md5.finalize(), header.md5);
    }

    let probe_dir = dir.path.join("probe");
    fs::create_dir_all(&probe_dir).unwrap();
    let probe_path = probe_dir.join("probe.image");
    let mut data = vec![0u8; 10 * 512];
    data[2 * 512..4 * 512].fill(0x77);
    data[6 * 512..7 * 512].fill(0x22);
    fs::write(&probe_path, &data).unwrap();
    fs::write(
        format!("{}.params", path_str(&probe_path)),
        "blockShift=9\nstartLBA=10\nendLBA=20\nlastWipe=20\ndev=0\n",
    )
    .unwrap();
    run(&["image2chunks", "-p", &path_str(&probe_path)]);
    let p1raw = fs::read(probe_dir.join("probe_10.bin.chunk")).unwrap();
    let p1 = ChunkHeader::parse(&p1raw[..512]).unwrap();
    assert_eq!(p1.target_addr, 10);
    assert_eq!(p1.target_size, 4 * 512);
    assert_eq!(p1.trim_count, 6);
    let p1data = decompress_zlib(&p1raw[512..]).unwrap();
    assert_eq!(p1data, data[..4 * 512]);

    let p2raw = fs::read(probe_dir.join("probe_16.bin.chunk")).unwrap();
    let p2 = ChunkHeader::parse(&p2raw[..512]).unwrap();
    assert_eq!(p2.target_addr, 16);
    assert_eq!(p2.target_size, 512);
    assert_eq!(p2.trim_count, 4);
    let p2data = decompress_zlib(&p2raw[512..]).unwrap();
    assert_eq!(p2data, data[6 * 512..7 * 512]);
}

#[test]
fn merge_command() {
    let dir = TestDir::new("merge");
    let src = dir.path.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("part_10.bin"), b"AAAA").unwrap();
    fs::write(src.join("part_12.bin"), b"BB").unwrap();
    fs::write(src.join("other_10.bin"), b"XXXX").unwrap();
    let out = dir.path.join("out.img");
    let _ = run(&[
        "merge",
        "-f",
        &path_str(&out),
        "-p",
        "part",
        "-d",
        &path_str(&src),
        "-b",
        "4",
    ]);
    let merged = fs::read(&out).unwrap();
    assert_eq!(merged.len(), 10);
    assert_eq!(&merged[..4], b"AAAA");
    assert!(merged[4..8].iter().all(|&b| b == 0));
    assert_eq!(&merged[8..], b"BB");
}
