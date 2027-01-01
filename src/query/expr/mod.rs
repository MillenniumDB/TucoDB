pub mod arith;
pub mod bm25_score;
pub mod edit_distance;
pub mod len_fn;
pub mod normalize_fn;
pub mod regex;
pub mod scoped;
pub mod str_fn;

pub use self::bm25_score::{Bm25IndexArg, Bm25ScoreExpr};
pub use self::edit_distance::{
    EditDistanceExpr, EditDistanceMetric, damerau_levenshtein_distance, hamming_distance,
    jaro_distance, jaro_winkler_distance, lcs_distance, levenshtein_distance,
};
pub use self::len_fn::{LenExpr, value_len};
pub use self::normalize_fn::{NormalizeExpr, NormalizeForm};
pub use self::regex::{RegexExpr, compile_regex, validate_regex_flags};
pub use self::scoped::{
    ScopedEdgeLiteralExpr, ScopedLabelsExpr, ScopedPropertiesExpr, ScopedPropertyExpr,
};
pub use self::str_fn::{StrExpr, value_to_str};

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use crate::catalog::Value;
use crate::catalog::tensor::{DistanceMetric, QueryTensor, eval_tensor_distance};
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::var::Var;

pub trait BindingExpr: fmt::Debug + fmt::Display + Send + Sync {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>>;

    fn eval_bool(&self, ctx: &ExecutionContext) -> Result<bool> {
        let val = self.eval(ctx)?;
        Ok(is_truthy(&val))
    }
}

pub fn is_truthy(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(i) => *i != 0,
        Value::Double(d) => *d != 0.0 && !d.is_nan(),
        Value::Decimal(d) => d.0 != 0,
        Value::String(s) => !s.is_empty(),
        Value::Node(_)
        | Value::NodeName(_)
        | Value::Edge(_)
        | Value::ScopedEdge(_, _)
        | Value::Label(_)
        | Value::Key(_) => true,
        Value::DateTime(_) => true,
        Value::List(l) => !l.is_empty(),
        Value::Dict(d) => !d.is_empty(),
        Value::Tensor(t) => t.as_slice().dim() > 0,
        Value::Path(_) | Value::ScopedPath(_, _) => true,
    }
}

// ---------------------------------------------------------------------------
// Leaf Expressions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct VarExpr {
    pub var: Var,
}

impl VarExpr {
    pub fn new(var: Var) -> Self {
        Self { var }
    }
}

impl fmt::Display for VarExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.var)
    }
}

impl BindingExpr for VarExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        Ok(Cow::Borrowed(ctx.binding.get(&self.var)))
    }
}

#[derive(Clone, Debug)]
pub struct ConstantExpr {
    pub val: Value,
}

impl ConstantExpr {
    pub fn new(val: impl Into<Value>) -> Self {
        Self { val: val.into() }
    }
}

impl fmt::Display for ConstantExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.val {
            Value::String(s) => write!(f, "\"{}\"", s),
            other => write!(f, "{}", other),
        }
    }
}

impl BindingExpr for ConstantExpr {
    fn eval<'a>(&'a self, _ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        Ok(Cow::Borrowed(&self.val))
    }
}

/// Evaluates a dynamic list literal `[expr1, expr2, ...]` into `Value::List`.
#[derive(Debug)]
pub struct ListExpr {
    pub items: Vec<Box<dyn BindingExpr>>,
}

impl ListExpr {
    pub fn new(items: Vec<Box<dyn BindingExpr>>) -> Self {
        Self { items }
    }
}

impl fmt::Display for ListExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[")?;
        for (i, item) in self.items.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", item)?;
        }
        write!(f, "]")
    }
}

impl BindingExpr for ListExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let mut out = Vec::with_capacity(self.items.len());
        for item in &self.items {
            out.push(item.eval(ctx)?.into_owned());
        }
        Ok(Cow::Owned(Value::list(out)))
    }
}

/// Evaluates `COALESCE(expr1, expr2, ...)` left-to-right with short-circuiting, returning the
/// first argument that is not `Value::Null` (preserving falsy non-null values such as `0`, `0.0`,
/// `false`, `""`, `[]`, and `{}`). Returns `Value::Null` if every argument evaluates to `Null`.
#[derive(Debug)]
pub struct CoalesceExpr {
    pub args: Vec<Box<dyn BindingExpr>>,
}

impl CoalesceExpr {
    pub fn new(args: Vec<Box<dyn BindingExpr>>) -> Self {
        Self { args }
    }
}

