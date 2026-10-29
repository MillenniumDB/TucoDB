//! Catalog header constants and binary offsets for Page 0 of a graph file.

pub const MAGIC_NUMBER: [u8; 8] = [0x10, 0x0D, 0xEC, 0xAD, 0xE5, 0xDB, 0xEB, 0xDD];
pub const MAJOR_VERSION: u8 = 1;
pub const MINOR_VERSION: u8 = 0;
pub const PATCH_VERSION: u8 = 0;

// B+Trees Root Page Number Offsets (each is a 4-byte u32 little-endian)
pub const OFFSET_BPT_NODE_NAME: usize = 12;
pub const OFFSET_BPT_NAME_NODE: usize = 16;
pub const OFFSET_BPT_NODE_LABEL: usize = 20;
pub const OFFSET_BPT_LABEL_NODE: usize = 24;
pub const OFFSET_BPT_NODE_KEY_VALUE: usize = 28;
pub const OFFSET_BPT_KEY_VALUE_NODE: usize = 32;
pub const OFFSET_BPT_EDGE_KEY_VALUE: usize = 36;
pub const OFFSET_BPT_KEY_VALUE_EDGE: usize = 40;
pub const OFFSET_BPT_EDGE_FROM_TO_LABEL: usize = 44;
pub const OFFSET_BPT_FROM_TO_LABEL_EDGE: usize = 48;
pub const OFFSET_BPT_TO_LABEL_FROM_EDGE: usize = 52;
pub const OFFSET_BPT_LABEL_FROM_TO_EDGE: usize = 56;
pub const OFFSET_BPT_LABEL_TO_FROM_EDGE: usize = 60;
pub const OFFSET_BPT_EXT2ID: usize = 64;

// String and Free-List (GC) Block Pointers
pub const OFFSET_FIRST_STR_PAGE: usize = 68;
pub const OFFSET_LAST_STR_PAGE: usize = 72;
pub const OFFSET_GC_PAGE: usize = 76;

// Graph Statistics
pub const OFFSET_NODE_COUNT: usize = 80;
pub const OFFSET_EDGE_COUNT: usize = 88;
pub const OFFSET_NODE_LABEL_COUNT: usize = 96;
pub const OFFSET_NODE_KEY_COUNT: usize = 104;
pub const OFFSET_EDGE_KEY_COUNT: usize = 112;
pub const OFFSET_DELETED_NODES: usize = 120;
pub const OFFSET_DELETED_EDGES: usize = 128;

// Dictionary & Stats Entries
pub const OFFSET_START_STATS: usize = 136;
pub const OFFSET_NEXT_CATALOG_PAGE: usize = 4092;

pub fn read_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

pub fn write_u32(data: &mut [u8], offset: usize, val: u32) {
    data[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
}

pub fn read_u64(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

pub fn write_u64(data: &mut [u8], offset: usize, val: u64) {
    data[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
}
