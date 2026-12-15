use std::fmt;
use std::sync::Arc;

use crate::catalog::strings::hash64;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::page::PageId;

/// Minimum allowed number of elements in a tensor property.
pub const MIN_TENSOR_DIM: usize = 2;

/// Maximum allowed number of elements in a tensor property (`2^16`).
pub const MAX_TENSOR_DIM: usize = 65_536;

/// Element precision of a tensor property. The values are stored on disk, and must fit in 4 bits
/// (see `Value::encode_tensor`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TensorDType {
    F32 = 0,
    F64 = 1,
}

impl TensorDType {
    #[inline]
    pub const fn elem_size(self) -> usize {
        match self {
            Self::F32 => 4,
            Self::F64 => 8,
        }
    }

    #[inline]
    pub const fn byte_len(self, dim: usize) -> usize {
        dim * self.elem_size()
    }

    /// Canonical datatype name, as written in `tensor([...], FLOAT32)`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::F32 => "FLOAT32",
            Self::F64 => "FLOAT64",
        }
    }

    /// Every accepted datatype name.
    const NAMES: [(&'static str, Self); 5] = [
        ("FLOAT32", Self::F32),
        ("F32", Self::F32),
        ("FLOAT64", Self::F64),
        ("F64", Self::F64),
        ("DOUBLE", Self::F64),
    ];

    /// Parses a datatype name (case-insensitive).
    pub fn from_name(name: &str) -> std::result::Result<Self, String> {
        Self::NAMES
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|&(_, dtype)| dtype)
            .ok_or_else(|| {
                format!(
                    "Unknown tensor datatype '{}' (expected one of: {})",
                    name,
                    Self::NAMES.map(|(n, _)| n).join(", ")
                )
            })
    }
}

impl TryFrom<u8> for TensorDType {
    type Error = DatabaseError;

    fn try_from(val: u8) -> Result<Self> {
        match val {
            0 => Ok(Self::F32),
            1 => Ok(Self::F64),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown TensorDType byte: 0x{:02X}", other),
            )),
        }
    }
}

impl fmt::Display for TensorDType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Datatype and dimension of a tensor. Only tensors of the same type can be compared, and each
/// type of a property key has its own sidecar files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TensorType {
    pub dtype: TensorDType,
    /// Number of elements, in `2..=MAX_TENSOR_DIM`.
    pub dim: u32,
}

impl TensorType {
    pub const fn new(dtype: TensorDType, dim: u32) -> Self {
        Self { dtype, dim }
    }

    /// The name used in sidecar file names, such as `f32x3`.
    pub fn file_tag(self) -> String {
        let dtype = match self.dtype {
            TensorDType::F32 => "f32",
            TensorDType::F64 => "f64",
        };
        format!("{dtype}x{}", self.dim)
    }
}

impl fmt::Display for TensorType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}[{}]", self.dtype, self.dim)
    }
}

/// Supported tensor distance / similarity metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DistanceMetric {
    Cosine,
    CosineSimilarity,
    Euclidean,
    Manhattan,
    DotProduct,
}

impl DistanceMetric {
    pub const fn fn_name(self) -> &'static str {
        match self {
            Self::Cosine => "COSINE_DISTANCE",
            Self::CosineSimilarity => "COSINE_SIMILARITY",
            Self::Euclidean => "EUCLIDEAN_DISTANCE",
            Self::Manhattan => "MANHATTAN_DISTANCE",
            Self::DotProduct => "DOT_PRODUCT",
        }
    }

    /// Returns `true` if smaller scores mean more similar (distance), or `false` if larger scores
    /// mean more similar (`COSINE_SIMILARITY`, `DOT_PRODUCT`).
    #[inline]
    pub const fn is_distance(self) -> bool {
        !matches!(self, Self::CosineSimilarity | Self::DotProduct)
    }

    /// Returns `true` if the metric divides by vector L2 norms (and thus yields `None` / `NULL`
    /// when either operand has zero norm).
    #[inline]
    pub const fn requires_norm(self) -> bool {
        matches!(self, Self::Cosine | Self::CosineSimilarity)
    }
}

