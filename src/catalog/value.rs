use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

pub use crate::catalog::datetime::{DateTime, DateTimeType};
pub use crate::catalog::decimal::Decimal;
use crate::catalog::ids::{EdgeId, GraphSlot, KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::path::GraphPath;
use crate::catalog::strings::write_size;
use crate::catalog::tensor::{MAX_TENSOR_DIM, Tensor, TensorDType, TensorElement, TensorType};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::Record;
use crate::storage::page::PageId;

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
    Uint64 = 13,
    // 14 and 15 were tensors in the old tensor format.
    /// References to graph objects (C7). The 8 bytes are the id, big-endian, so records sort
    /// by id. Before these tags existed, such values were stored with the `Integer` tag.
    Node = 16,
    Edge = 17,
    Label = 18,
    Key = 19,
    /// Tensors: 0x20 plus the `TensorDType`. 0x22..=0x2F are for further datatypes.
    TensorF32 = 0x20,
    TensorF64 = 0x21,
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
            13 => Ok(Self::Uint64),
            16 => Ok(Self::Node),
            17 => Ok(Self::Edge),
            18 => Ok(Self::Label),
            19 => Ok(Self::Key),
            0x20 => Ok(Self::TensorF32),
            0x21 => Ok(Self::TensorF64),
            other => Err(DatabaseError::InvalidNodeFormat(
                crate::storage::page::PageId::unassigned(),
                format!("Unknown ValueDiskType byte: 0x{:02X}", other),
            )),
        }
    }
}

/// High-level property graph value modeling the C++ Value class.
///
/// `PartialEq`/`Eq`/`Hash` are the *grouping* equality used by DISTINCT, GROUP BY and hash
/// sets: values must have the same type, all NaNs are equal, and `-0.0 == 0.0`. MQL's `==` is
/// [`Value::query_eq`] (numbers by value across types, IEEE NaN), and MQL's `<`/`>` are
/// `PartialOrd` (IEEE: NaN is unordered). `ORDER BY` uses the total order [`Value::sort_cmp`].
#[derive(Debug, Clone, Default)]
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
    /// Portable graph-independent node identity used across `GraphScope` boundaries in
    /// multi-graph queries. Single-graph queries continue to use `Value::Node(NodeId)`.
    NodeName(Arc<NodeName>),
    Edge(EdgeId),
    /// Graph-scoped edge identifier produced when crossing a `GraphScope` boundary in a
    /// multi-graph query. Edges from different `GraphSlot`s are never equal even when they
    /// share the same local `EdgeId`.
    ScopedEdge(GraphSlot, EdgeId),
    Label(LabelId),
    Key(KeyId),
    List(Arc<Vec<Value>>),
    Dict(Arc<BTreeMap<String, Value>>),
    Tensor(Tensor),
    Path(Arc<GraphPath>),
    /// Graph-scoped path value produced when crossing a `GraphScope` boundary in a
    /// multi-graph query.
    ScopedPath(GraphSlot, Arc<GraphPath>),
}

const _: () = assert!(std::mem::size_of::<Value>() == 24);

impl Value {
    pub fn string<S: AsRef<str>>(s: S) -> Self {
        Self::String(Arc::from(s.as_ref()))
    }

    pub fn list(items: Vec<Value>) -> Self {
        Self::List(Arc::new(items))
    }

