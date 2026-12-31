use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::catalog::GraphSlot;
use crate::catalog::stats::IndexTarget;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::expr::BindingExpr;
use crate::storage::sparse_search::{Bm25Index, PreparedQuery};

/// Index operand of `BM25_SCORE`: resolved at plan time for a literal index name
/// (unknown names are a plan-time error), or evaluated per row otherwise.
#[derive(Debug)]
pub enum Bm25IndexArg {
    Fixed {
        name: String,
        target: IndexTarget,
        property_key: String,
        index: Arc<Bm25Index>,
    },
    Dynamic(Box<dyn BindingExpr>),
}

impl fmt::Display for Bm25IndexArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fixed { name, .. } => write!(f, "\"{}\"", name),
            Self::Dynamic(expr) => write!(f, "{}", expr),
        }
    }
}

/// One prepared query memoized per execution: re-preparation happens only when the
/// index, query text or scoring parameters change between rows.
#[derive(Debug)]
struct CachedPrepared {
    index_name: String,
    query: Value,
    k1: Option<f64>,
    b: Option<f64>,
    prepared: PreparedQuery,
}

/// Evaluates `BM25_SCORE(object, index_name, query [, k1 [, b]])`: the exact BM25 score
/// of the object's indexed text under the named index, bit-identical to the score
/// `CALL BM25_SEARCH` gives the same entity.
///
/// Semantics:
/// - `NULL` when the object is null, of the wrong node/edge kind for the index, or has no
///   value the index holds postings for;
/// - `0.0` when the object is indexed but matches no query term;
/// - errors for an unknown index, a non-string query, or invalid `k1`/`b`.
///
/// The zero-score case reads the property value and re-analyzes it to tell "indexed, no
/// match" from "not in the index" (documents with no kept tokens are never indexed).
/// Matched rows pay only the posting probes.
#[derive(Debug)]
pub struct Bm25ScoreExpr {
    object: Box<dyn BindingExpr>,
    index: Bm25IndexArg,
    query: Box<dyn BindingExpr>,
    k1: Option<Box<dyn BindingExpr>>,
    b: Option<Box<dyn BindingExpr>>,
    graph_slot: Option<GraphSlot>,
    cache: Mutex<Option<CachedPrepared>>,
}

impl Bm25ScoreExpr {
    pub fn new(
        object: Box<dyn BindingExpr>,
        index: Bm25IndexArg,
        query: Box<dyn BindingExpr>,
        k1: Option<Box<dyn BindingExpr>>,
        b: Option<Box<dyn BindingExpr>>,
    ) -> Self {
        Self {
            object,
            index,
            query,
            k1,
            b,
            graph_slot: None,
            cache: Mutex::new(None),
        }
    }

    pub fn with_graph_slot(mut self, slot: GraphSlot) -> Self {
        self.graph_slot = Some(slot);
        self
    }
}

impl fmt::Display for Bm25ScoreExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BM25_SCORE({}, {}, {}",
            self.object, self.index, self.query
        )?;
        if let Some(k) = &self.k1 {
            write!(f, ", {}", k)?;
        }
        if let Some(b) = &self.b {
            write!(f, ", {}", b)?;
        }
        write!(f, ")")
    }
}

/// Mirrors the procedure-argument rule: `k1`/`b` must be Int or Double when present.
fn eval_param(
    ctx: &ExecutionContext,
    expr: Option<&dyn BindingExpr>,
    name: &str,
) -> Result<Option<f64>> {
    let Some(expr) = expr else {
        return Ok(None);
    };
    let val = expr.eval(ctx)?;
    match &*val {
        Value::Int(n) => Ok(Some(*n as f64)),
        Value::Double(d) => Ok(Some(*d)),
        _ => Err(DatabaseError::QueryExecution(format!(
            "BM25_SCORE() {} must be a number",
            name
        ))),
    }
}

