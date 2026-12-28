use crate::error::{Error, Result};
use crate::format::{ByteReader, ByteWriter};

pub const KDZ_MAGIC_V0: [u8; 8] = [0x28, 0x05, 0x00, 0x00, 0x34, 0x31, 0x25, 0x80];
pub const KDZ_MAGIC_V1: [u8; 8] = [0x18, 0x05, 0x00, 0x00, 0x32, 0x79, 0x44, 0x50];
pub const KDZ_MAGIC_V2: [u8; 8] = [0x28, 0x05, 0x00, 0x00, 0x24, 0x38, 0x22, 0x25];
pub const KDZ_ENTRY_SIZE: usize = 272;

pub fn format_version(magic: &[u8]) -> Option<u32> {
    if magic == KDZ_MAGIC_V0 {
        Some(0)
    } else if magic == KDZ_MAGIC_V1 {
        Some(1)
    } else if magic == KDZ_MAGIC_V2 {
        Some(2)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct KdzEntry {
    pub name: String,
    pub length: u64,
    pub offset: u64,
}

impl KdzEntry {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() != KDZ_ENTRY_SIZE {
            return Err(Error::Format("KDZ entry must be 272 bytes".into()));
        }
        let mut reader = ByteReader::new(data);
        let name = reader.string(256, "name")?;
        let length = reader.u64()?;
        let offset = reader.u64()?;
        Ok(KdzEntry {
            name,
            length,
            offset,
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut writer = ByteWriter::with_capacity(KDZ_ENTRY_SIZE);
        writer.fixed_str(&self.name, 256, "name")?;
        writer.u64(self.length);
        writer.u64(self.offset);
        Ok(writer.into_vec())
    }
}
