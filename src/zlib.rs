use std::io::{self, Write};

use crate::checksum::adler32_update;
use crate::error::{Error, Result};

const LEN_BASE: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

fn data_err<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Data(msg.into()))
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    bits: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            buf: 0,
            bits: 0,
        }
    }

    fn ensure(&mut self, count: u32) -> Result<()> {
        while self.bits < count {
            if self.pos >= self.data.len() {
                return data_err("unexpected end of compressed deflate stream");
            }
            self.buf |= (self.data[self.pos] as u64) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, count: u32) -> Result<u32> {
        if count == 0 {
            return Ok(0);
        }
        self.ensure(count)?;
        let value = (self.buf & ((1u64 << count) - 1)) as u32;
        self.buf >>= count;
        self.bits -= count;
        Ok(value)
    }

    fn read_bit(&mut self) -> Result<u32> {
        self.read_bits(1)
    }

    fn align_to_byte(&mut self) {
        let drop = self.bits & 7;
        if drop != 0 {
            self.buf >>= drop;
            self.bits -= drop;
        }
    }

    fn read_aligned_byte(&mut self) -> Result<u8> {
        if self.bits >= 8 {
            let value = (self.buf & 0xFF) as u8;
            self.buf >>= 8;
            self.bits -= 8;
            return Ok(value);
        }
        if self.pos >= self.data.len() {
            return data_err("unexpected end of compressed deflate stream");
        }
        let value = self.data[self.pos];
        self.pos += 1;
        Ok(value)
    }

    fn read_aligned(&mut self, dst: &mut [u8]) -> Result<()> {
        let mut dst = dst;
        while !dst.is_empty() {
            if self.bits >= 8 {
                dst[0] = (self.buf & 0xFF) as u8;
                self.buf >>= 8;
                self.bits -= 8;
                dst = &mut dst[1..];
            } else {
                if self.pos >= self.data.len() {
                    return data_err("unexpected end of compressed deflate stream");
                }
                let count = dst.len().min(self.data.len() - self.pos);
                dst[..count].copy_from_slice(&self.data[self.pos..self.pos + count]);
                self.pos += count;
                return Ok(());
            }
        }
        Ok(())
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize > 15 {
                return data_err("invalid Huffman code length");
            }
            counts[len as usize] += 1;
        }
        counts[0] = 0;

        let mut left: i32 = 1;
        for &count in counts.iter().skip(1) {
            left <<= 1;
            left -= count as i32;
            if left < 0 {
                return data_err("oversubscribed Huffman code");
            }
        }

        let mut offsets = [0usize; 16];
        let mut total = 0usize;
        for len in 1..=15 {
            offsets[len] = total;
            total += counts[len] as usize;
        }

        let mut symbols = vec![0u16; total];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let slot = &mut offsets[len as usize];
                symbols[*slot] = symbol as u16;
                *slot += 1;
            }
        }

        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index = 0usize;
        for len in 1..=15 {
            code |= reader.read_bit()? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        data_err("invalid Huffman code in deflate stream")
    }
}

fn fixed_tables() -> Result<(Huffman, Huffman)> {
    let mut lit_lengths = [0u8; 288];
    for len in &mut lit_lengths[..144] {
        *len = 8;
    }
    for len in &mut lit_lengths[144..256] {
        *len = 9;
    }
    for len in &mut lit_lengths[256..280] {
        *len = 7;
    }
    for len in &mut lit_lengths[280..288] {
        *len = 8;
    }
    let dist_lengths = [5u8; 32];
    Ok((Huffman::new(&lit_lengths)?, Huffman::new(&dist_lengths)?))
}

fn read_dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman)> {
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 32 {
        return data_err("invalid dynamic Huffman header");
    }

    let mut cl_lengths = [0u8; 19];
    for &idx in &CODE_LENGTH_ORDER[..hclen] {
        cl_lengths[idx] = reader.read_bits(3)? as u8;
    }
    let cl = Huffman::new(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let symbol = cl.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let Some(&previous) = lengths.last() else {
                    return data_err("invalid repeat Huffman code");
                };
                let repeat = reader.read_bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return data_err("invalid dynamic Huffman code lengths");
                }
                for _ in 0..repeat {
                    lengths.push(previous);
                }
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return data_err("invalid dynamic Huffman code lengths");
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return data_err("invalid dynamic Huffman code lengths");
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            _ => return data_err("invalid code length symbol"),
        }
    }

    Ok((
        Huffman::new(&lengths[..hlit])?,
        Huffman::new(&lengths[hlit..])?,
    ))
}

struct InflateState<'a, F: FnMut(&[u8]) -> io::Result<()>> {
    window: Vec<u8>,
    wpos: usize,
    total: u64,
    out: Vec<u8>,
    adler: u32,
    sink: &'a mut F,
}