impl fmt::Display for DistanceMetric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.fn_name())
    }
}

/// Validates dimension bounds and finite values for an `f32` tensor, canonicalizing `-0.0` to `+0.0`.
pub fn validate_tensor_f32(values: &[f32]) -> std::result::Result<Arc<[f32]>, String> {
    if values.len() < MIN_TENSOR_DIM || values.len() > MAX_TENSOR_DIM {
        return Err(format!(
            "Tensor dimension {} is out of supported range [{}..={}]",
            values.len(),
            MIN_TENSOR_DIM,
            MAX_TENSOR_DIM
        ));
    }
    let mut out = Vec::with_capacity(values.len());
    for (idx, &v) in values.iter().enumerate() {
        if !v.is_finite() {
            return Err(format!(
                "Tensor element at index {} is not finite ({})",
                idx, v
            ));
        }
        out.push(if v == 0.0 { 0.0f32 } else { v });
    }
    Ok(Arc::from(out))
}

/// Validates dimension bounds and finite values for an `f64` tensor, canonicalizing `-0.0` to `+0.0`.
pub fn validate_tensor_f64(values: &[f64]) -> std::result::Result<Arc<[f64]>, String> {
    if values.len() < MIN_TENSOR_DIM || values.len() > MAX_TENSOR_DIM {
        return Err(format!(
            "Tensor dimension {} is out of supported range [{}..={}]",
            values.len(),
            MIN_TENSOR_DIM,
            MAX_TENSOR_DIM
        ));
    }
    let mut out = Vec::with_capacity(values.len());
    for (idx, &v) in values.iter().enumerate() {
        if !v.is_finite() {
            return Err(format!(
                "Tensor element at index {} is not finite ({})",
                idx, v
            ));
        }
        out.push(if v == 0.0 { 0.0f64 } else { v });
    }
    Ok(Arc::from(out))
}

fn strip_tensor_brackets(raw: &str) -> std::result::Result<&str, String> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err("Tensor literal must be enclosed in '[' and ']'".to_string());
    }
    let inner = trimmed[1..trimmed.len() - 1].trim();
    if inner.is_empty() {
        return Err(format!(
            "Tensor literal cannot be empty (minimum dimension is {})",
            MIN_TENSOR_DIM
        ));
    }
    Ok(inner)
}

/// Parses the list text `[1.0, 1.5, 3.2]` of a `FLOAT32` tensor literal into a validated `Arc<[f32]>`.
pub fn parse_tensor_f32(raw: &str) -> std::result::Result<Arc<[f32]>, String> {
    let inner = strip_tensor_brackets(raw)?;
    let mut out = Vec::new();
    for (idx, part) in inner.split(',').enumerate() {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("Empty element in FLOAT32 tensor at index {}", idx));
        }
        let v: f32 = token.parse().map_err(|_| {
            format!(
                "Invalid float '{}' in FLOAT32 tensor at index {}",
                token, idx
            )
        })?;
        if !v.is_finite() {
            return Err(format!(
                "Non-finite float '{}' in FLOAT32 tensor at index {} (NaN and Inf are rejected)",
                token, idx
            ));
        }
        if out.len() >= MAX_TENSOR_DIM {
            return Err(format!(
                "Tensor dimension exceeds maximum allowed ({})",
                MAX_TENSOR_DIM
            ));
        }
        out.push(if v == 0.0 { 0.0f32 } else { v });
    }
    if out.len() < MIN_TENSOR_DIM {
        return Err(format!(
            "Tensor dimension {} is below minimum allowed ({})",
            out.len(),
            MIN_TENSOR_DIM
        ));
    }
    Ok(Arc::from(out))
}

