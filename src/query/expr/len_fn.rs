use std::borrow::Cow;
use std::fmt;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;

/// Returns the length of a supported `Value` as `i64`, or `None` for `Null` and unsupported types:
/// - `String`: number of Unicode scalar values (`char`)
/// - `List`: number of elements
/// - `Dict`: number of key-value entries
/// - `Tensor`: number of elements (dimensionality)
/// - `Path`: number of edges (hops)
pub fn value_len(val: &Value) -> Option<i64> {
    let len = match val {
        Value::String(s) => {
            if s.is_ascii() {
                s.len()
            } else {
                s.chars().count()
            }
        }
        Value::List(items) => items.len(),
        Value::Dict(map) => map.len(),
        Value::Tensor(t) => t.as_slice().dim(),
        Value::Path(p) | Value::ScopedPath(_, p) => p.len(),
        Value::Null
        | Value::Int(_)
        | Value::Double(_)
        | Value::Decimal(_)
        | Value::Bool(_)
        | Value::DateTime(_)
        | Value::Node(_)
        | Value::NodeName(_)
        | Value::Edge(_)
        | Value::ScopedEdge(_, _)
        | Value::Label(_)
        | Value::Key(_) => return None,
    };
    Some(len as i64)
}

/// Evaluates `LEN(expr)`, returning `Value::Int` for strings, lists, dicts, tensors, and paths,
/// or `Value::Null` for `Null` and all other value types.
#[derive(Debug)]
pub struct LenExpr {
    pub inner: Box<dyn BindingExpr>,
}

impl LenExpr {
    pub fn new(inner: Box<dyn BindingExpr>) -> Self {
        Self { inner }
    }
}

impl fmt::Display for LenExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LEN({})", self.inner)
    }
}

impl BindingExpr for LenExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let val = self.inner.eval(ctx)?;
        let out = value_len(&val).map(Value::Int).unwrap_or(Value::Null);
        Ok(Cow::Owned(out))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use crate::catalog::Tensor;
    use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
    use crate::catalog::{DateTime, Decimal, GraphPath, PathStep, Value};

    use super::value_len;

    #[test]
    fn test_value_len_strings() {
        assert_eq!(value_len(&Value::string("")), Some(0));
        assert_eq!(value_len(&Value::string("hello")), Some(5));
        assert_eq!(value_len(&Value::string("café")), Some(4));
        assert_eq!(value_len(&Value::string("日本語")), Some(3));
        assert_eq!(value_len(&Value::string("a😀b")), Some(3));
        assert_eq!(value_len(&Value::string("a\0b")), Some(3));
    }

    #[test]
    fn test_value_len_lists() {
        assert_eq!(value_len(&Value::List(vec![])), Some(0));
        assert_eq!(
            value_len(&Value::List(vec![
                Value::Int(1),
                Value::string("two"),
                Value::Null
            ])),
            Some(3)
        );
        // Nested lists count only top-level elements.
        assert_eq!(
            value_len(&Value::List(vec![
                Value::List(vec![Value::Int(1), Value::Int(2)]),
                Value::List(vec![]),
            ])),
            Some(2)
        );
    }

    #[test]
    fn test_value_len_dicts() {
        assert_eq!(value_len(&Value::Dict(BTreeMap::new())), Some(0));
        let mut map = BTreeMap::new();
        map.insert("a".to_string(), Value::Int(1));
        map.insert(
            "b".to_string(),
            Value::Dict(BTreeMap::from([("nested".to_string(), Value::Bool(true))])),
        );
        assert_eq!(value_len(&Value::Dict(map)), Some(2));
    }

    #[test]
    fn test_value_len_tensors() {
        assert_eq!(
            value_len(&Value::Tensor(Tensor::F32(Arc::from([] as [f32; 0])))),
            Some(0)
        );
        assert_eq!(
            value_len(&Value::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0, 3.0])))),
            Some(3)
        );
        assert_eq!(
            value_len(&Value::Tensor(Tensor::F64(Arc::from([] as [f64; 0])))),
            Some(0)
        );
        assert_eq!(
            value_len(&Value::Tensor(Tensor::F64(Arc::from([
                1.0f64, 2.0, 3.0, 4.0
            ])))),
            Some(4)
        );
    }

    #[test]
    fn test_value_len_paths() {
        let n1 = NodeId::new(1, 0);
        let n2 = NodeId::new(2, 0);
        let n3 = NodeId::new(3, 0);
        let e1 = EdgeId::new(10, 0);
        let e2 = EdgeId::new(11, 0);
        let l1 = LabelId::new(1, 0);

        let zero_hop = GraphPath::new(n1, vec![]);
        assert_eq!(value_len(&Value::Path(Arc::new(zero_hop))), Some(0));

        let two_hop = GraphPath::new(
            n1,
            vec![
                PathStep {
                    edge_id: e1,
                    label_id: l1,
                    inverse: false,
                    node_id: n2,
                },
                PathStep {
                    edge_id: e2,
                    label_id: l1,
                    inverse: true,
                    node_id: n3,
                },
            ],
        );
        assert_eq!(value_len(&Value::Path(Arc::new(two_hop))), Some(2));
    }

    #[test]
    fn test_value_len_unsupported_returns_none() {
        assert_eq!(value_len(&Value::Null), None);
        assert_eq!(value_len(&Value::Int(42)), None);
        assert_eq!(value_len(&Value::Double(3.5)), None);
        assert_eq!(
            value_len(&Value::Decimal(Decimal::from_int(5).unwrap())),
            None
        );
        assert_eq!(value_len(&Value::Bool(true)), None);
        assert_eq!(
            value_len(&Value::DateTime(
                DateTime::parse_date("2026-01-01").unwrap()
            )),
            None
        );
        assert_eq!(value_len(&Value::Node(NodeId::new(1, 0))), None);
        assert_eq!(value_len(&Value::Edge(EdgeId::new(1, 0))), None);
        assert_eq!(value_len(&Value::Label(LabelId::new(1, 0))), None);
        assert_eq!(value_len(&Value::Key(KeyId::new(1, 0))), None);
    }
}
