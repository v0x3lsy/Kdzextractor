use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use crate::error::{Error, Result};

const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
const EXT4_SUPERBLOCK_SIZE: usize = 1024;
const EXT4_MAGIC: u16 = 0xEF53;

const INCOMPAT_64BIT: u32 = 0x0080;
const INCOMPAT_META_BG: u32 = 0x0010;
const COMPAT_SPARSE_SUPER2: u32 = 0x0200;
const RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
const RO_COMPAT_BIGALLOC: u32 = 0x0200;

const BG_BLOCK_UNINIT: u16 = 0x0002;

pub struct Ext4Map {
    pub block_size: u64,
    pub total_blocks: u64,
    pub allocated: Vec<bool>,
}

fn le16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn le32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn read_exact_at(file: &mut File, offset: u64, buffer: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buffer).map_err(|err| {
        Error::Io(std::io::Error::new(
            err.kind(),
            format!("failed reading ext4 data at offset {offset}: {err}"),
        ))
    })
}

fn is_power_of(mut value: u64, base: u64) -> bool {
    if value < 1 {
        return false;
    }
    while value % base == 0 {
        value /= base;
    }
    value == 1
}

fn group_has_super(
    group: u64,
    sparse_super: bool,
    sparse_super2: bool,
    backup_bgs: &[u64; 2],
) -> bool {
    if group == 0 {
        return true;
    }
    if sparse_super2 {
        return backup_bgs[0] == group || backup_bgs[1] == group;
    }
    if sparse_super {
        is_power_of(group, 3) || is_power_of(group, 5) || is_power_of(group, 7)
    } else {
        true
    }
}