impl fmt::Display for CoalesceExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "COALESCE(")?;
        for (i, arg) in self.args.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", arg)?;
        }
        write!(f, ")")
    }
}

impl BindingExpr for CoalesceExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        for arg in &self.args {
            let val = arg.eval(ctx)?;
            if !matches!(val.as_ref(), Value::Null) {
                return Ok(val);
            }
        }
        Ok(Cow::Owned(Value::Null))
    }
}

/// Evaluates a dynamic dictionary literal `{ key: expr, ... }` into `Value::Dict`.
#[derive(Debug)]
pub struct DictExpr {
    pub entries: Vec<(String, Box<dyn BindingExpr>)>,
}

impl DictExpr {
    pub fn new(entries: Vec<(String, Box<dyn BindingExpr>)>) -> Self {
        Self { entries }
    }
}

impl fmt::Display for DictExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{{")?;
        for (i, (k, v)) in self.entries.iter().enumerate() {
            if i > 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}: {}", k, v)?;
        }
        write!(f, "}}")
    }
}

impl BindingExpr for DictExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let mut map = BTreeMap::new();
        for (k, v) in &self.entries {
            map.insert(k.clone(), v.eval(ctx)?.into_owned());
        }
        Ok(Cow::Owned(Value::dict(map)))
    }
}

#[derive(Clone, Debug)]
pub struct ParamExpr {
    pub name: String,
}

impl ParamExpr {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl fmt::Display for ParamExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}", self.name)
    }
}

impl BindingExpr for ParamExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = ctx
            .params
            .get(&self.name)
            .ok_or_else(|| DatabaseError::MissingParameter(self.name.clone()))?;
        Ok(Cow::Borrowed(val))
    }
}

/// Evaluates an `EXISTS { ... }` subplan against the current binding, returning `Value::Bool`.
#[derive(Debug)]
pub struct ExistsExpr {
    subplan: Mutex<Box<dyn BindingIter>>,
}

impl ExistsExpr {
    pub fn new(subplan: Box<dyn BindingIter>) -> Self {
        Self {
            subplan: Mutex::new(subplan),
        }
    }
}

impl fmt::Display for ExistsExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EXISTS {{ ... }}")
    }
}

impl BindingExpr for ExistsExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let mut sub_ctx = ctx.clone_for_subquery();
        let mut plan = self.subplan.lock().unwrap();
        plan.begin(&mut sub_ctx)?;
        let matched = plan.next(&mut sub_ctx)?;
        Ok(Cow::Owned(Value::Bool(matched)))
    }
}

// ---------------------------------------------------------------------------
// Graph Function Expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct LabelsExpr {
    pub inner: Box<dyn BindingExpr>,
}

impl LabelsExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self { inner }
    }
}

impl fmt::Display for LabelsExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LABELS({})", self.inner)
    }
}

impl BindingExpr for LabelsExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = self.inner.eval(ctx)?;
        match &*val {
            Value::Node(nid) => {
                let labels = ctx.catalog.get_node_labels(*nid)?;
                let list = labels.into_iter().map(Value::string).collect();
                Ok(Cow::Owned(Value::list(list)))
            }
            Value::Edge(eid) => match ctx.catalog.get_edge_label(*eid)? {
                Some(label) => Ok(Cow::Owned(Value::list(vec![Value::string(label)]))),
                None => Ok(Cow::Owned(Value::list(Vec::new()))),
            },
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

#[derive(Debug)]
pub struct PropertiesExpr {
    pub inner: Box<dyn BindingExpr>,
}

impl PropertiesExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self { inner }
    }
}

impl fmt::Display for PropertiesExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PROPERTIES({})", self.inner)
    }
}

impl BindingExpr for PropertiesExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = self.inner.eval(ctx)?;
        match &*val {
            Value::Node(nid) => {
                let props = ctx.catalog.get_node_properties(*nid)?;
                Ok(Cow::Owned(Value::dict(props)))
            }
            Value::Edge(eid) => {
                let props = ctx.catalog.get_edge_properties(*eid)?;
                Ok(Cow::Owned(Value::dict(props)))
            }
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

/// Evaluates a tensor distance / similarity function (`COSINE_DISTANCE`, `COSINE_SIMILARITY`,
/// `EUCLIDEAN_DISTANCE`, `MANHATTAN_DISTANCE`, `DOT_PRODUCT`) on two arbitrary sub-expressions.
#[derive(Debug)]
pub struct TensorDistanceExpr {
    pub metric: DistanceMetric,
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl TensorDistanceExpr {
    pub fn new(
        metric: DistanceMetric,
        lhs: Box<dyn BindingExpr>,
        rhs: Box<dyn BindingExpr>,
    ) -> Self {
        Self { metric, lhs, rhs }
    }
}

impl fmt::Display for TensorDistanceExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({}, {})", self.metric, self.lhs, self.rhs)
    }
}

