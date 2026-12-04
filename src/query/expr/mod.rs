use std::borrow::Cow;
use std::fmt;
use std::sync::Mutex;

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
            (Value::Int(a), Value::Int(b)) => Ok(Cow::Owned(Value::Int(a + b))),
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
            (Value::Int(a), Value::Int(b)) => Ok(Cow::Owned(Value::Int(a - b))),
            (Value::Double(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(a - b))),
            (Value::Int(a), Value::Double(b)) => Ok(Cow::Owned(Value::Double(*a as f64 - b))),
            (Value::Double(a), Value::Int(b)) => Ok(Cow::Owned(Value::Double(a - *b as f64))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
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