    pub fn dict(map: BTreeMap<String, Value>) -> Self {
        Self::Dict(Arc::new(map))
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
            Self::Node(_) | Self::NodeName(_) => 7,
            Self::Edge(_) | Self::ScopedEdge(_, _) => 8,
            Self::Label(_) => 9,
            Self::Key(_) => 10,
            Self::List(_) => 11,
            Self::Dict(_) => 12,
            Self::Tensor(Tensor::F32(_)) => 13,
            Self::Tensor(Tensor::F64(_)) => 14,
            Self::Path(_) | Self::ScopedPath(_, _) => 15,
        }
    }

    pub fn is_tensor(&self) -> bool {
        matches!(self, Self::Tensor(_))
    }

    pub fn as_tensor(&self) -> Option<&Tensor> {
        match self {
            Self::Tensor(t) => Some(t),
            _ => None,
        }
    }

    /// Encodes a reference to slot `slot_id` of the store of tensors of type `ty`:
    /// `[0x20 | dtype, dim - 1: u16 BE, top 2 bytes of hash32 BE, slot_id: u32 BE]`.
    ///
    /// The bytes before the slot ID are the same for equal tensors, so they serve as an index
    /// prefix for exact lookups. The hash only narrows them: candidates must be verified.
    pub fn encode_tensor(ty: TensorType, hash32: u32, slot_id: u32) -> Record<9> {
        debug_assert!((2..=MAX_TENSOR_DIM as u32).contains(&ty.dim));
        let mut bytes = [0u8; 9];
        bytes[0] = match ty.dtype {
            TensorDType::F32 => ValueDiskType::TensorF32 as u8,
            TensorDType::F64 => ValueDiskType::TensorF64 as u8,
        };
        bytes[1..3].copy_from_slice(&((ty.dim - 1) as u16).to_be_bytes());
        bytes[3..5].copy_from_slice(&hash32.to_be_bytes()[..2]);
        bytes[5..9].copy_from_slice(&slot_id.to_be_bytes());
        Record::new(bytes)
    }

    /// Decodes a tensor 9-byte record into `(type, slot_id)` if the tag is a tensor type.
    pub fn decode_tensor_record(record: &Record<9>) -> Option<(TensorType, u32)> {
        let dtype = match ValueDiskType::try_from(record[0]).ok()? {
            ValueDiskType::TensorF32 => TensorDType::F32,
            ValueDiskType::TensorF64 => TensorDType::F64,
            _ => return None,
        };
        let dim = u32::from(u16::from_be_bytes([record[1], record[2]])) + 1;
        let slot_id = u32::from_be_bytes(record[5..9].try_into().unwrap());
        Some((TensorType::new(dtype, dim), slot_id))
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

    pub fn is_date(&self) -> bool {
        matches!(self, Self::DateTime(dt) if dt.is_date())
    }

    pub fn is_time(&self) -> bool {
        matches!(self, Self::DateTime(dt) if dt.is_time())
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::String(_))
    }

    pub fn is_node(&self) -> bool {
        matches!(self, Self::Node(_) | Self::NodeName(_))
    }

    pub fn is_edge(&self) -> bool {
        matches!(self, Self::Edge(_) | Self::ScopedEdge(_, _))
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

    pub fn get_node_name(&self) -> Option<&NodeName> {
        if let Self::NodeName(v) = self {
            Some(v.as_ref())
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

    pub fn get_scoped_edge(&self) -> Option<(GraphSlot, EdgeId)> {
        if let Self::ScopedEdge(slot, e) = self {
            Some((*slot, *e))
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
    /// Whether a string is stored inline (`StrInl`): at most 8 bytes and not ending in U+0000.
    /// Inline strings are NUL-padded without a length, so a trailing NUL would be lost; such
    /// strings are stored externally instead, which keeps every string exact.
    #[inline]
    pub fn str_fits_inline(bytes: &[u8]) -> bool {
        bytes.len() <= 8 && bytes.last() != Some(&0)
    }

    pub fn encode_str_ext(prefix: &[u8], offset: u64) -> Record<9> {
        Self::encode_ext_with_prefix(ValueDiskType::StrExt, prefix, offset)
    }

    /// Encodes an inline unsigned 64-bit integer (`_n<uint64>`) into a 9-byte UINT64 record.
    pub fn encode_uint64(val: u64) -> Record<9> {
        let mut bytes = [0u8; 9];
        bytes[0] = ValueDiskType::Uint64 as u8;
        bytes[1..9].copy_from_slice(&val.to_be_bytes());
        Record::new(bytes)
    }

    /// Encodes an inline hexadecimal byte slice (`<= 8` bytes) right-aligned into a 9-byte HEX_INL record.
    ///
    /// Example: `[0xFA, 0xCA, 0xDE]` -> `[HexInl, 00, 00, 00, 00, 00, FA, CA, DE]`.
    pub fn encode_hex_inl(hex_bytes: &[u8]) -> Record<9> {
        assert!(hex_bytes.len() <= 8, "HEX_INL supports at most 8 bytes");
        let mut bytes = [0u8; 9];
        bytes[0] = ValueDiskType::HexInl as u8;
        let start = 9 - hex_bytes.len();
        bytes[start..9].copy_from_slice(hex_bytes);
        Record::new(bytes)
    }

    /// Encodes an external hexadecimal byte slice (`> 8` bytes) into a 9-byte HEX_EXT record
    /// (tag + 2-byte prefix + 48-bit big-endian file offset).
    pub fn encode_hex_ext(prefix: &[u8], offset: u64) -> Record<9> {
        Self::encode_ext_with_prefix(ValueDiskType::HexExt, prefix, offset)
    }

    /// Encodes a 16-byte UUID stored externally into a 9-byte UUID record
    /// (tag + 2-byte UUID prefix + 48-bit big-endian file offset).
    pub fn encode_uuid(uuid_bytes: &[u8; 16], offset: u64) -> Record<9> {
        Self::encode_ext_with_prefix(ValueDiskType::Uuid, uuid_bytes, offset)
    }

    fn encode_ext_with_prefix(disk_type: ValueDiskType, prefix: &[u8], offset: u64) -> Record<9> {
        let mut bytes = [0u8; 9];
        bytes[0] = disk_type as u8;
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

    /// Encodes an external list offset into a 9-byte LIST record (tag + 2 zero bytes + 48-bit offset).
    pub fn encode_list_ext(offset: u64) -> Record<9> {
        Self::encode_ext_container(ValueDiskType::List, offset)
    }

    /// Encodes an external dictionary offset into a 9-byte DICT record (tag + 2 zero bytes + 48-bit offset).
    pub fn encode_dict_ext(offset: u64) -> Record<9> {
        Self::encode_ext_container(ValueDiskType::Dict, offset)
    }

    fn encode_ext_container(disk_type: ValueDiskType, offset: u64) -> Record<9> {
        let mut bytes = [0u8; 9];
        bytes[0] = disk_type as u8;
        bytes[3] = ((offset >> 40) & 0xFF) as u8;
        bytes[4] = ((offset >> 32) & 0xFF) as u8;
        bytes[5] = ((offset >> 24) & 0xFF) as u8;
        bytes[6] = ((offset >> 16) & 0xFF) as u8;
        bytes[7] = ((offset >> 8) & 0xFF) as u8;
        bytes[8] = (offset & 0xFF) as u8;
        Record::new(bytes)
    }

    /// Serializes a list of values into a canonical self-contained byte representation.
    pub fn encode_list_bytes(elems: &[Value]) -> Vec<u8> {
        let mut out = Vec::new();
        write_size(elems.len(), &mut out);
        for elem in elems {
            encode_nested_value(elem, &mut out);
        }
        out
    }

    /// Serializes a dictionary into a canonical self-contained byte representation
    /// (entries are written in ascending BTreeMap key order).
    pub fn encode_dict_bytes(map: &BTreeMap<String, Value>) -> Vec<u8> {
        let mut out = Vec::new();
        write_size(map.len(), &mut out);
        for (k, v) in map {
            let k_bytes = k.as_bytes();
            write_size(k_bytes.len(), &mut out);
            out.extend_from_slice(k_bytes);
            encode_nested_value(v, &mut out);
        }
        out
    }

    /// Deserializes a list from its canonical byte representation.
    pub fn decode_list_bytes(bytes: &[u8]) -> Result<Self> {
        let mut cursor = BinaryDecoder::new(bytes);
        let list = cursor.read_list(0)?;
        if cursor.remaining() != 0 {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Trailing {} bytes in serialized list", cursor.remaining()),
            ));
        }
        Ok(Self::list(list))
    }

    /// Deserializes a dictionary from its canonical byte representation.
    pub fn decode_dict_bytes(bytes: &[u8]) -> Result<Self> {
        let mut cursor = BinaryDecoder::new(bytes);
        let dict = cursor.read_dict(0)?;
        if cursor.remaining() != 0 {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!(
                    "Trailing {} bytes in serialized dictionary",
                    cursor.remaining()
                ),
            ));
        }
        Ok(Self::dict(dict))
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

    /// Encodes a signed `i64` into 8 big-endian bytes whose unsigned lexicographical order
    /// matches numeric `i64` order (`i64::MIN < -1 < 0 < 1 < i64::MAX`).
    #[inline]
    pub fn encode_sortable_i64(val: i64) -> [u8; 8] {
        ((val as u64) ^ (1u64 << 63)).to_be_bytes()
    }

    /// Decodes an 8-byte sortable integer representation back into a signed `i64`.
    #[inline]
    pub fn decode_sortable_i64(bytes: [u8; 8]) -> i64 {
        (u64::from_be_bytes(bytes) ^ (1u64 << 63)) as i64
    }

    /// Encodes an IEEE-754 `f64` into 8 big-endian bytes whose unsigned lexicographical order
    /// matches numeric order (`-inf < -10.0 < -1.0 < 0.0 < 1.0 < 10.0 < +inf`).
    /// Canonicalizes `-0.0` to `+0.0` so equal zeros map to the same index key.
    #[inline]
    pub fn encode_sortable_f64(val: f64) -> [u8; 8] {
        let bits = if val == 0.0 { 0u64 } else { val.to_bits() };
        let sortable = if (bits & (1u64 << 63)) != 0 {
            !bits
        } else {
            bits ^ (1u64 << 63)
        };
        sortable.to_be_bytes()
    }

    /// Decodes an 8-byte sortable floating-point representation back into an `f64`.
    #[inline]
    pub fn decode_sortable_f64(bytes: [u8; 8]) -> f64 {
        let sortable = u64::from_be_bytes(bytes);
        let bits = if (sortable & (1u64 << 63)) != 0 {
            sortable ^ (1u64 << 63)
        } else {
            !sortable
        };
        f64::from_bits(bits)
    }

    /// Encodes this value into a 9-byte record for storage in B+Trees.
    /// If the value requires external storage (string > 8 bytes, list, or dictionary),
    /// `put_ext_fn` is called to allocate/dedup external storage.
    pub fn to_record<F>(&self, put_ext_fn: F) -> Result<Record<9>>
    where
        F: FnOnce(&[u8]) -> Result<u64>,
    {
        let mut bytes = [0u8; 9];
        match self {
            Self::Null => {
                bytes[0] = ValueDiskType::Invalid as u8;
            }
            Self::Int(val) => {
                bytes[0] = ValueDiskType::Integer as u8;
                bytes[1..9].copy_from_slice(&Self::encode_sortable_i64(*val));
            }
            Self::Double(val) => {
                bytes[0] = ValueDiskType::Double as u8;
                bytes[1..9].copy_from_slice(&Self::encode_sortable_f64(*val));
            }
            Self::Decimal(val) => {
                bytes[0] = ValueDiskType::Decimal as u8;
                bytes[1..9].copy_from_slice(&Self::encode_sortable_i64(val.0));
            }
            Self::Bool(val) => {
                bytes[0] = ValueDiskType::Bool as u8;
                bytes[1] = if *val { 1 } else { 0 };
            }
            Self::DateTime(val) => {
                bytes[0] = ValueDiskType::DateTime as u8;
                bytes[1..9].copy_from_slice(&val.to_bytes());
            }
            Self::String(s) => {
                let s_bytes = s.as_bytes();
                if Self::str_fits_inline(s_bytes) {
                    bytes[0] = ValueDiskType::StrInl as u8;
                    bytes[1..1 + s_bytes.len()].copy_from_slice(s_bytes);
                } else {
                    let offset = put_ext_fn(s_bytes)?;
                    return Ok(Self::encode_str_ext(s_bytes, offset));
                }
            }
            // Their own tags, so they read back as what was stored (C7).
            Self::Node(n) => {
                bytes[0] = ValueDiskType::Node as u8;
                bytes[1..9].copy_from_slice(&n.id.to_be_bytes());
            }
            Self::Edge(e) => {
                bytes[0] = ValueDiskType::Edge as u8;
                bytes[1..9].copy_from_slice(&e.id.to_be_bytes());
            }
            Self::Label(l) => {
                bytes[0] = ValueDiskType::Label as u8;
                bytes[1..9].copy_from_slice(&(l.id as u64).to_be_bytes());
            }
            Self::Key(k) => {
                bytes[0] = ValueDiskType::Key as u8;
                bytes[1..9].copy_from_slice(&(k.id as u64).to_be_bytes());
            }
            Self::List(elems) => {
                Self::validate_nested_storable(self)?;
                let encoded = Self::encode_list_bytes(elems);
                let offset = put_ext_fn(&encoded)?;
                return Ok(Self::encode_list_ext(offset));
            }
            Self::Dict(map) => {
                Self::validate_nested_storable(self)?;
                let encoded = Self::encode_dict_bytes(map);
                let offset = put_ext_fn(&encoded)?;
                return Ok(Self::encode_dict_ext(offset));
            }
            Self::Tensor(_) => {
                return Err(DatabaseError::QueryExecution(
                    "Tensor values must be encoded via a key-scoped tensor store".into(),
                ));
            }
            Self::NodeName(_) | Self::ScopedEdge(_, _) => {
                return Err(DatabaseError::QueryExecution(
                    "Multi-graph entity references must be resolved to the target graph before storing as a property"
                        .into(),
                ));
            }
            Self::Path(_) | Self::ScopedPath(_, _) => {
                return Err(DatabaseError::QueryExecution(
                    "Path values cannot be stored as graph properties".into(),
                ));
            }
        }
        Ok(Record::new(bytes))
    }

    /// Rejects values that cannot be stored losslessly inside a persisted `List` or `Dict`:
    /// - `Path` / `ScopedPath`: nested encoding would only keep their display string (P6).
    /// - `NodeName` / `ScopedEdge`: nested encoding would silently degrade `NodeName` to a plain
    ///   string or strip `GraphSlot` from `ScopedEdge` (aliasing an unrelated edge in the target
    ///   graph).
    fn validate_nested_storable(value: &Value) -> Result<()> {
        fn check(v: &Value) -> Result<()> {
            match v {
                Value::Path(_) | Value::ScopedPath(_, _) => Err(DatabaseError::QueryExecution(
                    "Path values cannot be stored as graph properties, not even inside a list or dictionary"
                        .into(),
                )),
                Value::NodeName(_) | Value::ScopedEdge(_, _) => Err(DatabaseError::QueryExecution(
                    "Multi-graph entity references cannot be stored as graph properties, not even inside a list or dictionary"
                        .into(),
                )),
                Value::List(elems) => {
                    for elem in elems.iter() {
                        check(elem)?;
                    }
                    Ok(())
                }
                Value::Dict(map) => {
                    for val in map.values() {
                        check(val)?;
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        check(value)
    }

    /// Encodes this value into a 9-byte lookup record without allocating external storage.
    /// Returns `Ok(None)` if the value requires external storage that is not present, or if the
    /// value (or a nested element) is non-storable (`Path`, `NodeName`, `ScopedEdge`, `Tensor`).
    pub fn to_lookup_record<F>(&self, find_ext_fn: F) -> Result<Option<Record<9>>>
    where
        F: FnOnce(&[u8]) -> Result<Option<u64>>,
    {
        match self {
            Self::Tensor(_)
            | Self::NodeName(_)
            | Self::ScopedEdge(_, _)
            | Self::Path(_)
            | Self::ScopedPath(_, _) => Ok(None),
            Self::String(s) if !Self::str_fits_inline(s.as_bytes()) => {
                let s_bytes = s.as_bytes();
                match find_ext_fn(s_bytes)? {
                    Some(offset) => Ok(Some(Self::encode_str_ext(s_bytes, offset))),
                    None => Ok(None),
                }
            }
            Self::List(elems) => {
                if Self::validate_nested_storable(self).is_err() {
                    return Ok(None);
                }
                let encoded = Self::encode_list_bytes(elems);
                match find_ext_fn(&encoded)? {
                    Some(offset) => Ok(Some(Self::encode_list_ext(offset))),
                    None => Ok(None),
                }
            }
            Self::Dict(map) => {
                if Self::validate_nested_storable(self).is_err() {
                    return Ok(None);
                }
                let encoded = Self::encode_dict_bytes(map);
                match find_ext_fn(&encoded)? {
                    Some(offset) => Ok(Some(Self::encode_dict_ext(offset))),
                    None => Ok(None),
                }
            }
            _ => self
                .to_record(|_| unreachable!("inline value does not allocate external bytes"))
                .map(Some),
        }
    }

    /// Decodes a 9-byte record into a Value, using `get_ext_fn` if the value is stored externally.
    pub fn from_record<F>(record: &Record<9>, get_ext_fn: F) -> Result<Self>
    where
        F: FnOnce(u64) -> Result<Vec<u8>>,
    {
        let disk_type = ValueDiskType::try_from(record[0])?;
        match disk_type {
            ValueDiskType::Invalid => Ok(Self::Null),
            ValueDiskType::Integer => {
                let val = Self::decode_sortable_i64(record[1..9].try_into().unwrap());
                Ok(Self::Int(val))
            }
            // Graph 0, like references nested in lists: a record does not know its graph.
            ValueDiskType::Node | ValueDiskType::Edge => {
                let id = u64::from_be_bytes(record[1..9].try_into().unwrap());
                if id > NodeId::MAX_ID {
                    return Err(DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        format!("Node or edge reference {id} out of range"),
                    ));
                }
                Ok(if disk_type == ValueDiskType::Node {
                    Self::Node(NodeId::new(id))
                } else {
                    Self::Edge(EdgeId::new(id))
                })
            }
            ValueDiskType::Label | ValueDiskType::Key => {
                let id = u64::from_be_bytes(record[1..9].try_into().unwrap());
                let id = u32::try_from(id).map_err(|_| {
                    DatabaseError::InvalidNodeFormat(
                        crate::storage::page::PageId::unassigned(),
                        format!("Label or key reference {id} out of range"),
                    )
                })?;
                Ok(if disk_type == ValueDiskType::Label {
                    Self::Label(LabelId::new(id))
                } else {
                    Self::Key(KeyId::new(id))
                })
            }
            ValueDiskType::Double => {
                let val = Self::decode_sortable_f64(record[1..9].try_into().unwrap());
                Ok(Self::Double(val))
            }
            ValueDiskType::Decimal => {
                let val = Self::decode_sortable_i64(record[1..9].try_into().unwrap());
                Ok(Self::Decimal(Decimal(val)))
            }
            ValueDiskType::Bool => Ok(Self::Bool(record[1] != 0)),
            ValueDiskType::DateTime => {
                let raw: [u8; 8] = record[1..9].try_into().unwrap();
                let dt = DateTime::from_bytes(raw)
                    .map_err(|msg| DatabaseError::InvalidNodeFormat(PageId::unassigned(), msg))?;
                Ok(Self::DateTime(dt))
            }
            ValueDiskType::StrInl => {
                // Find length (non-zero bytes or valid UTF-8 slice)
                let mut len = 8;
                while len > 0 && record[len] == 0 {
                    len -= 1;
                }
                let s = std::str::from_utf8(&record[1..1 + len]).map_err(|e| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("Invalid UTF-8 in inline string: {}", e),
                    )
                })?;
                Ok(Self::string(s))
            }
            ValueDiskType::StrExt => {
                let offset = Self::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                let s = String::from_utf8(bytes).map_err(|e| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("Invalid UTF-8 in external string: {}", e),
                    )
                })?;
                Ok(Self::string(s))
            }
            ValueDiskType::Uint64 => {
                let val = u64::from_be_bytes(record[1..9].try_into().unwrap());
                Ok(Self::string(format!("_n{}", val)))
            }
            ValueDiskType::HexInl => {
                let norm = crate::catalog::node_name::normalize_hex_bytes(&record[1..9]);
                Ok(Self::string(crate::catalog::node_name::format_hex_bytes(
                    &norm,
                )))
            }
            ValueDiskType::HexExt => {
                let offset = Self::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                if bytes.is_empty() {
                    return Err(DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        "External HEX value cannot be empty".into(),
                    ));
                }
                let norm = crate::catalog::node_name::normalize_hex_bytes(&bytes);
                Ok(Self::string(crate::catalog::node_name::format_hex_bytes(
                    &norm,
                )))
            }
            ValueDiskType::Uuid => {
                let offset = Self::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                let arr: [u8; 16] = bytes.try_into().map_err(|v: Vec<u8>| {
                    DatabaseError::InvalidNodeFormat(
                        PageId::unassigned(),
                        format!("External UUID must be 16 bytes, found {} bytes", v.len()),
                    )
                })?;
                Ok(Self::string(crate::catalog::node_name::format_uuid_bytes(
                    &arr,
                )))
            }
            ValueDiskType::List => {
                let offset = Self::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                Self::decode_list_bytes(&bytes)
            }
            ValueDiskType::Dict => {
                let offset = Self::decode_ext_offset(&**record);
                let bytes = get_ext_fn(offset)?;
                Self::decode_dict_bytes(&bytes)
            }
            ValueDiskType::TensorF32 | ValueDiskType::TensorF64 => {
                Err(DatabaseError::InvalidNodeFormat(
                    PageId::unassigned(),
                    "Tensor records must be decoded via GraphCatalog with (key_id, entity_kind)"
                        .into(),
                ))
            }
        }
    }
}

