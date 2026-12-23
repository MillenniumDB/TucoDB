use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;
use std::sync::Arc;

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

/// Datatype and dimension of a tensor. Each type of a property key has its own tensor stores.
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

    /// A short name, such as `f32x3` (used in import spill file names).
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

/// An element type of tensors: the Rust type of each [`TensorDType`]. Code for tensors is written
/// once over this trait, and [`TensorSlice`] picks the type at runtime.
pub trait TensorElement:
    Copy + Default + PartialEq + Into<f64> + FromStr + fmt::Debug + fmt::Display
{
    const DTYPE: TensorDType;
    type Bytes: AsRef<[u8]>;

    fn to_le_bytes(self) -> Self::Bytes;
    fn from_le_bytes(bytes: Self::Bytes) -> Self;

    /// The value as it is stored: `-0.0` becomes `0.0`.
    #[inline]
    fn canonical(self) -> Self {
        if self == Self::default() {
            Self::default()
        } else {
            self
        }
    }

    #[inline]
    fn is_finite(self) -> bool {
        let wide: f64 = self.into();
        wide.is_finite()
    }
}

macro_rules! impl_tensor_element {
    ($ty:ty, $dtype:expr) => {
        impl TensorElement for $ty {
            const DTYPE: TensorDType = $dtype;
            type Bytes = [u8; size_of::<$ty>()];

            #[inline]
            fn to_le_bytes(self) -> Self::Bytes {
                <$ty>::to_le_bytes(self)
            }

            #[inline]
            fn from_le_bytes(bytes: Self::Bytes) -> Self {
                <$ty>::from_le_bytes(bytes)
            }
        }
    };
}

impl_tensor_element!(f32, TensorDType::F32);
impl_tensor_element!(f64, TensorDType::F64);

/// Checks that a tensor has a supported dimension and only finite values, and returns it with
/// its elements in canonical form.
pub fn validate_tensor<T: TensorElement>(values: &[T]) -> std::result::Result<Arc<[T]>, String> {
    if values.len() < MIN_TENSOR_DIM || values.len() > MAX_TENSOR_DIM {
        return Err(format!(
            "Tensor dimension {} is out of supported range [{}..={}]",
            values.len(),
            MIN_TENSOR_DIM,
            MAX_TENSOR_DIM
        ));
    }
    if let Some(idx) = values.iter().position(|v| !v.is_finite()) {
        return Err(format!(
            "Tensor element at index {} is not finite ({})",
            idx, values[idx]
        ));
    }
    Ok(values.iter().map(|v| v.canonical()).collect())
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

/// Parses the list text `[1.0, 1.5, 3.2]` of a tensor literal into validated elements.
pub fn parse_tensor<T: TensorElement>(raw: &str) -> std::result::Result<Arc<[T]>, String> {
    let dtype = T::DTYPE;
    let inner = strip_tensor_brackets(raw)?;
    let mut out: Vec<T> = Vec::new();
    for (idx, part) in inner.split(',').enumerate() {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("Empty element in {dtype} tensor at index {idx}"));
        }
        let v: T = token
            .parse()
            .map_err(|_| format!("Invalid number '{token}' in {dtype} tensor at index {idx}"))?;
        if !v.is_finite() {
            return Err(format!(
                "Non-finite number '{token}' in {dtype} tensor at index {idx} (NaN and Inf are rejected)"
            ));
        }
        if out.len() >= MAX_TENSOR_DIM {
            return Err(format!(
                "Tensor dimension exceeds maximum allowed ({})",
                MAX_TENSOR_DIM
            ));
        }
        out.push(v.canonical());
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
pub fn parse_tensor_args(raw: &str) -> std::result::Result<Tensor, String> {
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
        return Err(format!(
            "Expected ',' or ')' after the tensor list, found '{}'",
            rest
        ));
    };
    match dtype {
        TensorDType::F32 => parse_tensor(list).map(Tensor::F32),
        TensorDType::F64 => parse_tensor(list).map(Tensor::F64),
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

/// The elements as they are stored: canonical, little-endian and packed.
fn tensor_bytes<T: TensorElement>(values: &[T]) -> Vec<u8> {
    let mut out = Vec::with_capacity(size_of_val(values));
    for v in values {
        out.extend_from_slice(v.canonical().to_le_bytes().as_ref());
    }
    out
}

/// Computes a deterministic 32-bit hash (folded FNV-1a) of the stored bytes of a tensor.
fn hash32<T: TensorElement>(values: &[T]) -> u32 {
    let mut h = 0xcbf29ce484222325u64;
    for v in values {
        for &b in v.canonical().to_le_bytes().as_ref() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3u64);
        }
    }
    ((h >> 32) ^ h) as u32
}

