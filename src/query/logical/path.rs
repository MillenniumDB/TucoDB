use std::fmt;

use crate::catalog::ids::NodeId;
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;

/// Path restrictor (uniqueness constraint on nodes/edges along a path).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PathRestrictor {
    /// Unrestricted walk (repeated nodes and edges allowed).
    #[default]
    Walks,
    /// Trail: no repeated edge IDs along the path.
    Trails,
    /// Simple path: no repeated nodes, except `start == end` is permitted.
    Simple,
    /// Acyclic path: strictly no repeated nodes anywhere, including `start == end`.
    Acyclic,
}

impl fmt::Display for PathRestrictor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Walks => write!(f, "WALKS"),
            Self::Trails => write!(f, "TRAILS"),
            Self::Simple => write!(f, "SIMPLE"),
            Self::Acyclic => write!(f, "ACYCLIC"),
        }
    }
}

/// Path selector (cardinality / length selection per `(from, to)` endpoint pair).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PathSelector {
    /// One arbitrary (shortest under BFS) matching path per reachable target.
    #[default]
    Any,
    /// One shortest matching path per reachable target.
    AnyShortest,
    /// All matching paths (disallowed with [`PathRestrictor::Walks`]).
    All,
    /// All shortest matching paths per reachable target.
    AllShortest,
    /// Up to `k` shortest matching paths per reachable target (`SHORTEST k`).
    ShortestK(u64),
    /// All matching paths in the `k` shortest distinct length groups per target (`SHORTEST k GROUPS`).
    ShortestKGroups(u64),
}

impl fmt::Display for PathSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => write!(f, "ANY"),
            Self::AnyShortest => write!(f, "ANY SHORTEST"),
            Self::All => write!(f, "ALL"),
            Self::AllShortest => write!(f, "ALL SHORTEST"),
            Self::ShortestK(k) => write!(f, "SHORTEST {}", k),
            Self::ShortestKGroups(k) => write!(f, "SHORTEST {} GROUPS", k),
        }
    }
}

/// Full GQL / MQL traversal semantics for a Regular Path Query: `(selector, restrictor)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PathMode {
    pub selector: PathSelector,
    pub restrictor: PathRestrictor,
}

impl PathMode {
    pub const ANY: Self = Self::new(PathSelector::Any, PathRestrictor::Walks);
    pub const ANY_SHORTEST: Self = Self::new(PathSelector::AnyShortest, PathRestrictor::Walks);
    pub const ALL_SHORTEST: Self = Self::new(PathSelector::AllShortest, PathRestrictor::Walks);

    pub const fn new(selector: PathSelector, restrictor: PathRestrictor) -> Self {
        Self {
            selector,
            restrictor,
        }
    }

    /// Simplifies `SHORTEST 1` -> `ANY SHORTEST` and `SHORTEST 1 GROUPS` -> `ALL SHORTEST`.
    pub const fn canonicalize(self) -> Self {
        let selector = match self.selector {
            PathSelector::ShortestK(1) => PathSelector::AnyShortest,
            PathSelector::ShortestKGroups(1) => PathSelector::AllShortest,
            other => other,
        };
        Self {
            selector,
            restrictor: self.restrictor,
        }
    }
}

impl fmt::Display for PathMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.selector, self.restrictor)
    }
}

/// Regular Path Expression AST inside `=[ ... ]=>` / `<=[ ... ]=`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PathExpr {
    /// Single edge label (`:Label` or inverse `^:Label`).
    Label { label: String, inverse: bool },
    /// Wildcard matching any edge label (`:_` or inverse `^:_`).
    Wildcard { inverse: bool },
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

impl PathExpr {
    /// Returns `true` if this path expression contains any wildcard (`:_` / `^:_`).
    pub fn contains_wildcard(&self) -> bool {
        match self {
            Self::Wildcard { .. } => true,
            Self::Label { .. } => false,
            Self::Seq(parts) | Self::Alt(parts) => parts.iter().any(Self::contains_wildcard),
            Self::Repeat { inner, .. } => inner.contains_wildcard(),
        }
    }

    /// Returns the structurally inverted path expression `R^-1` matching the exact reverse paths.
    pub fn invert(&self) -> Self {
        match self {
            Self::Label { label, inverse } => Self::Label {
                label: label.clone(),
                inverse: !inverse,
            },
            Self::Wildcard { inverse } => Self::Wildcard { inverse: !inverse },
            Self::Seq(parts) => Self::Seq(parts.iter().rev().map(Self::invert).collect()),
            Self::Alt(branches) => Self::Alt(branches.iter().map(Self::invert).collect()),
            Self::Repeat { inner, min, max } => Self::Repeat {
                inner: Box::new(inner.invert()),
                min: *min,
                max: *max,
            },
        }
    }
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
            Self::Wildcard { inverse } => {
                if *inverse {
                    write!(f, "^:_")
                } else {
                    write!(f, ":_")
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