/// Parses the list text `[1.0, 1.5, 3.2]` of a `FLOAT64` tensor literal into a validated `Arc<[f64]>`.
pub fn parse_tensor_f64(raw: &str) -> std::result::Result<Arc<[f64]>, String> {
    let inner = strip_tensor_brackets(raw)?;
    let mut out = Vec::new();
    for (idx, part) in inner.split(',').enumerate() {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("Empty element in FLOAT64 tensor at index {}", idx));
        }
        let v: f64 = token.parse().map_err(|_| {
            format!(
                "Invalid double '{}' in FLOAT64 tensor at index {}",
                token, idx
            )
        })?;
        if !v.is_finite() {
            return Err(format!(
                "Non-finite double '{}' in FLOAT64 tensor at index {} (NaN and Inf are rejected)",
                token, idx
            ));
        }
        if out.len() >= MAX_TENSOR_DIM {
            return Err(format!(
                "Tensor dimension exceeds maximum allowed ({})",
                MAX_TENSOR_DIM
            ));
        }
        out.push(if v == 0.0 { 0.0f64 } else { v });
    }
    if out.len() < MIN_TENSOR_DIM {
        return Err(format!(
            "Tensor dimension {} is below minimum allowed ({})",
            out.len(),
            MIN_TENSOR_DIM
        ));
    }
    Ok(Arc::from(out))
}

/// Parses the text between the parentheses of a `tensor([1.0, 2.5], FLOAT64)` literal. The
/// datatype is optional and defaults to `FLOAT32`. Shared by MQL and `.qm` imports, which pass
/// the raw source text so that each element is parsed directly at its own precision.
pub fn parse_tensor_args(raw: &str) -> std::result::Result<Value, String> {
    let raw = raw.trim();
    let Some(list_end) = raw.find(']') else {
        return Err("Tensor literal must be enclosed in '[' and ']'".to_string());
    };
    let (list, rest) = raw.split_at(list_end + 1);
    let rest = rest.trim();
    let dtype = if rest.is_empty() {
        TensorDType::F32
    } else if let Some(name) = rest.strip_prefix(',') {
        TensorDType::from_name(name.trim())?
    } else {
        return Err(format!("Expected ',' or ')' after the tensor list, found '{}'", rest));
    };
    match dtype {
        TensorDType::F32 => parse_tensor_f32(list).map(Value::TensorF32),
        TensorDType::F64 => parse_tensor_f64(list).map(Value::TensorF64),
    }
}

/// The error for a tensor written with string syntax (`tensorFloat("[...]")`,
/// `tensorDouble("[...]")` or `tensor("[...]")`), or `None` if `name` is not one of them.
pub fn string_tensor_syntax_error(name: &str) -> Option<String> {
    let dtype = if name.eq_ignore_ascii_case("tensorFloat") || name.eq_ignore_ascii_case("tensor") {
        TensorDType::F32
    } else if name.eq_ignore_ascii_case("tensorDouble") {
        TensorDType::F64
    } else {
        return None;
    };
    Some(format!(
        "Invalid tensor syntax '{}(...)': write the elements as a list, e.g. tensor([1.0, 2.0], {})",
        name, dtype
    ))
}

/// Computes a deterministic 32-bit hash over canonical little-endian `f32` bytes (`-0.0` -> `+0.0`).
pub fn hash32_f32(values: &[f32]) -> u32 {
    let mut h = 0xcbf29ce484222325u64;
    for &v in values {
        let canon = if v == 0.0 { 0.0f32 } else { v };
        for b in canon.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3u64);
        }
    }
    ((h >> 32) ^ h) as u32
}

/// Computes a deterministic 32-bit hash over canonical little-endian `f64` bytes (`-0.0` -> `+0.0`).
pub fn hash32_f64(values: &[f64]) -> u32 {
    let mut h = 0xcbf29ce484222325u64;
    for &v in values {
        let canon = if v == 0.0 { 0.0f64 } else { v };
        for b in canon.to_le_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3u64);
        }
    }
    ((h >> 32) ^ h) as u32
}

/// Computes a deterministic 32-bit hash over already-canonical little-endian raw tensor bytes.
#[inline]
pub fn hash32_raw_bytes(bytes: &[u8]) -> u32 {
    let h = hash64(bytes);
    ((h >> 32) ^ h) as u32
}

/// Computes the Euclidean L2 norm `||v||_2` of an `f32` slice using `f64` accumulation.
#[inline]
pub fn norm_f32(values: &[f32]) -> f64 {
    dot_f32(values, values).sqrt()
}