/// Computes the Euclidean L2 norm `||v||_2`.
#[inline]
fn norm<T: TensorElement>(values: &[T]) -> f64 {
    dot(values, values).sqrt()
}

/// Sums `term(a[i], b[i])` over two equal-length slices. Every element is converted to `f64`,
/// which is exact, and the sum is split in `LANES` independent ones so that the compiler can
/// vectorize it.
#[inline]
fn sum_terms<A: TensorElement, B: TensorElement>(
    a: &[A],
    b: &[B],
    term: impl Fn(f64, f64) -> f64,
) -> f64 {
    const LANES: usize = 8;
    debug_assert_eq!(a.len(), b.len());
    let mut sums = [0.0f64; LANES];
    let (chunks_a, rem_a) = a.as_chunks::<LANES>();
    let (chunks_b, rem_b) = b.as_chunks::<LANES>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b) {
        for i in 0..LANES {
            sums[i] += term(ca[i].into(), cb[i].into());
        }
    }
    let mut total: f64 = sums.as_chunks::<2>().0.iter().map(|[x, y]| x + y).sum();
    for (&x, &y) in rem_a.iter().zip(rem_b) {
        total += term(x.into(), y.into());
    }
    total
}

#[inline]
fn dot<A: TensorElement, B: TensorElement>(a: &[A], b: &[B]) -> f64 {
    sum_terms(a, b, |x, y| x * y)
}

/// Sums `term(a[i], b[i])` where `b` is stored as packed little-endian bytes, decoding elements
/// in-register without `unsafe` or intermediate allocations. Uses the same 8-lane reduction order
/// as [`sum_terms`] so results are bit-for-bit identical and LLVM auto-vectorizes the loads.
#[inline]
fn sum_terms_le_bytes<A: TensorElement, const B_SIZE: usize, const CHUNK_BYTES: usize>(
    a: &[A],
    b_bytes: &[u8],
    decode_b: impl Fn([u8; B_SIZE]) -> f64,
    term: impl Fn(f64, f64) -> f64,
) -> f64 {
    const LANES: usize = 8;
    debug_assert_eq!(CHUNK_BYTES, LANES * B_SIZE);
    debug_assert_eq!(a.len() * B_SIZE, b_bytes.len());
    let mut sums = [0.0f64; LANES];
    let (chunks_a, rem_a) = a.as_chunks::<LANES>();
    let (chunks_b, rem_b) = b_bytes.as_chunks::<CHUNK_BYTES>();
    for (ca, cb) in chunks_a.iter().zip(chunks_b) {
        let mut i = 0;
        while i < LANES {
            let start = i * B_SIZE;
            let mut raw = [0u8; B_SIZE];
            raw.copy_from_slice(&cb[start..start + B_SIZE]);
            sums[i] += term(ca[i].into(), decode_b(raw));
            i += 1;
        }
    }
    let mut total: f64 = sums.as_chunks::<2>().0.iter().map(|[x, y]| x + y).sum();
    let (rem_elems_b, _) = rem_b.as_chunks::<B_SIZE>();
    for (&x, &yb) in rem_a.iter().zip(rem_elems_b) {
        total += term(x.into(), decode_b(yb));
    }
    total
}

