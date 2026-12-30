//! Every procedure that MQL can run with `CALL <name>(...) [YIELD ...]`.
//!
//! A procedure declares its name, arguments and columns in `PROCEDURES`. Parsing, matching
//! arguments by position or name, and checking their types work from that declaration, so adding
//! a procedure means adding one entry and the function it runs.

mod args;
mod schema;

use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::{
    BindingIter, Bm25SearchScan, HybridSearchScan, TextSearchScan,
};
use crate::query::expr::BindingExpr;
use crate::query::var::{Var, VarType};

pub use args::{Arg, ArgExpr, ArgValues, CallArgs, DefaultValue, Type};

/// Computes all rows of a procedure. Each row has one value per entry of [`Procedure::columns`],
/// in the same order.
pub type RowsFn = fn(&ExecutionContext, &ArgValues) -> Result<Vec<Vec<Value>>>;

/// Builds a procedure's own iterator from its arguments and `(column name, variable)` pairs.
pub type ScanFn = fn(CallArgs<Box<dyn BindingExpr>>, Vec<(String, Var)>) -> Box<dyn BindingIter>;

#[derive(Debug, Clone, Copy)]
pub enum Run {
    /// For small results: a function that returns every row at once.
    Rows(RowsFn),
    /// For everything else: an iterator.
    Scan(ScanFn),
}

#[derive(Debug)]
pub struct Column {
    pub name: &'static str,
    /// Holds a node or an edge, so a later `MATCH` can start from it.
    is_entity: bool,
    /// Returned when the call has no `YIELD`, or has `YIELD *`.
    is_default: bool,
}

impl Column {
    const fn value(name: &'static str) -> Self {
        Self {
            name,
            is_entity: false,
            is_default: true,
        }
    }

    const fn entity(name: &'static str) -> Self {
        Self {
            name,
            is_entity: true,
            is_default: true,
        }
    }

    /// Makes the column available only when `YIELD` names it.
    const fn on_request(mut self) -> Self {
        self.is_default = false;
        self
    }

    /// Whether the column holds a node or an edge (which one depends on the call).
    pub const fn is_entity(&self) -> bool {
        self.is_entity
    }

    pub fn var_type(&self) -> VarType {
        if self.is_entity {
            VarType::Node
        } else {
            VarType::Variant
        }
    }
}

#[derive(Debug)]
pub struct Procedure {
    /// Upper case. Queries can write it in any case.
    pub name: &'static str,
    pub args: &'static [Arg],
    pub columns: &'static [Column],
    pub run: Run,
}

impl PartialEq for Procedure {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

static PROCEDURES: &[Procedure] = &[
    Procedure {
        name: "NODE_LABELS",
        args: &[],
        columns: &[Column::value("name"), Column::value("count")],
        run: Run::Rows(schema::node_labels),
    },
    Procedure {
        name: "EDGE_LABELS",
        args: &[],
        columns: &[Column::value("name"), Column::value("count")],
        run: Run::Rows(schema::edge_labels),
    },
    Procedure {
        name: "PROPERTY_KEYS",
        args: &[],
        columns: &[Column::value("name"), Column::value("count")],
        run: Run::Rows(schema::property_keys),
    },
    Procedure {
        name: "TEXT_SEARCH",
        args: &[
            Arg::required("index_name", Type::String),
            Arg::required("query", Type::String),
            Arg::default("mode", DefaultValue::String("prefix")),
            // Without it, the mode decides.
            Arg::optional("max_errors", Type::UInt),
            Arg::default("tokens", DefaultValue::String("all")),
        ],
        columns: &[
            Column::entity("object"),
            Column::value("match"),
            Column::value("score").on_request(),
            Column::value("errors").on_request(),
        ],
        run: Run::Scan(|args, yields| Box::new(TextSearchScan::new(args, yields))),
    },
    Procedure {
        name: "BM25_SEARCH",
        args: &[
            Arg::required("index_name", Type::String),
            Arg::required("query", Type::String),
            // Without it, every match is returned.
            Arg::optional("limit", Type::UInt),
            Arg::optional("labels", Type::Strings).alias("label"),
            // Without them, the values the index was created with.
            Arg::optional("k1", Type::Number),
            Arg::optional("b", Type::Number),
        ],
        columns: &[
            Column::entity("object"),
            Column::value("score"),
            Column::value("match").on_request(),
        ],
        run: Run::Scan(|args, yields| Box::new(Bm25SearchScan::new(args, yields))),
    },
    Procedure {
        name: "HYBRID_SEARCH",
        args: &[
            Arg::required("sparse_index", Type::String),
            Arg::required("sparse_query", Type::String),
            Arg::required("dense_property", Type::String),
            Arg::required("dense_query", Type::Tensor),
            Arg::default("limit", DefaultValue::UInt(10)),
            Arg::optional("labels", Type::Strings).alias("label"),
            Arg::default("dense_metric", DefaultValue::String("cosine")),
            Arg::default("fusion", DefaultValue::String("rrf")),
            Arg::default("alpha", DefaultValue::Number(0.5)),
            Arg::default("rrf_k", DefaultValue::Number(60.0)),
            Arg::default("oversample", DefaultValue::UInt(4)),
            // Without them, the values the index was created with.
            Arg::optional("sparse_k1", Type::Number),
            Arg::optional("sparse_b", Type::Number),
        ],
        columns: &[
            Column::entity("object"),
            Column::value("score"),
            Column::value("sparse_score").on_request(),
            Column::value("dense_score").on_request(),
            Column::value("match").on_request(),
        ],
        run: Run::Scan(|args, yields| Box::new(HybridSearchScan::new(args, yields))),
    },
];

/// Finds a procedure by name, ignoring case.
pub fn find(name: &str) -> std::result::Result<&'static Procedure, String> {
    PROCEDURES
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            let names: Vec<&str> = PROCEDURES.iter().map(|p| p.name).collect();
            format!(
                "Unknown procedure: \"{}\". Available procedures: {}",
                name,
                names.join(", ")
            )
        })
}

impl Procedure {
    /// Matches the `(column, variable)` names written after `YIELD` with this procedure's columns.
    /// `None` (no `YIELD`, or `YIELD *`) gives the default columns.
    pub fn resolve_yield(
        &self,
        yields: Option<Vec<(String, String)>>,
    ) -> std::result::Result<Vec<(&'static Column, String)>, String> {
        let Some(yields) = yields else {
            return Ok(self
                .columns
                .iter()
                .filter(|c| c.is_default)
                .map(|c| (c, c.name.to_string()))
                .collect());
        };

        let mut out: Vec<(&'static Column, String)> = Vec::with_capacity(yields.len());
        for (name, var_name) in yields {
            let Some(column) = self
                .columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(&name))
            else {
                let valid: Vec<&str> = self.columns.iter().map(|c| c.name).collect();
                return Err(format!(
                    "{} has an unexpected yield variable: \"{}\". Valid yield variables: {{ {} }}",
                    self.name,
                    name,
                    valid.join(", ")
                ));
            };
            if out.iter().any(|(c, _)| c.name == column.name) {
                return Err(format!(
                    "Duplicate yield variable \"{}\" in CALL {}",
                    name, self.name
                ));
            }
            out.push((column, var_name));
        }
        Ok(out)
    }
}
