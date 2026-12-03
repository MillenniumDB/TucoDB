use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::Record;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ValueDiskType {
    StrInl = 0,
    StrExt = 1,
    HexInl = 2,
    HexExt = 3,
    Uuid = 4,
    Integer = 5,
    Decimal = 6,
    Double = 7,
    Bool = 8,
    DateTime = 9,
    List = 10,
    Dict = 11,
    Invalid = 12,
}

impl TryFrom<u8> for ValueDiskType {
    type Error = DatabaseError;

    fn try_from(val: u8) -> Result<Self> {
        match val {
            0 => Ok(Self::StrInl),
            1 => Ok(Self::StrExt),
            2 => Ok(Self::HexInl),
            3 => Ok(Self::HexExt),
            4 => Ok(Self::Uuid),
            5 => Ok(Self::Integer),
            6 => Ok(Self::Decimal),
            7 => Ok(Self::Double),
            8 => Ok(Self::Bool),
            9 => Ok(Self::DateTime),
            10 => Ok(Self::List),
            11 => Ok(Self::Dict),
            12 => Ok(Self::Invalid),
            other => Err(DatabaseError::InvalidNodeFormat(
                crate::storage::page::PageId::unassigned(),
                format!("Unknown ValueDiskType byte: 0x{:02X}", other),
            )),
        }
    }
}

/// Represents an 8-byte fixed-point Decimal number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Decimal(pub i64);

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Represents an 8-byte DateTime (e.g. microseconds timestamp).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DateTime(pub i64);

impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DateTime({})", self.0)
    }
}

/// High-level property graph value modeling the C++ Value class.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Null,
    Int(i64),
    Double(f64),
    Decimal(Decimal),
    Bool(bool),
    DateTime(DateTime),
    String(Arc<str>),
    Node(NodeId),
    Edge(EdgeId),
    Label(LabelId),
    Key(KeyId),
    List(Vec<Value>),
    Dict(BTreeMap<String, Value>),
}

impl Value {
    pub fn string<S: AsRef<str>>(s: S) -> Self {
        Self::String(Arc::from(s.as_ref()))
    }