const MAX_NESTING_DEPTH: usize = 256;

const TAG_NULL: u8 = 0;
const TAG_INT: u8 = 1;
const TAG_DOUBLE: u8 = 2;
const TAG_DECIMAL: u8 = 3;
const TAG_BOOL: u8 = 4;
const TAG_DATETIME: u8 = 5;
const TAG_STRING: u8 = 6;
const TAG_LIST: u8 = 7;
const TAG_DICT: u8 = 8;
const TAG_NODE: u8 = 9;
const TAG_EDGE: u8 = 10;
const TAG_LABEL: u8 = 11;
const TAG_KEY: u8 = 12;
const TAG_TENSOR_F32: u8 = 13;
const TAG_TENSOR_F64: u8 = 14;

fn encode_nested_value(val: &Value, out: &mut Vec<u8>) {
    match val {
        Value::Null => out.push(TAG_NULL),
        Value::Int(v) => {
            out.push(TAG_INT);
            out.extend_from_slice(&v.to_be_bytes());
        }
        Value::Double(v) => {
            // Canonical like `Eq`/`Hash` (`-0.0 == 0.0`, all NaNs equal), so equal lists and
            // dicts get the same blob and deduplicate to one external value (C8).
            let c = if *v == 0.0 {
                0.0
            } else if v.is_nan() {
                f64::NAN
            } else {
                *v
            };
            out.push(TAG_DOUBLE);
            out.extend_from_slice(&c.to_be_bytes());
        }
        Value::Decimal(v) => {
            out.push(TAG_DECIMAL);
            out.extend_from_slice(&v.0.to_be_bytes());
        }
        Value::Bool(v) => {
            out.push(TAG_BOOL);
            out.push(if *v { 1 } else { 0 });
        }
        Value::DateTime(v) => {
            out.push(TAG_DATETIME);
            out.extend_from_slice(&v.to_bytes());
        }
        Value::String(s) => {
            out.push(TAG_STRING);
            let s_bytes = s.as_bytes();
            write_size(s_bytes.len(), out);
            out.extend_from_slice(s_bytes);
        }
        Value::List(elems) => {
            out.push(TAG_LIST);
            write_size(elems.len(), out);
            for elem in elems.iter() {
                encode_nested_value(elem, out);
            }
        }
        Value::Dict(map) => {
            out.push(TAG_DICT);
            write_size(map.len(), out);
            for (k, v) in map.iter() {
                let k_bytes = k.as_bytes();
                write_size(k_bytes.len(), out);
                out.extend_from_slice(k_bytes);
                encode_nested_value(v, out);
            }
        }
        Value::Node(n) => {
            out.push(TAG_NODE);
            out.extend_from_slice(&n.to_6_bytes());
        }
        Value::NodeName(name) => {
            let s = name.to_plain_string();
            out.push(TAG_STRING);
            write_size(s.len(), out);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Edge(e) | Value::ScopedEdge(_, e) => {
            out.push(TAG_EDGE);
            out.extend_from_slice(&e.to_6_bytes());
        }
        Value::Label(l) => {
            out.push(TAG_LABEL);
            out.extend_from_slice(&l.to_4_bytes());
        }
        Value::Key(k) => {
            out.push(TAG_KEY);
            out.extend_from_slice(&k.to_4_bytes());
        }
        Value::Tensor(Tensor::F32(vals)) => encode_tensor_elements(TAG_TENSOR_F32, vals, out),
        Value::Tensor(Tensor::F64(vals)) => encode_tensor_elements(TAG_TENSOR_F64, vals, out),
        Value::Path(p) | Value::ScopedPath(_, p) => {
            let s = p.to_string();
            out.push(TAG_STRING);
            write_size(s.len(), out);
            out.extend_from_slice(s.as_bytes());
        }
    }
}

fn encode_tensor_elements<T: TensorElement>(tag: u8, vals: &[T], out: &mut Vec<u8>) {
    out.push(tag);
    write_size(vals.len(), out);
    for v in vals {
        out.extend_from_slice(v.canonical().to_le_bytes().as_ref());
    }
}

struct BinaryDecoder<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinaryDecoder<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_u8(&mut self) -> Result<u8> {
        if self.pos >= self.bytes.len() {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Unexpected EOF while decoding external value".into(),
            ));
        }
        let b = self.bytes[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_tensor_elements<const N: usize, T>(&mut self) -> Result<Arc<[T]>>
    where
        T: TensorElement<Bytes = [u8; N]>,
    {
        let len = self.read_leb128()?;
        let mut vals = Vec::with_capacity(len.min(self.remaining() / N));
        for _ in 0..len {
            vals.push(T::from_le_bytes(self.read_exact::<N>()?));
        }
        Ok(Arc::from(vals))
    }

    fn read_exact<const N: usize>(&mut self) -> Result<[u8; N]> {
        if N > self.bytes.len() - self.pos {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Unexpected EOF while decoding external value".into(),
            ));
        }
        let mut buf = [0u8; N];
        buf.copy_from_slice(&self.bytes[self.pos..self.pos + N]);
        self.pos += N;
        Ok(buf)
    }

    fn read_leb128(&mut self) -> Result<usize> {
        let mut res = 0usize;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.read_u8()?;
            res |= ((b & 0x7F) as usize) << shift;
            if (b & 0x80) == 0 {
                return Ok(res);
            }
            shift += 7;
        }
        Err(DatabaseError::InvalidNodeFormat(
            PageId::unassigned(),
            "Malformed LEB128 length in external value".into(),
        ))
    }

    fn read_string(&mut self) -> Result<String> {
        let len = self.read_leb128()?;
        // `pos <= bytes.len()` always holds; `pos + len` could overflow on corrupt data (C9).
        if len > self.bytes.len() - self.pos {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Unexpected EOF while decoding string in external value".into(),
            ));
        }
        let slice = &self.bytes[self.pos..self.pos + len];
        self.pos += len;
        let s = std::str::from_utf8(slice).map_err(|e| {
            DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Invalid UTF-8 in nested external string: {}", e),
            )
        })?;
        Ok(s.to_string())
    }

    fn read_list(&mut self, depth: usize) -> Result<Vec<Value>> {
        if depth > MAX_NESTING_DEPTH {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Maximum nesting depth exceeded while decoding list".into(),
            ));
        }
        let count = self.read_leb128()?;
        let mut elems = Vec::with_capacity(count.min(self.remaining()));
        for _ in 0..count {
            elems.push(self.read_value(depth + 1)?);
        }
        Ok(elems)
    }

    fn read_dict(&mut self, depth: usize) -> Result<BTreeMap<String, Value>> {
        if depth > MAX_NESTING_DEPTH {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                "Maximum nesting depth exceeded while decoding dictionary".into(),
            ));
        }
        let count = self.read_leb128()?;
        let mut map = BTreeMap::new();
        for _ in 0..count {
            let key = self.read_string()?;
            let val = self.read_value(depth + 1)?;
            map.insert(key, val);
        }
        Ok(map)
    }

    fn read_value(&mut self, depth: usize) -> Result<Value> {
        let tag = self.read_u8()?;
        match tag {
            TAG_NULL => Ok(Value::Null),
            TAG_INT => Ok(Value::Int(i64::from_be_bytes(self.read_exact::<8>()?))),
            TAG_DOUBLE => Ok(Value::Double(f64::from_be_bytes(self.read_exact::<8>()?))),
            TAG_DECIMAL => Ok(Value::Decimal(Decimal(i64::from_be_bytes(
                self.read_exact::<8>()?,
            )))),
            TAG_BOOL => Ok(Value::Bool(self.read_u8()? != 0)),
            TAG_DATETIME => {
                let dt = DateTime::from_bytes(self.read_exact::<8>()?)
                    .map_err(|msg| DatabaseError::InvalidNodeFormat(PageId::unassigned(), msg))?;
                Ok(Value::DateTime(dt))
            }
            TAG_STRING => Ok(Value::string(self.read_string()?)),
            TAG_LIST => Ok(Value::list(self.read_list(depth)?)),
            TAG_DICT => Ok(Value::dict(self.read_dict(depth)?)),
            TAG_NODE => Ok(Value::Node(NodeId::from_6_bytes(&self.read_exact::<6>()?))),
            TAG_EDGE => Ok(Value::Edge(EdgeId::from_6_bytes(&self.read_exact::<6>()?))),
            TAG_LABEL => Ok(Value::Label(LabelId::from_4_bytes(
                &self.read_exact::<4>()?,
            ))),
            TAG_KEY => Ok(Value::Key(KeyId::from_4_bytes(&self.read_exact::<4>()?))),
            TAG_TENSOR_F32 => Ok(Value::Tensor(Tensor::F32(self.read_tensor_elements()?))),
            TAG_TENSOR_F64 => Ok(Value::Tensor(Tensor::F64(self.read_tensor_elements()?))),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown nested value tag: 0x{:02X}", other),
            )),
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
            Self::Node(v) => write!(f, "_n{}", v),
            Self::NodeName(v) => write!(f, "{}", v),
            Self::Edge(v) => write!(f, "_e{}", v),
            Self::ScopedEdge(slot, v) => write!(f, "_e{}@{}", v, slot),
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
            Self::Tensor(t) => write!(f, "{}", t),
            Self::Path(p) => write!(f, "{}", p),
            Self::ScopedPath(slot, p) => write!(f, "{}@{}", p, slot),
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
            // Consistent with `eq`: one hash for all NaNs and for both zeros.
            Self::Double(d) => {
                let canonical = if d.is_nan() {
                    f64::NAN
                } else if *d == 0.0 {
                    0.0
                } else {
                    *d
                };
                canonical.to_bits().hash(state)
            }
            Self::Decimal(d) => d.hash(state),
            Self::Bool(b) => b.hash(state),
            Self::DateTime(dt) => dt.hash(state),
            Self::String(s) => s.hash(state),
            Self::Node(n) => n.hash(state),
            Self::NodeName(n) => n.hash(state),
            Self::Edge(e) => e.hash(state),
            Self::ScopedEdge(slot, e) => {
                slot.hash(state);
                e.id.hash(state);
            }
            Self::Label(l) => l.hash(state),
            Self::Key(k) => k.hash(state),
            Self::List(l) => l.hash(state),
            Self::Dict(d) => d.hash(state),
            Self::Tensor(t) => t.hash(state),
            Self::Path(p) => p.hash(state),
            Self::ScopedPath(slot, p) => {
                slot.hash(state);
                p.hash(state);
            }
        }
    }
}