/// Computes the Euclidean L2 norm `||v||_2` of an `f64` slice.
#[inline]
pub fn norm_f64(values: &[f64]) -> f64 {
    dot_f64(values, values).sqrt()
}

/// Auto-vectorization-friendly dot product of two equal-length `f32` slices,
/// accumulating in `f64` chunks for numerical stability at high dimensions (up to 65,536).
#[inline]
pub fn dot_f32(a: &[f32], b: &[f32]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;
    let mut s4 = 0.0f64;
    let mut s5 = 0.0f64;
    let mut s6 = 0.0f64;
    let mut s7 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<8>();
    let (chunks_b, rem_b) = b.as_chunks::<8>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += (ca[0] as f64) * (cb[0] as f64);
        s1 += (ca[1] as f64) * (cb[1] as f64);
        s2 += (ca[2] as f64) * (cb[2] as f64);
        s3 += (ca[3] as f64) * (cb[3] as f64);
        s4 += (ca[4] as f64) * (cb[4] as f64);
        s5 += (ca[5] as f64) * (cb[5] as f64);
        s6 += (ca[6] as f64) * (cb[6] as f64);
        s7 += (ca[7] as f64) * (cb[7] as f64);
    }

    let mut total = (s0 + s1) + (s2 + s3) + (s4 + s5) + (s6 + s7);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        total += (x as f64) * (y as f64);
    }
    total
}

/// Auto-vectorization-friendly dot product of two equal-length `f64` slices.
#[inline]
pub fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += ca[0] * cb[0];
        s1 += ca[1] * cb[1];
        s2 += ca[2] * cb[2];
        s3 += ca[3] * cb[3];
    }

    let mut total = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        total += x * y;
    }
    total
}

/// Auto-vectorization-friendly Euclidean (L2) distance between two equal-length `f32` slices.
#[inline]
pub fn euclidean_f32(a: &[f32], b: &[f32]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        let d0 = ca[0] as f64 - cb[0] as f64;
        let d1 = ca[1] as f64 - cb[1] as f64;
        let d2 = ca[2] as f64 - cb[2] as f64;
        let d3 = ca[3] as f64 - cb[3] as f64;
        s0 += d0 * d0;
        s1 += d1 * d1;
        s2 += d2 * d2;
        s3 += d3 * d3;
    }

    let mut total = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        let d = x as f64 - y as f64;
        total += d * d;
    }
    total.sqrt()
}

/// Auto-vectorization-friendly Euclidean (L2) distance between two equal-length `f64` slices.
#[inline]
pub fn euclidean_f64(a: &[f64], b: &[f64]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        let d0 = ca[0] - cb[0];
        let d1 = ca[1] - cb[1];
        let d2 = ca[2] - cb[2];
        let d3 = ca[3] - cb[3];
        s0 += d0 * d0;
        s1 += d1 * d1;
        s2 += d2 * d2;
        s3 += d3 * d3;
    }

    let mut total = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        let d = x - y;
        total += d * d;
    }
    total.sqrt()
}

/// Auto-vectorization-friendly Manhattan (L1) distance between two equal-length `f32` slices.
#[inline]
pub fn manhattan_f32(a: &[f32], b: &[f32]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += (ca[0] as f64 - cb[0] as f64).abs();
        s1 += (ca[1] as f64 - cb[1] as f64).abs();
        s2 += (ca[2] as f64 - cb[2] as f64).abs();
        s3 += (ca[3] as f64 - cb[3] as f64).abs();
    }

    let mut total = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        total += (x as f64 - y as f64).abs();
    }
    total
}

