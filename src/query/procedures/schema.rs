//! Procedures that describe what a graph contains. They read the counts the catalog keeps in
//! memory, so they don't scan the graph.

use std::collections::HashMap;

use crate::catalog::{StatInfo, Value};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::procedures::ArgValues;

/// `(name, count)` rows in no particular order. Names with a count of zero are left out: node and
/// edge labels share one map, and the catalog keeps names that nothing uses anymore.
fn rows(names: &HashMap<String, StatInfo>, count: fn(&StatInfo) -> u64) -> Vec<Vec<Value>> {
    names
        .iter()
        .map(|(name, info)| (name, count(info)))
        .filter(|(_, count)| *count > 0)
        .map(|(name, count)| {
            vec![
                Value::string(name.as_str()),
                Value::Int(count.min(i64::MAX as u64) as i64),
            ]
        })
        .collect()
}

/// `NODE_LABELS()`: each node label and how many nodes have it.
pub fn node_labels(ctx: &ExecutionContext, _args: &ArgValues) -> Result<Vec<Vec<Value>>> {
    let stats = ctx.catalog.stats.read().unwrap();
    Ok(rows(&stats.labels, |i| i.node_count))
}

/// `EDGE_LABELS()`: each edge label and how many edges have it.
pub fn edge_labels(ctx: &ExecutionContext, _args: &ArgValues) -> Result<Vec<Vec<Value>>> {
    let stats = ctx.catalog.stats.read().unwrap();
    Ok(rows(&stats.labels, |i| i.edge_count))
}

/// `PROPERTY_KEYS()`: each property key and how many nodes and edges have it.
pub fn property_keys(ctx: &ExecutionContext, _args: &ArgValues) -> Result<Vec<Vec<Value>>> {
    let stats = ctx.catalog.stats.read().unwrap();
    Ok(rows(&stats.keys, |i| i.node_count + i.edge_count))
}
