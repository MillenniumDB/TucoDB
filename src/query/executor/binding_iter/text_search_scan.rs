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
use crate::query::procedures::CallArgs;
use crate::query::var::Var;
use crate::storage::text_search::{SearchType, TextIndexConfig, TextSearchHit, TokenMatch};

#[derive(Debug, Clone)]
struct ResolvedHit {
    target: IndexTarget,
    property_key: String,
    hit: TextSearchHit,
}

/// Physical Volcano iterator for `CALL TEXT_SEARCH(...) YIELD ...`.
#[derive(Debug)]
pub struct TextSearchScan {
    args: CallArgs<Box<dyn BindingExpr>>,
    /// Pairs of `(canonical_slot_name, target_var)`: `"object"`, `"match"`, `"score"`, `"errors"`.
    yield_vars: Vec<(String, Var)>,
    results: Vec<ResolvedHit>,
    cursor: usize,
}

impl TextSearchScan {
    pub fn new(args: CallArgs<Box<dyn BindingExpr>>, yield_vars: Vec<(String, Var)>) -> Self {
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

    fn parse_tokens(tokens_str: &str) -> Result<TokenMatch> {
        match tokens_str.to_ascii_lowercase().as_str() {
            "all" => Ok(TokenMatch::All),
            "any" => Ok(TokenMatch::Any),
            other => Err(DatabaseError::QueryExecution(format!(
                "Invalid TEXT_SEARCH tokens \"{}\". Expected one of: all, any",
                other
            ))),
        }
    }
}

impl BindingIter for TextSearchScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.results.clear();
        self.cursor = 0;

        let args = self.args.evaluate(ctx)?;
        let index_name = args.string("index_name");
        let query = args.string("query");
        let (search_type, default_errors) = Self::parse_mode(args.string("mode"))?;
        let max_errors = match args.opt_uint("max_errors") {
            Some(n) => u8::try_from(n).map_err(|_| {
                DatabaseError::QueryExecution(format!(
                    "TEXT_SEARCH max_errors must be at most 255, got {n}"
                ))
            })?,
            None => default_errors,
        };
        let token_match = Self::parse_tokens(args.string("tokens"))?;

        if index_name == "*" {
            let all_indexes = ctx.catalog.list_text_indexes();
            let mut merged = Vec::new();
            for (meta, idx) in all_indexes {
                let hits =
                    idx.search_with_token_match(query, search_type, max_errors, token_match)?;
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
            let Some((meta, idx)) = ctx.catalog.get_text_index(index_name) else {
                return Err(DatabaseError::QueryExecution(format!(
                    "Text index \"{}\" does not exist",
                    index_name
                )));
            };
            let hits = idx.search_with_token_match(query, search_type, max_errors, token_match)?;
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
                        IndexTarget::NodeProperty => {
                            Value::Node(NodeId::new(item.hit.entity_id, gid))
                        }
                        IndexTarget::EdgeProperty => {
                            Value::Edge(EdgeId::new(item.hit.entity_id, gid))
                        }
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