/// Auto-vectorization-friendly Manhattan (L1) distance between two equal-length `f64` slices.
#[inline]
pub fn manhattan_f64(a: &[f64], b: &[f64]) -> f64 {
    debug_assert_eq!(a.len(), b.len());
    let mut s0 = 0.0f64;
    let mut s1 = 0.0f64;
    let mut s2 = 0.0f64;
    let mut s3 = 0.0f64;

    let (chunks_a, rem_a) = a.as_chunks::<4>();
    let (chunks_b, rem_b) = b.as_chunks::<4>();

    for (ca, cb) in chunks_a.iter().zip(chunks_b.iter()) {
        s0 += (ca[0] - cb[0]).abs();
        s1 += (ca[1] - cb[1]).abs();
        s2 += (ca[2] - cb[2]).abs();
        s3 += (ca[3] - cb[3]).abs();
    }

    let mut total = (s0 + s1) + (s2 + s3);
    for (&x, &y) in rem_a.iter().zip(rem_b.iter()) {
        total += (x - y).abs();
    }
    total
}

/// A dot product as a score: `None` (a null score) if it is NaN. Tensor values are finite, so
/// NaN only comes from overflow (`inf - inf`), and as a number it would rank above every
/// other score in a descending top-k (T5). An overflow to `±inf` keeps its place: it is an
/// honest extreme. Distances cannot be NaN: Euclidean and Manhattan add non-negative terms,
/// and cosine refuses a non-finite norm product, which bounds the dot product.
#[inline]
fn rankable(dot: f64) -> Option<f64> {
    (!dot.is_nan()).then_some(dot)
}

/// Computes cosine similarity `dot / (norm_a * norm_b)`, clamped to `[-1.0, 1.0]`.
/// Returns `None` if either vector has zero norm or a non-finite norm product.
#[inline]
pub fn cosine_similarity_from_dot(dot: f64, norm_a: f64, norm_b: f64) -> Option<f64> {
    let denom = norm_a * norm_b;
    if denom == 0.0 || !denom.is_finite() || dot.is_nan() {
        return None;
    }
    let sim = (dot / denom).clamp(-1.0, 1.0);
    Some(if sim == 0.0 { 0.0 } else { sim })
}

/// Computes cosine distance `1.0 - (dot / (norm_a * norm_b))`.
/// Returns `None` if either vector has zero norm.
#[inline]
pub fn cosine_distance_from_dot(dot: f64, norm_a: f64, norm_b: f64) -> Option<f64> {
    let sim = cosine_similarity_from_dot(dot, norm_a, norm_b)?;
    let dist = 1.0 - sim;
    Some(if dist == 0.0 { 0.0 } else { dist })
}

/// Computes the requested metric between two equal-length `f32` slices given precomputed norms.
#[inline]
pub fn compute_metric_f32(
    metric: DistanceMetric,
    a: &[f32],
    norm_a: f64,
    b: &[f32],
    norm_b: f64,
) -> Option<f64> {
    match metric {
        DistanceMetric::Cosine => {
            if norm_a == 0.0 || norm_b == 0.0 {
                return None;
            }
            cosine_distance_from_dot(dot_f32(a, b), norm_a, norm_b)
        }
        DistanceMetric::CosineSimilarity => {
            if norm_a == 0.0 || norm_b == 0.0 {
                return None;
            }
            cosine_similarity_from_dot(dot_f32(a, b), norm_a, norm_b)
        }
        DistanceMetric::Euclidean => Some(euclidean_f32(a, b)),
        DistanceMetric::Manhattan => Some(manhattan_f32(a, b)),
        DistanceMetric::DotProduct => rankable(dot_f32(a, b)),
    }
}

/// Computes the requested metric between two equal-length `f64` slices given precomputed norms.
#[inline]
pub fn compute_metric_f64(
    metric: DistanceMetric,
    a: &[f64],
    norm_a: f64,
    b: &[f64],
    norm_b: f64,
) -> Option<f64> {
    match metric {
        DistanceMetric::Cosine => {
            if norm_a == 0.0 || norm_b == 0.0 {
                return None;
            }
            cosine_distance_from_dot(dot_f64(a, b), norm_a, norm_b)
        }
        DistanceMetric::CosineSimilarity => {
            if norm_a == 0.0 || norm_b == 0.0 {
                return None;
            }
            cosine_similarity_from_dot(dot_f64(a, b), norm_a, norm_b)
        }
        DistanceMetric::Euclidean => Some(euclidean_f64(a, b)),
        DistanceMetric::Manhattan => Some(manhattan_f64(a, b)),
        DistanceMetric::DotProduct => rankable(dot_f64(a, b)),
    }
}

