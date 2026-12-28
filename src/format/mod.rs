pub mod dz;
pub mod gpt;
pub mod kdz;
pub mod params;

use crate::error::{Error, Result};

pub struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        ByteReader { data, pos: 0 }
    }

    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        if self.pos + count > self.data.len() {
            return Err(Error::Format(format!(
                "truncated structure: needed {} bytes at offset {}, only {} available",
                count,
                self.pos,
                self.data.len().saturating_sub(self.pos)
            )));
        }
        let slice = &self.data[self.pos..self.pos + count];
        self.pos += count;
        Ok(slice)
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    pub fn string(&mut self, count: usize, field: &str) -> Result<String> {
        let raw = self.take(count)?;
        let end = raw
            .iter()
            .rposition(|&byte| byte != 0)
            .map(|pos| pos + 1)
            .unwrap_or(0);
        let trimmed = &raw[..end];
        if trimmed.contains(&0) {
            return Err(Error::Format(format!("extraneous data found IN {field}")));
        }
        std::str::from_utf8(trimmed)
            .map(|value| value.to_string())
            .map_err(|_| Error::Format(format!("field {field} is not valid UTF-8")))
    }

    pub fn zero_padding(&mut self, count: usize, field: &str) -> Result<()> {
        let raw = self.take(count)?;
        if raw.iter().any(|&byte| byte != 0) {
            return Err(Error::Format(format!("{field} is not empty")));
        }
        Ok(())
    }
}

pub struct ByteWriter {
    buffer: Vec<u8>,
}

impl ByteWriter {
    pub fn with_capacity(capacity: usize) -> Self {
        ByteWriter {
            buffer: Vec::with_capacity(capacity),
        }
    }

    pub fn bytes(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    pub fn zeros(&mut self, count: usize) {
        self.buffer.resize(self.buffer.len() + count, 0);
    }

    pub fn u16(&mut self, value: u16) {
        self.buffer.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.buffer.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.buffer.extend_from_slice(&value.to_le_bytes());
    }

    pub fn fixed_str(&mut self, value: &str, size: usize, field: &str) -> Result<()> {
        let bytes = value.as_bytes();
        if bytes.len() > size {
            return Err(Error::Format(format!(
                "value for {field} is too long ({} > {size})",
                bytes.len()
            )));
        }
        self.bytes(bytes);
        self.zeros(size - bytes.len());
        Ok(())
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buffer
    }
}