impl<'a, F: FnMut(&[u8]) -> io::Result<()>> InflateState<'a, F> {
    #[inline]
    fn push_byte(&mut self, byte: u8) {
        self.window[self.wpos] = byte;
        self.wpos = (self.wpos + 1) & 0x7FFF;
        self.out.push(byte);
        self.total += 1;
    }

    fn maybe_flush(&mut self) -> Result<()> {
        if self.out.len() >= 65536 {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if !self.out.is_empty() {
            self.adler = adler32_update(self.adler, &self.out);
            (self.sink)(&self.out)?;
            self.out.clear();
        }
        Ok(())
    }

    fn copy_match(&mut self, distance: usize, length: usize) -> Result<()> {
        if distance == 0 || distance > 32768 || distance as u64 > self.total {
            return data_err("invalid deflate distance");
        }
        for _ in 0..length {
            let source = self.wpos.wrapping_sub(distance) & 0x7FFF;
            let byte = self.window[source];
            self.push_byte(byte);
        }
        self.maybe_flush()
    }
}

fn inflate_block<F: FnMut(&[u8]) -> io::Result<()>>(
    reader: &mut BitReader<'_>,
    state: &mut InflateState<'_, F>,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<()> {
    loop {
        let symbol = lit.decode(reader)?;
        if symbol < 256 {
            state.push_byte(symbol as u8);
            state.maybe_flush()?;
        } else if symbol == 256 {
            return Ok(());
        } else {
            let idx = symbol as usize - 257;
            if idx >= LEN_BASE.len() {
                return data_err("invalid deflate length symbol");
            }
            let length = LEN_BASE[idx] + reader.read_bits(LEN_EXTRA[idx])? as usize;
            let dist_symbol = dist.decode(reader)? as usize;
            if dist_symbol >= DIST_BASE.len() {
                return data_err("invalid deflate distance symbol");
            }
            let distance =
                DIST_BASE[dist_symbol] + reader.read_bits(DIST_EXTRA[dist_symbol])? as usize;
            state.copy_match(distance, length)?;
        }
    }
}

fn inflate_stored<F: FnMut(&[u8]) -> io::Result<()>>(
    reader: &mut BitReader<'_>,
    state: &mut InflateState<'_, F>,
) -> Result<()> {
    reader.align_to_byte();
    let len = reader.read_aligned_byte()? as u16 | (reader.read_aligned_byte()? as u16) << 8;
    let nlen = reader.read_aligned_byte()? as u16 | (reader.read_aligned_byte()? as u16) << 8;
    if len != !nlen {
        return data_err("invalid stored deflate block length");
    }

    let mut remaining = len as usize;
    let mut buffer = [0u8; 32768];
    while remaining > 0 {
        let count = remaining.min(buffer.len());
        reader.read_aligned(&mut buffer[..count])?;
        for &byte in &buffer[..count] {
            state.push_byte(byte);
        }
        state.maybe_flush()?;
        remaining -= count;
    }
    Ok(())
}

pub fn inflate_zlib<F>(input: &[u8], mut sink: F) -> Result<u64>
where
    F: FnMut(&[u8]) -> io::Result<()>,
{
    if input.len() < 6 {
        return data_err("zlib stream is too short");
    }
    let cmf = input[0];
    let flg = input[1];
    if cmf & 0x0F != 8 {
        return data_err("unsupported zlib compression method");
    }
    if cmf >> 4 > 7 {
        return data_err("invalid zlib window size");
    }
    if ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return data_err("bad zlib header check");
    }
    if flg & 0x20 != 0 {
        return Err(Error::Unsupported(
            "zlib preset dictionaries are not supported".into(),
        ));
    }

    let mut reader = BitReader::new(&input[2..]);
    let mut state = InflateState {
        window: vec![0u8; 32768],
        wpos: 0,
        total: 0,
        out: Vec::with_capacity(65536),
        adler: 1,
        sink: &mut sink,
    };

    loop {
        let last = reader.read_bit()? != 0;
        let block_type = reader.read_bits(2)?;
        match block_type {
            0 => inflate_stored(&mut reader, &mut state)?,
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_block(&mut reader, &mut state, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = read_dynamic_tables(&mut reader)?;
                inflate_block(&mut reader, &mut state, &lit, &dist)?;
            }
            _ => return data_err("invalid deflate block type"),
        }
        if last {
            break;
        }
    }

    reader.align_to_byte();
    let mut trailer = [0u8; 4];
    for byte in &mut trailer {
        *byte = reader.read_aligned_byte()?;
    }
    state.flush()?;
    let expected = u32::from_be_bytes(trailer);
    if state.adler != expected {
        return data_err(format!(
            "zlib Adler-32 mismatch (computed={:08X}, original={:08X})",
            state.adler, expected
        ));
    }