/// Evaluates a distance / similarity metric on two `Value` operands.
/// Returns `Value::Null` when either operand is `Null`, non-tensor, mismatched dtype/dim,
/// or when computing a cosine metric with a zero vector.
pub fn eval_tensor_distance(metric: DistanceMetric, lhs: &Value, rhs: &Value) -> Value {
    match (lhs, rhs) {
        (Value::TensorF32(a), Value::TensorF32(b)) if a.len() == b.len() => {
            let res = match metric {
                DistanceMetric::Cosine => {
                    let na = norm_f32(a);
                    let nb = norm_f32(b);
                    cosine_distance_from_dot(dot_f32(a, b), na, nb)
                }
                DistanceMetric::CosineSimilarity => {
                    let na = norm_f32(a);
                    let nb = norm_f32(b);
                    cosine_similarity_from_dot(dot_f32(a, b), na, nb)
                }
                DistanceMetric::Euclidean => Some(euclidean_f32(a, b)),
                DistanceMetric::Manhattan => Some(manhattan_f32(a, b)),
                DistanceMetric::DotProduct => rankable(dot_f32(a, b)),
            };
            res.map(Value::Double).unwrap_or(Value::Null)
        }
        (Value::TensorF64(a), Value::TensorF64(b)) if a.len() == b.len() => {
            let res = match metric {
                DistanceMetric::Cosine => {
                    let na = norm_f64(a);
                    let nb = norm_f64(b);
                    cosine_distance_from_dot(dot_f64(a, b), na, nb)
                }
                DistanceMetric::CosineSimilarity => {
                    let na = norm_f64(a);
                    let nb = norm_f64(b);
                    cosine_similarity_from_dot(dot_f64(a, b), na, nb)
                }
                DistanceMetric::Euclidean => Some(euclidean_f64(a, b)),
                DistanceMetric::Manhattan => Some(manhattan_f64(a, b)),
                DistanceMetric::DotProduct => rankable(dot_f64(a, b)),
            };
            res.map(Value::Double).unwrap_or(Value::Null)
        }
        _ => Value::Null,
    }
}

/// Precomputed query tensor (with L2 norm) for fast zero-allocation slot scanning.
#[derive(Debug, Clone)]
pub enum QueryTensor {
    F32 { values: Arc<[f32]>, norm: f64 },
    F64 { values: Arc<[f64]>, norm: f64 },
}

impl QueryTensor {
    pub fn from_value(val: &Value) -> Option<Self> {
        match val {
            Value::TensorF32(v) => Some(Self::F32 {
                norm: norm_f32(v),
                values: v.clone(),
            }),
            Value::TensorF64(v) => Some(Self::F64 {
                norm: norm_f64(v),
                values: v.clone(),
            }),
            _ => None,
        }
    }

    pub fn tensor_type(&self) -> TensorType {
        TensorType::new(self.dtype(), self.dim() as u32)
    }

    #[inline]
    pub fn dtype(&self) -> TensorDType {
        match self {
            Self::F32 { .. } => TensorDType::F32,
            Self::F64 { .. } => TensorDType::F64,
        }
    }

    #[inline]
    pub fn dim(&self) -> usize {
        match self {
            Self::F32 { values, .. } => values.len(),
            Self::F64 { values, .. } => values.len(),
        }
    }

