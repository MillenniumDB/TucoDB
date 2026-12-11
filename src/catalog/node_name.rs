use std::fmt;

use crate::catalog::value::{Value, ValueDiskType};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::Record;
use crate::storage::page::PageId;

/// Strongly-typed identifier (`Name` / `NodeName`) for a graph node.
///
/// Every node has one of four identifier types:
/// - `String`: UTF-8 string (unquoted `[A-Za-z][A-Za-z_0-9]*` or double-quoted `"..."`).
/// - `Uint64`: Unsigned 64-bit integer (`_n<uint64>`), stored inline as 8 big-endian bytes.
/// - `Hex`: Hexadecimal byte sequence (`0x...`), normalized with leading zero bytes stripped
///   (minimum 1 byte `[0x00]`), stored inline as 8 right-aligned bytes if `<= 8` bytes or as
///   raw external bytes if `> 8` bytes.
/// - `Uuid`: 128-bit UUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`), stored on disk as 16 raw
///   bytes in external data pages instead of a 36-character string.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NodeName {
    String(String),
    Uint64(u64),
    Hex(Vec<u8>),
    Uuid([u8; 16]),
}

impl NodeName {
    /// Returns true if `s` matches the unquoted String node name regex `^[A-Za-z][A-Za-z_0-9]*$`.
    pub fn is_valid_unquoted_string(s: &str) -> bool {
        let bytes = s.as_bytes();
        !bytes.is_empty()
            && bytes[0].is_ascii_alphabetic()
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    }

    /// Creates a `NodeName::String`.
    pub fn string<S: Into<String>>(s: S) -> Self {
        Self::String(s.into())
    }

    /// Creates a `NodeName::Uint64`.
    pub fn uint64(val: u64) -> Self {
        Self::Uint64(val)
    }

    /// Creates a normalized `NodeName::Hex` from raw bytes (strips leading zero bytes, keeping at least `[0x00]`).
    pub fn from_hex_bytes(bytes: &[u8]) -> Self {
        Self::Hex(normalize_hex_bytes(bytes))
    }

    /// Parses a `0x...` / `0X...` (or bare hex digits) string into a normalized `NodeName::Hex`.
    /// Odd-length hex strings are left-padded with a leading `0` nibble (`0xABC` -> `[0x0A, 0xBC]`).
    pub fn hex_from_str(s: &str) -> Result<Self> {
        Ok(Self::Hex(parse_hex_bytes(s)?))
    }

    /// Parses a 36-character hyphenated UUID (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) into 16 raw bytes.
    pub fn uuid_from_str(s: &str) -> Result<Self> {
        Ok(Self::Uuid(parse_uuid_bytes(s)?))
    }

    /// Encodes this `NodeName` into a 9-byte `NodeNameID` record for storage in B+Trees.
    pub fn to_record<F>(&self, put_ext_fn: F) -> Result<Record<9>>
    where
        F: FnOnce(&[u8]) -> Result<u64>,
    {
        match self {
            Self::String(s) => {
                let s_bytes = s.as_bytes();
                if Value::str_fits_inline(s_bytes) {
                    let mut b = [0u8; 9];
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                    Ok(Record::new(b))
                } else {
                    let offset = put_ext_fn(s_bytes)?;
                    Ok(Value::encode_str_ext(s_bytes, offset))
                }
            }
            Self::Uint64(val) => Ok(Value::encode_uint64(*val)),
            Self::Hex(raw) => {
                let norm = normalize_hex_bytes(raw);
                if norm.len() <= 8 {
                    Ok(Value::encode_hex_inl(&norm))
                } else {
                    let offset = put_ext_fn(&norm)?;
                    Ok(Value::encode_hex_ext(&norm, offset))
                }
            }
            Self::Uuid(bytes) => {
                let offset = put_ext_fn(bytes)?;
                Ok(Value::encode_uuid(bytes, offset))
            }
        }
    }

