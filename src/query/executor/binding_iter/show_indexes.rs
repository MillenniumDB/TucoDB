use std::collections::BTreeMap;
use std::sync::Arc;

use crate::catalog::{IndexKind, IndexTarget, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;
use crate::storage::sparse_search::Bm25Config;
use crate::storage::text_search::TextIndexConfig;

fn index_kind_str(kind: IndexKind) -> &'static str {
    match kind {
        IndexKind::TextTrie => "TEXT",
        IndexKind::Bm25 => "BM25",
        IndexKind::VectorHnsw => "VECTOR_HNSW",
        IndexKind::VectorIvf => "VECTOR_IVF",
        IndexKind::PropertyBTree => "PROPERTY_BTREE",
    }
}

fn index_target_str(target: IndexTarget) -> &'static str {
    match target {
        IndexTarget::NodeProperty => "node",
        IndexTarget::EdgeProperty => "edge",
        IndexTarget::NodeLabel => "node_label",
        IndexTarget::EdgeLabel => "edge_label",
        IndexTarget::Graph => "graph",
    }
}

fn u64_to_value_int(n: u64) -> Value {
    Value::Int(n.min(i64::MAX as u64) as i64)
}

/// Physical Volcano iterator for `SHOW INDEX` (alias `SHOW INDEXES`).
///
/// Emits one row per registered secondary index in catalog ID (creation) order:
/// `[?name, ?type, ?target, ?property, ?options, ?stats]`.
#[derive(Debug)]
pub struct ShowIndexesIter {
    out_vars: Vec<Var>,
    rows: Vec<[Value; 6]>,
    cursor: usize,
}

impl ShowIndexesIter {
    pub fn new(out_vars: Vec<Var>) -> Self {
        Self {
            out_vars,
            rows: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for ShowIndexesIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.rows.clear();
        self.cursor = 0;

        for meta in ctx.catalog.list_secondary_indexes() {
            let mut options = BTreeMap::new();
            let mut stats = BTreeMap::new();

            match meta.kind {
                IndexKind::TextTrie => {
                    if let Ok(cfg) = TextIndexConfig::decode(&meta.config) {
                        options.insert(
                            "normalization".to_string(),
                            Value::String(Arc::from(cfg.normalize.as_str())),
                        );
                        options.insert(
                            "tokenization".to_string(),
                            Value::String(Arc::from(cfg.tokenize.as_str())),
                        );
                    }
                    if let Some((_, idx)) = ctx.catalog.get_text_index(&meta.name) {
                        let (indexed_elements, indexed_tokens) = idx.trie.stats()?;
                        stats.insert(
                            "indexed_elements".to_string(),
                            u64_to_value_int(indexed_elements),
                        );
                        stats.insert(
                            "indexed_tokens".to_string(),
                            u64_to_value_int(indexed_tokens),
                        );
                    }
                }
                IndexKind::Bm25 => {
                    if let Ok(cfg) = Bm25Config::decode(&meta.config) {
                        options.insert(
                            "normalization".to_string(),
                            Value::String(Arc::from(cfg.normalize.as_str())),
                        );
                        options.insert(
                            "tokenization".to_string(),
                            Value::String(Arc::from(cfg.tokenize.as_str())),
                        );
                        options.insert(
                            "stopwords".to_string(),
                            Value::String(Arc::from(cfg.stopwords.as_str())),
                        );
                        options.insert("k1".to_string(), Value::Double(cfg.k1));
                        options.insert("b".to_string(), Value::Double(cfg.b));
                        options.insert(
                            "backend".to_string(),
                            Value::String(Arc::from(cfg.backend.as_str())),
                        );
                        options.insert(
                            "stemmer".to_string(),
                            Value::String(Arc::from(cfg.stemmer.as_str())),
                        );
                    }
                    if let Some((_, idx)) = ctx.catalog.get_bm25_index(&meta.name) {
                        let (indexed_elements, total_tokens) = idx.corpus_stats()?;
                        stats.insert(
                            "indexed_elements".to_string(),
                            u64_to_value_int(indexed_elements),
                        );
                        stats.insert("total_tokens".to_string(), u64_to_value_int(total_tokens));
                    }
                }
                IndexKind::VectorHnsw | IndexKind::VectorIvf | IndexKind::PropertyBTree => {}
            }

            self.rows.push([
                Value::String(Arc::from(meta.name)),
                Value::String(Arc::from(index_kind_str(meta.kind))),
                Value::String(Arc::from(index_target_str(meta.target))),
                Value::String(Arc::from(meta.key_or_label)),
                Value::Dict(options),
                Value::Dict(stats),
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
        PlanNode::new("ShowIndexes")
    }
}