    Ok(state.total)
}

pub fn decompress_zlib(input: &[u8]) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    inflate_zlib(input, |chunk| {
        output.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(output)
}

const ENCODER_BLOCK_SIZE: usize = 64 * 1024;
const HASH_SIZE: usize = 1 << 15;
const MAX_CHAIN: usize = 32;
const MAX_MATCH: usize = 258;
const MIN_MATCH: usize = 3;

fn reverse_bits(mut value: u32, count: u32) -> u32 {
    let mut result = 0u32;
    for _ in 0..count {
        result = (result << 1) | (value & 1);
        value >>= 1;
    }
    result
}

fn fixed_literal_code(symbol: u32) -> (u32, u32) {
    match symbol {
        0..=143 => (0x30 + symbol, 8),
        144..=255 => (0x190 + symbol - 144, 9),
        256..=279 => (symbol - 256, 7),
        280..=287 => (0xC0 + symbol - 280, 8),
        _ => unreachable!("invalid fixed literal symbol"),
    }
}

fn length_symbol(length: usize) -> (u32, u32) {
    for i in 0..LEN_BASE.len() {
        let next = if i + 1 < LEN_BASE.len() {
            LEN_BASE[i + 1]
        } else {
            259
        };
        if length < next {
            return (i as u32, (length - LEN_BASE[i]) as u32);
        }
    }
    unreachable!("invalid match length")
}

fn distance_symbol(distance: usize) -> (u32, u32) {
    for i in 0..DIST_BASE.len() {
        let next = if i + 1 < DIST_BASE.len() {
            DIST_BASE[i + 1]
        } else {
            u32::MAX as usize
        };
        if distance < next {
            return (i as u32, (distance - DIST_BASE[i]) as u32);
        }
    }
    unreachable!("invalid match distance")
}

#[inline]
fn hash3(data: &[u8], pos: usize) -> usize {
    (((data[pos] as usize) << 10) ^ ((data[pos + 1] as usize) << 5) ^ (data[pos + 2] as usize))
        & (HASH_SIZE - 1)
}

pub struct ZlibEncoder<'a> {
    out: &'a mut dyn Write,
    bitbuf: u64,
    bitcnt: u32,
    outbuf: Vec<u8>,
    history: Vec<u8>,
    pending: Vec<u8>,
    adler: u32,
    total_out: u64,
    finished: bool,
}

impl<'a> ZlibEncoder<'a> {
    pub fn new(out: &'a mut dyn Write) -> Result<Self> {
        let mut encoder = ZlibEncoder {
            out,
            bitbuf: 0,
            bitcnt: 0,
            outbuf: Vec::with_capacity(131072),
            history: Vec::with_capacity(32768),
            pending: Vec::with_capacity(ENCODER_BLOCK_SIZE),
            adler: 1,
            total_out: 0,
            finished: false,
        };
        encoder.raw_byte(0x78)?;
        encoder.raw_byte(0x01)?;
        Ok(encoder)
    }

    fn raw_byte(&mut self, byte: u8) -> Result<()> {
        self.outbuf.push(byte);
        self.total_out += 1;
        if self.outbuf.len() >= 131072 {
            self.flush_outbuf()?;
        }
        Ok(())
    }

    fn flush_outbuf(&mut self) -> Result<()> {
        if !self.outbuf.is_empty() {
            self.out.write_all(&self.outbuf)?;
            self.outbuf.clear();
        }
        Ok(())
    }

    fn write_bits(&mut self, value: u32, count: u32) -> Result<()> {
        self.bitbuf |= (value as u64) << self.bitcnt;
        self.bitcnt += count;
        while self.bitcnt >= 8 {
            self.raw_byte((self.bitbuf & 0xFF) as u8)?;
            self.bitbuf >>= 8;
            self.bitcnt -= 8;
        }
        Ok(())
    }

    fn emit_literal(&mut self, symbol: u32) -> Result<()> {
        let (code, bits) = fixed_literal_code(symbol);
        self.write_bits(reverse_bits(code, bits), bits)
    }

    fn emit_distance(&mut self, code: u32) -> Result<()> {
        self.write_bits(reverse_bits(code, 5), 5)
    }