    /// Encodes this `NodeName` into a 9-byte lookup record using an existing external-storage probe.
    /// Returns `Ok(None)` if the external bytes are not present in the database.
    pub fn to_lookup_record<F>(&self, find_ext_fn: F) -> Result<Option<Record<9>>>
    where
        F: FnOnce(&[u8]) -> Result<Option<u64>>,
    {
        match self {
            Self::String(s) => {
                let s_bytes = s.as_bytes();
                if Value::str_fits_inline(s_bytes) {
                    let mut b = [0u8; 9];
                    b[0] = ValueDiskType::StrInl as u8;
                    b[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                    Ok(Some(Record::new(b)))
                } else {
                    match find_ext_fn(s_bytes)? {
                        Some(offset) => Ok(Some(Value::encode_str_ext(s_bytes, offset))),
                        None => Ok(None),
                    }
                }
            }
            Self::Uint64(val) => Ok(Some(Value::encode_uint64(*val))),
            Self::Hex(raw) => {
                let norm = normalize_hex_bytes(raw);
                if norm.len() <= 8 {
                    Ok(Some(Value::encode_hex_inl(&norm)))
                } else {
                    match find_ext_fn(&norm)? {
                        Some(offset) => Ok(Some(Value::encode_hex_ext(&norm, offset))),
                        None => Ok(None),
                    }
                }
            }
            Self::Uuid(bytes) => match find_ext_fn(bytes)? {
                Some(offset) => Ok(Some(Value::encode_uuid(bytes, offset))),
                None => Ok(None),
            },
        }
    }

    /// Decodes a 9-byte `NodeNameID` record into a typed `NodeName`.
    pub fn from_record<F>(record: &Record<9>, get_ext_fn: F) -> Result<Self>
    where
        F: FnOnce(u64) -> Result<Vec<u8>>,
    {
        let disk_type = ValueDiskType::try_from(record[0])?;
        match disk_type {
            ValueDiskType::StrInl => {
                let mut len = 8;
                while len > 0 && record[len] == 0 {
                    len -= 1;
                }
                let s = std::str::from_utf8(&record[1..1 + len]).map_err(|e| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("Invalid UTF-8 in inline string node name: {}", e),
                    )
                })?;
                Ok(Self::String(s.to_string()))
            }
            ValueDiskType::StrExt => {
                let offset = Value::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                let s = String::from_utf8(bytes).map_err(|e| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("Invalid UTF-8 in external string node name: {}", e),
                    )
                })?;
                Ok(Self::String(s))
            }
            ValueDiskType::Uint64 => {
                let val = u64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::Uint64(val))
            }
            ValueDiskType::HexInl => {
                let norm = normalize_hex_bytes(&record[1..9]);
                Ok(Self::Hex(norm))
            }
            ValueDiskType::HexExt => {
                let offset = Value::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                if bytes.is_empty() {
                    return Err(DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        "External HEX node name cannot be empty".into(),
                    ));
                }
                Ok(Self::Hex(normalize_hex_bytes(&bytes)))
            }
            ValueDiskType::Uuid => {
                let offset = Value::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                let arr: [u8; 16] = bytes.try_into().map_err(|v: Vec<u8>| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("External UUID must be 16 bytes, found {} bytes", v.len()),
                    )
                })?;
                Ok(Self::Uuid(arr))
            }
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unsupported ValueDiskType for NodeName: {:?}", other),
            )),
        }
    }

    /// Formats the node name as a plain string (unquoted for String, `_n<id>`, `0x...`, or UUID).
    pub fn to_plain_string(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Uint64(val) => format!("_n{}", val),
            Self::Hex(bytes) => format_hex_bytes(bytes),
            Self::Uuid(bytes) => format_uuid_bytes(bytes),
        }
    }
}

impl fmt::Display for NodeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(s) => {
                if Self::is_valid_unquoted_string(s) {
                    write!(f, "{}", s)
                } else {
                    write!(f, "\"")?;
                    for ch in s.chars() {
                        match ch {
                            '"' => write!(f, "\\\"")?,
                            '\\' => write!(f, "\\\\")?,
                            '\n' => write!(f, "\\n")?,
                            '\t' => write!(f, "\\t")?,
                            '\r' => write!(f, "\\r")?,
                            '\0' => write!(f, "\\0")?,
                            other => write!(f, "{}", other)?,
                        }
                    }
                    write!(f, "\"")
                }
            }
            Self::Uint64(val) => write!(f, "_n{}", val),
            Self::Hex(bytes) => write!(f, "{}", format_hex_bytes(bytes)),
            Self::Uuid(bytes) => write!(f, "{}", format_uuid_bytes(bytes)),
        }
    }
}

/// Checks whether a 36-byte slice has valid UUID syntax (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
pub fn is_uuid_bytes(bytes: &[u8]) -> bool {
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Parses a `0x...` / `0X...` (or bare hex digits) string into minimal non-empty big-endian bytes.
/// Odd digit counts are left-padded with a leading `0` nibble (e.g. `0xABC` -> `[0x0A, 0xBC]`).
pub fn parse_hex_bytes(hex_str: &str) -> Result<Vec<u8>> {
    let clean = hex_str
        .strip_prefix("0x")
        .or_else(|| hex_str.strip_prefix("0X"))
        .unwrap_or(hex_str);

    if clean.is_empty() || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DatabaseError::InvalidNodeFormat(
            PageId::unassigned(),
            format!("Invalid hex node name: '{}'", hex_str),
        ));
    }

    let bytes = clean.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len().div_ceil(2));
    let mut i = 0;
    if bytes.len() % 2 == 1 {
        raw.push(hex_nibble(bytes[0]));
        i = 1;
    }
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i]);
        let lo = hex_nibble(bytes[i + 1]);
        raw.push((hi << 4) | lo);
        i += 2;
    }

    Ok(normalize_hex_bytes(&raw))
}

/// Strips leading `0x00` bytes from a big-endian byte slice, preserving at least `[0x00]`.
pub fn normalize_hex_bytes(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_empty() {
        return vec![0];
    }
    let first_nz = bytes
        .iter()
        .position(|&b| b != 0)
        .unwrap_or(bytes.len() - 1);
    bytes[first_nz..].to_vec()
}

/// Parses a 36-character hyphenated UUID into 16 raw bytes.
pub fn parse_uuid_bytes(uuid_str: &str) -> Result<[u8; 16]> {
    let b = uuid_str.as_bytes();
    if !is_uuid_bytes(b) {
        return Err(DatabaseError::InvalidNodeFormat(
            PageId::unassigned(),
            format!("Invalid UUID node name: '{}'", uuid_str),
        ));
    }
    let mut out = [0u8; 16];
    let mut out_idx = 0;
    let mut i = 0;
    while i < 36 {
        if b[i] == b'-' {
            i += 1;
            continue;
        }
        out[out_idx] = (hex_nibble(b[i]) << 4) | hex_nibble(b[i + 1]);
        out_idx += 1;
        i += 2;
    }
    Ok(out)
}

/// Formats raw bytes as an uppercase `0x...` hex string.
pub fn format_hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for &b in bytes {
        let _ = write!(&mut s, "{:02X}", b);
    }
    s
}

/// Formats 16 raw UUID bytes as a canonical lowercase hyphenated UUID string.
pub fn format_uuid_bytes(bytes: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

#[inline]
fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => unreachable!("hex_nibble called with non-hex byte"),
    }
}