impl BindingExpr for TensorDistanceExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(eval_tensor_distance(self.metric, &l, &r)))
    }
}

/// Query-side operand for [`TensorPropDistanceExpr`].
#[derive(Debug)]
pub enum TensorQueryArg {
    /// General expression (literal tensor, `$param`, or variable).
    Expr(Box<dyn BindingExpr>),
    /// Property on an entity variable (e.g. `?fixedArticle.embedding`), cached by `(entity_id, is_edge)`
    /// so repeated rows with the same fixed entity read the query vector from disk only once!
    Property { entity_var: Var, key_name: String },
}

impl fmt::Display for TensorQueryArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expr(e) => write!(f, "{}", e),
            Self::Property {
                entity_var,
                key_name,
            } => write!(f, "{}.{}", entity_var, key_name),
        }
    }
}

#[derive(Debug)]
enum CachedQuery {
    ByValue(Value, Option<QueryTensor>),
    ByEntity(u64, bool, Option<QueryTensor>),
}

/// Zero-materialization tensor distance expression when at least one operand is an entity property
/// (`?entity.key`) stored in a tensor store: avoids allocating a full `Vec<f32>`/`Vec<f64>`
/// for every scanned row and caches the query-side tensor when its source hasn't changed.
#[derive(Debug)]
pub struct TensorPropDistanceExpr {
    pub metric: DistanceMetric,
    pub query_arg: TensorQueryArg,
    pub entity_var: Var,
    pub key_name: String,
    cache: Mutex<Option<CachedQuery>>,
}

impl TensorPropDistanceExpr {
    pub fn new(
        metric: DistanceMetric,
        query_arg: TensorQueryArg,
        entity_var: Var,
        key_name: impl Into<String>,
    ) -> Self {
        Self {
            metric,
            query_arg,
            entity_var,
            key_name: key_name.into(),
            cache: Mutex::new(None),
        }
    }
}

impl fmt::Display for TensorPropDistanceExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}({}, {}.{})",
            self.metric, self.query_arg, self.entity_var, self.key_name
        )
    }
}

impl BindingExpr for TensorPropDistanceExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let key_id = ctx.catalog.get_key_id(&self.key_name);
        if !key_id.is_valid() {
            return Ok(Cow::Owned(Value::Null));
        }

        let (entity_id, is_edge) = match ctx.binding.get(&self.entity_var) {
            Value::Node(nid) => (nid.id, false),
            Value::Edge(eid) => (eid.id, true),
            _ => return Ok(Cow::Owned(Value::Null)),
        };

        let Some((store, slot_id)) = ctx.catalog.get_tensor_slot(entity_id, key_id, is_edge)?
        else {
            return Ok(Cow::Owned(Value::Null));
        };

        let query_tensor: Option<QueryTensor> = match &self.query_arg {
            TensorQueryArg::Expr(expr) => {
                let q_val = expr.eval(ctx)?;
                let mut guard = self.cache.lock().unwrap();
                let hit =
                    matches!(guard.as_ref(), Some(CachedQuery::ByValue(v, _)) if v == &*q_val);
                if hit {
                    let Some(CachedQuery::ByValue(_, qt)) = guard.as_ref() else {
                        unreachable!()
                    };
                    qt.clone()
                } else {
                    let qt = QueryTensor::from_value(&q_val);
                    *guard = Some(CachedQuery::ByValue(q_val.into_owned(), qt.clone()));
                    qt
                }
            }
            TensorQueryArg::Property {
                entity_var: q_var,
                key_name: q_key,
            } => {
                let (q_eid, q_is_edge) = match ctx.binding.get(q_var) {
                    Value::Node(nid) => (nid.id, false),
                    Value::Edge(eid) => (eid.id, true),
                    _ => return Ok(Cow::Owned(Value::Null)),
                };
                let mut guard = self.cache.lock().unwrap();
                let hit = matches!(
                    guard.as_ref(),
                    Some(CachedQuery::ByEntity(id, ie, _)) if *id == q_eid && *ie == q_is_edge
                );
                if hit {
                    let Some(CachedQuery::ByEntity(_, _, qt)) = guard.as_ref() else {
                        unreachable!()
                    };
                    qt.clone()
                } else {
                    let q_kid = ctx.catalog.get_key_id(q_key);
                    let qt = if q_kid.is_valid() {
                        if let Some((q_store, q_slot)) =
                            ctx.catalog.get_tensor_slot(q_eid, q_kid, q_is_edge)?
                        {
                            Some(QueryTensor::new(q_store.read_tensor(q_slot)?))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    *guard = Some(CachedQuery::ByEntity(q_eid, q_is_edge, qt.clone()));
                    qt
                }
            }
        };

        let Some(qt) = query_tensor else {
            return Ok(Cow::Owned(Value::Null));
        };

        let score = store.distance_to_slot(slot_id, self.metric, &qt)?;
        Ok(Cow::Owned(score.map(Value::Double).unwrap_or(Value::Null)))
    }
}