    pub fn type_order(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Int(_) => 1,
            Self::Double(_) => 2,
            Self::Decimal(_) => 3,
            Self::Bool(_) => 4,
            Self::DateTime(_) => 5,
            Self::String(_) => 6,
            Self::Node(_) => 7,
            Self::Edge(_) => 8,
            Self::Label(_) => 9,
            Self::Key(_) => 10,
            Self::List(_) => 11,
            Self::Dict(_) => 12,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_int(&self) -> bool {
        matches!(self, Self::Int(_))
    }

    pub fn is_double(&self) -> bool {
        matches!(self, Self::Double(_))
    }

    pub fn is_decimal(&self) -> bool {
        matches!(self, Self::Decimal(_))
    }

    pub fn is_bool(&self) -> bool {
        matches!(self, Self::Bool(_))
    }

    pub fn is_datetime(&self) -> bool {
        matches!(self, Self::DateTime(_))
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn is_node(&self) -> bool {
        matches!(self, Self::Node(_))
    }

    pub fn is_edge(&self) -> bool {
        matches!(self, Self::Edge(_))
    }

    pub fn is_label(&self) -> bool {
        matches!(self, Self::Label(_))
    }

    pub fn is_key(&self) -> bool {
        matches!(self, Self::Key(_))
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Self::List(_))
    }

    pub fn is_dict(&self) -> bool {
        matches!(self, Self::Dict(_))
    }

    pub fn get_int(&self) -> Option<i64> {
        if let Self::Int(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_double(&self) -> Option<f64> {
        if let Self::Double(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_decimal(&self) -> Option<Decimal> {
        if let Self::Decimal(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_bool(&self) -> Option<bool> {
        if let Self::Bool(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_datetime(&self) -> Option<DateTime> {
        if let Self::DateTime(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_string(&self) -> Option<&str> {
        if let Self::String(v) = self {
            Some(v.as_ref())
        } else {
            None
        }
    }

    pub fn get_node(&self) -> Option<NodeId> {
        if let Self::Node(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_edge(&self) -> Option<EdgeId> {
        if let Self::Edge(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_label(&self) -> Option<LabelId> {
        if let Self::Label(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_key(&self) -> Option<KeyId> {
        if let Self::Key(v) = self {
            Some(*v)
        } else {
            None
        }
    }

    pub fn get_list(&self) -> Option<&[Value]> {
        if let Self::List(v) = self {
            Some(v)
        } else {
            None
        }
    }

    pub fn get_dict(&self) -> Option<&BTreeMap<String, Value>> {
        if let Self::Dict(v) = self {
            Some(v)
        } else {
            None
        }
    }

    /// Encodes an external string offset into a 9-byte STR_EXT record.
    pub fn encode_str_ext(prefix: &[u8], offset: u64) -> Record<9> {
        let mut bytes = [0u8; 9];
        bytes[0] = ValueDiskType::StrExt as u8;
        if !prefix.is_empty() {
            bytes[1] = prefix[0];
        }
        if prefix.len() > 1 {
            bytes[2] = prefix[1];
        }
        // 48-bit big-endian file offset
        bytes[3] = ((offset >> 40) & 0xFF) as u8;
        bytes[4] = ((offset >> 32) & 0xFF) as u8;
        bytes[5] = ((offset >> 24) & 0xFF) as u8;
        bytes[6] = ((offset >> 16) & 0xFF) as u8;
        bytes[7] = ((offset >> 8) & 0xFF) as u8;
        bytes[8] = (offset & 0xFF) as u8;
        Record::new(bytes)
    }

    /// Decodes the 48-bit external file offset from bytes 3..9 of a 9-byte record.
    pub fn decode_ext_offset(bytes: &[u8]) -> u64 {
        assert!(bytes.len() >= 9);
        ((bytes[3] as u64) << 40)
            | ((bytes[4] as u64) << 32)
            | ((bytes[5] as u64) << 24)
            | ((bytes[6] as u64) << 16)
            | ((bytes[7] as u64) << 8)
            | (bytes[8] as u64)
    }

    /// Encodes this value into a 9-byte record for storage in B+Trees.
    /// If the value is a string > 8 bytes, `put_str_fn` is called to allocate/dedup external storage.
    pub fn to_record<F>(&self, put_str_fn: F) -> Result<Record<9>>
    where
        F: FnOnce(&str) -> Result<u64>,
    {
        let mut bytes = [0u8; 9];
        match self {
            Self::Null => {
                bytes[0] = ValueDiskType::Invalid as u8;
            }
            Self::Int(val) => {
                bytes[0] = ValueDiskType::Integer as u8;
                bytes[1..9].copy_from_slice(&val.to_be_bytes());
            }
            Self::Double(val) => {
                bytes[0] = ValueDiskType::Double as u8;
                bytes[1..9].copy_from_slice(&val.to_be_bytes());
            }
            Self::Decimal(val) => {
                bytes[0] = ValueDiskType::Decimal as u8;
                bytes[1..9].copy_from_slice(&val.0.to_be_bytes());
            }
            Self::Bool(val) => {
                bytes[0] = ValueDiskType::Bool as u8;
                bytes[1] = if *val { 1 } else { 0 };
            }
            Self::DateTime(val) => {
                bytes[0] = ValueDiskType::DateTime as u8;
                bytes[1..9].copy_from_slice(&val.0.to_be_bytes());
            }
            Self::String(s) => {
                let s_bytes = s.as_bytes();
                if s_bytes.len() <= 8 {
                    bytes[0] = ValueDiskType::StrInl as u8;
                    bytes[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                } else {
                    let offset = put_str_fn(s.as_ref())?;
                    return Ok(Self::encode_str_ext(s_bytes, offset));
                }
            }
            Self::Node(n) => {
                bytes[0] = ValueDiskType::Integer as u8;
                let b6 = n.to_6_bytes();
                bytes[3..9].copy_from_slice(&b6);
            }
            Self::Edge(e) => {
                bytes[0] = ValueDiskType::Integer as u8;
                let b6 = e.to_6_bytes();
                bytes[3..9].copy_from_slice(&b6);
            }
            Self::Label(l) => {
                bytes[0] = ValueDiskType::Integer as u8;
                bytes[5..9].copy_from_slice(&l.id.to_be_bytes());
            }
            Self::Key(k) => {
                bytes[0] = ValueDiskType::Integer as u8;
                bytes[5..9].copy_from_slice(&k.id.to_be_bytes());
            }
            Self::List(_) => {
                // Lists are external structures stored via list encoder
                bytes[0] = ValueDiskType::List as u8;
            }
            Self::Dict(_) => {
                // Dictionaries are external structures stored via dict encoder
                bytes[0] = ValueDiskType::Dict as u8;
            }
        }
        Ok(Record::new(bytes))
    }

    /// Decodes a 9-byte record into a Value, using `get_str_fn` if the value is stored externally.
    pub fn from_record<F>(record: &Record<9>, get_str_fn: F) -> Result<Self>
    where
        F: FnOnce(u64) -> Result<String>,
    {
        let disk_type = ValueDiskType::try_from(record[0])?;
        match disk_type {
            ValueDiskType::Invalid => Ok(Self::Null),
            ValueDiskType::Integer => {
                let val = i64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::Int(val))
            }
            ValueDiskType::Double => {
                let val = f64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::Double(val))
            }
            ValueDiskType::Decimal => {
                let val = i64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::Decimal(Decimal(val)))
            }
            ValueDiskType::Bool => Ok(Self::Bool(record[1] != 0)),
            ValueDiskType::DateTime => {
                let val = i64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::DateTime(DateTime(val)))
            }
            ValueDiskType::StrInl => {
                // Find length (non-zero bytes or valid UTF-8 slice)
                let mut len = 8;
                while len > 0 && record[len] == 0 {
                    len -= 1;
                }
                let s = std::str::from_utf8(&record[1..1 + len]).map_err(|e| {
                    DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        format!("Invalid UTF-8 in inline string: {}", e),
                    )
                })?;
                Ok(Self::string(s))
            }
            ValueDiskType::StrExt | ValueDiskType::HexExt | ValueDiskType::Uuid => {
                let offset = Self::decode_ext_offset(&**record);
                let s = get_str_fn(offset)?;
                Ok(Self::string(s))
            }
            ValueDiskType::HexInl => {
                // Hex inline formatted as string
                let hex_str = format!("0x{:02x}{:02x}", record[1], record[2]);
                Ok(Self::string(hex_str))
            }
            ValueDiskType::List | ValueDiskType::Dict => {
                // For now, placeholder or external list decoding
                Ok(Self::Null)
            }
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Null => write!(f, "null"),
            Self::Int(v) => write!(f, "{}", v),
            Self::Double(v) => write!(f, "{}", v),
            Self::Decimal(v) => write!(f, "{}", v),
            Self::Bool(v) => write!(f, "{}", v),
            Self::DateTime(v) => write!(f, "{}", v),
            Self::String(v) => write!(f, "\"{}\"", v),
            Self::Node(v) => write!(f, "Node({})", v),
            Self::Edge(v) => write!(f, "Edge({})", v),
            Self::Label(v) => write!(f, "Label({})", v),
            Self::Key(v) => write!(f, "Key({})", v),
            Self::List(l) => {
                write!(f, "[")?;
                for (i, elem) in l.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", elem)?;
                }
                write!(f, "]")
            }
            Self::Dict(d) => {
                write!(f, "{{")?;
                for (i, (k, v)) in d.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "\"{}\": {}", k, v)?;
                }
                write!(f, "}}")
            }
        }
    }
}

impl Eq for Value {}

impl std::hash::Hash for Value {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Null => {}
            Self::Int(i) => i.hash(state),
            Self::Double(d) => d.to_bits().hash(state),
            Self::Decimal(d) => d.hash(state),
            Self::Bool(b) => b.hash(state),
            Self::DateTime(dt) => dt.hash(state),
            Self::String(s) => s.hash(state),
            Self::Node(n) => n.hash(state),
            Self::Edge(e) => e.hash(state),
            Self::Label(l) => l.hash(state),
            Self::Key(k) => k.hash(state),
            Self::List(l) => l.hash(state),
            Self::Dict(d) => d.hash(state),
        }
    }
}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering;
        match (self, other) {
            (Self::Null, Self::Null) => Some(Ordering::Equal),
            (Self::Null, _) => Some(Ordering::Less),
            (_, Self::Null) => Some(Ordering::Greater),

            (Self::Int(a), Self::Int(b)) => a.partial_cmp(b),
            (Self::Int(a), Self::Double(b)) => (*a as f64).partial_cmp(b),
            (Self::Double(a), Self::Int(b)) => a.partial_cmp(&(*b as f64)),
            (Self::Double(a), Self::Double(b)) => a.partial_cmp(b),

            (Self::Decimal(a), Self::Decimal(b)) => a.partial_cmp(b),
            (Self::Bool(a), Self::Bool(b)) => a.partial_cmp(b),
            (Self::DateTime(a), Self::DateTime(b)) => a.partial_cmp(b),
            (Self::String(a), Self::String(b)) => a.partial_cmp(b),
            (Self::Node(a), Self::Node(b)) => a.partial_cmp(b),
            (Self::Edge(a), Self::Edge(b)) => a.partial_cmp(b),
            (Self::Label(a), Self::Label(b)) => a.partial_cmp(b),
            (Self::Key(a), Self::Key(b)) => a.partial_cmp(b),
            (Self::List(a), Self::List(b)) => a.partial_cmp(b),
            (Self::Dict(a), Self::Dict(b)) => a.partial_cmp(b),

            (a, b) => a.type_order().partial_cmp(&b.type_order()),
        }
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Double(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<Decimal> for Value {
    fn from(v: Decimal) -> Self {
        Self::Decimal(v)
    }
}

impl From<DateTime> for Value {
    fn from(v: DateTime) -> Self {
        Self::DateTime(v)
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::string(v)
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::string(v)
    }
}

impl From<NodeId> for Value {
    fn from(v: NodeId) -> Self {
        Self::Node(v)
    }
}

impl From<EdgeId> for Value {
    fn from(v: EdgeId) -> Self {
        Self::Edge(v)
    }
}

impl From<LabelId> for Value {
    fn from(v: LabelId) -> Self {
        Self::Label(v)
    }
}

impl From<KeyId> for Value {
    fn from(v: KeyId) -> Self {
        Self::Key(v)
    }
}

impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Self::List(v)
    }
}

impl From<BTreeMap<String, Value>> for Value {
    fn from(v: BTreeMap<String, Value>) -> Self {
        Self::Dict(v)
    }
}