#[inline]
fn dot_le_bytes<A: TensorElement, const B_SIZE: usize, const CHUNK_BYTES: usize>(
    a: &[A],
    b_bytes: &[u8],
    decode_b: impl Fn([u8; B_SIZE]) -> f64,
) -> f64 {
    sum_terms_le_bytes::<A, B_SIZE, CHUNK_BYTES>(a, b_bytes, decode_b, |x, y| x * y)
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

/// A tensor value. The datatype is only known at runtime, so it is a variant of this enum; code
/// that works on the elements is generic over [`TensorElement`] and reached through
/// [`Tensor::as_slice`].
///
/// The derived order puts every `F32` tensor before every `F64` one. Elements are finite, so
/// equality is reflexive.
#[derive(Debug, Clone, PartialEq, PartialOrd)]
pub enum Tensor {
    F32(Arc<[f32]>),
    F64(Arc<[f64]>),
}

impl Eq for Tensor {}

impl Tensor {
    /// Tensors with more elements than this are shortened by [`Self::summary`].
    const MAX_SUMMARY_ELEMS: usize = 8;

    /// Builds a tensor from numbers, rounded to `dtype` and checked with [`validate_tensor`].
    pub fn from_numbers(values: &[f64], dtype: TensorDType) -> std::result::Result<Self, String> {
        match dtype {
            TensorDType::F32 => {
                let values: Vec<f32> = values.iter().map(|&v| v as f32).collect();
                validate_tensor(&values).map(Self::F32)
            }
            TensorDType::F64 => validate_tensor(values).map(Self::F64),
        }
    }

    /// The literal, or for a long tensor
    /// `tensor([0.12, -0.5, 0.33, ...], FLOAT32) (768 values)`.
    pub fn summary(&self) -> String {
        fn shorten<T: TensorElement>(values: &[T]) -> String {
            let (a, b, c) = (values[0], values[1], values[2]);
            let dtype = T::DTYPE;
            format!(
                "tensor([{a:?}, {b:?}, {c:?}, ...], {dtype}) ({} values)",
                values.len()
            )
        }
        match self {
            _ if self.as_slice().dim() <= Self::MAX_SUMMARY_ELEMS => self.to_string(),
            Self::F32(v) => shorten(v),
            Self::F64(v) => shorten(v),
        }
    }

    #[inline]
    pub fn as_slice(&self) -> TensorSlice<'_> {
        match self {
            Self::F32(v) => TensorSlice::F32(v),
            Self::F64(v) => TensorSlice::F64(v),
        }
    }

    pub fn tensor_type(&self) -> TensorType {
        self.as_slice().tensor_type()
    }
}

/// Consistent with `==`: both zeros have one hash.
impl Hash for Tensor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        fn elements<T: TensorElement, H: Hasher>(values: &[T], state: &mut H) {
            state.write_usize(values.len());
            for v in values {
                state.write(v.canonical().to_le_bytes().as_ref());
            }
        }
        std::mem::discriminant(self).hash(state);
        match self {
            Self::F32(v) => elements(v, state),
            Self::F64(v) => elements(v, state),
        }
    }
}

/// The MQL literal, such as `tensor([1.0, 2.5], FLOAT32)`.
impl fmt::Display for Tensor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Slice `Debug` keeps the decimal point and prints each element with the fewest digits
        // that parse back to it.
        let dtype = self.tensor_type().dtype;
        match self {
            Self::F32(v) => write!(f, "tensor({v:?}, {dtype})"),
            Self::F64(v) => write!(f, "tensor({v:?}, {dtype})"),
        }
    }
}

