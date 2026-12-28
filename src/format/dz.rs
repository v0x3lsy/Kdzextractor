use crate::error::{Error, Result};
use crate::format::{ByteReader, ByteWriter};

pub const DZ_MAGIC: [u8; 4] = [0x32, 0x96, 0x18, 0x74];
pub const DZ_CHUNK_MAGIC: [u8; 4] = [0x30, 0x12, 0x95, 0x78];
pub const DZ_HEADER_SIZE: usize = 512;
pub const DZ_CHUNK_SIZE: usize = 512;

#[derive(Debug, Clone)]
pub struct DzHeader {
    pub format_major: u32,
    pub format_minor: u32,
    pub device: String,
    pub version: String,
    pub chunk_count: u32,
    pub md5: [u8; 16],
    pub unknown0: u32,
    pub unknown1: [u8; 16],
    pub unknown2: String,
    pub build_type: String,
    pub unknown3: [u8; 4],
    pub android_version: String,
    pub old_date_code: String,
    pub unknown4: u32,
    pub unknown5: u64,
}

impl DzHeader {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != DZ_HEADER_SIZE {
            return Err(Error::Format("DZ header must be 512 bytes".into()));
        }
        let mut reader = ByteReader::new(data);
        let magic = reader.array::<4>()?;
        if magic != DZ_MAGIC {
            return Err(Error::Format("Bad DZ file header!".into()));
        }
        let format_major = reader.u32()?;
        let format_minor = reader.u32()?;
        let reserved0 = reader.u32()?;
        if reserved0 != 0 {
            return Err(Error::Format(format!(
                "Value supposed to be zero in field \"reserved0\" is non-zero ({reserved0:#x})"
            )));
        }
        let device = reader.string(32, "device")?;
        let version = reader.string(144, "version")?;
        let chunk_count = reader.u32()?;
        let md5 = reader.array::<16>()?;
        let unknown0 = reader.u32()?;
        let reserved1 = reader.u32()?;
        if reserved1 != 0 {
            return Err(Error::Format(format!(
                "Value supposed to be zero in field \"reserved1\" is non-zero ({reserved1:#x})"
            )));
        }
        let reserved4 = reader.u16()?;
        if reserved4 != 0 {
            return Err(Error::Format(format!(
                "Value supposed to be zero in field \"reserved4\" is non-zero ({reserved4:#x})"
            )));
        }
        let unknown1 = reader.array::<16>()?;
        let unknown2 = reader.string(50, "unknown2")?;
        let build_type = reader.string(20, "buildType")?;
        let unknown3 = reader.array::<4>()?;
        let android_version = reader.string(10, "androidVer")?;
        let old_date_code = reader.string(10, "oldDateCode")?;
        let reserved5 = reader.u32()?;
        if reserved5 != 0 {
            return Err(Error::Format(format!(
                "Value supposed to be zero in field \"reserved5\" is non-zero ({reserved5:#x})"
            )));
        }
        let unknown4 = reader.u32()?;
        let unknown5 = reader.u64()?;
        reader.zero_padding(164, "pad")?;

        Ok(DzHeader {
            format_major,
            format_minor,
            device,
            version,
            chunk_count,
            md5,
            unknown0,
            unknown1,
            unknown2,
            build_type,
            unknown3,
            android_version,
            old_date_code,
            unknown4,
            unknown5,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut writer = ByteWriter::with_capacity(DZ_HEADER_SIZE);
        writer.bytes(&DZ_MAGIC);
        writer.u32(self.format_major);
        writer.u32(self.format_minor);
        writer.u32(0);
        writer.fixed_str(&self.device, 32, "device")?;
        writer.fixed_str(&self.version, 144, "version")?;
        writer.u32(self.chunk_count);
        writer.bytes(&self.md5);
        writer.u32(self.unknown0);
        writer.u32(0);
        writer.u16(0);
        writer.bytes(&self.unknown1);
        writer.fixed_str(&self.unknown2, 50, "unknown2")?;
        writer.fixed_str(&self.build_type, 20, "buildType")?;
        writer.bytes(&self.unknown3);
        writer.fixed_str(&self.android_version, 10, "androidVer")?;
        writer.fixed_str(&self.old_date_code, 10, "oldDateCode")?;
        writer.u32(0);
        writer.u32(self.unknown4);
        writer.u64(self.unknown5);
        writer.zeros(164);
        Ok(writer.into_vec())
    }
}

#[derive(Debug, Clone)]
pub struct ChunkHeader {
    pub slice_name: String,
    pub chunk_name: String,
    pub target_size: u32,
    pub data_size: u32,
    pub md5: [u8; 16],
    pub target_addr: u32,
    pub trim_count: u32,
    pub dev: u32,
    pub crc32: u32,
}

impl ChunkHeader {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != DZ_CHUNK_SIZE {
            return Err(Error::Format("DZ chunk header must be 512 bytes".into()));
        }
        let mut reader = ByteReader::new(data);
        let magic = reader.array::<4>()?;
        if magic != DZ_CHUNK_MAGIC {
            return Err(Error::Format("Bad DZ chunk header!".into()));
        }
        let slice_name = reader.string(32, "sliceName")?;
        let chunk_name = reader.string(64, "chunkName")?;
        let target_size = reader.u32()?;
        let data_size = reader.u32()?;
        let md5 = reader.array::<16>()?;
        let target_addr = reader.u32()?;
        let trim_count = reader.u32()?;
        let dev = reader.u32()?;
        let crc32 = reader.u32()?;
        reader.zero_padding(372, "pad")?;

        Ok(ChunkHeader {
            slice_name,
            chunk_name,
            target_size,
            data_size,
            md5,
            target_addr,
            trim_count,
            dev,
            crc32,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut writer = ByteWriter::with_capacity(DZ_CHUNK_SIZE);
        writer.bytes(&DZ_CHUNK_MAGIC);
        writer.fixed_str(&self.slice_name, 32, "sliceName")?;
        writer.fixed_str(&self.chunk_name, 64, "chunkName")?;
        writer.u32(self.target_size);
        writer.u32(self.data_size);
        writer.bytes(&self.md5);
        writer.u32(self.target_addr);
        writer.u32(self.trim_count);
        writer.u32(self.dev);
        writer.u32(self.crc32);
        writer.zeros(372);
        Ok(writer.into_vec())
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn from_hex(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(Error::Format(format!("invalid hex value: {text}")));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let pair = std::str::from_utf8(&bytes[i..i + 2])
            .map_err(|_| Error::Format(format!("invalid hex value: {text}")))?;
        let value = u8::from_str_radix(pair, 16)
            .map_err(|_| Error::Format(format!("invalid hex value: {text}")))?;
        out.push(value);
        i += 2;
    }
    Ok(out)
}