// ---------------------------------------------------------------------------
// Comparison Expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct EqExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl EqExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for EqExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(l.query_eq(&r))))
    }
}

#[derive(Debug)]
pub struct NotEqExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl NotEqExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for NotEqExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(!l.query_eq(&r))))
    }
}

#[derive(Debug)]
pub struct LtExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl LtExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for LtExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(*l < *r)))
    }
}

#[derive(Debug)]
pub struct LteExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl LteExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for LteExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(*l <= *r)))
    }
}

#[derive(Debug)]
pub struct GtExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl GtExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for GtExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(*l > *r)))
    }
}

#[derive(Debug)]
pub struct GteExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl GteExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for GteExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(Value::Bool(*l >= *r)))
    }
}

// ---------------------------------------------------------------------------
// Boolean Logic Expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct AndExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl AndExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for AndExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval_bool(ctx)?;
        if !l {
            return Ok(Cow::Owned(Value::Bool(false)));
        }
        let r = self.rhs.eval_bool(ctx)?;
        Ok(Cow::Owned(Value::Bool(r)))
    }
}

#[derive(Debug)]
pub struct OrExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl OrExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for OrExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval_bool(ctx)?;
        if l {
            return Ok(Cow::Owned(Value::Bool(true)));
        }
        let r = self.rhs.eval_bool(ctx)?;
        Ok(Cow::Owned(Value::Bool(r)))
    }
}

#[derive(Debug)]
pub struct NotExpr {
    pub inner: Box<dyn BindingExpr>,
}

impl NotExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self { inner }
    }
}

impl BindingExpr for NotExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let b = self.inner.eval_bool(ctx)?;
        Ok(Cow::Owned(Value::Bool(!b)))
    }
}

// ---------------------------------------------------------------------------
// Arithmetic Expressions
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct AddExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl AddExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for AddExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(arith::add(&l, &r)))
    }
}

#[derive(Debug)]
pub struct SubExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl SubExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for SubExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(arith::sub(&l, &r)))
    }
}

/// `lhs * rhs`; see [`arith`] for the numeric rules.
#[derive(Debug)]
pub struct MulExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl MulExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for MulExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(arith::mul(&l, &r)))
    }
}

/// `lhs / rhs`; see [`arith`] for the numeric rules.
#[derive(Debug)]
pub struct DivExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl DivExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for DivExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(arith::div(&l, &r)))
    }
}

/// `lhs % rhs`; see [`arith`] for the numeric rules.
#[derive(Debug)]
pub struct ModExpr {
    pub lhs: Box<dyn BindingExpr>,
    pub rhs: Box<dyn BindingExpr>,
}

impl ModExpr {
    pub fn new(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Self {
        Self { lhs, rhs }
    }
}

impl BindingExpr for ModExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let l = self.lhs.eval(ctx)?;
        let r = self.rhs.eval(ctx)?;
        Ok(Cow::Owned(arith::rem(&l, &r)))
    }
}

macro_rules! impl_binary_display {
    ($ty:ty, $op:expr) => {
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "({} {} {})", self.lhs, $op, self.rhs)
            }
        }
    };
}

impl_binary_display!(EqExpr, "==");
impl_binary_display!(NotEqExpr, "!=");
impl_binary_display!(LtExpr, "<");
impl_binary_display!(LteExpr, "<=");
impl_binary_display!(GtExpr, ">");
impl_binary_display!(GteExpr, ">=");
impl_binary_display!(AndExpr, "AND");
impl_binary_display!(OrExpr, "OR");
impl_binary_display!(AddExpr, "+");
impl_binary_display!(SubExpr, "-");
impl_binary_display!(MulExpr, "*");
impl_binary_display!(DivExpr, "/");
impl_binary_display!(ModExpr, "%");