impl Value {
    /// MQL `==`: numbers compare by value across `Int`, `Double` and `Decimal` (see
    /// [`crate::catalog::numeric`]); every other pair uses exact `PartialEq`, so values of
    /// different non-numeric types are never equal. Lists and dicts compare structurally,
    /// element types included.
    pub fn query_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Int(_) | Self::Double(_) | Self::Decimal(_),
                Self::Int(_) | Self::Double(_) | Self::Decimal(_),
            ) => self.partial_cmp(other) == Some(std::cmp::Ordering::Equal),
            (Self::List(a), Self::List(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.strict_ieee_eq(y))
            }
            (Self::Dict(a), Self::Dict(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((ka, va), (kb, vb))| ka == kb && va.strict_ieee_eq(vb))
            }
            _ => self == other,
        }
    }

    /// Element equality inside lists and dicts for `==`: same type required (`[1] != [1.0]`),
    /// but NaN is never equal, as at top level.
    fn strict_ieee_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Double(a), Self::Double(b)) => a == b,
            (Self::List(_), Self::List(_)) | (Self::Dict(_), Self::Dict(_)) => self.query_eq(other),
            _ => self == other,
        }
    }

    fn is_nan(&self) -> bool {
        matches!(self, Self::Double(d) if d.is_nan())
    }

    /// Total order for sorting (`ORDER BY`, top-k): `partial_cmp`, except that NaN, which
    /// `partial_cmp` leaves unordered, sorts after every other number and before `Bool`, and
    /// all NaNs are equal. Lists and dicts compare element-wise with the same rule.
    pub fn sort_cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Self::List(a), Self::List(b)) => {
                for (x, y) in a.iter().zip(b.iter()) {
                    let ord = x.sort_cmp(y);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.len().cmp(&b.len())
            }
            (Self::Dict(a), Self::Dict(b)) => {
                for ((ka, va), (kb, vb)) in a.iter().zip(b.iter()) {
                    let ord = ka.cmp(kb).then_with(|| va.sort_cmp(vb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.len().cmp(&b.len())
            }
            _ => self.partial_cmp(other).unwrap_or_else(|| {
                // Only NaN against a number is unordered.
                self.is_nan().cmp(&other.is_nan())
            }),
        }
    }

    /// Exact stored-form equality used by property mutation no-change checks (`SET`).
    ///
    /// Unlike `PartialEq` (where `DateTime::eq` compares only the UTC instant), this also
    /// distinguishes `DateTime` subkinds (`date` vs `datetime` vs `time`) and timezone offsets,
    /// including inside nested `List` and `Dict` values.
    pub fn storage_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::DateTime(a), Self::DateTime(b)) => a.to_u64() == b.to_u64(),
            (Self::List(a), Self::List(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.storage_eq(y))
            }
            (Self::Dict(a), Self::Dict(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((k1, v1), (k2, v2))| k1 == k2 && v1.storage_eq(v2))
            }
            _ => self == other,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Int(a), Self::Int(b)) => a == b,
            // Grouping equality: all NaNs are one value (and -0.0 == 0.0, as in IEEE).
            (Self::Double(a), Self::Double(b)) => a == b || (a.is_nan() && b.is_nan()),
            (Self::Decimal(a), Self::Decimal(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::DateTime(a), Self::DateTime(b)) => a == b,
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Node(a), Self::Node(b)) => a == b,
            (Self::NodeName(a), Self::NodeName(b)) => a == b,
            (Self::Edge(a), Self::Edge(b)) => a == b,
            (Self::ScopedEdge(sa, a), Self::ScopedEdge(sb, b)) => sa == sb && a.id == b.id,
            (Self::Label(a), Self::Label(b)) => a == b,
            (Self::Key(a), Self::Key(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Dict(a), Self::Dict(b)) => a == b,
            (Self::Tensor(a), Self::Tensor(b)) => a == b,
            (Self::Path(a), Self::Path(b)) => a == b,
            (Self::ScopedPath(sa, a), Self::ScopedPath(sb, b)) => sa == sb && a == b,
            _ => false,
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
            // Exact, not through f64 (2^53 + 1 > 2^53 as a Double).
            (Self::Int(a), Self::Double(b)) => crate::catalog::numeric::cmp_int_f64(*a, *b),
            (Self::Double(a), Self::Int(b)) => {
                crate::catalog::numeric::cmp_int_f64(*b, *a).map(Ordering::reverse)
            }
            (Self::Double(a), Self::Double(b)) => a.partial_cmp(b),

            (Self::Decimal(a), Self::Decimal(b)) => a.partial_cmp(b),
            (Self::Decimal(a), Self::Int(b)) => Some(a.cmp_int(*b)),
            (Self::Int(a), Self::Decimal(b)) => Some(b.cmp_int(*a).reverse()),
            (Self::Decimal(a), Self::Double(b)) => a.to_f64().partial_cmp(b),
            (Self::Double(a), Self::Decimal(b)) => a.partial_cmp(&b.to_f64()),
            (Self::Bool(a), Self::Bool(b)) => a.partial_cmp(b),
            (Self::DateTime(a), Self::DateTime(b)) => a.partial_cmp(b),
            (Self::String(a), Self::String(b)) => a.partial_cmp(b),
            (Self::Node(a), Self::Node(b)) => a.partial_cmp(b),
            (Self::NodeName(a), Self::NodeName(b)) => a.partial_cmp(b),
            (Self::Node(_), Self::NodeName(_)) => Some(Ordering::Less),
            (Self::NodeName(_), Self::Node(_)) => Some(Ordering::Greater),
            (Self::Edge(a), Self::Edge(b)) => a.partial_cmp(b),
            (Self::ScopedEdge(sa, a), Self::ScopedEdge(sb, b)) => {
                (sa, a.id).partial_cmp(&(sb, b.id))
            }
            (Self::Edge(_), Self::ScopedEdge(_, _)) => Some(Ordering::Less),
            (Self::ScopedEdge(_, _), Self::Edge(_)) => Some(Ordering::Greater),
            (Self::Label(a), Self::Label(b)) => a.partial_cmp(b),
            (Self::Key(a), Self::Key(b)) => a.partial_cmp(b),
            (Self::List(a), Self::List(b)) => a.partial_cmp(b),
            (Self::Dict(a), Self::Dict(b)) => a.partial_cmp(b),
            (Self::Tensor(a), Self::Tensor(b)) => a.partial_cmp(b),
            (Self::Path(a), Self::Path(b)) => a.partial_cmp(b),
            (Self::ScopedPath(sa, a), Self::ScopedPath(sb, b)) => (sa, a).partial_cmp(&(sb, b)),
            (Self::Path(_), Self::ScopedPath(_, _)) => Some(Ordering::Less),
            (Self::ScopedPath(_, _), Self::Path(_)) => Some(Ordering::Greater),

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
        Self::list(v)
    }
}

impl From<BTreeMap<String, Value>> for Value {
    fn from(v: BTreeMap<String, Value>) -> Self {
        Self::dict(v)
    }
}