/// The borrowed elements of a [`Tensor`], or of one in a store's read buffer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TensorSlice<'a> {
    F32(&'a [f32]),
    F64(&'a [f64]),
}

impl TensorSlice<'_> {
    pub fn to_tensor(self) -> Tensor {
        match self {
            Self::F32(v) => Tensor::F32(Arc::from(v)),
            Self::F64(v) => Tensor::F64(Arc::from(v)),
        }
    }

    /// A copy of the tensor, checked with [`validate_tensor`].
    pub fn validate(self) -> std::result::Result<Tensor, String> {
        match self {
            Self::F32(v) => validate_tensor(v).map(Tensor::F32),
            Self::F64(v) => validate_tensor(v).map(Tensor::F64),
        }
    }

    #[inline]
    pub fn dim(self) -> usize {
        match self {
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
        }
    }

    pub fn tensor_type(self) -> TensorType {
        let dtype = match self {
            Self::F32(_) => TensorDType::F32,
            Self::F64(_) => TensorDType::F64,
        };
        TensorType::new(dtype, self.dim() as u32)
    }

    /// The L2 norm.
    pub fn norm(self) -> f64 {
        match self {
            Self::F32(v) => norm(v),
            Self::F64(v) => norm(v),
        }
    }

    /// A hash of the stored bytes, the same in every run.
    pub fn hash32(self) -> u32 {
        match self {
            Self::F32(v) => hash32(v),
            Self::F64(v) => hash32(v),
        }
    }

    /// The elements as they are stored: canonical, little-endian and packed.
    pub fn to_bytes(self) -> Vec<u8> {
        match self {
            Self::F32(v) => tensor_bytes(v),
            Self::F64(v) => tensor_bytes(v),
        }
    }
}

/// Computes a metric between two tensors of the same dimension, given their norms (only used by
/// metrics with [`DistanceMetric::requires_norm`]). The datatypes can differ.
#[inline]
pub fn compute_metric(
    metric: DistanceMetric,
    a: TensorSlice,
    norm_a: f64,
    b: TensorSlice,
    norm_b: f64,
) -> Option<f64> {
    use TensorSlice::{F32, F64};
    match (a, b) {
        (F32(a), F32(b)) => metric_of(metric, a, norm_a, b, norm_b),
        (F32(a), F64(b)) => metric_of(metric, a, norm_a, b, norm_b),
        (F64(a), F32(b)) => metric_of(metric, a, norm_a, b, norm_b),
        (F64(a), F64(b)) => metric_of(metric, a, norm_a, b, norm_b),
    }
}

#[inline]
fn metric_of<A: TensorElement, B: TensorElement>(
    metric: DistanceMetric,
    a: &[A],
    norm_a: f64,
    b: &[B],
    norm_b: f64,
) -> Option<f64> {
    match metric {
        DistanceMetric::Cosine => cosine_distance_from_dot(dot(a, b), norm_a, norm_b),
        DistanceMetric::CosineSimilarity => cosine_similarity_from_dot(dot(a, b), norm_a, norm_b),
        DistanceMetric::Euclidean => Some(sum_terms(a, b, |x, y| (x - y) * (x - y)).sqrt()),
        DistanceMetric::Manhattan => Some(sum_terms(a, b, |x, y| (x - y).abs())),
        DistanceMetric::DotProduct => rankable(dot(a, b)),
    }
}

