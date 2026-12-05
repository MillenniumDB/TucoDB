use std::cmp::Reverse;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, NodeId};
use crate::catalog::stats::IndexTarget;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::var::Var;
use crate::storage::text_search::{SearchType, TextIndexConfig, TextSearchHit};

#[derive(Debug, Clone)]
struct ResolvedHit {
    target: IndexTarget,
    property_key: String,
    hit: TextSearchHit,
}

/// Physical Volcano iterator for `CALL TEXT_SEARCH(...) YIELD ...`.
#[derive(Debug)]
pub struct TextSearchScan {
    args: Vec<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"match"`, `"score"`, `"errors"`.
    yield_vars: Vec<(String, Var)>,
    results: Vec<ResolvedHit>,
    cursor: usize,
}

impl TextSearchScan {
    pub fn new(args: Vec<Box<dyn BindingExpr>>, yield_vars: Vec<(String, Var)>) -> Self {
        Self {
            args,
            yield_vars,
            results: Vec::new(),
            cursor: 0,
        }
    }

    fn parse_mode(mode_str: &str) -> Result<(SearchType, u8)> {
        match mode_str.to_ascii_lowercase().as_str() {
            "match" | "exact" => Ok((SearchType::Match, 0)),
            "prefix" => Ok((SearchType::Prefix, 0)),
            "match_errors" | "exact_errors" | "fuzzy" => Ok((SearchType::Match, 1)),
            "prefix_errors" | "fuzzy_prefix" => Ok((SearchType::Prefix, 1)),
            other => Err(DatabaseError::QueryExecution(format!(
                "Invalid TEXT_SEARCH mode \"{}\". Expected one of: match, exact, prefix, match_errors, prefix_errors",
                other
            ))),
        }
    }
}

impl BindingIter for TextSearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.results.clear();
        self.cursor = 0;

        if self.args.len() < 2 || self.args.len() > 4 {
            return Err(DatabaseError::QueryExecution(format!(
                "TEXT_SEARCH expects between 2 and 4 arguments, got {}",
                self.args.len()
            )));
        }

        let index_name = match self.args[0].eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "TEXT_SEARCH index_name must be a string, got {:?}",
                    other
                )));
            }
        };

        let query = match self.args[1].eval(ctx)?.as_ref() {
            Value::String(s) => s.to_string(),
            Value::Null => return Ok(()),
            other => {
                return Err(DatabaseError::QueryExecution(format!(
                    "TEXT_SEARCH query must be a string, got {:?}",
                    other
                )));
            }
        };

        let (search_type, default_errors) = if self.args.len() >= 3 {
            match self.args[2].eval(ctx)?.as_ref() {
                Value::String(s) => Self::parse_mode(s)?,
                Value::Null => return Ok(()),
                other => {
                    return Err(DatabaseError::QueryExecution(format!(
                        "TEXT_SEARCH mode must be a string, got {:?}",
                        other
                    )));
                }
            }
        } else {
            (SearchType::Prefix, 0)
        };

        let max_errors = if self.args.len() >= 4 {
            match self.args[3].eval(ctx)?.as_ref() {
                Value::Int(n) if (0..=255).contains(n) => *n as u8,
                Value::Null => default_errors,
                other => {
                    return Err(DatabaseError::QueryExecution(format!(
                        "TEXT_SEARCH max_errors must be an integer in 0..=255, got {:?}",
                        other
                    )));
                }
            }
        } else {
            default_errors
        };

        if index_name == "*" {
            let all_indexes = ctx.catalog.list_text_indexes();
            let mut merged = Vec::new();
            for (meta, idx) in all_indexes {
                let hits = idx.search(&query, search_type, max_errors)?;
                for hit in hits {
                    merged.push(ResolvedHit {
                        target: meta.target,
                        property_key: meta.key_or_label.clone(),
                        hit,
                    });
                }
            }
            merged.sort_by_key(|r| {
                (
                    Reverse(r.hit.matched_tokens),
                    r.hit.errors,
                    r.hit.score,
                    r.hit.entity_id,
                )
            });
            self.results = merged;
        } else {
            let Some((meta, idx)) = ctx.catalog.get_text_index(&index_name) else {
                return Err(DatabaseError::QueryExecution(format!(
                    "Text index \"{}\" does not exist",
                    index_name
                )));
            };
            let hits = idx.search(&query, search_type, max_errors)?;
            self.results = hits
                .into_iter()
                .map(|hit| ResolvedHit {
                    target: meta.target,
                    property_key: meta.key_or_label.clone(),
                    hit,
                })
                .collect();
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        ctx.check_interrupted()?;
        if self.cursor >= self.results.len() {
            return Ok(false);
        }

        let item = &self.results[self.cursor];
        self.cursor += 1;

        let gid = ctx.graph_id;
        for (slot, var) in &self.yield_vars {
            match slot.as_str() {
                "object" => {
                    let val = match item.target {
                        IndexTarget::NodeProperty => Value::Node(NodeId::new(item.hit.entity_id, gid)),
                        IndexTarget::EdgeProperty => Value::Edge(EdgeId::new(item.hit.entity_id, gid)),
                        _ => Value::Null,
                    };
                    ctx.binding.set(var, val);
                }
                "match" => {
                    let prop_val = ctx
                        .catalog
                        .get_entity_property(item.target, item.hit.entity_id, &item.property_key)?
                        .unwrap_or(Value::Null);
                    ctx.binding.set(var, prop_val);
                }
                "score" => {
                    ctx.binding.set(var, Value::Int(item.hit.score as i64));
                }
                "errors" => {
                    ctx.binding.set(var, Value::Int(item.hit.errors as i64));
                }
                _ => {
                    ctx.binding.set(var, Value::Null);
                }
            }
        }

        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for (_, var) in &self.yield_vars {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let yields: Vec<String> = self
            .yield_vars
            .iter()
            .map(|(slot, v)| format!("{} AS {}", slot, v))
            .collect();
        PlanNode::new("TextSearchScan").with_details(format!("yield=[{}]", yields.join(", ")))
    }
}

/// Physical Volcano iterator for `SHOW TEXT INDEX`.
#[derive(Debug)]
pub struct ShowTextIndexesIter {
    out_vars: Vec<Var>,
    rows: Vec<[Value; 5]>,
    cursor: usize,
}

impl ShowTextIndexesIter {
    pub fn new(out_vars: Vec<Var>) -> Self {
        Self {
            out_vars,
            rows: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for ShowTextIndexesIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.rows.clear();
        self.cursor = 0;

        for (meta, _) in ctx.catalog.list_text_indexes() {
            let cfg = TextIndexConfig::decode(&meta.config).unwrap_or_default();
            let target_str = match meta.target {
                IndexTarget::NodeProperty => "node",
                IndexTarget::EdgeProperty => "edge",
                _ => "other",
            };
            self.rows.push([
                Value::String(Arc::from(meta.name)),
                Value::String(Arc::from(target_str)),
                Value::String(Arc::from(meta.key_or_label)),
                Value::String(Arc::from(cfg.normalize.as_str())),
                Value::String(Arc::from(cfg.tokenize.as_str())),
            ]);
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor >= self.rows.len() {
            return Ok(false);
        }
        let row = &self.rows[self.cursor];
        self.cursor += 1;
        for (var, val) in self.out_vars.iter().zip(row.iter()) {
            ctx.binding.set(var, val.clone());
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for var in &self.out_vars {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("ShowTextIndexes")
    }
}
