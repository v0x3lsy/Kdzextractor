use std::fmt;

use crate::checksum::crc32;
use crate::format::ByteReader;

const GPT_HEADER_MAGIC: &[u8; 8] = b"EFI PART";
const GPT_HEADER_MIN_SIZE: usize = 0x5C;
const GPT_ENTRY_MIN_SIZE: usize = 128;

#[derive(Debug)]
pub struct NoGpt(pub String);

impl fmt::Display for NoGpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoGpt {}

#[derive(Debug, Clone)]
pub struct GptSlice {
    pub type_uuid: [u8; 16],
    pub unique_uuid: [u8; 16],
    pub start_lba: u64,
    pub end_lba: u64,
    pub flags: u64,
    pub name: String,
}

impl GptSlice {
    pub fn is_empty(&self) -> bool {
        self.type_uuid == [0u8; 16]
    }

    fn parse(data: &[u8]) -> Result<Self, NoGpt> {
        if data.len() < GPT_ENTRY_MIN_SIZE {
            return Err(NoGpt("GPT slice entry is too short".into()));
        }
        let mut reader = ByteReader::new(data);
        let type_uuid = reader
            .array::<16>()
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let unique_uuid = reader
            .array::<16>()
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let start_lba = reader
            .u64()
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let end_lba = reader
            .u64()
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let flags = reader
            .u64()
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let name_raw = reader
            .take(72)
            .map_err(|_| NoGpt("truncated GPT slice".into()))?;
        let mut units = Vec::with_capacity(36);
        for pair in name_raw.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        let name = String::from_utf16_lossy(&units);
        Ok(GptSlice {
            type_uuid,
            unique_uuid,
            start_lba,
            end_lba,
            flags,
            name,
        })
    }
}

#[derive(Debug, Clone)]
struct ParsedHeader {
    header_size: u32,
    my_lba: u64,
    alt_lba: u64,
    data_start_lba: u64,
    data_end_lba: u64,
    uuid: [u8; 16],
    entry_start: u64,
    entry_count: u32,
    entry_size: u32,
    entry_crc32: u32,
    revision: u32,
}

#[derive(Debug, Clone)]
pub struct Gpt {
    pub shift_lba: u32,
    pub header_size: u32,
    pub revision: u32,
    pub my_lba: u64,
    pub alt_lba: u64,
    pub data_start_lba: u64,
    pub data_end_lba: u64,
    pub uuid: [u8; 16],
    pub entry_start: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub entry_crc32: u32,
    pub slices: Vec<GptSlice>,
    pub ordered: bool,
    pub is_primary: bool,
}

fn parse_candidate_header(slice: &[u8]) -> Option<ParsedHeader> {
    if slice.len() < GPT_HEADER_MIN_SIZE {
        return None;
    }
    let mut reader = ByteReader::new(slice);
    let header = reader.take(8).ok()?;
    if header != GPT_HEADER_MAGIC {
        return None;
    }
    let revision = reader.u32().ok()?;
    let header_size = reader.u32().ok()?;
    let stored_crc = reader.u32().ok()?;
    let _reserved = reader.u32().ok()?;
    let my_lba = reader.u64().ok()?;
    let alt_lba = reader.u64().ok()?;
    let data_start_lba = reader.u64().ok()?;
    let data_end_lba = reader.u64().ok()?;
    let uuid = reader.array::<16>().ok()?;
    let entry_start = reader.u64().ok()?;
    let entry_count = reader.u32().ok()?;
    let entry_size = reader.u32().ok()?;
    let entry_crc32 = reader.u32().ok()?;

    let header_size = header_size as usize;
    if header_size < GPT_HEADER_MIN_SIZE || header_size > slice.len() {
        return None;
    }
    let mut crc = crc32(&slice[..16]);
    crc = crate::checksum::crc32_update(crc, &[0u8; 4]);
    crc = crate::checksum::crc32_update(crc, &slice[20..header_size]);
    if crc != stored_crc {
        return None;
    }

    Some(ParsedHeader {
        header_size: header_size as u32,
        my_lba,
        alt_lba,
        data_start_lba,
        data_end_lba,
        uuid,
        entry_start,
        entry_count,
        entry_size,
        entry_crc32,
        revision,
    })
}