/// Packed little-endian bytes of a stored tensor, decoded on the fly without `unsafe`.
#[derive(Debug, Clone, Copy)]
pub enum TensorBytes<'a> {
    F32(&'a [u8]),
    F64(&'a [u8]),
}

impl<'a> TensorBytes<'a> {
    #[inline]
    pub fn new(dtype: TensorDType, bytes: &'a [u8]) -> Self {
        match dtype {
            TensorDType::F32 => Self::F32(bytes),
            TensorDType::F64 => Self::F64(bytes),
        }
    }

    pub fn to_tensor(self) -> Tensor {
        match self {
            Self::F32(b) => {
                let (chunks, rem) = b.as_chunks::<4>();
                debug_assert!(rem.is_empty());
                Tensor::F32(chunks.iter().map(|&c| f32::from_le_bytes(c)).collect())
            }
            Self::F64(b) => {
                let (chunks, rem) = b.as_chunks::<8>();
                debug_assert!(rem.is_empty());
                Tensor::F64(chunks.iter().map(|&c| f64::from_le_bytes(c)).collect())
            }
        }
    }

    /// Whether the stored elements equal `other`, without allocating a copy.
    #[inline]
    pub fn equals_slice(self, other: TensorSlice<'_>) -> bool {
        match (self, other) {
            (Self::F32(b), TensorSlice::F32(s)) => {
                let (chunks, rem) = b.as_chunks::<4>();
                rem.is_empty()
                    && chunks.len() == s.len()
                    && chunks
                        .iter()
                        .zip(s)
                        .all(|(&c, &v)| f32::from_le_bytes(c) == v)
            }
            (Self::F64(b), TensorSlice::F64(s)) => {
                let (chunks, rem) = b.as_chunks::<8>();
                rem.is_empty()
                    && chunks.len() == s.len()
                    && chunks
                        .iter()
                        .zip(s)
                        .all(|(&c, &v)| f64::from_le_bytes(c) == v)
            }
            _ => false,
        }
    }
}

/// Computes a metric between an in-memory tensor `a` and a stored tensor `b` represented as
/// packed little-endian bytes, decoding `b` in-register.
#[inline]
pub fn compute_metric_bytes(
    metric: DistanceMetric,
    a: TensorSlice,
    norm_a: f64,
    b: TensorBytes,
    norm_b: f64,
) -> Option<f64> {
    match (a, b) {
        (TensorSlice::F32(a), TensorBytes::F32(b)) => {
            metric_of_le_bytes::<f32, 4, 32>(metric, a, norm_a, b, norm_b, |c| {
                f32::from_le_bytes(c) as f64
            })
        }
        (TensorSlice::F32(a), TensorBytes::F64(b)) => {
            metric_of_le_bytes::<f32, 8, 64>(metric, a, norm_a, b, norm_b, f64::from_le_bytes)
        }
        (TensorSlice::F64(a), TensorBytes::F32(b)) => {
            metric_of_le_bytes::<f64, 4, 32>(metric, a, norm_a, b, norm_b, |c| {
                f32::from_le_bytes(c) as f64
            })
        }
        (TensorSlice::F64(a), TensorBytes::F64(b)) => {
            metric_of_le_bytes::<f64, 8, 64>(metric, a, norm_a, b, norm_b, f64::from_le_bytes)
        }
    }
}

#[inline]
fn metric_of_le_bytes<A: TensorElement, const B_SIZE: usize, const CHUNK_BYTES: usize>(
    metric: DistanceMetric,
    a: &[A],
    norm_a: f64,
    b_bytes: &[u8],
    norm_b: f64,
    decode_b: impl Fn([u8; B_SIZE]) -> f64,
) -> Option<f64> {
    match metric {
        DistanceMetric::Cosine => cosine_distance_from_dot(
            dot_le_bytes::<A, B_SIZE, CHUNK_BYTES>(a, b_bytes, decode_b),
            norm_a,
            norm_b,
        ),
        DistanceMetric::CosineSimilarity => cosine_similarity_from_dot(
            dot_le_bytes::<A, B_SIZE, CHUNK_BYTES>(a, b_bytes, decode_b),
            norm_a,
            norm_b,
        ),
        DistanceMetric::Euclidean => Some(
            sum_terms_le_bytes::<A, B_SIZE, CHUNK_BYTES>(a, b_bytes, decode_b, |x, y| {
                (x - y) * (x - y)
            })
            .sqrt(),
        ),
        DistanceMetric::Manhattan => Some(sum_terms_le_bytes::<A, B_SIZE, CHUNK_BYTES>(
            a,
            b_bytes,
            decode_b,
            |x, y| (x - y).abs(),
        )),
        DistanceMetric::DotProduct => {
            rankable(dot_le_bytes::<A, B_SIZE, CHUNK_BYTES>(a, b_bytes, decode_b))
        }
    }
}

/// Evaluates a distance / similarity metric on two `Value` operands.
/// Returns `Value::Null` when either operand is `Null` or not a tensor, when their dimensions
/// differ, or when computing a cosine metric with a zero vector.
pub fn eval_tensor_distance(metric: DistanceMetric, lhs: &Value, rhs: &Value) -> Value {
    let (Value::Tensor(a), Value::Tensor(b)) = (lhs, rhs) else {
        return Value::Null;
    };
    let (a, b) = (a.as_slice(), b.as_slice());
    if a.dim() != b.dim() {
        return Value::Null;
    }
    let (norm_a, norm_b) = if metric.requires_norm() {
        (a.norm(), b.norm())
    } else {
        (0.0, 0.0)
    };
    compute_metric(metric, a, norm_a, b, norm_b).map_or(Value::Null, Value::Double)
}

/// A query tensor with its L2 norm, computed once for a whole scan.
#[derive(Debug, Clone)]
pub struct QueryTensor {
    tensor: Tensor,
    norm: f64,
}

impl QueryTensor {
    pub fn new(tensor: Tensor) -> Self {
        let norm = tensor.as_slice().norm();
        Self { tensor, norm }
    }

    /// `None` if `val` is not a tensor.
    pub fn from_value(val: &Value) -> Option<Self> {
        val.as_tensor().cloned().map(Self::new)
    }

    #[inline]
    pub fn as_slice(&self) -> TensorSlice<'_> {
        self.tensor.as_slice()
    }

    pub fn tensor_type(&self) -> TensorType {
        self.as_slice().tensor_type()
    }

    pub fn dim(&self) -> usize {
        self.as_slice().dim()
    }

    #[inline]
    pub fn norm(&self) -> f64 {
        self.norm
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_validate_tensors() {
        let f = parse_tensor::<f32>("[1.0, -0.0, 3.25]").unwrap();
        assert_eq!(&*f, &[1.0f32, 0.0f32, 3.25f32]);
        assert_eq!(f[1].to_bits(), 0.0f32.to_bits());

        let d = parse_tensor::<f64>("[ 0.0 , 0.0 ]").unwrap();
        assert_eq!(&*d, &[0.0f64, 0.0f64]);

        assert!(parse_tensor::<f32>("[1.0]").is_err());
        assert!(parse_tensor::<f32>("[]").is_err());
        assert!(parse_tensor::<f32>("[1.0, NaN]").is_err());
        assert!(parse_tensor::<f32>("[1.0, inf]").is_err());
        assert!(parse_tensor::<f64>("[1.0, -Infinity]").is_err());
    }

    #[test]
    fn test_parse_tensor_args() {
        let f32s = |v: &[f32]| Tensor::F32(Arc::from(v));
        let f64s = |v: &[f64]| Tensor::F64(Arc::from(v));
        assert_eq!(
            parse_tensor_args("[1, -2.5, 3e2]"),
            Ok(f32s(&[1.0, -2.5, 300.0]))
        );
        assert_eq!(
            parse_tensor_args(" [0.1, 2] , float32 "),
            Ok(f32s(&[0.1, 2.0]))
        );
        for name in ["FLOAT64", "F64", "DOUBLE", "double"] {
            assert_eq!(
                parse_tensor_args(&format!("[0.1, 2], {name}")),
                Ok(f64s(&[0.1, 2.0]))
            );
        }
        for (bad, needle) in [
            (
                "[1.0, 2.0], FLOAT",
                "'FLOAT' (expected one of: FLOAT32, F32, FLOAT64, F64, DOUBLE)",
            ),
            ("[1.0, 2.0], INT7", "Unknown tensor datatype 'INT7'"),
            ("[1.0, 2.0],", "Unknown tensor datatype ''"),
            ("[1.0, 2.0] F32", "Expected ','"),
            ("[1.0, 2.0], F32, 2", "Unknown tensor datatype"),
            ("[1.0, 2.0", "enclosed"),
            ("[1.0]", "below minimum"),
            ("[]", "cannot be empty"),
            ("[1.0, x]", "Invalid number 'x'"),
            ("[1.0, NaN]", "Non-finite"),
            ("[1.0, 1e39]", "Non-finite"),
        ] {
            let err = parse_tensor_args(bad).unwrap_err();
            assert!(err.contains(needle), "{bad}: {err}");
        }
    }

    #[test]
    fn tensor_values() {
        use std::hash::BuildHasher;
        let f32s = |v: &[f32]| Value::Tensor(Tensor::F32(Arc::from(v)));
        let f64s = |v: &[f64]| Value::Tensor(Tensor::F64(Arc::from(v)));

        // The datatype is part of the value, and comes first in the order.
        assert_eq!(f32s(&[1.0, 2.0]), f32s(&[1.0, 2.0]));
        assert_ne!(f32s(&[1.0, 2.0]), f64s(&[1.0, 2.0]));
        assert!(f32s(&[9.0, 9.0]) < f64s(&[1.0, 2.0]));
        assert!(f64s(&[1.0, 2.0]) < f64s(&[1.0, 3.0]));

        let hasher = std::hash::RandomState::new();
        assert_eq!(f32s(&[0.0, 1.0]), f32s(&[-0.0, 1.0]));
        assert_eq!(
            hasher.hash_one(f32s(&[0.0, 1.0])),
            hasher.hash_one(f32s(&[-0.0, 1.0]))
        );

        assert_eq!(f32s(&[1.0, 0.1]).to_string(), "tensor([1.0, 0.1], FLOAT32)");
        assert_eq!(f64s(&[1.0, 0.1]).to_string(), "tensor([1.0, 0.1], FLOAT64)");

        // A tensor does not make every other value larger.
        assert_eq!(size_of::<Value>(), 32);
    }

    #[test]
    fn test_distance_metrics() {
        let a = Value::Tensor(Tensor::F32(parse_tensor("[1.0, 0.0, 0.0]").unwrap()));
        let b = Value::Tensor(Tensor::F32(parse_tensor("[0.0, 1.0, 0.0]").unwrap()));
        let c = Value::Tensor(Tensor::F32(parse_tensor("[2.0, 0.0, 0.0]").unwrap()));
        let opp = Value::Tensor(Tensor::F32(parse_tensor("[-2.0, 0.0, 0.0]").unwrap()));
        let z = Value::Tensor(Tensor::F32(parse_tensor("[0.0, 0.0, 0.0]").unwrap()));

        assert_eq!(
            eval_tensor_distance(DistanceMetric::Cosine, &a, &c),
            Value::Double(0.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::Cosine, &a, &b),
            Value::Double(1.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::Cosine, &a, &z),
            Value::Null
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &c),
            Value::Double(1.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &b),
            Value::Double(0.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &opp),
            Value::Double(-1.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &a, &z),
            Value::Null
        );
        assert!(!DistanceMetric::CosineSimilarity.is_distance());
        assert!(DistanceMetric::CosineSimilarity.requires_norm());

        let da = Value::Tensor(Tensor::F64(parse_tensor("[3.0, 4.0]").unwrap()));
        let db = Value::Tensor(Tensor::F64(parse_tensor("[4.0, -3.0]").unwrap()));
        let dc = Value::Tensor(Tensor::F64(parse_tensor("[-6.0, -8.0]").unwrap()));
        let dz = Value::Tensor(Tensor::F64(parse_tensor("[0.0, 0.0]").unwrap()));
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &da),
            Value::Double(1.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &db),
            Value::Double(0.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &dc),
            Value::Double(-1.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::CosineSimilarity, &da, &dz),
            Value::Null
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::DotProduct, &a, &c),
            Value::Double(2.0)
        );
        assert_eq!(
            eval_tensor_distance(DistanceMetric::Manhattan, &a, &b),
            Value::Double(2.0)
        );
        let euc = eval_tensor_distance(DistanceMetric::Euclidean, &a, &b);
        if let Value::Double(v) = euc {
            assert!((v - std::f64::consts::SQRT_2).abs() < 1e-12);
        } else {
            panic!("expected double");
        }
    }

    /// Pseudo-random numbers in `[-1, 1)`.
    fn random(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    const METRICS: [DistanceMetric; 5] = [
        DistanceMetric::Cosine,
        DistanceMetric::CosineSimilarity,
        DistanceMetric::Euclidean,
        DistanceMetric::Manhattan,
        DistanceMetric::DotProduct,
    ];

    #[test]
    fn mixed_datatypes_are_compared_in_f64() {
        let mut seed = 7;
        for dim in [2, 3, 7, 8, 33] {
            let a: Arc<[f32]> = (0..dim).map(|_| random(&mut seed) as f32).collect();
            let b: Arc<[f64]> = (0..dim).map(|_| random(&mut seed)).collect();
            let wide: Arc<[f64]> = a.iter().map(|&x| f64::from(x)).collect();
            let (a, b, wide) = (
                Value::Tensor(Tensor::F32(a)),
                Value::Tensor(Tensor::F64(b)),
                Value::Tensor(Tensor::F64(wide)),
            );
            for metric in METRICS {
                let expected = eval_tensor_distance(metric, &wide, &b);
                assert!(matches!(expected, Value::Double(_)));
                let (Value::Double(x), Value::Double(y)) =
                    (&expected, eval_tensor_distance(metric, &a, &b))
                else {
                    panic!("{metric}: expected a number");
                };
                assert!((x - y).abs() < 1e-12, "{metric}");
                assert_eq!(
                    eval_tensor_distance(metric, &b, &a),
                    Value::Double(y),
                    "{metric} is symmetric"
                );
            }
        }
        let a = Value::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0])));
        let b = Value::Tensor(Tensor::F64(Arc::from([1.0f64, 2.0, 3.0])));
        assert_eq!(
            eval_tensor_distance(DistanceMetric::Euclidean, &a, &b),
            Value::Null
        );
    }

    #[test]
    fn tensor_bytes_matches_slice_bit_for_bit() {
        let mut seed = 42;
        for dim in [2, 3, 7, 8, 9, 17, 33] {
            let a_f32 = Tensor::F32((0..dim).map(|_| random(&mut seed) as f32).collect());
            let a_f64 = Tensor::F64((0..dim).map(|_| random(&mut seed)).collect());
            let b_f32 = Tensor::F32((0..dim).map(|_| random(&mut seed) as f32).collect());
            let b_f64 = Tensor::F64((0..dim).map(|_| random(&mut seed)).collect());

            for b in [&b_f32, &b_f64] {
                let raw = b.as_slice().to_bytes();
                let tb = TensorBytes::new(b.tensor_type().dtype, &raw);
                assert_eq!(tb.to_tensor(), *b);
                assert!(tb.equals_slice(b.as_slice()));
                assert!(!tb.equals_slice(a_f32.as_slice()));
                assert!(!tb.equals_slice(a_f64.as_slice()));

                let norm_b = b.as_slice().norm();
                for a in [&a_f32, &a_f64] {
                    let norm_a = a.as_slice().norm();
                    for metric in METRICS {
                        let expected =
                            compute_metric(metric, a.as_slice(), norm_a, b.as_slice(), norm_b);
                        let actual = compute_metric_bytes(metric, a.as_slice(), norm_a, tb, norm_b);
                        assert_eq!(
                            actual.map(f64::to_bits),
                            expected.map(f64::to_bits),
                            "dim={dim} metric={metric}"
                        );
                    }
                }
            }
        }
    }
}