    #[inline]
    pub fn norm(&self) -> f64 {
        match self {
            Self::F32 { norm, .. } | Self::F64 { norm, .. } => *norm,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_validate_tensors() {
        let f = parse_tensor_f32("[1.0, -0.0, 3.25]").unwrap();
        assert_eq!(&*f, &[1.0f32, 0.0f32, 3.25f32]);
        assert_eq!(f[1].to_bits(), 0.0f32.to_bits());

        let d = parse_tensor_f64("[ 0.0 , 0.0 ]").unwrap();
        assert_eq!(&*d, &[0.0f64, 0.0f64]);

        assert!(parse_tensor_f32("[1.0]").is_err());
        assert!(parse_tensor_f32("[]").is_err());
        assert!(parse_tensor_f32("[1.0, NaN]").is_err());
        assert!(parse_tensor_f32("[1.0, inf]").is_err());
        assert!(parse_tensor_f64("[1.0, -Infinity]").is_err());
    }

    #[test]
    fn test_parse_tensor_args() {
        let f32s = |v: &[f32]| Value::TensorF32(Arc::from(v));
        let f64s = |v: &[f64]| Value::TensorF64(Arc::from(v));
        assert_eq!(parse_tensor_args("[1, -2.5, 3e2]"), Ok(f32s(&[1.0, -2.5, 300.0])));
        assert_eq!(parse_tensor_args(" [0.1, 2] , float32 "), Ok(f32s(&[0.1, 2.0])));
        for name in ["FLOAT64", "F64", "DOUBLE", "double"] {
            assert_eq!(parse_tensor_args(&format!("[0.1, 2], {name}")), Ok(f64s(&[0.1, 2.0])));
        }
        for (bad, needle) in [
            ("[1.0, 2.0], FLOAT", "'FLOAT' (expected one of: FLOAT32, F32, FLOAT64, F64, DOUBLE)"),
            ("[1.0, 2.0], INT7", "Unknown tensor datatype 'INT7'"),
            ("[1.0, 2.0],", "Unknown tensor datatype ''"),
            ("[1.0, 2.0] F32", "Expected ','"),
            ("[1.0, 2.0], F32, 2", "Unknown tensor datatype"),
            ("[1.0, 2.0", "enclosed"),
            ("[1.0]", "below minimum"),
            ("[]", "cannot be empty"),
            ("[1.0, x]", "Invalid float 'x'"),
            ("[1.0, NaN]", "Non-finite"),
            ("[1.0, 1e39]", "Non-finite"),
        ] {
            let err = parse_tensor_args(bad).unwrap_err();
            assert!(err.contains(needle), "{bad}: {err}");
        }
    }

    #[test]
    fn test_distance_metrics() {
        let a = Value::TensorF32(parse_tensor_f32("[1.0, 0.0, 0.0]").unwrap());
        let b = Value::TensorF32(parse_tensor_f32("[0.0, 1.0, 0.0]").unwrap());
        let c = Value::TensorF32(parse_tensor_f32("[2.0, 0.0, 0.0]").unwrap());
        let opp = Value::TensorF32(parse_tensor_f32("[-2.0, 0.0, 0.0]").unwrap());
        let z = Value::TensorF32(parse_tensor_f32("[0.0, 0.0, 0.0]").unwrap());

        assert_eq!(eval_tensor_distance(DistanceMetric::Cosine, &a, &c), Value::Double(0.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::Cosine, &a, &b), Value::Double(1.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::Cosine, &a, &z), Value::Null);
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &c), Value::Double(1.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &b), Value::Double(0.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &opp), Value::Double(-1.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &z), Value::Null);
        assert!(!DistanceMetric::CosineSimilarity.is_distance());
        assert!(DistanceMetric::CosineSimilarity.requires_norm());

        let da = Value::TensorF64(parse_tensor_f64("[3.0, 4.0]").unwrap());
        let db = Value::TensorF64(parse_tensor_f64("[4.0, -3.0]").unwrap());
        let dc = Value::TensorF64(parse_tensor_f64("[-6.0, -8.0]").unwrap());
        let dz = Value::TensorF64(parse_tensor_f64("[0.0, 0.0]").unwrap());
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &da), Value::Double(1.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &db), Value::Double(0.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &dc), Value::Double(-1.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &dz), Value::Null);
        assert_eq!(eval_tensor_distance(DistanceMetric::DotProduct, &a, &c), Value::Double(2.0));
        assert_eq!(eval_tensor_distance(DistanceMetric::Manhattan, &a, &b), Value::Double(2.0));
        let euc = eval_tensor_distance(DistanceMetric::Euclidean, &a, &b);
        if let Value::Double(v) = euc {
            assert!((v - std::f64::consts::SQRT_2).abs() < 1e-12);
        } else {
            panic!("expected double");
        }
    }
}