pub fn parse_gpt(data: &[u8]) -> Result<Gpt, NoGpt> {
    let mut found = None;
    for shift in 9u32..=16 {
        let lba_size = 1usize << shift;
        if data.len() >= lba_size * 2 {
            if let Some(header) = parse_candidate_header(&data[lba_size..lba_size * 2]) {
                found = Some((shift, header, true));
                break;
            }
        }
        if data.len() >= lba_size {
            if let Some(header) = parse_candidate_header(&data[data.len() - lba_size..]) {
                found = Some((shift, header, false));
                break;
            }
        }
    }
    let (shift_lba, header, is_primary) =
        found.ok_or_else(|| NoGpt("Failed to locate GPT".into()))?;

    if header.revision >> 16 != 1 {
        return Err(NoGpt("Error: GPT major version isn't 1".into()));
    }
    if header.my_lba != 1 && header.alt_lba != 1 {
        return Err(NoGpt("Error: No GPT at LBA 1 ?!".into()));
    }
    if header.entry_size == 0 || !header.entry_size.is_power_of_two() {
        return Err(NoGpt("Error: entry size is not a power of 2".into()));
    }
    if (header.entry_size as usize) < GPT_ENTRY_MIN_SIZE {
        return Err(NoGpt("Error: GPT entry size is too small".into()));
    }

    let entries_len = (header.entry_count as u64)
        .checked_mul(header.entry_size as u64)
        .ok_or_else(|| NoGpt("Error: GPT entry table size overflow".into()))?;
    let entry_offset_bytes: i128 = if header.my_lba == 1 {
        i128::from(header.entry_start)
            .checked_shl(shift_lba)
            .ok_or_else(|| NoGpt("Error: GPT entry table address overflow".into()))?
    } else {
        let relative = i128::from(header.entry_start)
            .checked_sub(i128::from(header.my_lba) + 1)
            .ok_or_else(|| NoGpt("Error: invalid backup GPT entry table location".into()))?;
        relative
            .checked_shl(shift_lba)
            .ok_or_else(|| NoGpt("Error: GPT entry table address overflow".into()))?
    };
    let entries_offset = if header.my_lba == 1 {
        entry_offset_bytes
    } else {
        (data.len() as i128)
            .checked_add(entry_offset_bytes)
            .ok_or_else(|| NoGpt("Error: GPT entry table address overflow".into()))?
    };
    let entries_start = usize::try_from(entries_offset)
        .map_err(|_| NoGpt("Error: GPT entry table address out of range".into()))?;
    let entries_len_usize = usize::try_from(entries_len)
        .map_err(|_| NoGpt("Error: GPT entry table size out of range".into()))?;
    let entries_end = entries_start
        .checked_add(entries_len_usize)
        .ok_or_else(|| NoGpt("Error: GPT entry table address overflow".into()))?;
    if entries_end > data.len() {
        return Err(NoGpt(
            "Error: GPT entry table is outside available data".into(),
        ));
    }
    let entries_raw = &data[entries_start..entries_end];
    if crc32(entries_raw) != header.entry_crc32 {
        return Err(NoGpt("Error: bad slice entry CRC".into()));
    }

    let mut slices = Vec::with_capacity(header.entry_count as usize);
    for idx in 0..header.entry_count as usize {
        let start = idx * header.entry_size as usize;
        let entry = &entries_raw[start..start + header.entry_size as usize];
        slices.push(GptSlice::parse(entry)?);
    }

    let mut ordered = true;
    let mut last = 0u64;
    for slice in &slices {
        if slice.is_empty() {
            continue;
        }
        if slice.start_lba <= last {
            ordered = false;
            break;
        }
        last = slice.end_lba;
    }

    Ok(Gpt {
        shift_lba,
        header_size: header.header_size,
        revision: header.revision,
        my_lba: header.my_lba,
        alt_lba: header.alt_lba,
        data_start_lba: header.data_start_lba,
        data_end_lba: header.data_end_lba,
        uuid: header.uuid,
        entry_start: header.entry_start,
        entry_count: header.entry_count,
        entry_size: header.entry_size,
        entry_crc32: header.entry_crc32,
        slices,
        ordered,
        is_primary,
    })
}

pub fn format_uuid(bytes: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(bytes[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(bytes[6..8].try_into().unwrap());
    let mut tail = String::with_capacity(16);
    for byte in &bytes[8..16] {
        tail.push_str(&format!("{byte:02x}"));
    }
    format!("{d1:08x}-{d2:04x}-{d3:04x}-{}-{}", &tail[..4], &tail[4..])
}

impl Gpt {
    pub fn display(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "\nblock size is {} bytes (shift {})\n",
            1u64 << self.shift_lba,
            self.shift_lba
        ));
        out.push_str(&format!("device={}\n", format_uuid(&self.uuid)));
        out.push_str(&format!(
            "myLBA={} altLBA={} dataStart={} dataEnd={}\n\n",
            self.my_lba, self.alt_lba, self.data_start_lba, self.data_end_lba
        ));

        let lba_size = 1u64 << self.shift_lba;
        if self.is_primary {
            if self.entry_start != 2 {
                out.push_str(&format!(
                    "Note: {} unused blocks between GPT header and entry table\n",
                    self.entry_start.saturating_sub(2)
                ));
            }
            let end_entry = self.entry_start
                + ((self.entry_size as u64 * self.entry_count as u64 + lba_size - 1)
                    >> self.shift_lba);
            if end_entry < self.data_start_lba {
                out.push_str(&format!(
                    "Note: {} unused slice entry blocks before first usable block\n",
                    self.data_start_lba - end_entry
                ));
            }
        } else {
            if self.entry_start != self.data_end_lba + 1 {
                out.push_str(&format!(
                    "Note: {} unused slice entry blocks after last usable block\n",
                    self.entry_start.saturating_sub(self.data_end_lba + 1)
                ));
            }
            let end_entry = self.entry_start
                + ((self.entry_size as u64 * self.entry_count as u64 + lba_size - 1)
                    >> self.shift_lba);
            if end_entry < self.my_lba - 1 {
                out.push_str(&format!(
                    "Note: {} unused blocks between GPT header and entry table\n",
                    self.my_lba - end_entry + 1
                ));
            }
        }

        let mut current = self.data_start_lba;
        for (idx, slice) in (1usize..).zip(self.slices.iter()) {
            if !slice.is_empty() {
                if slice.start_lba != current {
                    out.push_str(&format!(
                        "Note: non-contiguous ({} unused)\n",
                        slice.start_lba.saturating_sub(current)
                    ));
                }
                current = slice.end_lba + 1;
                out.push_str(&format!(
                    "Name({}): \"{}\" start={} end={} count={}\n",
                    idx,
                    slice.name,
                    slice.start_lba,
                    slice.end_lba,
                    slice.end_lba - slice.start_lba + 1
                ));
                out.push_str(&format!(
                    "typ={} id={}\n",
                    format_uuid(&slice.type_uuid),
                    format_uuid(&slice.unique_uuid)
                ));
            }
        }
        current = current.saturating_sub(1);
        if self.data_end_lba != current {
            out.push_str(&format!(
                "Note: empty LBAs at end ({} unused)\n",
                self.data_end_lba.saturating_sub(current)
            ));
        }
        out
    }
}
