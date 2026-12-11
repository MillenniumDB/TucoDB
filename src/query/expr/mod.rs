use std::borrow::Cow;
use std::fmt;
use std::sync::Mutex;

use crate::catalog::tensor::{DistanceMetric, QueryTensor, eval_tensor_distance};
use crate::catalog::Value;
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
        Value::Node(_) | Value::Edge(_) | Value::Label(_) | Value::Key(_) => true,
        Value::DateTime(_) => true,
        Value::List(l) => !l.is_empty(),
        Value::Dict(d) => !d.is_empty(),
        Value::TensorF32(v) => !v.is_empty(),
        Value::TensorF64(v) => !v.is_empty(),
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
        let mut sub_ctx = ExecutionContext {
            graph_id: ctx.graph_id,
            binding_id: ctx.binding_id.clone(),
            binding: ctx.binding.clone(),
            catalog: ctx.catalog.clone(),
            params: ctx.params.clone(),
            interruption_requested: ctx.interruption_requested.clone(),
        };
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
                Ok(Cow::Owned(Value::List(list)))
            }
            Value::Edge(eid) => match ctx.catalog.get_edge_label(*eid)? {
                Some(label) => Ok(Cow::Owned(Value::List(vec![Value::string(label)]))),
                None => Ok(Cow::Owned(Value::List(Vec::new()))),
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
                Ok(Cow::Owned(Value::Dict(props)))
            }
            Value::Edge(eid) => {
                let props = ctx.catalog.get_edge_properties(*eid)?;
                Ok(Cow::Owned(Value::Dict(props)))
            }
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

/// Evaluates a tensor distance / similarity function (`COSINE_DISTANCE`, `EUCLIDEAN_DISTANCE`,
/// `MANHATTAN_DISTANCE`, `DOT_PRODUCT`) on two arbitrary sub-expressions.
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
/// (`?entity.key`) stored in a sidecar tensor store: avoids allocating a full `Vec<f32>`/`Vec<f64>`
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

        let Some(store) = ctx.catalog.get_tensor_store(key_id, is_edge)? else {
            return Ok(Cow::Owned(Value::Null));
        };
        let Some(slot_id) = ctx.catalog.get_tensor_slot(entity_id, key_id, is_edge)? else {
            return Ok(Cow::Owned(Value::Null));
        };

        let query_tensor: Option<QueryTensor> = match &self.query_arg {
            TensorQueryArg::Expr(expr) => {
                let q_val = expr.eval(ctx)?;
                let mut guard = self.cache.lock().unwrap();
                let hit = matches!(guard.as_ref(), Some(CachedQuery::ByValue(v, _)) if v == &*q_val);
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
                        if let Some(q_store) = ctx.catalog.get_tensor_store(q_kid, q_is_edge)?
                            && let Some(q_slot) =
                                ctx.catalog.get_tensor_slot(q_eid, q_kid, q_is_edge)?
                        {
                            let q_val = q_store.read_value(q_slot)?;
                            QueryTensor::from_value(&q_val)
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
        Ok(Cow::Owned(Value::Bool(*l == *r)))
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
        Ok(Cow::Owned(Value::Bool(*l != *r)))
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
        match (&*l, &*r) {
            // Overflow promotes to Double, like `*` and `SUM`.
            (Value::Int(a), Value::Int(b)) => Ok(Cow::Owned(match a.checked_add(*b) {
                Some(sum) => Value::Int(sum),
                None => Value::Double(*a as f64 + *b as f64),
            })),
            (Value::Double(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(a + b))),
            (Value::Int(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(*a as f64 + b))),
            (Value::Double(a), Value::Int(b)) => Ok(Cow::Owned(Value::Double(a + *b as f64))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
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
        match (&*l, &*r) {
            // Overflow promotes to Double; this also covers unary minus (`-x` is `0 - x`).
            (Value::Int(a), Value::Int(b)) => Ok(Cow::Owned(match a.checked_sub(*b) {
                Some(diff) => Value::Int(diff),
                None => Value::Double(*a as f64 - *b as f64),
            })),
            (Value::Double(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(a - b))),
            (Value::Int(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(*a as f64 - b))),
            (Value::Double(a), Value::Int(b)) => Ok(Cow::Owned(Value::Double(a - *b as f64))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}

/// Both operands as `f64` if both are numeric (Int or Double), else `None`.
#[inline]
fn numeric_pair(l: &Value, r: &Value) -> Option<(f64, f64)> {
    let as_f64 = |v: &Value| match v {
        Value::Int(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        _ => None,
    };
    Some((as_f64(l)?, as_f64(r)?))
}

/// `lhs * rhs`: Int * Int stays Int (promoted to Double on overflow); any Double operand gives
/// Double; non-numeric operands give NULL.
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
        let out = match (&*l, &*r) {
            (Value::Int(a), Value::Int(b)) => match a.checked_mul(*b) {
                Some(p) => Value::Int(p),
                None => Value::Double(*a as f64 * *b as f64),
            },
            (a, b) => match numeric_pair(a, b) {
                Some((a, b)) => Value::Double(a * b),
                None => Value::Null,
            },
        };
        Ok(Cow::Owned(out))
    }
}

/// `lhs / rhs`: always a Double, even for two Ints (`7 / 2` is 3.5). Division by zero and
/// non-numeric operands give NULL.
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
        let out = match numeric_pair(&l, &r) {
            Some((_, 0.0)) => Value::Null,
            Some((a, b)) => Value::Double(a / b),
            None => Value::Null,
        };
        Ok(Cow::Owned(out))
    }
}

/// `lhs % rhs`: remainder with the sign of the dividend. Int % Int stays Int; any Double operand
/// gives a floating-point remainder. A zero divisor and non-numeric operands give NULL.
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
        let out = match (&*l, &*r) {
            (Value::Int(_), Value::Int(0)) => Value::Null,
            // `checked_rem` only fails for i64::MIN % -1, whose remainder is 0.
            (Value::Int(a), Value::Int(b)) => Value::Int(a.checked_rem(*b).unwrap_or(0)),
            (a, b) => match numeric_pair(a, b) {
                Some((_, 0.0)) => Value::Null,
                Some((a, b)) => Value::Double(a % b),
                None => Value::Null,
            },
        };
        Ok(Cow::Owned(out))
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

pub fn param(name: impl Into<String>) -> Box<dyn BindingExpr> {
    Box::new(ParamExpr::new(name))
}