impl BindingExpr for Bm25ScoreExpr {
    fn eval<'a>(&'a self, ctx: &'a ExecutionContext) -> Result<Cow<'a, Value>> {
        let catalog = match self.graph_slot {
            Some(slot) => ctx.catalog_for(slot).ok_or_else(|| {
                DatabaseError::QueryExecution(format!(
                    "Graph slot {} is not attached to ExecutionContext",
                    slot.0
                ))
            })?,
            None => &ctx.catalog,
        };

        // Resolve the index and validate query/k1/b upfront so invalid arguments always
        // error consistently, even when `object` is NULL or of the wrong entity kind.
        let (index_name, index_target, property_key, idx) = match &self.index {
            Bm25IndexArg::Fixed {
                name,
                target,
                property_key,
                index,
            } => (
                Cow::Borrowed(name.as_str()),
                *target,
                Cow::Borrowed(property_key.as_str()),
                index.clone(),
            ),
            Bm25IndexArg::Dynamic(expr) => {
                let val = expr.eval(ctx)?;
                let Value::String(name) = &*val else {
                    return Err(DatabaseError::QueryExecution(
                        "BM25_SCORE() index name must be a string".into(),
                    ));
                };
                let Some((meta, idx)) = catalog.get_bm25_index(name) else {
                    return Err(DatabaseError::QueryExecution(format!(
                        "BM25 index \"{}\" does not exist",
                        name
                    )));
                };
                (
                    Cow::Owned(name.to_string()),
                    meta.target,
                    Cow::Owned(meta.key_or_label.clone()),
                    idx,
                )
            }
        };

        let query_val = self.query.eval(ctx)?;
        let Value::String(query_text) = &*query_val else {
            return Err(DatabaseError::QueryExecution(
                "BM25_SCORE() query must be a string".into(),
            ));
        };
        let k1 = eval_param(ctx, self.k1.as_deref(), "k1")?;
        let b = eval_param(ctx, self.b.as_deref(), "b")?;

        let mut cache = self.cache.lock().unwrap();
        let stale = match cache.as_ref() {
            Some(c) => {
                c.index_name.as_str() != index_name.as_ref()
                    || c.query != *query_val
                    || c.k1 != k1
                    || c.b != b
            }
            None => true,
        };
        if stale {
            let prepared = idx.prepare_query(query_text, k1, b)?;
            *cache = Some(CachedPrepared {
                index_name: index_name.into_owned(),
                query: query_val.as_ref().clone(),
                k1,
                b,
                prepared,
            });
        }

        let object = self.object.eval(ctx)?;
        let (target, entity_id) = match &*object {
            Value::Node(nid) => (IndexTarget::NodeProperty, nid.id),
            Value::NodeName(name) => match catalog.get_node_by_name(name)? {
                Some(nid) => (IndexTarget::NodeProperty, nid.id),
                None => return Ok(Cow::Owned(Value::Null)),
            },
            Value::Edge(eid) => (IndexTarget::EdgeProperty, eid.id),
            Value::ScopedEdge(eslot, eid) if self.graph_slot.is_none_or(|s| s == *eslot) => {
                (IndexTarget::EdgeProperty, eid.id)
            }
            _ => return Ok(Cow::Owned(Value::Null)),
        };
        if index_target != target {
            return Ok(Cow::Owned(Value::Null));
        }

        let prepared = &cache.as_ref().unwrap().prepared;
        let score = idx.score_entity_prepared(prepared, entity_id)?;
        drop(cache);
        if score > 0.0 {
            return Ok(Cow::Owned(Value::Double(score)));
        }

        // Score 0: "indexed but no match" is 0.0; "not in the index" is NULL. An entity is
        // in the index exactly when its stored value analyzes to at least one kept token.
        let value = catalog.get_entity_property(index_target, entity_id, property_key.as_ref())?;
        match value {
            Some(v) if idx.has_indexable_content(&v) => Ok(Cow::Owned(Value::Double(0.0))),
            _ => Ok(Cow::Owned(Value::Null)),
        }
    }
}