    pub fn write(&mut self, mut data: &[u8]) -> Result<()> {
        if self.finished {
            return data_err("write after zlib encoder finished");
        }
        self.adler = adler32_update(self.adler, data);

        if !self.pending.is_empty() {
            let need = ENCODER_BLOCK_SIZE - self.pending.len();
            let take = need.min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() == ENCODER_BLOCK_SIZE {
                let mut block = std::mem::take(&mut self.pending);
                self.process_block(&block, false)?;
                block.clear();
                self.pending = block;
            }
        }

        while data.len() >= ENCODER_BLOCK_SIZE {
            let (block, rest) = data.split_at(ENCODER_BLOCK_SIZE);
            self.process_block(block, false)?;
            data = rest;
        }

        if !data.is_empty() {
            self.pending.extend_from_slice(data);
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<u64> {
        if self.finished {
            return Ok(self.total_out);
        }
        let mut block = std::mem::take(&mut self.pending);
        self.process_block(&block, true)?;
        block.clear();
        self.pending = block;

        if self.bitcnt > 0 {
            let byte = (self.bitbuf & 0xFF) as u8;
            self.bitbuf = 0;
            self.bitcnt = 0;
            self.raw_byte(byte)?;
        }
        let adler = self.adler.to_be_bytes();
        for byte in adler {
            self.raw_byte(byte)?;
        }
        self.flush_outbuf()?;
        self.finished = true;
        Ok(self.total_out)
    }

    fn process_block(&mut self, data: &[u8], last: bool) -> Result<()> {
        self.write_bits(last as u32, 1)?;
        self.write_bits(1, 2)?;

        let history_len = self.history.len();
        let total = history_len + data.len();
        let mut buffer = Vec::with_capacity(total);
        buffer.extend_from_slice(&self.history);
        buffer.extend_from_slice(data);

        let mut head = vec![-1i32; HASH_SIZE];
        let mut prev = vec![-1i32; total.max(1)];

        if history_len >= MIN_MATCH {
            for (pos, slot) in prev
                .iter_mut()
                .enumerate()
                .take(history_len - MIN_MATCH + 1)
            {
                let hash = hash3(&buffer, pos);
                *slot = head[hash];
                head[hash] = pos as i32;
            }
        }

        let mut pos = history_len;
        while pos < total {
            let max_len = (total - pos).min(MAX_MATCH);
            let mut best_len = 0usize;
            let mut best_dist = 0usize;

            if max_len >= MIN_MATCH {
                let hash = hash3(&buffer, pos);
                let mut candidate = head[hash];
                let mut chain = 0usize;
                while candidate >= 0 && chain < MAX_CHAIN {
                    let candidate_pos = candidate as usize;
                    let distance = pos - candidate_pos;
                    if distance > 32768 {
                        break;
                    }
                    if buffer[candidate_pos] == buffer[pos]
                        && buffer[candidate_pos + 1] == buffer[pos + 1]
                        && buffer[candidate_pos + 2] == buffer[pos + 2]
                    {
                        let mut len = 3usize;
                        while len < max_len && buffer[candidate_pos + len] == buffer[pos + len] {
                            len += 1;
                        }
                        if len > best_len {
                            best_len = len;
                            best_dist = distance;
                            if len >= max_len {
                                break;
                            }
                        }
                    }
                    candidate = prev[candidate_pos];
                    chain += 1;
                }
                prev[pos] = head[hash];
                head[hash] = pos as i32;
            }

            if best_len >= MIN_MATCH {
                let (len_code, len_extra_value) = length_symbol(best_len);
                self.emit_literal(257 + len_code)?;
                let extra_bits = LEN_EXTRA[len_code as usize];
                if extra_bits > 0 {
                    self.write_bits(len_extra_value, extra_bits)?;
                }
                let (dist_code, dist_extra_value) = distance_symbol(best_dist);
                self.emit_distance(dist_code)?;
                let dist_extra_bits = DIST_EXTRA[dist_code as usize];
                if dist_extra_bits > 0 {
                    self.write_bits(dist_extra_value, dist_extra_bits)?;
                }

                let insert_end = (pos + best_len).min(total.saturating_sub(2));
                let mut insert_pos = pos + 1;
                while insert_pos < insert_end {
                    let hash = hash3(&buffer, insert_pos);
                    prev[insert_pos] = head[hash];
                    head[hash] = insert_pos as i32;
                    insert_pos += 1;
                }
                pos += best_len;
            } else {
                self.emit_literal(buffer[pos] as u32)?;
                pos += 1;
            }
        }

        self.emit_literal(256)?;

        if total <= 32768 {
            self.history.clear();
            self.history.extend_from_slice(&buffer);
        } else {
            self.history.clear();
            self.history
                .extend_from_slice(&buffer[total - 32768..total]);
        }
        Ok(())
    }
}

pub fn compress_zlib(data: &[u8]) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    {
        let mut encoder = ZlibEncoder::new(&mut output)?;
        encoder.write(data)?;
        encoder.finish()?;
    }
    Ok(output)
}