pub fn scan_ext4(file: &mut File, file_len: u64) -> Result<Ext4Map> {
    let mut superblock = [0u8; EXT4_SUPERBLOCK_SIZE];
    read_exact_at(file, EXT4_SUPERBLOCK_OFFSET, &mut superblock)
        .map_err(|err| Error::Format(format!("unable to read ext4 superblock: {err}")))?;

    if le16(&superblock, 0x38) != EXT4_MAGIC {
        return Err(Error::Format(
            "image does not contain an ext4 filesystem (superblock magic mismatch)".into(),
        ));
    }

    let blocks_count_lo = le32(&superblock, 0x04) as u64;
    let first_data_block = le32(&superblock, 0x14) as u64;
    let log_block_size = le32(&superblock, 0x18);
    let blocks_per_group = le32(&superblock, 0x20) as u64;
    let inodes_per_group = le32(&superblock, 0x28) as u64;
    let rev_level = le32(&superblock, 0x4C);
    let inode_size_field = le16(&superblock, 0x58);
    let feature_compat = le32(&superblock, 0x5C);
    let feature_incompat = le32(&superblock, 0x60);
    let feature_ro_compat = le32(&superblock, 0x64);
    let reserved_gdt_blocks = le16(&superblock, 0xCE) as u64;
    let desc_size_field = le16(&superblock, 0xFE);
    let blocks_count_hi = le32(&superblock, 0x150) as u64;
    let backup_bgs = [
        le32(&superblock, 0x24C) as u64,
        le32(&superblock, 0x250) as u64,
    ];

    if feature_incompat & INCOMPAT_META_BG != 0 {
        return Err(Error::Unsupported(
            "ext4 meta_bg feature is not supported by the built-in scanner".into(),
        ));
    }
    if feature_ro_compat & RO_COMPAT_BIGALLOC != 0 {
        return Err(Error::Unsupported(
            "ext4 bigalloc is not supported by the built-in scanner".into(),
        ));
    }
    if log_block_size > 6 {
        return Err(Error::Format(format!(
            "invalid ext4 block size shift: {log_block_size}"
        )));
    }
    let block_size = 1024u64 << log_block_size;
    if !(1024..=65536).contains(&block_size) {
        return Err(Error::Format(format!(
            "unsupported ext4 block size: {block_size}"
        )));
    }
    if first_data_block != 0 && first_data_block != 1 {
        return Err(Error::Format(format!(
            "unsupported ext4 first data block: {first_data_block}"
        )));
    }
    if blocks_per_group == 0 || inodes_per_group == 0 {
        return Err(Error::Format(
            "ext4 superblock has zero blocks/inodes per group".into(),
        ));
    }

    let is_64bit = feature_incompat & INCOMPAT_64BIT != 0;
    let blocks_count = if is_64bit {
        blocks_count_lo | (blocks_count_hi << 32)
    } else {
        blocks_count_lo
    };
    if blocks_count == 0 {
        return Err(Error::Format("ext4 filesystem has zero blocks".into()));
    }

    let desc_size = if is_64bit {
        (desc_size_field as u64).max(64)
    } else {
        (desc_size_field as u64).max(32)
    };
    if desc_size % 2 != 0 || !desc_size.is_power_of_two() || desc_size > block_size {
        return Err(Error::Format(format!(
            "unsupported ext4 group descriptor size: {desc_size}"
        )));
    }

    let inode_size = if rev_level >= 1 {
        (inode_size_field as u64).max(128)
    } else {
        128
    };
    if !inode_size.is_power_of_two() || inode_size > block_size {
        return Err(Error::Format(format!(
            "unsupported ext4 inode size: {inode_size}"
        )));
    }

    let fs_size = blocks_count
        .checked_mul(block_size)
        .ok_or_else(|| Error::Format("ext4 filesystem size overflow".into()))?;
    if file_len < fs_size {
        return Err(Error::Format(format!(
            "image is smaller than the ext4 filesystem size ({} < {fs_size})",
            file_len
        )));
    }

    let total_groups = (blocks_count - first_data_block).div_ceil(blocks_per_group);
    if total_groups == 0 || total_groups > (u32::MAX as u64) {
        return Err(Error::Format("invalid ext4 block group count".into()));
    }
    let total_blocks = usize::try_from(blocks_count)
        .map_err(|_| Error::Unsupported("ext4 filesystem is too large for this build".into()))?;
    if total_blocks > 1 << 34 {
        return Err(Error::Unsupported(
            "ext4 filesystem is too large to scan".into(),
        ));
    }

    let gdt_start_block = if block_size == 1024 { 2u64 } else { 1u64 };
    let gdt_bytes = total_groups
        .checked_mul(desc_size)
        .ok_or_else(|| Error::Format("ext4 group descriptor table overflow".into()))?;
    let gdt_blocks = gdt_bytes.div_ceil(block_size);
    let gdt_offset = gdt_start_block
        .checked_mul(block_size)
        .ok_or_else(|| Error::Format("ext4 group descriptor offset overflow".into()))?;
    let gdt_len = usize::try_from(gdt_bytes)
        .map_err(|_| Error::Unsupported("ext4 group descriptor table too large".into()))?;
    let mut gdt = vec![0u8; gdt_len];
    read_exact_at(file, gdt_offset, &mut gdt)?;

    let mut allocated = vec![false; total_blocks];
    let mark_block = |allocated: &mut Vec<bool>, block: u64| {
        if (block as usize) < allocated.len() {
            allocated[block as usize] = true;
        }
    };
    let mark_range = |allocated: &mut Vec<bool>, start: u64, count: u64| {
        let end = start.saturating_add(count).min(allocated.len() as u64);
        let mut block = start;
        while block < end {
            allocated[block as usize] = true;
            block += 1;
        }
    };

    let sparse_super = feature_ro_compat & RO_COMPAT_SPARSE_SUPER != 0;
    let sparse_super2 = feature_compat & COMPAT_SPARSE_SUPER2 != 0;
    if sparse_super2
        && backup_bgs
            .iter()
            .all(|&group| group == 0 || group >= total_groups)
    {
        return Err(Error::Format(
            "ext4 sparse_super2 has invalid backup group numbers".into(),
        ));
    }

    let inode_table_blocks = (inodes_per_group * inode_size).div_ceil(block_size);
    let gdt_blocks_for_group = gdt_blocks;
    let reserved_gdt_blocks = reserved_gdt_blocks.min(blocks_per_group);

    let mut group_infos = Vec::with_capacity(total_groups as usize);
    for group in 0..total_groups {
        let base = group * desc_size;
        let desc = &gdt[base as usize..(base + desc_size) as usize];
        let read_ptr = |lo_off: usize, hi_off: usize| -> u64 {
            let lo = le32(desc, lo_off) as u64;
            if desc_size >= 64 {
                lo | ((le32(desc, hi_off) as u64) << 32)
            } else {
                lo
            }
        };
        let block_bitmap = read_ptr(0x00, 0x20);
        let inode_bitmap = read_ptr(0x04, 0x24);
        let inode_table = read_ptr(0x08, 0x28);
        let flags = le16(desc, 0x12);
        group_infos.push((block_bitmap, inode_bitmap, inode_table, flags));
    }

    for (group, &(block_bitmap, inode_bitmap, inode_table, _flags)) in
        group_infos.iter().enumerate()
    {
        let group = group as u64;
        let group_first = first_data_block + group * blocks_per_group;

        if group_has_super(group, sparse_super, sparse_super2, &backup_bgs) {
            mark_block(&mut allocated, group_first);
            mark_range(
                &mut allocated,
                group_first + 1,
                gdt_blocks_for_group + reserved_gdt_blocks,
            );
        }

        mark_block(&mut allocated, block_bitmap);
        mark_block(&mut allocated, inode_bitmap);
        mark_range(&mut allocated, inode_table, inode_table_blocks);
    }

    let mut bitmap = vec![0u8; block_size as usize];
    for (group, &(block_bitmap, _inode_bitmap, _inode_table, flags)) in
        group_infos.iter().enumerate()
    {
        if flags & BG_BLOCK_UNINIT != 0 {
            continue;
        }
        if block_bitmap >= blocks_count {
            return Err(Error::Format(format!(
                "ext4 group {group} block bitmap is out of range"
            )));
        }
        read_exact_at(file, block_bitmap * block_size, &mut bitmap)?;
        let group_first = first_data_block + group as u64 * blocks_per_group;
        let blocks_in_group = blocks_per_group.min(blocks_count.saturating_sub(group_first));
        for bit in 0..blocks_in_group {
            let byte = bitmap[(bit / 8) as usize];
            if byte & (1 << (bit % 8)) != 0 {
                let block = group_first + bit;
                if (block as usize) < total_blocks {
                    allocated[block as usize] = true;
                }
            }
        }
    }

    Ok(Ext4Map {
        block_size,
        total_blocks: blocks_count,
        allocated,
    })
}