impl fmt::Display for NotExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NOT ({})", self.inner)
    }
}

// ---------------------------------------------------------------------------
// Fluent helpers for building expressions
// ---------------------------------------------------------------------------

pub fn var(v: Var) -> Box<dyn BindingExpr> {
    Box::new(VarExpr::new(v))
}

pub fn val(v: impl Into<Value>) -> Box<dyn BindingExpr> {
    Box::new(ConstantExpr::new(v))
}

pub fn eq(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(EqExpr::new(lhs, rhs))
}

pub fn neq(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(NotEqExpr::new(lhs, rhs))
}

pub fn lt(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(LtExpr::new(lhs, rhs))
}

pub fn lte(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(LteExpr::new(lhs, rhs))
}

pub fn gt(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(GtExpr::new(lhs, rhs))
}

pub fn gte(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(GteExpr::new(lhs, rhs))
}

pub fn and(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(AndExpr::new(lhs, rhs))
}

pub fn or(lhs: Box<dyn BindingExpr>, rhs: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(OrExpr::new(lhs, rhs))
}

pub fn not(inner: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(NotExpr::new(inner))
}

pub fn labels(inner: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(LabelsExpr::new(inner))
}

pub fn properties(inner: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(PropertiesExpr::new(inner))
}

pub fn len(inner: Box<dyn BindingExpr>) -> Box<dyn BindingExpr> {
    Box::new(LenExpr::new(inner))
}

pub fn coalesce(args: Vec<Box<dyn BindingExpr>>) -> Box<dyn BindingExpr> {
    Box::new(CoalesceExpr::new(args))
}

pub fn param(name: impl Into<String>) -> Box<dyn BindingExpr> {
    Box::new(ParamExpr::new(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::catalog::GraphCatalog;
    use crate::storage::buffer_manager::BufferManager;
    use crate::storage::vfs::Vfs;

    #[derive(Debug)]
    struct CountingExpr {
        calls: Arc<AtomicUsize>,
        value: Value,
    }

    impl fmt::Display for CountingExpr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "counting({})", self.value)
        }
    }

    impl BindingExpr for CountingExpr {
        fn eval<'a>(&'a self, _ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Cow::Borrowed(&self.value))
        }
    }

    fn dummy_ctx() -> ExecutionContext {
        let bm = BufferManager::with_page_count_and_vfs(16, Vfs::memory()).unwrap();
        let graph_id = bm.register_graph("coalesce_unit.db").unwrap();
        let catalog = Arc::new(GraphCatalog::create(bm, graph_id).unwrap());
        ExecutionContext::new(catalog, 0, 0)
    }

    #[test]
    fn test_coalesce_short_circuits_and_preserves_falsy_values() {
        let ctx = dummy_ctx();
        let skipped = Arc::new(AtomicUsize::new(0));

        // Null is skipped; falsy non-null 0 stops evaluation immediately.
        let expr = CoalesceExpr::new(vec![
            Box::new(ConstantExpr::new(Value::Null)),
            Box::new(ConstantExpr::new(Value::Int(0))),
            Box::new(CountingExpr {
                calls: skipped.clone(),
                value: Value::Int(99),
            }),
        ]);
        assert_eq!(expr.eval(&ctx).unwrap().into_owned(), Value::Int(0));
        assert_eq!(skipped.load(Ordering::SeqCst), 0);

        // Falsy non-null values (false, "", 0.0, [], {}) are all preserved.
        for falsy in [
            Value::Bool(false),
            Value::string(""),
            Value::Double(0.0),
            Value::list(vec![]),
            Value::dict(BTreeMap::new()),
        ] {
            let e = CoalesceExpr::new(vec![
                Box::new(ConstantExpr::new(falsy.clone())),
                Box::new(CountingExpr {
                    calls: skipped.clone(),
                    value: Value::Int(1),
                }),
            ]);
            assert_eq!(e.eval(&ctx).unwrap().into_owned(), falsy);
            assert_eq!(skipped.load(Ordering::SeqCst), 0);
        }

        // All-null evaluates every argument and returns Value::Null.
        let all_null = CoalesceExpr::new(vec![
            Box::new(ConstantExpr::new(Value::Null)),
            Box::new(CountingExpr {
                calls: skipped.clone(),
                value: Value::Null,
            }),
        ]);
        assert_eq!(all_null.eval(&ctx).unwrap().into_owned(), Value::Null);
        assert_eq!(skipped.load(Ordering::SeqCst), 1);
    }
}
