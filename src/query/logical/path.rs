use std::fmt;

use crate::catalog::ids::NodeId;
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;

/// Traversal semantics for a variable-length Regular Path Query (RPQ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PathMode {
    /// Reachability: one result per reachable target node.
    Any,
    /// Single shortest path per reachable target node (uses Bidirectional BFS when both endpoints are bound).
    AnyShortest,
    /// All shortest paths per reachable target node.
    AllShortest,
}

impl fmt::Display for PathMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => write!(f, "ANY"),
            Self::AnyShortest => write!(f, "ANY SHORTEST"),
            Self::AllShortest => write!(f, "ALL SHORTEST"),
        }
    }
}

/// Regular Path Expression AST inside `=[ ... ]=>` / `<=[ ... ]=`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathExpr {
    /// Single edge label (`:Label` or inverse `^:Label`).
    Label { label: String, inverse: bool },
    /// Sequence (`A / B`).
    Seq(Vec<PathExpr>),
    /// Alternation (`A | B`).
    Alt(Vec<PathExpr>),
    /// Bounded or unbounded repetition (`*`, `+`, `?`, `{m,n}`).
    Repeat {
        inner: Box<PathExpr>,
        min: u32,
        max: Option<u32>,
    },
}

impl fmt::Display for PathExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Label { label, inverse } => {
                if *inverse {
                    write!(f, "^:{}", label)
                } else {
                    write!(f, ":{}", label)
                }
            }
            Self::Seq(parts) => {
                for (i, p) in parts.iter().enumerate() {
                    if i > 0 {
                        write!(f, " / ")?;
                    }
                    write!(f, "{}", p)?;
                }
                Ok(())
            }
            Self::Alt(parts) => {
                write!(f, "(")?;
                for (i, p) in parts.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ")")
            }
            Self::Repeat { inner, min, max } => match (*min, *max) {
                (0, None) => write!(f, "({})*", inner),
                (1, None) => write!(f, "({})+", inner),
                (0, Some(1)) => write!(f, "({})?", inner),
                (m, Some(n)) if m == n => write!(f, "({}){{{}}}", inner, m),
                (m, Some(n)) => write!(f, "({}){{{},{}}}", inner, m, n),
                (m, None) => write!(f, "({}){{{},}}", inner, m),
            },
        }
    }
}

/// A variable-length path pattern inside an `OpBasicGraphPattern`:
/// `(?from)=[MODE ?path RPQ]=>(?to)` or `(?to)<=[MODE ?path RPQ]=(?from)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PathPattern {
    pub from: VarOr<NodeId>,
    pub to: VarOr<NodeId>,
    pub path_var: Option<Var>,
    pub mode: PathMode,
    pub expr: PathExpr,
}

impl PathPattern {
    pub fn new(
        from: impl Into<VarOr<NodeId>>,
        to: impl Into<VarOr<NodeId>>,
        path_var: Option<Var>,
        mode: PathMode,
        expr: PathExpr,
    ) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            path_var,
            mode,
            expr,
        }
    }
}

impl fmt::Display for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({})=[{}", self.from, self.mode)?;
        if let Some(pv) = &self.path_var {
            write!(f, " {}", pv)?;
        }
        write!(f, " {}]=>({})", self.expr, self.to)
    }
}
