use std::fmt;

/// Query-local 0-based slot index identifying one graph attached to a multi-graph query
/// execution context (`ExecutionContext::graphs`). Slot `0` is the ambient/default graph when one
/// is present.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GraphSlot(pub u16);

impl GraphSlot {
    pub const DEFAULT: Self = Self(0);

    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Debug for GraphSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GraphSlot({})", self.0)
    }
}

impl fmt::Display for GraphSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "g{}", self.0)
    }
}

/// A 48-bit Node identifier within a graph (up to 281 trillion nodes).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId {
    pub id: u64,
    pub graph_id: u32,
}

impl NodeId {
    pub const MASK_TMP: u64 = 0x8000_0000_0000;
    pub const MAX_ID: u64 = 0x0000_FFFF_FFFF_FFFF;

    pub const fn new(id: u64, graph_id: u32) -> Self {
        Self { id, graph_id }
    }

    pub fn is_temporary(&self) -> bool {
        (self.id & Self::MASK_TMP) != 0
    }

    /// Encodes the 48-bit ID into a 6-byte big-endian slice.
    pub fn to_6_bytes(&self) -> [u8; 6] {
        [
            ((self.id >> 40) & 0xFF) as u8,
            ((self.id >> 32) & 0xFF) as u8,
            ((self.id >> 24) & 0xFF) as u8,
            ((self.id >> 16) & 0xFF) as u8,
            ((self.id >> 8) & 0xFF) as u8,
            (self.id & 0xFF) as u8,
        ]
    }

    /// Decodes a 6-byte big-endian slice into a NodeId.
    pub fn from_6_bytes(bytes: &[u8; 6], graph_id: u32) -> Self {
        let id = ((bytes[0] as u64) << 40)
            | ((bytes[1] as u64) << 32)
            | ((bytes[2] as u64) << 24)
            | ((bytes[3] as u64) << 16)
            | ((bytes[4] as u64) << 8)
            | (bytes[5] as u64);
        Self { id, graph_id }
    }
}

impl fmt::Debug for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeId(g{}:{})", self.graph_id, self.id)
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)
    }
}

/// A 48-bit Edge identifier within a graph.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeId {
    pub id: u64,
    pub graph_id: u32,
}

impl EdgeId {
    pub const fn new(id: u64, graph_id: u32) -> Self {
        Self { id, graph_id }
    }

    pub fn to_6_bytes(&self) -> [u8; 6] {
        [
            ((self.id >> 40) & 0xFF) as u8,
            ((self.id >> 32) & 0xFF) as u8,
            ((self.id >> 24) & 0xFF) as u8,
            ((self.id >> 16) & 0xFF) as u8,
            ((self.id >> 8) & 0xFF) as u8,
            (self.id & 0xFF) as u8,
        ]
    }

    pub fn from_6_bytes(bytes: &[u8; 6], graph_id: u32) -> Self {
        let id = ((bytes[0] as u64) << 40)
            | ((bytes[1] as u64) << 32)
            | ((bytes[2] as u64) << 24)
            | ((bytes[3] as u64) << 16)
            | ((bytes[4] as u64) << 8)
            | (bytes[5] as u64);
        Self { id, graph_id }
    }
}

impl fmt::Debug for EdgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EdgeId(g{}:{})", self.graph_id, self.id)
    }
}

impl fmt::Display for EdgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)
    }
}

/// A 32-bit Label identifier (e.g., :Person, :KNOWS).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LabelId {
    pub id: u32,
    pub graph_id: u32,
}

impl LabelId {
    pub const INVALID: u32 = u32::MAX;

    pub const fn new(id: u32, graph_id: u32) -> Self {
        Self { id, graph_id }
    }

    pub fn is_valid(&self) -> bool {
        self.id != Self::INVALID
    }

    pub fn to_4_bytes(&self) -> [u8; 4] {
        self.id.to_be_bytes()
    }

    pub fn from_4_bytes(bytes: &[u8; 4], graph_id: u32) -> Self {
        Self {
            id: u32::from_be_bytes(*bytes),
            graph_id,
        }
    }
}

impl fmt::Debug for LabelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LabelId(g{}:{})", self.graph_id, self.id)
    }
}

impl fmt::Display for LabelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)
    }
}

/// A 32-bit Property Key identifier (e.g., name, age, weight).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyId {
    pub id: u32,
    pub graph_id: u32,
}

impl KeyId {
    pub const INVALID: u32 = u32::MAX;

    pub const fn new(id: u32, graph_id: u32) -> Self {
        Self { id, graph_id }
    }

    pub fn is_valid(&self) -> bool {
        self.id != Self::INVALID
    }

    pub fn to_4_bytes(&self) -> [u8; 4] {
        self.id.to_be_bytes()
    }

    pub fn from_4_bytes(bytes: &[u8; 4], graph_id: u32) -> Self {
        Self {
            id: u32::from_be_bytes(*bytes),
            graph_id,
        }
    }
}

impl fmt::Debug for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyId(g{}:{})", self.graph_id, self.id)
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.id)
    }
}
