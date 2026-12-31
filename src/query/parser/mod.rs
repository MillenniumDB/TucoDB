pub mod expr_parser;
pub mod lexer;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, NodeId};
use crate::catalog::{
    DateTime, Decimal, GraphCatalog, IndexTarget, NodeName, Value, string_tensor_syntax_error,
};
use crate::query::logical::expr::{DerivedExpr, LogicalExpr};
use crate::query::logical::graph::{GraphRef, validate_multi_graph_op};
use crate::query::logical::op::{
    AggregateSpec, DescribeFlag, DescribeFlagKind, DescribeTarget, Op,
};
use crate::query::logical::path::{PathExpr, PathMode, PathPattern, PathRestrictor, PathSelector};
use crate::query::logical::pattern::{OpBasicGraphPattern, VarOr};
use crate::query::logical::update::{DeleteTarget, InsertNodeTarget, UpdateAction};
use crate::query::params::Params;
use crate::query::parser::expr_parser::ExprParser;
use crate::query::parser::lexer::{Lexer, Token, TokenKind, int_min_magnitude_out_of_range};
use crate::query::procedures::{self, ArgExpr, CallArgs, Procedure};
use crate::query::var::{Var, VarManager, VarType};
use crate::storage::sparse_search::{
    Bm25Backend, DEFAULT_BM25_B, DEFAULT_BM25_K1, StemmerType, StopwordList,
};
use crate::storage::text_search::{NormalizeType, TokenizeType};

/// Maximum allowed recursion depth across nested MQL expressions, `OPTIONAL`/`EXISTS` blocks,
/// and parenthesized regular path queries. Prevents stack overflow on deeply nested inputs.
pub const MAX_PARSE_DEPTH: usize = 128;

/// Top-level convenience function to parse an MQL query string into a Logical Plan `Op`.
pub fn parse_query(input: &str, var_mgr: &mut VarManager) -> Result<Op, String> {
    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize()?;
    let mut parser = QueryParser::new(tokens, var_mgr);
    parser.parse()
}

/// Parses an MQL query string with access to a `GraphCatalog` for resolving fixed node names.
pub fn parse_query_with_catalog(
    input: &str,
    var_mgr: &mut VarManager,
    catalog: Arc<GraphCatalog>,
) -> Result<Op, String> {
    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize()?;
    let mut parser = QueryParser::with_catalog(tokens, var_mgr, catalog);
    parser.parse()
}

/// Parses an MQL query string with access to a `GraphCatalog` and bound query `Params`
/// (used to resolve `$param` in inline property patterns and `LIMIT`/`OFFSET` clauses).
pub fn parse_query_with_params(
    input: &str,
    var_mgr: &mut VarManager,
    catalog: Arc<GraphCatalog>,
    params: &Params,
) -> Result<Op, String> {
    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize()?;
    let mut parser = QueryParser::with_catalog_and_params(tokens, var_mgr, catalog, params);
    parser.parse()
}

/// Parses a single- or multi-graph MQL query with access to all locked graph catalogs by
/// canonical name (plus optional default catalog and aliases), switching the active catalog
/// whenever entering `USE <g>` or `GRAPH <g> { ... }`.
pub fn parse_query_with_graphs(
    input: &str,
    var_mgr: &mut VarManager,
    default_catalog: Option<Arc<GraphCatalog>>,
    catalogs: &HashMap<String, Arc<GraphCatalog>>,
    params: &Params,
) -> Result<Op, String> {
    let mut lexer = Lexer::new(input);
    let tokens = lexer.tokenize()?;
    let mut parser = QueryParser {
        tokens,
        pos: 0,
        var_mgr,
        catalog: default_catalog,
        catalogs: Some(catalogs),
        graph_aliases: HashMap::new(),
        params: Some(params),
        depth: 0,
    };
    parser.parse()
}

pub struct QueryParser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    var_mgr: &'a mut VarManager,
    catalog: Option<Arc<GraphCatalog>>,
    catalogs: Option<&'a HashMap<String, Arc<GraphCatalog>>>,
    graph_aliases: HashMap<String, String>,
    params: Option<&'a Params>,
    depth: usize,
}

impl<'a> QueryParser<'a> {
    pub fn new(tokens: Vec<Token>, var_mgr: &'a mut VarManager) -> Self {
        Self {
            tokens,
            pos: 0,
            var_mgr,
            catalog: None,
            catalogs: None,
            graph_aliases: HashMap::new(),
            params: None,
            depth: 0,
        }
    }

    pub fn with_catalog(
        tokens: Vec<Token>,
        var_mgr: &'a mut VarManager,
        catalog: Arc<GraphCatalog>,
    ) -> Self {
        Self {
            tokens,
            pos: 0,
            var_mgr,
            catalog: Some(catalog),
            catalogs: None,
            graph_aliases: HashMap::new(),
            params: None,
            depth: 0,
        }
    }

    pub fn with_catalog_and_params(
        tokens: Vec<Token>,
        var_mgr: &'a mut VarManager,
        catalog: Arc<GraphCatalog>,
        params: &'a Params,
    ) -> Self {
        Self {
            tokens,
            pos: 0,
            var_mgr,
            catalog: Some(catalog),
            catalogs: None,
            graph_aliases: HashMap::new(),
            params: Some(params),
            depth: 0,
        }
    }

    fn peek(&self) -> &Token {
        self.tokens.get(self.pos).unwrap_or_else(|| {
            self.tokens
                .last()
                .expect("tokens must have at least EOF token")
        })
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn peek_next_kind(&self) -> Option<&TokenKind> {
        self.tokens.get(self.pos + 1).map(|t| &t.kind)
    }

    fn advance(&mut self) -> Token {
        let idx = self.pos;
        let tok = self.tokens.get(idx).cloned().unwrap_or_else(|| {
            self.tokens
                .last()
                .cloned()
                .expect("tokens must have at least EOF token")
        });
        if tok.kind != TokenKind::Eof {
            self.pos += 1;
        }
        tok
    }

    fn expect(&mut self, expected: &TokenKind) -> Result<Token, String> {
        let tok = self.peek().clone();
        if std::mem::discriminant(&tok.kind) == std::mem::discriminant(expected) {
            self.advance();
            Ok(tok)
        } else {
            Err(format!(
                "Expected token '{:?}' but found '{:?}' at line {}, col {}",
                expected, tok.kind, tok.span.line, tok.span.col
            ))
        }
    }

    fn is_edge_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::ArrowRight
                | TokenKind::ArrowLeft
                | TokenKind::DashBracket
                | TokenKind::LeftArrowBracket
        ) || (*self.peek_kind() == TokenKind::Minus
            && (self.peek_next_kind() == Some(&TokenKind::LBracket)
                || self.peek_next_kind() == Some(&TokenKind::Gt)))
    }

    fn is_path_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::EqBracket | TokenKind::LeftArrowEqBracket
        )
    }

    /// Parses an entire MQL query string into an `Op` AST.
    pub fn parse(&mut self) -> Result<Op, String> {
        if *self.peek_kind() == TokenKind::Explain {
            self.advance();
            let analyze = if *self.peek_kind() == TokenKind::Analyze {
                self.advance();
                true
            } else {
                false
            };

            if matches!(self.peek_kind(), TokenKind::Eof | TokenKind::Semicolon) {
                return Err("Expected a query after EXPLAIN".to_string());
            }
            if *self.peek_kind() == TokenKind::Explain {
                return Err("Nested EXPLAIN is not supported".to_string());
            }

            let mut inner = self.parse_union_or_query()?;
            self.check_node_edge_conflict()?;
            inner.refresh_vars(self.var_mgr);
            validate_path_vars(&inner)?;
            validate_multi_graph_op(&inner, self.params)?;
            return Ok(Op::explain(inner, analyze));
        }

        let mut op = self.parse_union_or_query()?;
        self.check_node_edge_conflict()?;
        op.refresh_vars(self.var_mgr);
        validate_path_vars(&op)?;
        validate_multi_graph_op(&op, self.params)?;
        Ok(op)
    }

    /// Rejects a variable used both as a node and as an edge (`(?e)` and `-[?e]->`): it can never
    /// match, and the engine would otherwise read the edge ID as a node ID.
    fn check_node_edge_conflict(&mut self) -> Result<(), String> {
        match self.var_mgr.take_node_edge_conflict() {
            Some(name) => Err(format!(
                "Variable ?{name} cannot be used both as a node and as an edge"
            )),
            None => Ok(()),
        }
    }

    fn parse_union_or_query(&mut self) -> Result<Op, String> {
        let first = self.parse_query_body()?;
        if *self.peek_kind() != TokenKind::Union {
            if *self.peek_kind() == TokenKind::Semicolon {
                self.advance();
            }
            if *self.peek_kind() != TokenKind::Eof {
                let tok = self.peek();
                return Err(format!(
                    "Unexpected trailing token '{:?}' at line {}, col {}",
                    tok.kind, tok.span.line, tok.span.col
                ));
            }
            return Ok(first);
        }

        let mut branches_raw = vec![first];
        let mut all_flag: Option<bool> = None;

        while *self.peek_kind() == TokenKind::Union {
            self.advance(); // consume UNION
            let is_all = if *self.peek_kind() == TokenKind::All {
                self.advance();
                true
            } else {
                false
            };
            if let Some(prev) = all_flag
                && prev != is_all
            {
                return Err("Cannot mix UNION and UNION ALL in the same query".to_string());
            }
            all_flag = Some(is_all);
            // Each branch is an independent query: `?x` in one branch is not `?x` in another.
            self.var_mgr.begin_scope();
            let branch = self.parse_query_body();
            self.var_mgr.end_scope();
            branches_raw.push(branch?);
        }

        if *self.peek_kind() == TokenKind::Semicolon {
            self.advance();
        }
        if *self.peek_kind() != TokenKind::Eof {
            let tok = self.peek();
            return Err(format!(
                "Unexpected trailing token '{:?}' at line {}, col {}",
                tok.kind, tok.span.line, tok.span.col
            ));
        }

        // `LIMIT` / `OFFSET` after the last `RETURN` apply to the whole union, not to the last
        // branch. A `LIMIT` inside an earlier branch can only belong to that branch.
        let (union_limit, union_offset) = match branches_raw.last_mut() {
            Some(Op::Return { limit, offset, .. }) => (limit.take(), offset.take()),
            Some(Op::GraphScope { op, .. }) => match op.as_mut() {
                Op::Return { limit, offset, .. } => (limit.take(), offset.take()),
                _ => (None, None),
            },
            _ => (None, None),
        };

        let mut branches: Vec<(Op, Vec<Var>)> = Vec::with_capacity(branches_raw.len());
        let mut expected_headers: Option<Vec<String>> = None;

        for branch_op in branches_raw {
            let return_op = match &branch_op {
                Op::GraphScope { op, .. } => op.as_ref(),
                other => other,
            };
            let (b_headers, b_vars) = match return_op {
                Op::Return { projection, .. } => {
                    let mut hs = Vec::with_capacity(projection.len());
                    let mut vs = Vec::with_capacity(projection.len());
                    for (expr, var) in projection {
                        let header = if !var.is_anonymous() {
                            format!("?{}", var.name)
                        } else {
                            format!("{}", expr)
                        };
                        hs.push(header);
                        vs.push(var.clone());
                    }
                    (hs, vs)
                }
                _ => {
                    return Err(
                        "Each branch of a UNION query must end with a RETURN clause".to_string()
                    );
                }
            };

            if let Some(ref exp) = expected_headers {
                if exp.len() != b_headers.len() {
                    return Err(format!(
                        "UNION branches must return the same number of columns ({} vs {})",
                        exp.len(),
                        b_headers.len()
                    ));
                }
            } else {
                expected_headers = Some(b_headers);
            }
            branches.push((branch_op, b_vars));
        }

        let headers = expected_headers.unwrap_or_default();
        let out_vars: Vec<Var> = headers
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let clean = h.strip_prefix('?').unwrap_or(h);
                self.var_mgr
                    .create_var(format!(".union_{}_{}", i, clean), VarType::Variant)
            })
            .collect();

        Ok(Op::Union {
            branches,
            out_vars,
            headers,
            all: all_flag.unwrap_or(false),
            limit: union_limit,
            offset: union_offset,
        })
    }

    /// Parses an embedded graph pattern block (`<pattern> [OPTIONAL { ... }]* [WHERE <expr>]`)
    /// inside `EXISTS { ... }` or `OPTIONAL { ... }`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn parse_embedded_pattern_block(
        tokens: &[Token],
        pos: &mut usize,
        var_mgr: &mut VarManager,
        catalog: Option<Arc<GraphCatalog>>,
        catalogs: Option<&HashMap<String, Arc<GraphCatalog>>>,
        graph_aliases: Option<&HashMap<String, String>>,
        params: Option<&Params>,
        depth: usize,
    ) -> Result<Op, String> {
        let mut sub_parser = QueryParser {
            tokens: tokens.to_vec(),
            pos: *pos,
            var_mgr,
            catalog,
            catalogs,
            graph_aliases: graph_aliases.cloned().unwrap_or_default(),
            params,
            depth,
        };
        let op = sub_parser.parse_pattern_block()?;
        *pos = sub_parser.pos;
        Ok(op)
    }

    fn parse_pattern_block(&mut self) -> Result<Op, String> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(format!(
                "Maximum query nesting depth ({MAX_PARSE_DEPTH}) exceeded"
            ));
        }
        self.depth += 1;
        let res = self.parse_pattern_block_inner();
        self.depth -= 1;
        res
    }

    fn parse_pattern_block_inner(&mut self) -> Result<Op, String> {
        let first = self.parse_single_pattern_block()?;
        if *self.peek_kind() != TokenKind::Union {
            return Ok(first);
        }

        let mut branch_ops = vec![first];
        let mut all_flag: Option<bool> = None;

        while *self.peek_kind() == TokenKind::Union {
            self.advance();
            let is_all = if *self.peek_kind() == TokenKind::All {
                self.advance();
                true
            } else {
                false
            };
            match all_flag {
                None => all_flag = Some(is_all),
                Some(prev) if prev != is_all => {
                    return Err(
                        "Cannot mix UNION and UNION ALL in the same pattern block".to_string()
                    );
                }
                _ => {}
            }
            branch_ops.push(self.parse_single_pattern_block()?);
        }

        let mut var_set: HashSet<Var> = HashSet::new();
        for bop in &branch_ops {
            for v in bop.get_all_vars() {
                if !v.is_anonymous() {
                    var_set.insert(v);
                }
            }
        }
        let mut out_vars: Vec<Var> = var_set.into_iter().collect();
        out_vars.sort_by_key(|v| v.id);
        let headers: Vec<String> = out_vars.iter().map(|v| format!("{}", v)).collect();
        let branches: Vec<(Op, Vec<Var>)> = branch_ops
            .into_iter()
            .map(|bop| (bop, out_vars.clone()))
            .collect();

        Ok(Op::Union {
            branches,
            out_vars,
            headers,
            all: all_flag.unwrap_or(false),
            limit: None,
            offset: None,
        })
    }

    fn parse_single_pattern_block(&mut self) -> Result<Op, String> {
        let mut op = self.parse_match_op()?;

        loop {
            if *self.peek_kind() == TokenKind::Optional {
                self.advance();
                self.expect(&TokenKind::LBrace)?;
                let right = self.parse_pattern_block()?;
                self.expect(&TokenKind::RBrace)?;
                op = op.optional(right);
            } else if *self.peek_kind() == TokenKind::Let {
                self.advance();
                let bindings = self.parse_let_bindings()?;
                op = op.let_bindings(bindings);
            } else if *self.peek_kind() == TokenKind::Where {
                self.advance();
                let expr = self.parse_expr()?;
                if expr_has_aggregate(&expr) {
                    return Err(
                        "Aggregate functions are not allowed in WHERE clauses (use HAVING instead)"
                            .to_string(),
                    );
                }
                op = op.r#where(expr);
            } else {
                break;
            }
        }

        Ok(op)
    }

    fn parse_graph_ref(&mut self, context: &str) -> Result<GraphRef, String> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Ident(name) | TokenKind::String(name) => {
                self.advance();
                Ok(GraphRef::Name(name))
            }
            TokenKind::Parameter(param) => {
                self.advance();
                Ok(GraphRef::Param(param))
            }
            TokenKind::Variable(v) => Err(format!(
                "Graph variables (?{}) are not supported in {}; use a graph name or $param at line {}, col {}",
                v, context, tok.span.line, tok.span.col
            )),
            other => Err(format!(
                "Expected graph name or $param in {}, found '{:?}' at line {}, col {}",
                context, other, tok.span.line, tok.span.col
            )),
        }
    }

    fn parse_optional_graph_alias(&mut self) -> Result<Option<String>, String> {
        if *self.peek_kind() != TokenKind::As {
            return Ok(None);
        }
        self.advance();
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Ident(name) => {
                self.advance();
                Ok(Some(name))
            }
            other => Err(format!(
                "Expected plain identifier alias after 'AS', found '{:?}' at line {}, col {}",
                other, tok.span.line, tok.span.col
            )),
        }
    }

    fn resolve_graph_ref_name(&self, gref: &GraphRef) -> Option<String> {
        match gref {
            GraphRef::Name(s) => Some(
                self.graph_aliases
                    .get(s)
                    .cloned()
                    .unwrap_or_else(|| s.clone()),
            ),
            GraphRef::Param(p) => self.params.and_then(|ps| match ps.get(p) {
                Some(Value::String(s)) => Some(s.to_string()),
                _ => None,
            }),
        }
    }

    fn lookup_catalog_for(&self, resolved_name: Option<&str>) -> Option<Arc<GraphCatalog>> {
        let name = resolved_name?;
        self.catalogs?.get(name).cloned()
    }

    fn parse_graph_block(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("GRAPH")?;
        let graph = self.parse_graph_ref("GRAPH")?;
        let alias = self.parse_optional_graph_alias()?;
        let resolved_name = self.resolve_graph_ref_name(&graph);
        if let (Some(a), Some(r)) = (&alias, &resolved_name) {
            self.graph_aliases.insert(a.clone(), r.clone());
        }
        let saved_catalog = self
            .lookup_catalog_for(resolved_name.as_deref())
            .map(|cat| self.catalog.replace(cat));
        self.expect(&TokenKind::LBrace)?;
        let inner_res = self.parse_pattern_block();
        if let Some(prev) = saved_catalog {
            self.catalog = prev;
        }
        let inner = inner_res?;
        self.expect(&TokenKind::RBrace)?;
        Ok(Op::graph_scope(graph, alias, resolved_name, inner))
    }

    fn is_ident_ci(&self, kw: &str) -> bool {
        matches!(self.peek_kind(), TokenKind::Ident(s) if s.eq_ignore_ascii_case(kw))
    }

    fn expect_ident_ci(&mut self, kw: &str) -> Result<(), String> {
        if self.is_ident_ci(kw) {
            self.advance();
            Ok(())
        } else {
            let tok = self.peek();
            Err(format!(
                "Expected '{}' but found '{:?}' at line {}, col {}",
                kw, tok.kind, tok.span.line, tok.span.col
            ))
        }
    }

    fn is_update_clause_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Insert
                | TokenKind::Set
                | TokenKind::Remove
                | TokenKind::Delete
                | TokenKind::Detach
        )
    }

    fn parse_create_index(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("CREATE")?;
        let index_kind = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected index type (e.g. 'TEXT') after CREATE, found {:?}",
                    other
                ));
            }
        };
        let is_bm25 = if index_kind.eq_ignore_ascii_case("TEXT") {
            false
        } else if index_kind.eq_ignore_ascii_case("BM25") {
            true
        } else {
            return Err(format!(
                "Unknown index type \"{}\". Supported index types: TEXT, BM25",
                index_kind
            ));
        };
        self.expect_ident_ci("INDEX")?;

        let index_name = match self.advance().kind {
            TokenKind::String(s) => s,
            other => {
                return Err(format!(
                    "Expected string literal index name after CREATE {} INDEX, found {:?}",
                    if is_bm25 { "BM25" } else { "TEXT" },
                    other
                ));
            }
        };
        if index_name.is_empty() || index_name == "*" {
            return Err(format!("Invalid index name: \"{}\"", index_name));
        }

        self.expect_ident_ci("WITH")?;
        self.expect(&TokenKind::LBrace)?;

        let mut property: Option<String> = None;
        let mut normalization = NormalizeType::default();
        let mut tokenization = TokenizeType::default();
        let mut stopwords = StopwordList::None;
        let mut k1: f64 = DEFAULT_BM25_K1;
        let mut b: f64 = DEFAULT_BM25_B;
        let mut backend = Bm25Backend::default();
        let mut stemmer = StemmerType::default();
        let mut target = IndexTarget::NodeProperty;
        let mut seen_keys: HashSet<String> = HashSet::new();

        if *self.peek_kind() != TokenKind::RBrace {
            loop {
                let opt_key = match self.advance().kind {
                    TokenKind::String(s) | TokenKind::Ident(s) => s,
                    other => {
                        return Err(format!(
                            "Expected option name in WITH {{...}}, found {:?}",
                            other
                        ));
                    }
                };
                if !seen_keys.insert(opt_key.clone()) {
                    return Err(format!(
                        "Duplicate {} INDEX option: \"{}\"",
                        if is_bm25 { "BM25" } else { "TEXT" },
                        opt_key
                    ));
                }

                // Accept '=' (MillenniumDB syntax) or ':'
                match self.peek_kind() {
                    TokenKind::Eq | TokenKind::Colon => {
                        self.advance();
                    }
                    other => {
                        return Err(format!(
                            "Expected '=' or ':' after option \"{}\" in CREATE {} INDEX, found {:?}",
                            opt_key,
                            if is_bm25 { "BM25" } else { "TEXT" },
                            other
                        ));
                    }
                }

                match opt_key.as_str() {
                    "property" => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        if opt_val.is_empty() {
                            return Err("INDEX option \"property\" cannot be empty".into());
                        }
                        property = Some(opt_val);
                    }
                    "normalization" => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        normalization = NormalizeType::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid normalization: \"{}\". Expected one of: {{ identity, nfkdCasefold }}",
                                opt_val
                            )
                        })?;
                    }
                    "tokenization" => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        tokenization = TokenizeType::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid tokenization: \"{}\". Expected one of: {{ identity, wsSplitPunc, wsRmPunc, wsKeepPunc }}",
                                opt_val
                            )
                        })?;
                    }
                    "target" => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        target = match opt_val.to_ascii_lowercase().as_str() {
                            "node" | "nodes" => IndexTarget::NodeProperty,
                            "edge" | "edges" => IndexTarget::EdgeProperty,
                            _ => {
                                return Err(format!(
                                    "Invalid target: \"{}\". Expected one of: {{ node, edge }}",
                                    opt_val
                                ));
                            }
                        };
                    }
                    "stopwords" if is_bm25 => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        stopwords = StopwordList::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid stopwords: \"{}\". Expected one of: {{ none, en, es }}",
                                opt_val
                            )
                        })?;
                    }
                    "k1" if is_bm25 => {
                        let v = self.expect_number_option(&opt_key)?;
                        if !v.is_finite() || v < 0.0 {
                            return Err(format!("BM25 option \"k1\" must be >= 0.0, got {}", v));
                        }
                        k1 = v;
                    }
                    "b" if is_bm25 => {
                        let v = self.expect_number_option(&opt_key)?;
                        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                            return Err(format!(
                                "BM25 option \"b\" must be in [0.0, 1.0], got {}",
                                v
                            ));
                        }
                        b = v;
                    }
                    "backend" if is_bm25 => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        backend = Bm25Backend::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid backend: \"{}\". Expected one of: {{ bpt, blocks }}",
                                opt_val
                            )
                        })?;
                    }
                    "stemmer" if is_bm25 => {
                        let opt_val = self.expect_string_option(&opt_key)?;
                        stemmer = StemmerType::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid stemmer: \"{}\". Expected one of: {{ none, en, es }}",
                                opt_val
                            )
                        })?;
                    }
                    other => {
                        if is_bm25 {
                            return Err(format!(
                                "Unknown BM25 INDEX option: \"{}\". Expected one of: {{ property, normalization, tokenization, stopwords, k1, b, target, backend, stemmer }}",
                                other
                            ));
                        } else {
                            return Err(format!(
                                "Unknown TEXT INDEX option: \"{}\". Expected one of: {{ property, normalization, tokenization, target }}",
                                other
                            ));
                        }
                    }
                }

                if *self.peek_kind() == TokenKind::Comma {
                    self.advance();
                    if *self.peek_kind() == TokenKind::RBrace {
                        break;
                    }
                } else {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RBrace)?;

        let property = property.ok_or_else(|| {
            format!(
                "Missing required {} INDEX option: \"property\"",
                if is_bm25 { "BM25" } else { "TEXT" }
            )
        })?;

        let action = if is_bm25 {
            UpdateAction::CreateBm25Index {
                name: index_name,
                property,
                target,
                normalization,
                tokenization,
                stopwords,
                k1,
                b,
                backend,
                stemmer,
            }
        } else {
            UpdateAction::CreateTextIndex {
                name: index_name,
                property,
                target,
                normalization,
                tokenization,
            }
        };

        Ok(Op::update(None, vec![action]))
    }

    fn expect_string_option(&mut self, opt_key: &str) -> Result<String, String> {
        match self.advance().kind {
            TokenKind::String(s) => Ok(s),
            other => Err(format!(
                "Option \"{}\" expects a string value, found {:?}",
                opt_key, other
            )),
        }
    }

    fn expect_number_option(&mut self, opt_key: &str) -> Result<f64, String> {
        let tok = self.advance().clone();
        match tok.kind {
            TokenKind::Float(v) => Ok(v),
            TokenKind::Integer(v) => Ok(v as f64),
            TokenKind::IntMinMagnitude => Err(int_min_magnitude_out_of_range(tok.span)),
            TokenKind::Minus => match self.advance().kind {
                TokenKind::Float(v) => Ok(-v),
                TokenKind::Integer(v) => Ok(-(v as f64)),
                TokenKind::IntMinMagnitude => Ok(i64::MIN as f64),
                other => Err(format!(
                    "Option \"{}\" expects a numeric value after '-', found {:?}",
                    opt_key, other
                )),
            },
            other => Err(format!(
                "Option \"{}\" expects a numeric value, found {:?}",
                opt_key, other
            )),
        }
    }

    fn parse_drop_index(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("DROP")?;
        let index_kind = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected index type (e.g. 'TEXT', 'BM25') after DROP, found {:?}",
                    other
                ));
            }
        };
        let is_bm25 = if index_kind.eq_ignore_ascii_case("TEXT") {
            false
        } else if index_kind.eq_ignore_ascii_case("BM25") {
            true
        } else {
            return Err(format!(
                "Unknown index type \"{}\". Supported index types: TEXT, BM25",
                index_kind
            ));
        };
        self.expect_ident_ci("INDEX")?;

        let index_name = match self.advance().kind {
            TokenKind::String(s) => s,
            other => {
                return Err(format!(
                    "Expected string literal index name after DROP {} INDEX, found {:?}",
                    if is_bm25 { "BM25" } else { "TEXT" },
                    other
                ));
            }
        };

        let action = if is_bm25 {
            UpdateAction::DropBm25Index { name: index_name }
        } else {
            UpdateAction::DropTextIndex { name: index_name }
        };
        Ok(Op::update(None, vec![action]))
    }

    /// `REINDEX "name"`: rebuilds a BM25 index's term-stats upper bounds from its postings
    /// (incremental updates only ever loosen them). Runs as an update statement inside a
    /// write transaction, like CREATE/DROP INDEX.
    fn parse_reindex(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("REINDEX")?;
        let index_name = match self.advance().kind {
            TokenKind::String(s) => s,
            other => {
                return Err(format!(
                    "Expected string literal index name after REINDEX, found {:?}",
                    other
                ));
            }
        };
        Ok(Op::update(
            None,
            vec![UpdateAction::Reindex { name: index_name }],
        ))
    }

    fn parse_show_index(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("SHOW")?;
        let index_kind = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected 'INDEX' or index type (e.g. 'TEXT', 'BM25') after SHOW, found {:?}",
                    other
                ));
            }
        };
        if index_kind.eq_ignore_ascii_case("INDEX") || index_kind.eq_ignore_ascii_case("INDEXES") {
            let headers = vec![
                "?name".to_string(),
                "?type".to_string(),
                "?target".to_string(),
                "?property".to_string(),
                "?options".to_string(),
                "?stats".to_string(),
            ];
            let out_vars = vec![
                self.var_mgr.get_or_create_var("name", VarType::Variant),
                self.var_mgr.get_or_create_var("type", VarType::Variant),
                self.var_mgr.get_or_create_var("target", VarType::Variant),
                self.var_mgr.get_or_create_var("property", VarType::Variant),
                self.var_mgr.get_or_create_var("options", VarType::Variant),
                self.var_mgr.get_or_create_var("stats", VarType::Variant),
            ];
            return Ok(Op::ShowIndexes { out_vars, headers });
        }
        let is_bm25 = if index_kind.eq_ignore_ascii_case("TEXT") {
            false
        } else if index_kind.eq_ignore_ascii_case("BM25") {
            true
        } else {
            return Err(format!(
                "Unknown SHOW target \"{}\". Expected INDEX, TEXT INDEX, or BM25 INDEX",
                index_kind
            ));
        };
        if self.is_ident_ci("INDEX") || self.is_ident_ci("INDEXES") {
            self.advance();
        } else {
            let tok = self.peek();
            return Err(format!(
                "Expected 'INDEX' after SHOW {}, found '{:?}' at line {}, col {}",
                if is_bm25 { "BM25" } else { "TEXT" },
                tok.kind,
                tok.span.line,
                tok.span.col
            ));
        }

        if is_bm25 {
            let headers = vec![
                "?name".to_string(),
                "?target".to_string(),
                "?property".to_string(),
                "?normalization".to_string(),
                "?tokenization".to_string(),
                "?stopwords".to_string(),
                "?k1".to_string(),
                "?b".to_string(),
            ];
            let out_vars = vec![
                self.var_mgr.get_or_create_var("name", VarType::Variant),
                self.var_mgr.get_or_create_var("target", VarType::Variant),
                self.var_mgr.get_or_create_var("property", VarType::Variant),
                self.var_mgr
                    .get_or_create_var("normalization", VarType::Variant),
                self.var_mgr
                    .get_or_create_var("tokenization", VarType::Variant),
                self.var_mgr
                    .get_or_create_var("stopwords", VarType::Variant),
                self.var_mgr.get_or_create_var("k1", VarType::Variant),
                self.var_mgr.get_or_create_var("b", VarType::Variant),
            ];
            return Ok(Op::ShowBm25Indexes { out_vars, headers });
        }

        let headers = vec![
            "?name".to_string(),
            "?target".to_string(),
            "?property".to_string(),
            "?normalization".to_string(),
            "?tokenization".to_string(),
        ];
        let out_vars = vec![
            self.var_mgr.get_or_create_var("name", VarType::Variant),
            self.var_mgr.get_or_create_var("target", VarType::Variant),
            self.var_mgr.get_or_create_var("property", VarType::Variant),
            self.var_mgr
                .get_or_create_var("normalization", VarType::Variant),
            self.var_mgr
                .get_or_create_var("tokenization", VarType::Variant),
        ];

        Ok(Op::ShowTextIndexes { out_vars, headers })
    }

    fn parse_describe_flags(&mut self) -> Result<Vec<DescribeFlag>, String> {
        let mut flags = Vec::new();
        let mut seen = HashSet::new();
        loop {
            let kind = match self.peek_kind() {
                TokenKind::Ident(s) if s.eq_ignore_ascii_case("LABELS") => DescribeFlagKind::Labels,
                TokenKind::Ident(s) if s.eq_ignore_ascii_case("PROPERTIES") => {
                    DescribeFlagKind::Properties
                }
                TokenKind::Ident(s) if s.eq_ignore_ascii_case("OUTGOING") => {
                    DescribeFlagKind::Outgoing
                }
                TokenKind::Ident(s) if s.eq_ignore_ascii_case("INCOMING") => {
                    DescribeFlagKind::Incoming
                }
                _ => break,
            };
            let flag_span = self.peek().span;
            if !seen.insert(kind) {
                return Err(format!(
                    "Duplicate DESCRIBE flag '{}' at line {}, col {}",
                    kind, flag_span.line, flag_span.col
                ));
            }
            self.advance();

            let limit = if *self.peek_kind() == TokenKind::Limit {
                self.advance();
                let tok = self.advance().clone();
                match tok.kind {
                    TokenKind::Integer(i) if i >= 0 => Some(i as u64),
                    TokenKind::IntMinMagnitude => {
                        return Err(int_min_magnitude_out_of_range(tok.span));
                    }
                    TokenKind::Parameter(param_name) => {
                        let val = self.params.and_then(|p| p.get(&param_name)).ok_or_else(
                            || {
                                format!(
                                    "Missing query parameter '${}' after LIMIT at line {}, col {}",
                                    param_name, tok.span.line, tok.span.col
                                )
                            },
                        )?;
                        match val {
                            Value::Int(i) if *i >= 0 => Some(*i as u64),
                            other => {
                                return Err(format!(
                                    "Expected non-negative integer for parameter '${}' after LIMIT, found {:?}",
                                    param_name, other
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(format!(
                            "Expected non-negative integer after LIMIT at line {}, col {}, found {:?}",
                            tok.span.line, tok.span.col, other
                        ));
                    }
                }
            } else {
                None
            };

            flags.push(DescribeFlag { kind, limit });
        }

        if flags.is_empty() {
            flags = vec![
                DescribeFlag {
                    kind: DescribeFlagKind::Labels,
                    limit: None,
                },
                DescribeFlag {
                    kind: DescribeFlagKind::Properties,
                    limit: None,
                },
                DescribeFlag {
                    kind: DescribeFlagKind::Outgoing,
                    limit: None,
                },
                DescribeFlag {
                    kind: DescribeFlagKind::Incoming,
                    limit: None,
                },
            ];
        }

        Ok(flags)
    }

    fn parse_describe(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("DESCRIBE")?;
        let flags = self.parse_describe_flags()?;

        let tok = self.peek().clone();
        let target = match tok.kind {
            TokenKind::Ident(name) => {
                self.advance();
                if let Some(id_str) = name.strip_prefix("_n")
                    && !id_str.is_empty()
                    && id_str.bytes().all(|b| b.is_ascii_digit())
                {
                    let id = id_str.parse::<u64>().map_err(|_| {
                        format!(
                            "Invalid uint64 node name '{}': value exceeds u64::MAX ({}) at line {}, col {}",
                            name, u64::MAX, tok.span.line, tok.span.col
                        )
                    })?;
                    DescribeTarget::UintNode(id)
                } else if let Some(id_str) = name.strip_prefix("_e")
                    && !id_str.is_empty()
                    && id_str.bytes().all(|b| b.is_ascii_digit())
                {
                    let id = id_str.parse::<u64>().map_err(|_| {
                        format!(
                            "Invalid edge id '{}': value exceeds u64::MAX ({}) at line {}, col {}",
                            name,
                            u64::MAX,
                            tok.span.line,
                            tok.span.col
                        )
                    })?;
                    DescribeTarget::Edge(id)
                } else {
                    DescribeTarget::NamedNode(name)
                }
            }
            TokenKind::String(name) => {
                self.advance();
                DescribeTarget::NamedNode(name)
            }
            TokenKind::Hex(hex_str) => {
                self.advance();
                DescribeTarget::HexNode(hex_str)
            }
            TokenKind::Uuid(uuid_str) => {
                self.advance();
                DescribeTarget::UuidNode(uuid_str)
            }
            TokenKind::Eof | TokenKind::Semicolon => {
                return Err(format!(
                    "Expected fixed node or edge identifier in DESCRIBE query at line {}, col {}",
                    tok.span.line, tok.span.col
                ));
            }
            other => {
                return Err(format!(
                    "Expected fixed node or edge identifier in DESCRIBE query, found '{:?}' at line {}, col {}",
                    other, tok.span.line, tok.span.col
                ));
            }
        };

        let target = if *self.peek_kind() == TokenKind::At {
            self.advance();
            let graph = self.parse_graph_ref("DESCRIBE")?;
            DescribeTarget::Qualified {
                target: Box::new(target),
                graph,
            }
        } else {
            target
        };

        let headers: Vec<String> = flags
            .iter()
            .map(|f| format!("?{}", f.kind.col_name()))
            .collect();
        let out_vars: Vec<Var> = flags
            .iter()
            .map(|f| {
                self.var_mgr
                    .get_or_create_var(f.kind.col_name(), VarType::Variant)
            })
            .collect();

        Ok(Op::Describe {
            input: None,
            target,
            flags,
            out_vars,
            headers,
            limit: None,
            offset: None,
        })
    }

    fn parse_describe_over(&mut self, mut input: Op) -> Result<Op, String> {
        self.expect_ident_ci("DESCRIBE")?;
        let flags = self.parse_describe_flags()?;

        let tok = self.peek().clone();
        let var_name = match tok.kind {
            TokenKind::Variable(name) => {
                self.advance();
                name
            }
            TokenKind::Eof | TokenKind::Semicolon => {
                return Err(format!(
                    "Expected variable (e.g. '?x') after DESCRIBE at line {}, col {}",
                    tok.span.line, tok.span.col
                ));
            }
            other => {
                return Err(format!(
                    "Expected variable (e.g. '?x') after DESCRIBE in query pipeline, found '{:?}' at line {}, col {}",
                    other, tok.span.line, tok.span.col
                ));
            }
        };

        input.refresh_vars(self.var_mgr);
        let bound_vars = input.get_all_vars();
        let target_var = bound_vars
            .into_iter()
            .find(|v| !v.is_anonymous() && v.name == var_name)
            .ok_or_else(|| {
                format!(
                    "Variable '?{}' in DESCRIBE is not bound in the query at line {}, col {}",
                    var_name, tok.span.line, tok.span.col
                )
            })?;

        let describe_target = if *self.peek_kind() == TokenKind::At {
            self.advance();
            let graph = self.parse_graph_ref("DESCRIBE")?;
            DescribeTarget::Qualified {
                target: Box::new(DescribeTarget::Var(target_var.clone())),
                graph,
            }
        } else {
            DescribeTarget::Var(target_var.clone())
        };

        let (limit, offset) = self.parse_limit_offset()?;

        let mut headers = Vec::with_capacity(1 + flags.len());
        let mut out_vars = Vec::with_capacity(1 + flags.len());
        headers.push(format!("?{}", target_var.name));
        out_vars.push(target_var);
        for flag in &flags {
            headers.push(format!("?{}", flag.kind.col_name()));
            // Use fresh internal vars so section columns never collide with user variables
            // (e.g. `MATCH (?labels) DESCRIBE ?labels`).
            out_vars.push(self.var_mgr.create_var(
                format!(".describe_{}", flag.kind.col_name()),
                VarType::Variant,
            ));
        }

        Ok(Op::Describe {
            input: Some(Box::new(input)),
            target: describe_target,
            flags,
            out_vars,
            headers,
            limit,
            offset,
        })
    }

    fn parse_expr(&mut self) -> Result<LogicalExpr, String> {
        ExprParser::with_context(
            &self.tokens,
            &mut self.pos,
            self.var_mgr,
            self.catalog.clone(),
            self.params,
        )
        .with_graphs(self.catalogs, &self.graph_aliases)
        .with_depth(self.depth)
        .parse(0)
    }

    fn parse_call_statement(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("CALL")?;
        let proc_name = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected procedure name after CALL, found {:?}",
                    other
                ));
            }
        };

        let procedure = procedures::find(&proc_name)?;
        let args = self.parse_call_args(procedure)?;

        // An entity column reserves its 6 bytes in BindingId, so downstream MATCH patterns can
        // probe NodeId/EdgeId directly without BindingId overlap.
        let yields = self.parse_yield()?;
        let yield_vars = procedure
            .resolve_yield(yields)?
            .into_iter()
            .map(|(column, var_name)| {
                let var = if column.is_entity() {
                    self.var_mgr.get_or_create_entity_var(&var_name)
                } else {
                    self.var_mgr.get_or_create_var(&var_name, column.var_type())
                };
                (column.name.to_string(), var)
            })
            .collect();

        Ok(Op::Call { args, yield_vars })
    }

    /// Parses `[OPTIONAL] CALL { [USE <graph> [AS <alias>]] [WITH ?v1, ...] <subquery> }`.
    fn parse_call_subquery(&mut self, input: Op, optional: bool) -> Result<Op, String> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(format!(
                "Maximum query nesting depth ({MAX_PARSE_DEPTH}) exceeded"
            ));
        }
        self.depth += 1;
        let res = self.parse_call_subquery_inner(input, optional);
        self.depth -= 1;
        res
    }

    fn parse_call_subquery_inner(&mut self, input: Op, optional: bool) -> Result<Op, String> {
        self.expect_ident_ci("CALL")?;
        self.expect(&TokenKind::LBrace)?;

        let saved_aliases = self.graph_aliases.clone();
        let mut saved_catalog: Option<Option<Arc<GraphCatalog>>> = None;

        // Optional leading `USE <graph> [AS <alias>]` inside `CALL { ... }`
        let leading_use = if self.is_ident_ci("USE") {
            self.advance();
            let graph = self.parse_graph_ref("USE")?;
            let alias = self.parse_optional_graph_alias()?;
            let resolved_name = self.resolve_graph_ref_name(&graph);
            if let (Some(a), Some(r)) = (&alias, &resolved_name) {
                self.graph_aliases.insert(a.clone(), r.clone());
            }
            if self.is_ident_ci("USE") {
                self.graph_aliases = saved_aliases;
                return Err("Duplicate USE clause in the same CALL subquery".to_string());
            }
            if let Some(cat) = self.lookup_catalog_for(resolved_name.as_deref()) {
                saved_catalog = Some(self.catalog.replace(cat));
            }
            Some((graph, alias, resolved_name))
        } else {
            None
        };

        // Optional `WITH ?v1, ?v2, ...` declaring outer variables imported into the subquery.
        let mut outer_imports: Vec<Var> = Vec::new();
        if self.is_ident_ci("WITH") {
            self.advance();
            let mut seen_names: HashSet<String> = HashSet::new();
            loop {
                let var_name = match self.advance().kind {
                    TokenKind::Variable(name) => name,
                    other => {
                        self.graph_aliases = saved_aliases;
                        if let Some(prev) = saved_catalog {
                            self.catalog = prev;
                        }
                        return Err(format!(
                            "Expected variable '?name' in CALL {{ WITH ... }}, found {:?}",
                            other
                        ));
                    }
                };
                if !seen_names.insert(var_name.clone()) {
                    self.graph_aliases = saved_aliases;
                    if let Some(prev) = saved_catalog {
                        self.catalog = prev;
                    }
                    return Err(format!(
                        "Duplicate variable ?{var_name} in CALL {{ WITH ... }}"
                    ));
                }
                let Some(outer_var) = self.var_mgr.lookup_var(&var_name) else {
                    self.graph_aliases = saved_aliases;
                    if let Some(prev) = saved_catalog {
                        self.catalog = prev;
                    }
                    return Err(format!(
                        "CALL {{ WITH ?{var_name} ... }} references unbound outer variable ?{var_name}"
                    ));
                };
                outer_imports.push(outer_var);
                if *self.peek_kind() == TokenKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
        }

        // Start an isolated inner lexical scope with fresh inner Vars for imported variables.
        self.var_mgr.begin_scope();
        let mut imported_vars: Vec<(Var, Var)> = Vec::with_capacity(outer_imports.len());
        for outer_var in outer_imports {
            let inner_var = self
                .var_mgr
                .create_var(outer_var.name.clone(), outer_var.var_type);
            imported_vars.push((outer_var, inner_var));
        }

        let sub_res = self.parse_call_subquery_body(leading_use.is_some(), &imported_vars);

        self.var_mgr.end_scope();
        self.graph_aliases = saved_aliases;
        if let Some(prev) = saved_catalog {
            self.catalog = prev;
        }

        let mut subquery = sub_res?;
        if *self.peek_kind() == TokenKind::Semicolon {
            self.advance();
        }
        self.expect(&TokenKind::RBrace)?;

        if let Some((graph, alias, resolved_name)) = leading_use {
            subquery = Op::graph_scope(graph, alias, resolved_name, subquery);
        }

        // Extract exported columns from the subquery's RETURN or UNION.
        let inner_exports = Self::extract_subquery_exports(&subquery)?;
        let mut exported_vars: Vec<(Var, Var)> = Vec::with_capacity(inner_exports.len());
        let mut seen_exports: HashSet<String> = HashSet::new();
        for (export_name, inner_out_var) in inner_exports {
            if !seen_exports.insert(export_name.clone()) {
                return Err(format!(
                    "Duplicate output column ?{export_name} in CALL {{ ... }} RETURN clause"
                ));
            }
            let outer_type = if inner_out_var.var_type == VarType::Unassigned {
                VarType::Variant
            } else {
                inner_out_var.var_type
            };
            let outer_out_var = self.var_mgr.get_or_create_var(&export_name, outer_type);
            exported_vars.push((inner_out_var, outer_out_var));
        }

        Ok(Op::CallSubquery {
            input: Box::new(input),
            subquery: Box::new(subquery),
            imported_vars,
            exported_vars,
            optional,
        })
    }

    fn parse_call_subquery_body(
        &mut self,
        had_leading_use: bool,
        imported_vars: &[(Var, Var)],
    ) -> Result<Op, String> {
        let first = if had_leading_use {
            if self.is_ident_ci("USE") {
                return Err("Duplicate USE clause in the same CALL subquery".to_string());
            }
            self.parse_query_body_without_use()?
        } else {
            self.parse_query_body()?
        };

        if *self.peek_kind() != TokenKind::Union {
            return Ok(first);
        }

        let mut branches_raw = vec![first];
        let mut all_flag: Option<bool> = None;

        while *self.peek_kind() == TokenKind::Union {
            self.advance();
            let is_all = if *self.peek_kind() == TokenKind::All {
                self.advance();
                true
            } else {
                false
            };
            if let Some(prev) = all_flag
                && prev != is_all
            {
                return Err("Cannot mix UNION and UNION ALL in the same CALL subquery".to_string());
            }
            all_flag = Some(is_all);
            self.var_mgr.begin_scope();
            for (_, inner_var) in imported_vars {
                self.var_mgr.bind_in_current_scope(inner_var);
            }
            let branch = self.parse_query_body();
            self.var_mgr.end_scope();
            branches_raw.push(branch?);
        }

        let (union_limit, union_offset) = match branches_raw.last_mut() {
            Some(Op::Return { limit, offset, .. }) => (limit.take(), offset.take()),
            Some(Op::GraphScope { op, .. }) => match op.as_mut() {
                Op::Return { limit, offset, .. } => (limit.take(), offset.take()),
                _ => (None, None),
            },
            _ => (None, None),
        };

        let mut branches: Vec<(Op, Vec<Var>)> = Vec::with_capacity(branches_raw.len());
        let mut expected_headers: Option<Vec<String>> = None;

        for branch_op in branches_raw {
            let return_op = match &branch_op {
                Op::GraphScope { op, .. } => op.as_ref(),
                other => other,
            };
            let (b_headers, b_vars) = match return_op {
                Op::Return { projection, .. } => {
                    let mut hs = Vec::with_capacity(projection.len());
                    let mut vs = Vec::with_capacity(projection.len());
                    for (expr, var) in projection {
                        let header = if !var.is_anonymous() {
                            format!("?{}", var.name)
                        } else {
                            format!("{}", expr)
                        };
                        hs.push(header);
                        vs.push(var.clone());
                    }
                    (hs, vs)
                }
                _ => {
                    return Err(
                        "Each branch of a UNION inside CALL { ... } must end with a RETURN clause"
                            .to_string(),
                    );
                }
            };
            if let Some(ref exp) = expected_headers {
                if exp.len() != b_headers.len() {
                    return Err(format!(
                        "UNION branches inside CALL {{ ... }} must return the same number of columns ({} vs {})",
                        exp.len(),
                        b_headers.len()
                    ));
                }
            } else {
                expected_headers = Some(b_headers);
            }
            branches.push((branch_op, b_vars));
        }

        let headers = expected_headers.unwrap_or_default();
        let out_vars: Vec<Var> = headers
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let clean = h.strip_prefix('?').unwrap_or(h);
                self.var_mgr
                    .create_var(format!(".union_{}_{}", i, clean), VarType::Variant)
            })
            .collect();

        Ok(Op::Union {
            branches,
            out_vars,
            headers,
            all: all_flag.unwrap_or(false),
            limit: union_limit,
            offset: union_offset,
        })
    }

    fn extract_subquery_exports(subquery: &Op) -> Result<Vec<(String, Var)>, String> {
        let unwrapped = match subquery {
            Op::GraphScope { op, .. } => op.as_ref(),
            other => other,
        };
        match unwrapped {
            Op::Return { projection, .. } => {
                let mut exports = Vec::with_capacity(projection.len());
                for (expr, var) in projection {
                    if !var.is_anonymous() && !var.name.contains('.') {
                        exports.push((var.name.clone(), var.clone()));
                    } else if let LogicalExpr::Var(v) = expr
                        && !v.is_anonymous()
                        && !v.name.contains('.')
                    {
                        exports.push((v.name.clone(), var.clone()));
                    } else {
                        return Err(format!(
                            "CALL {{ ... }} RETURN expression '{expr}' must have an explicit alias (e.g., '{expr} AS ?name')"
                        ));
                    }
                }
                Ok(exports)
            }
            Op::Union {
                out_vars, headers, ..
            } => {
                let mut exports = Vec::with_capacity(out_vars.len());
                for (header, var) in headers.iter().zip(out_vars) {
                    if let Some(name) = header.strip_prefix('?') {
                        exports.push((name.to_string(), var.clone()));
                    } else {
                        return Err(format!(
                            "CALL {{ ... }} UNION RETURN column '{header}' must be a named variable or alias (e.g., 'AS ?name')"
                        ));
                    }
                }
                Ok(exports)
            }
            Op::Update { .. } => Err(
                "Update statements (INSERT/SET/REMOVE/DELETE) are not allowed inside CALL { ... } subqueries"
                    .to_string(),
            ),
            _ => Err("CALL { ... } subquery must end with a RETURN clause".to_string()),
        }
    }

    /// Parses `(value, ..., name=value, ...)`: positional arguments, then named ones.
    fn parse_call_args(
        &mut self,
        procedure: &'static Procedure,
    ) -> Result<CallArgs<LogicalExpr>, String> {
        self.expect(&TokenKind::LPar)?;
        let mut positional = Vec::new();
        let mut named = Vec::new();
        while *self.peek_kind() != TokenKind::RPar {
            if let Some(name) = self.peek_arg_name() {
                self.advance();
                let value = if self.advance().kind == TokenKind::EqBracket {
                    self.parse_call_list()?
                } else {
                    self.parse_call_arg()?
                };
                named.push((name, value));
            } else if named.is_empty() {
                positional.push(self.parse_call_arg()?);
            } else {
                return Err(format!(
                    "Positional arguments must come before named ones in CALL {}",
                    procedure.name
                ));
            }
            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RPar)?;
        CallArgs::bind(procedure, positional, named)
    }

    /// The name, if the next tokens are `name =`. No expression starts that way, because equality
    /// is `==`. The lexer reads `name=[` as `name` and `=[`, the token that also starts a path.
    fn peek_arg_name(&self) -> Option<String> {
        if !matches!(
            self.peek_next_kind(),
            Some(TokenKind::Eq | TokenKind::EqBracket)
        ) {
            return None;
        }
        match self.peek_kind() {
            TokenKind::Ident(name) => Some(name.clone()),
            TokenKind::Limit => Some("limit".to_string()),
            _ => None,
        }
    }

    /// Parses the value of one argument: an expression, or `[expr, ...]`.
    fn parse_call_arg(&mut self) -> Result<ArgExpr<LogicalExpr>, String> {
        if *self.peek_kind() != TokenKind::LBracket {
            return Ok(ArgExpr::One(self.parse_expr()?));
        }
        self.advance();
        self.parse_call_list()
    }

    /// Parses `expr, ...]`, after the opening bracket.
    fn parse_call_list(&mut self) -> Result<ArgExpr<LogicalExpr>, String> {
        let mut items = Vec::new();
        while *self.peek_kind() != TokenKind::RBracket {
            items.push(self.parse_expr()?);
            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokenKind::RBracket)?;
        Ok(ArgExpr::List(items))
    }

    /// Parses `YIELD ?column [AS ?alias], ...` into `(column, variable)` names. Returns `None`
    /// for `YIELD *` or when there is no `YIELD`.
    fn parse_yield(&mut self) -> Result<Option<Vec<(String, String)>>, String> {
        if !self.is_ident_ci("YIELD") {
            return Ok(None);
        }
        self.advance();
        if *self.peek_kind() == TokenKind::Star {
            self.advance();
            return Ok(None);
        }

        let mut yields = Vec::new();
        loop {
            let column = match self.advance().kind {
                TokenKind::Variable(name) => name,
                other => {
                    return Err(format!("Expected variable after YIELD, found {:?}", other));
                }
            };
            let var_name = if *self.peek_kind() == TokenKind::As {
                self.advance();
                match self.advance().kind {
                    TokenKind::Variable(alias) => alias,
                    other => {
                        return Err(format!(
                            "Expected variable alias after AS in YIELD, found {:?}",
                            other
                        ));
                    }
                }
            } else {
                column.clone()
            };
            yields.push((column, var_name));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }
        Ok(Some(yields))
    }

    fn parse_query_body(&mut self) -> Result<Op, String> {
        // Optional leading `USE <graph> [AS <alias>]` ambient graph selector
        if self.is_ident_ci("USE") {
            self.advance();
            let graph = self.parse_graph_ref("USE")?;
            let alias = self.parse_optional_graph_alias()?;
            let resolved_name = self.resolve_graph_ref_name(&graph);
            if let (Some(a), Some(r)) = (&alias, &resolved_name) {
                self.graph_aliases.insert(a.clone(), r.clone());
            }
            if self.is_ident_ci("USE") {
                return Err("Duplicate USE clause in the same query scope".to_string());
            }
            let saved_catalog = self
                .lookup_catalog_for(resolved_name.as_deref())
                .map(|cat| self.catalog.replace(cat));
            let body_res = self.parse_query_body_without_use();
            if let Some(prev) = saved_catalog {
                self.catalog = prev;
            }
            let body = body_res?;
            return Ok(Op::graph_scope(graph, alias, resolved_name, body));
        }
        self.parse_query_body_without_use()
    }

    fn parse_query_body_without_use(&mut self) -> Result<Op, String> {
        // DDL / metadata statements
        if self.is_ident_ci("CREATE") {
            return self.parse_create_index();
        }
        if self.is_ident_ci("DROP") {
            return self.parse_drop_index();
        }
        if self.is_ident_ci("REINDEX") {
            return self.parse_reindex();
        }
        if self.is_ident_ci("SHOW") {
            return self.parse_show_index();
        }
        if self.is_ident_ci("DESCRIBE") {
            return self.parse_describe();
        }

        // Parse sequence of primitive statements: MATCH ... [OPTIONAL ...], CALL ... [YIELD ...],
        // [OPTIONAL] CALL { ... }, OPTIONAL { ... }, LET ..., WHERE ...
        let mut sequence: Vec<Op> = Vec::new();
        loop {
            if *self.peek_kind() == TokenKind::Match {
                self.advance();
                let mut op = self.parse_match_op()?;
                while *self.peek_kind() == TokenKind::Optional
                    && self.peek_next_kind() == Some(&TokenKind::LBrace)
                {
                    self.advance();
                    self.expect(&TokenKind::LBrace)?;
                    let right = self.parse_pattern_block()?;
                    self.expect(&TokenKind::RBrace)?;
                    op = op.optional(right);
                }
                sequence.push(op);
            } else if *self.peek_kind() == TokenKind::Optional
                && matches!(self.peek_next_kind(), Some(TokenKind::Ident(s)) if s.eq_ignore_ascii_case("CALL"))
            {
                self.advance(); // consume OPTIONAL
                let base = match sequence.len() {
                    0 => Op::unit_table(),
                    1 => sequence.pop().unwrap(),
                    _ => Op::Sequence(std::mem::take(&mut sequence)),
                };
                let call_op = self.parse_call_subquery(base, true)?;
                sequence.push(call_op);
            } else if *self.peek_kind() == TokenKind::Optional
                && self.peek_next_kind() == Some(&TokenKind::LBrace)
            {
                self.advance(); // consume OPTIONAL
                self.expect(&TokenKind::LBrace)?;
                let right = self.parse_pattern_block()?;
                self.expect(&TokenKind::RBrace)?;
                let base = match sequence.len() {
                    0 => Op::unit_table(),
                    1 => sequence.pop().unwrap(),
                    _ => Op::Sequence(std::mem::take(&mut sequence)),
                };
                sequence.push(base.optional(right));
            } else if self.is_ident_ci("CALL") {
                if self.peek_next_kind() == Some(&TokenKind::LBrace) {
                    let base = match sequence.len() {
                        0 => Op::unit_table(),
                        1 => sequence.pop().unwrap(),
                        _ => Op::Sequence(std::mem::take(&mut sequence)),
                    };
                    let call_op = self.parse_call_subquery(base, false)?;
                    sequence.push(call_op);
                } else {
                    let call_op = self.parse_call_statement()?;
                    sequence.push(call_op);
                }
            } else if *self.peek_kind() == TokenKind::Let {
                self.advance();
                let bindings = self.parse_let_bindings()?;
                let base = match sequence.len() {
                    0 => Op::unit_table(),
                    1 => sequence.pop().unwrap(),
                    _ => Op::Sequence(std::mem::take(&mut sequence)),
                };
                sequence.push(base.let_bindings(bindings));
            } else if *self.peek_kind() == TokenKind::Where {
                self.advance();
                let expr = self.parse_expr()?;
                if expr_has_aggregate(&expr) {
                    return Err(
                        "Aggregate functions are not allowed in WHERE clauses (use HAVING instead)"
                            .to_string(),
                    );
                }
                let base = match sequence.len() {
                    0 => Op::unit_table(),
                    1 => sequence.pop().unwrap(),
                    _ => Op::Sequence(std::mem::take(&mut sequence)),
                };
                sequence.push(base.r#where(expr));
            } else {
                break;
            }
        }

        let has_primitive = !sequence.is_empty();
        let mut current_op = match sequence.len() {
            0 => Op::unit_table(),
            1 => sequence.pop().unwrap(),
            _ => Op::Sequence(sequence),
        };

        // Update clauses: INSERT / SET / REMOVE / [DETACH] DELETE
        if self.is_update_clause_start() {
            let mut actions = Vec::new();
            while self.is_update_clause_start() {
                match self.peek_kind() {
                    TokenKind::Insert => {
                        self.advance();
                        self.parse_insert_clause(&mut actions)?;
                    }
                    TokenKind::Set => {
                        self.advance();
                        self.parse_set_clause(&mut actions)?;
                    }
                    TokenKind::Remove => {
                        self.advance();
                        self.parse_remove_clause(&mut actions)?;
                    }
                    TokenKind::Detach => {
                        self.advance();
                        self.expect(&TokenKind::Delete)?;
                        self.parse_delete_clause(true, &mut actions)?;
                    }
                    TokenKind::Delete => {
                        self.advance();
                        self.parse_delete_clause(false, &mut actions)?;
                    }
                    _ => break,
                }
            }

            if *self.peek_kind() == TokenKind::Semicolon {
                self.advance();
            }
            if !matches!(self.peek_kind(), TokenKind::Eof | TokenKind::RBrace) {
                let tok = self.peek();
                return Err(format!(
                    "Unexpected token '{:?}' at line {}, col {}",
                    tok.kind, tok.span.line, tok.span.col
                ));
            }

            let input = if has_primitive {
                Some(current_op)
            } else {
                None
            };
            check_update_targets_bound(input.as_ref(), &actions)?;
            return Ok(Op::update(input, actions));
        }

        // Optional GROUP BY & HAVING clauses
        let mut group_by_exprs: Option<Vec<LogicalExpr>> = None;
        if *self.peek_kind() == TokenKind::Group {
            self.advance();
            self.expect(&TokenKind::By)?;
            let mut items = Vec::new();
            loop {
                let expr = self.parse_expr()?;
                if expr_has_aggregate(&expr) {
                    return Err(
                        "Aggregate functions are not allowed in GROUP BY clauses".to_string()
                    );
                }
                items.push(expr);
                if *self.peek_kind() == TokenKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
            group_by_exprs = Some(items);
        }

        let mut having_expr: Option<LogicalExpr> = None;
        if *self.peek_kind() == TokenKind::Having {
            self.advance();
            let expr = self.parse_expr()?;
            having_expr = Some(expr);
        }

        // Optional ORDER BY (if placed before RETURN, MQL style)
        let mut order_by_items = None;
        if *self.peek_kind() == TokenKind::Order {
            order_by_items = Some(self.parse_order_by()?);
        }

        // Optional RETURN clause
        if *self.peek_kind() == TokenKind::Return {
            self.advance();
            let distinct = if *self.peek_kind() == TokenKind::Distinct {
                self.advance();
                true
            } else {
                false
            };

            let explicit_projection = if *self.peek_kind() == TokenKind::Star {
                self.advance();
                None
            } else {
                Some(self.parse_return_items()?)
            };

            // Check if ORDER BY is placed after RETURN (Cypher style)
            if order_by_items.is_none() && *self.peek_kind() == TokenKind::Order {
                order_by_items = Some(self.parse_order_by()?);
            }

            let (limit, offset) = self.parse_limit_offset()?;

            // Detect whether GROUP BY / HAVING / aggregate functions are present
            let has_agg = group_by_exprs.is_some()
                || having_expr.is_some()
                || explicit_projection
                    .as_ref()
                    .is_some_and(|proj| proj.iter().any(|(e, _)| expr_has_aggregate(e)))
                || order_by_items
                    .as_ref()
                    .is_some_and(|items| items.iter().any(|(e, _)| expr_has_aggregate(e)));

            let mut projection = match explicit_projection {
                Some(proj) => proj,
                None if has_agg => {
                    let Some(g_exprs) = &group_by_exprs else {
                        return Err(
                            "RETURN * cannot be used with global aggregation without GROUP BY"
                                .to_string(),
                        );
                    };
                    g_exprs
                        .iter()
                        .map(|g_expr| {
                            let out_var = match g_expr {
                                LogicalExpr::Var(v) => v.clone(),
                                LogicalExpr::Property { var, key } => {
                                    self.var_mgr.get_or_create_var(
                                        &format!("{}.{}", var.name, key),
                                        VarType::Unassigned,
                                    )
                                }
                                other => self
                                    .var_mgr
                                    .create_var(format!(".{}", other), VarType::Variant),
                            };
                            (g_expr.clone(), out_var)
                        })
                        .collect()
                }
                None => {
                    current_op.refresh_vars(self.var_mgr);
                    let extra_exprs: Vec<LogicalExpr> = order_by_items
                        .as_ref()
                        .map(|items| items.iter().map(|(e, _)| e.clone()).collect())
                        .unwrap_or_default();
                    self.build_star_projection(&current_op, &extra_exprs)
                }
            };

            // Resolve RETURN aliases referenced in HAVING and ORDER BY
            // (e.g. `HAVING ?cnt > 2 ORDER BY ?cnt DESC RETURN COUNT(?p) AS ?cnt`)
            if let Some(h_expr) = having_expr.as_mut() {
                *h_expr = substitute_return_aliases(h_expr.clone(), &projection);
            }
            if let Some(items) = order_by_items.as_mut() {
                for (o_expr, _) in items.iter_mut() {
                    *o_expr = substitute_return_aliases(o_expr.clone(), &projection);
                }
            }

            if has_agg {
                current_op = self.build_group_by_plan(
                    current_op,
                    group_by_exprs.unwrap_or_default(),
                    &mut having_expr,
                    &mut order_by_items,
                    &mut projection,
                )?;
            }

            if let Some(items) = order_by_items {
                current_op = current_op.order_by(items);
            }

            current_op = current_op.r#return(projection, distinct, limit, offset);
        } else if self.is_ident_ci("DESCRIBE") {
            if group_by_exprs.is_some() || having_expr.is_some() {
                return Err("DESCRIBE cannot be used with GROUP BY or HAVING".to_string());
            }
            if order_by_items
                .as_ref()
                .is_some_and(|items| items.iter().any(|(e, _)| expr_has_aggregate(e)))
            {
                return Err(
                    "Aggregate functions are not allowed in ORDER BY with DESCRIBE".to_string(),
                );
            }
            if let Some(items) = order_by_items {
                current_op = current_op.order_by(items);
            }
            current_op = self.parse_describe_over(current_op)?;
        } else {
            if group_by_exprs.is_some() || having_expr.is_some() {
                let mut empty_proj = Vec::new();
                current_op = self.build_group_by_plan(
                    current_op,
                    group_by_exprs.unwrap_or_default(),
                    &mut having_expr,
                    &mut order_by_items,
                    &mut empty_proj,
                )?;
            }
            // No RETURN clause
            if let Some(items) = order_by_items {
                current_op = current_op.order_by(items);
            }

            let (limit, offset) = self.parse_limit_offset()?;
            if limit.is_some() || offset.is_some() {
                current_op.refresh_vars(self.var_mgr);
                let proj = self.build_star_projection(&current_op, &[]);
                current_op = current_op.r#return(proj, false, limit, offset);
            }
        }

        Ok(current_op)
    }

    fn finalize_bgp(mut bgp: OpBasicGraphPattern, all_nodes: HashSet<Var>) -> OpBasicGraphPattern {
        let mut connected_vars = HashSet::new();
        for nl in &bgp.node_labels {
            if let Some(v) = nl.node.get_var() {
                connected_vars.insert(v.clone());
            }
        }
        for edge in &bgp.edges {
            if let Some(v) = edge.from.get_var() {
                connected_vars.insert(v.clone());
            }
            if let Some(v) = edge.to.get_var() {
                connected_vars.insert(v.clone());
            }
        }
        for path in &bgp.paths {
            if let Some(v) = path.from.get_var() {
                connected_vars.insert(v.clone());
            }
            if let Some(v) = path.to.get_var() {
                connected_vars.insert(v.clone());
            }
        }
        for v in all_nodes {
            if !connected_vars.contains(&v) {
                bgp.add_disjoint_var(v);
            }
        }
        bgp
    }

    /// Parses comma-separated `MATCH` items: plain linear graph patterns and/or
    /// `GRAPH <graph> [AS <alias>] { ... }` scoped blocks.
    fn parse_match_op(&mut self) -> Result<Op, String> {
        let mut parts: Vec<Op> = Vec::new();
        let mut cur_bgp: Option<(OpBasicGraphPattern, HashSet<Var>)> = None;

        loop {
            if self.is_ident_ci("GRAPH") {
                if let Some((bgp, nodes)) = cur_bgp.take() {
                    parts.push(Op::bgp(Self::finalize_bgp(bgp, nodes)));
                }
                parts.push(self.parse_graph_block()?);
            } else {
                let (bgp, nodes) =
                    cur_bgp.get_or_insert_with(|| (OpBasicGraphPattern::new(), HashSet::new()));
                self.parse_linear_pattern(bgp, nodes)?;
            }

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }

        if let Some((bgp, nodes)) = cur_bgp.take() {
            parts.push(Op::bgp(Self::finalize_bgp(bgp, nodes)));
        }

        match parts.len() {
            0 => Ok(Op::unit_table()),
            1 => Ok(parts.pop().unwrap()),
            _ => Ok(Op::Sequence(parts)),
        }
    }

    fn parse_linear_pattern(
        &mut self,
        bgp: &mut OpBasicGraphPattern,
        all_nodes: &mut HashSet<Var>,
    ) -> Result<(), String> {
        let mut current_node = self.parse_node(bgp)?;
        if let Some(v) = current_node.get_var() {
            all_nodes.insert(v.clone());
        }

        while self.is_edge_start() || self.is_path_start() {
            if self.is_path_start() {
                current_node = self.parse_path_pattern(current_node, bgp)?;
            } else {
                current_node = self.parse_edge_pattern(current_node, bgp)?;
            }
            if let Some(v) = current_node.get_var() {
                all_nodes.insert(v.clone());
            }
        }

        Ok(())
    }

    // ==================== MillenniumDB MQL RPQ Parser (=[...]=>(?b) / <=[...]=(?a)) ====================

    fn parse_path_pattern(
        &mut self,
        left_node: VarOr<NodeId>,
        bgp: &mut OpBasicGraphPattern,
    ) -> Result<VarOr<NodeId>, String> {
        let outgoing = match self.advance().kind {
            TokenKind::EqBracket => true,
            TokenKind::LeftArrowEqBracket => false,
            other => {
                return Err(format!(
                    "Expected '=[' or '<=[' starting path pattern, found {:?}",
                    other
                ));
            }
        };

        // 1. Optional GQL/MQL path semantic:
        //    (ANY | ALL) [SHORTEST] [WALKS | TRAILS | SIMPLE | ACYCLIC]
        //  | SHORTEST <k> [GROUPS] [WALKS | TRAILS | SIMPLE | ACYCLIC]
        //  | (WALKS | TRAILS | SIMPLE | ACYCLIC)
        let mode = self.parse_path_mode()?;

        // 2. Optional path variable `?p`
        let path_var = match self.peek_kind().clone() {
            TokenKind::Variable(name) if !name.is_empty() => {
                self.advance();
                Some(self.var_mgr.get_or_create_var(&name, VarType::Path))
            }
            _ => None,
        };

        // 3. Regular Path Expression
        let expr = self.parse_rpq_alt()?;

        // 4. Closing delimiter: `]=>` for outgoing, `]=` for incoming
        if outgoing {
            self.expect(&TokenKind::BracketEqArrow)?;
        } else {
            self.expect(&TokenKind::BracketEq)?;
        }

        // 5. Right-hand target node
        let right_node = self.parse_node(bgp)?;
        let (from, to) = if outgoing {
            (left_node, right_node.clone())
        } else {
            (right_node.clone(), left_node)
        };

        bgp.paths
            .push(PathPattern::new(from, to, path_var, mode, expr));
        Ok(right_node)
    }

    fn try_parse_path_restrictor(&mut self) -> Option<PathRestrictor> {
        let restrictor = match self.peek_kind() {
            TokenKind::Ident(s)
                if s.eq_ignore_ascii_case("WALKS") || s.eq_ignore_ascii_case("WALK") =>
            {
                PathRestrictor::Walks
            }
            TokenKind::Ident(s)
                if s.eq_ignore_ascii_case("TRAILS") || s.eq_ignore_ascii_case("TRAIL") =>
            {
                PathRestrictor::Trails
            }
            TokenKind::Ident(s) if s.eq_ignore_ascii_case("SIMPLE") => PathRestrictor::Simple,
            TokenKind::Ident(s) if s.eq_ignore_ascii_case("ACYCLIC") => PathRestrictor::Acyclic,
            _ => return None,
        };
        self.advance();
        Some(restrictor)
    }

    fn parse_path_mode(&mut self) -> Result<PathMode, String> {
        let selector = match self.peek_kind() {
            TokenKind::Ident(s) if s.eq_ignore_ascii_case("ANY") => {
                self.advance();
                if matches!(self.peek_kind(), TokenKind::Ident(s2) if s2.eq_ignore_ascii_case("SHORTEST"))
                {
                    self.advance();
                    PathSelector::AnyShortest
                } else {
                    PathSelector::Any
                }
            }
            TokenKind::All => {
                self.advance();
                if matches!(self.peek_kind(), TokenKind::Ident(s2) if s2.eq_ignore_ascii_case("SHORTEST"))
                {
                    self.advance();
                    PathSelector::AllShortest
                } else {
                    PathSelector::All
                }
            }
            TokenKind::Ident(s) if s.eq_ignore_ascii_case("SHORTEST") => {
                self.advance();
                let tok = self.peek().clone();
                let k = match tok.kind {
                    TokenKind::Integer(n) if n >= 1 => {
                        self.advance();
                        n as u64
                    }
                    TokenKind::Integer(n) => {
                        return Err(format!(
                            "SHORTEST k requires k >= 1, got {} at line {}, col {}",
                            n, tok.span.line, tok.span.col
                        ));
                    }
                    other => {
                        return Err(format!(
                            "Expected positive integer k after 'SHORTEST' in path pattern, found {:?} at line {}, col {}",
                            other, tok.span.line, tok.span.col
                        ));
                    }
                };
                if matches!(self.peek_kind(), TokenKind::Group)
                    || matches!(
                        self.peek_kind(),
                        TokenKind::Ident(s2) if s2.eq_ignore_ascii_case("GROUPS")
                    )
                {
                    self.advance();
                    PathSelector::ShortestKGroups(k)
                } else {
                    PathSelector::ShortestK(k)
                }
            }
            _ => {
                if let Some(restrictor) = self.try_parse_path_restrictor() {
                    return Ok(PathMode::new(PathSelector::Any, restrictor));
                }
                return Ok(PathMode::ANY);
            }
        };

        let restrictor = self
            .try_parse_path_restrictor()
            .unwrap_or(PathRestrictor::Walks);

        if selector == PathSelector::All && restrictor == PathRestrictor::Walks {
            return Err(
                "ALL WALKS path semantic is not allowed (use ALL TRAILS, ALL SIMPLE, ALL ACYCLIC, or ALL SHORTEST WALKS)"
                    .to_string(),
            );
        }

        Ok(PathMode::new(selector, restrictor))
    }

    fn parse_rpq_alt(&mut self) -> Result<PathExpr, String> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(format!(
                "Maximum query nesting depth ({MAX_PARSE_DEPTH}) exceeded"
            ));
        }
        self.depth += 1;
        let res = (|| {
            let mut branches = vec![self.parse_rpq_seq()?];
            while *self.peek_kind() == TokenKind::Pipe {
                self.advance();
                branches.push(self.parse_rpq_seq()?);
            }
            if branches.len() == 1 {
                Ok(branches.pop().unwrap())
            } else {
                Ok(PathExpr::Alt(branches))
            }
        })();
        self.depth -= 1;
        res
    }

    fn parse_rpq_seq(&mut self) -> Result<PathExpr, String> {
        let mut parts = vec![self.parse_rpq_postfix()?];
        while *self.peek_kind() == TokenKind::Slash {
            self.advance();
            parts.push(self.parse_rpq_postfix()?);
        }
        if parts.len() == 1 {
            Ok(parts.pop().unwrap())
        } else {
            Ok(PathExpr::Seq(parts))
        }
    }

    fn parse_rpq_postfix(&mut self) -> Result<PathExpr, String> {
        let mut expr = self.parse_rpq_atom()?;
        loop {
            match self.peek_kind() {
                TokenKind::Star => {
                    self.advance();
                    expr = PathExpr::Repeat {
                        inner: Box::new(expr),
                        min: 0,
                        max: None,
                    };
                }
                TokenKind::Plus => {
                    self.advance();
                    expr = PathExpr::Repeat {
                        inner: Box::new(expr),
                        min: 1,
                        max: None,
                    };
                }
                TokenKind::Variable(s) if s.is_empty() => {
                    // Bare `?` quantifier (0 or 1)
                    self.advance();
                    expr = PathExpr::Repeat {
                        inner: Box::new(expr),
                        min: 0,
                        max: Some(1),
                    };
                }
                TokenKind::LBrace => {
                    self.advance(); // consume '{'
                    let min_tok = self.advance().clone();
                    let min = match min_tok.kind {
                        TokenKind::Integer(i) if i >= 0 && i <= u16::MAX as i64 => i as u32,
                        TokenKind::Integer(i) => {
                            return Err(format!(
                                "RPQ bound min ({}) must be between 0 and {}",
                                i,
                                u16::MAX
                            ));
                        }
                        other => {
                            return Err(format!(
                                "Expected non-negative integer in RPQ bound '{{min,max}}', found {:?}",
                                other
                            ));
                        }
                    };
                    let max = if *self.peek_kind() == TokenKind::Comma {
                        self.advance();
                        if *self.peek_kind() == TokenKind::RBrace {
                            None
                        } else {
                            let max_tok = self.advance().clone();
                            match max_tok.kind {
                                TokenKind::Integer(i) if i >= 0 && i <= u16::MAX as i64 => {
                                    let m = i as u32;
                                    if m < min {
                                        return Err(format!(
                                            "RPQ bound max ({}) cannot be less than min ({})",
                                            m, min
                                        ));
                                    }
                                    Some(m)
                                }
                                TokenKind::Integer(i) => {
                                    return Err(format!(
                                        "RPQ bound max ({}) must be between 0 and {}",
                                        i,
                                        u16::MAX
                                    ));
                                }
                                other => {
                                    return Err(format!(
                                        "Expected non-negative integer max in RPQ bound, found {:?}",
                                        other
                                    ));
                                }
                            }
                        }
                    } else {
                        Some(min)
                    };
                    self.expect(&TokenKind::RBrace)?;
                    expr = PathExpr::Repeat {
                        inner: Box::new(expr),
                        min,
                        max,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_rpq_atom(&mut self) -> Result<PathExpr, String> {
        let mut inverse = false;
        while *self.peek_kind() == TokenKind::Caret {
            self.advance();
            inverse = !inverse;
        }

        match self.peek_kind().clone() {
            TokenKind::Label(label) => {
                self.advance();
                if label == "_" {
                    Ok(PathExpr::Wildcard { inverse })
                } else {
                    Ok(PathExpr::Label { label, inverse })
                }
            }
            TokenKind::Colon => {
                self.advance();
                match self.advance().kind.clone() {
                    TokenKind::Ident(label) | TokenKind::Label(label) => {
                        if label == "_" {
                            Ok(PathExpr::Wildcard { inverse })
                        } else {
                            Ok(PathExpr::Label { label, inverse })
                        }
                    }
                    other => Err(format!(
                        "Expected edge label or '_' after ':' in RPQ, found {:?}",
                        other
                    )),
                }
            }
            TokenKind::LPar => {
                self.advance();
                let inner = self.parse_rpq_alt()?;
                self.expect(&TokenKind::RPar)?;
                Ok(if inverse { inner.invert() } else { inner })
            }
            other => Err(format!(
                "Expected ':Label', ':_', '^:Label', '^:_', or '(' in RPQ expression, found {:?}",
                other
            )),
        }
    }

    fn parse_node(&mut self, bgp: &mut OpBasicGraphPattern) -> Result<VarOr<NodeId>, String> {
        self.expect(&TokenKind::LPar)?;

        let node_target: VarOr<NodeId> = match self.peek_kind().clone() {
            TokenKind::Variable(name) => {
                self.advance();
                let var = self.var_mgr.get_or_create_var(&name, VarType::Node);
                VarOr::Var(var)
            }
            TokenKind::Ident(name) => {
                self.advance();
                let graph_id = self.catalog.as_ref().map_or(0, |c| c.graph_id);
                // In MQL grammar: fixedNode: identifier | NODE_NUM | UUID | HEX | STRING;
                // An identifier without '?' is a fixed node name (String or uint64 _n<u64>)!
                if let Some(id_str) = name.strip_prefix("_n")
                    && !id_str.is_empty()
                    && id_str.bytes().all(|b| b.is_ascii_digit())
                {
                    let id = id_str.parse::<u64>().map_err(|_| {
                        format!(
                            "Invalid uint64 node name '{}': value exceeds u64::MAX ({})",
                            name,
                            u64::MAX
                        )
                    })?;
                    if let Some(catalog) = &self.catalog {
                        match catalog.get_node_by_uint64(id) {
                            Ok(Some(nid)) => VarOr::Term(nid),
                            Ok(None) => {
                                return Err(format!("Fixed node '{}' not found in database", name));
                            }
                            Err(e) => {
                                return Err(format!(
                                    "Catalog error resolving node '{}': {}",
                                    name, e
                                ));
                            }
                        }
                    } else {
                        VarOr::Term(NodeId::new(id, graph_id))
                    }
                } else if let Some(catalog) = &self.catalog {
                    match catalog.get_node(&name) {
                        Ok(Some(nid)) => VarOr::Term(nid),
                        Ok(None) => {
                            return Err(format!(
                                "Fixed node '{}' not found in database. Note: Variables must begin with '?' (e.g. '?{}')",
                                name, name
                            ));
                        }
                        Err(e) => {
                            return Err(format!("Catalog error resolving node '{}': {}", name, e));
                        }
                    }
                } else {
                    return Err(format!(
                        "Identifier '{}' without '?' is treated as a fixed node name, but no catalog is available. Note: Variables must begin with '?' (e.g. '?{}')",
                        name, name
                    ));
                }
            }
            TokenKind::String(name) => {
                self.advance();
                if let Some(catalog) = &self.catalog {
                    match catalog.get_node(&name) {
                        Ok(Some(nid)) => VarOr::Term(nid),
                        Ok(None) => {
                            return Err(format!("Fixed node '\"{}\"' not found in database", name));
                        }
                        Err(e) => {
                            return Err(format!(
                                "Catalog error resolving node '\"{}\"': {}",
                                name, e
                            ));
                        }
                    }
                } else {
                    return Err(format!(
                        "Fixed node '\"{}\"' requires a catalog to resolve",
                        name
                    ));
                }
            }
            TokenKind::Hex(hex_str) => {
                self.advance();
                if let Some(catalog) = &self.catalog {
                    match catalog.get_node_by_hex(&hex_str) {
                        Ok(Some(nid)) => VarOr::Term(nid),
                        Ok(None) => {
                            return Err(format!("Fixed node '{}' not found in database", hex_str));
                        }
                        Err(e) => {
                            return Err(format!(
                                "Catalog error resolving node '{}': {}",
                                hex_str, e
                            ));
                        }
                    }
                } else {
                    return Err(format!(
                        "Fixed node '{}' requires a catalog to resolve",
                        hex_str
                    ));
                }
            }
            TokenKind::Uuid(uuid_str) => {
                self.advance();
                if let Some(catalog) = &self.catalog {
                    match catalog.get_node_by_uuid(&uuid_str) {
                        Ok(Some(nid)) => VarOr::Term(nid),
                        Ok(None) => {
                            return Err(format!("Fixed node '{}' not found in database", uuid_str));
                        }
                        Err(e) => {
                            return Err(format!(
                                "Catalog error resolving node '{}': {}",
                                uuid_str, e
                            ));
                        }
                    }
                } else {
                    return Err(format!(
                        "Fixed node '{}' requires a catalog to resolve",
                        uuid_str
                    ));
                }
            }
            TokenKind::Integer(id) => {
                self.advance();
                VarOr::Term(NodeId::new(id as u64, 0))
            }
            _ => {
                // Anonymous node
                let var = self.var_mgr.create_anonymous_var(VarType::Node);
                VarOr::Var(var)
            }
        };

        // Labels `:Label`
        loop {
            if let TokenKind::Label(name) = self.peek_kind().clone() {
                self.advance();
                bgp.add_node_label(node_target.clone(), name);
            } else if *self.peek_kind() == TokenKind::Colon {
                self.advance();
                match self.advance().kind.clone() {
                    TokenKind::Ident(name) | TokenKind::Label(name) => {
                        bgp.add_node_label(node_target.clone(), name);
                    }
                    other => {
                        return Err(format!(
                            "Expected label identifier after ':' but found {:?}",
                            other
                        ));
                    }
                }
            } else {
                break;
            }
        }

        // Optional properties `{ key: value, ... }`
        if *self.peek_kind() == TokenKind::LBrace {
            let props = self.parse_properties()?;
            for (k, v) in props {
                bgp.add_node_property(node_target.clone(), k, v);
            }
        }

        self.expect(&TokenKind::RPar)?;
        Ok(node_target)
    }

    fn parse_properties(&mut self) -> Result<Vec<(String, Value)>, String> {
        self.expect(&TokenKind::LBrace)?;
        let mut props = Vec::new();

        if *self.peek_kind() == TokenKind::RBrace {
            self.advance();
            return Ok(props);
        }

        loop {
            let key = match self.advance().kind.clone() {
                TokenKind::Ident(s) | TokenKind::PropertyKey(s) | TokenKind::String(s) => s,
                other => {
                    return Err(format!(
                        "Expected property key inside '{{...}}', found {:?}",
                        other
                    ));
                }
            };

            self.expect(&TokenKind::Colon)?;

            let val = self.parse_property_value(&key)?;
            props.push((key, val));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                if *self.peek_kind() == TokenKind::RBrace {
                    self.advance();
                    break;
                }
            } else if *self.peek_kind() == TokenKind::RBrace {
                self.advance();
                break;
            } else {
                let tok = self.peek();
                return Err(format!(
                    "Expected ',' or '}}' in properties at line {}, col {}, found {:?}",
                    tok.span.line, tok.span.col, tok.kind
                ));
            }
        }

        Ok(props)
    }

    fn parse_property_value(&mut self, key: &str) -> Result<Value, String> {
        let val_tok = self.advance().clone();
        match val_tok.kind {
            TokenKind::Integer(i) => Ok(Value::Int(i)),
            TokenKind::IntMinMagnitude => Err(int_min_magnitude_out_of_range(val_tok.span)),
            TokenKind::Float(f) => Ok(Value::Double(f)),
            TokenKind::String(s) => Ok(Value::string(s)),
            TokenKind::True => Ok(Value::Bool(true)),
            TokenKind::False => Ok(Value::Bool(false)),
            TokenKind::Null => Ok(Value::Null),
            TokenKind::LBracket => {
                let mut items = Vec::new();
                if *self.peek_kind() == TokenKind::RBracket {
                    self.advance();
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.parse_property_value(key)?);
                    if *self.peek_kind() == TokenKind::Comma {
                        self.advance();
                        if *self.peek_kind() == TokenKind::RBracket {
                            self.advance();
                            break;
                        }
                    } else {
                        self.expect(&TokenKind::RBracket)?;
                        break;
                    }
                }
                Ok(Value::List(items))
            }
            TokenKind::LBrace => {
                let mut map = std::collections::BTreeMap::new();
                if *self.peek_kind() == TokenKind::RBrace {
                    self.advance();
                    return Ok(Value::Dict(map));
                }
                loop {
                    let k = match self.advance().kind.clone() {
                        TokenKind::Ident(s) | TokenKind::PropertyKey(s) | TokenKind::String(s) => s,
                        other => {
                            return Err(format!(
                                "Expected dict key inside '{{...}}' for property '{}', found {:?}",
                                key, other
                            ));
                        }
                    };
                    self.expect(&TokenKind::Colon)?;
                    let v = self.parse_property_value(&k)?;
                    map.insert(k, v);
                    if *self.peek_kind() == TokenKind::Comma {
                        self.advance();
                        if *self.peek_kind() == TokenKind::RBrace {
                            self.advance();
                            break;
                        }
                    } else {
                        self.expect(&TokenKind::RBrace)?;
                        break;
                    }
                }
                Ok(Value::Dict(map))
            }
            TokenKind::Parameter(param_name) => {
                let Some(params) = self.params else {
                    return Err(format!(
                        "Parameter '${}' used in property '{}' without bound parameters",
                        param_name, key
                    ));
                };
                params.get(&param_name).cloned().ok_or_else(|| {
                    format!(
                        "Missing query parameter '${}' referenced in property '{}'",
                        param_name, key
                    )
                })
            }
            TokenKind::Minus => {
                // Check next token for negative number
                let next = self.advance().clone();
                match next.kind {
                    TokenKind::Integer(i) => Ok(Value::Int(-i)),
                    TokenKind::IntMinMagnitude => Ok(Value::Int(i64::MIN)),
                    TokenKind::Float(f) => Ok(Value::Double(-f)),
                    other => Err(format!(
                        "Expected number after '-' in property value, found {:?}",
                        other
                    )),
                }
            }
            TokenKind::Ident(name)
                if name.eq_ignore_ascii_case("decimal") && *self.peek_kind() == TokenKind::LPar =>
            {
                self.advance(); // consume '('
                let tok = self.advance().clone();
                let parsed = match tok.kind {
                    TokenKind::String(s) => Decimal::parse(&s),
                    TokenKind::Integer(i) => Decimal::from_int(i)
                        .ok_or_else(|| format!("'{}' is out of the decimal range", i)),
                    TokenKind::IntMinMagnitude => {
                        return Err(int_min_magnitude_out_of_range(tok.span));
                    }
                    TokenKind::Float(f) => Decimal::from_f64(f)
                        .ok_or_else(|| format!("'{}' is out of the decimal range", f)),
                    TokenKind::Minus => {
                        let next = self.advance().clone();
                        match next.kind {
                            TokenKind::Integer(i) => Decimal::from_int(-i)
                                .ok_or_else(|| format!("'{}' is out of the decimal range", -i)),
                            TokenKind::IntMinMagnitude => {
                                Decimal::from_int(i64::MIN).ok_or_else(|| {
                                    format!("'{}' is out of the decimal range", i64::MIN)
                                })
                            }
                            TokenKind::Float(f) => Decimal::from_f64(-f)
                                .ok_or_else(|| format!("'{}' is out of the decimal range", -f)),
                            other => {
                                return Err(format!(
                                    "Expected number after '-' inside {}(...) for property '{}', found {:?} at line {}, col {}",
                                    name, key, other, next.span.line, next.span.col
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(format!(
                            "Expected string or number literal inside {}(...) for property '{}', found {:?} at line {}, col {}",
                            name, key, other, tok.span.line, tok.span.col
                        ));
                    }
                };
                self.expect(&TokenKind::RPar)?;
                Ok(Value::Decimal(parsed.map_err(|msg| {
                    format!("Invalid {} literal for property '{}': {}", name, key, msg)
                })?))
            }
            TokenKind::Ident(name)
                if DateTime::is_temporal_type_name(&name)
                    && *self.peek_kind() == TokenKind::LPar =>
            {
                self.advance(); // consume '('
                let tok = self.peek().clone();
                let val_str = match tok.kind {
                    TokenKind::String(s) => {
                        self.advance();
                        s
                    }
                    other => {
                        return Err(format!(
                            "Expected string literal inside {}(...) for property '{}', found {:?} at line {}, col {}",
                            name, key, other, tok.span.line, tok.span.col
                        ));
                    }
                };
                self.expect(&TokenKind::RPar)?;
                let dt = DateTime::parse_typed(&name, &val_str)
                    .expect("temporal constructor checked above")
                    .map_err(|msg| {
                        format!(
                            "Invalid {} literal '{}' for property '{}': {}",
                            name, val_str, key, msg
                        )
                    })?;
                Ok(Value::DateTime(dt))
            }
            TokenKind::Tensor(value) => Ok(value),
            TokenKind::Ident(name)
                if *self.peek_kind() == TokenKind::LPar
                    && string_tensor_syntax_error(&name).is_some() =>
            {
                Err(format!(
                    "{} for property '{}' at line {}, col {}",
                    string_tensor_syntax_error(&name).expect("checked above"),
                    key,
                    val_tok.span.line,
                    val_tok.span.col
                ))
            }
            other => Err(format!(
                "Expected literal value for property '{}', found {:?}",
                key, other
            )),
        }
    }

    fn parse_edge_pattern(
        &mut self,
        left_node: VarOr<NodeId>,
        bgp: &mut OpBasicGraphPattern,
    ) -> Result<VarOr<NodeId>, String> {
        #[derive(PartialEq)]
        enum Direction {
            Outgoing,
            Incoming,
        }

        let direction;
        let mut edge_var = None;
        let mut edge_term = None;
        let mut edge_label = None;
        let mut edge_props = Vec::new();

        // 1. Check for shorthand arrows `->` or `<-`
        if *self.peek_kind() == TokenKind::ArrowRight {
            self.advance();
            direction = Direction::Outgoing;
        } else if *self.peek_kind() == TokenKind::ArrowLeft {
            self.advance();
            direction = Direction::Incoming;
        } else if *self.peek_kind() == TokenKind::DashBracket
            || (*self.peek_kind() == TokenKind::Minus
                && self.peek_next_kind() == Some(&TokenKind::LBracket))
        {
            // Outgoing edge `-[ ... ]->`
            direction = Direction::Outgoing;
            if *self.peek_kind() == TokenKind::DashBracket {
                self.advance();
            } else {
                self.advance(); // Minus
                self.advance(); // LBracket
            }

            self.parse_edge_inside(
                &mut edge_var,
                &mut edge_term,
                &mut edge_label,
                &mut edge_props,
            )?;

            // Expect `]->` or `]-` followed by `>`
            if *self.peek_kind() == TokenKind::BracketRightArrow {
                self.advance();
            } else if *self.peek_kind() == TokenKind::BracketDash {
                self.advance();
                self.expect(&TokenKind::Gt)?;
            } else if *self.peek_kind() == TokenKind::RBracket {
                self.advance();
                if *self.peek_kind() == TokenKind::ArrowRight {
                    self.advance();
                } else {
                    self.expect(&TokenKind::Minus)?;
                    self.expect(&TokenKind::Gt)?;
                }
            } else {
                let tok = self.peek();
                return Err(format!(
                    "Expected ']->' closing outgoing edge pattern at line {}, col {}, found {:?}",
                    tok.span.line, tok.span.col, tok.kind
                ));
            }
        } else if *self.peek_kind() == TokenKind::LeftArrowBracket {
            // Incoming edge `<-[ ... ]-`
            direction = Direction::Incoming;
            self.advance();

            self.parse_edge_inside(
                &mut edge_var,
                &mut edge_term,
                &mut edge_label,
                &mut edge_props,
            )?;

            // Expect `]-` or `]` followed by `-`
            if *self.peek_kind() == TokenKind::BracketDash {
                self.advance();
            } else if *self.peek_kind() == TokenKind::RBracket {
                self.advance();
                self.expect(&TokenKind::Minus)?;
            } else {
                let tok = self.peek();
                return Err(format!(
                    "Expected ']-' closing incoming edge pattern at line {}, col {}, found {:?}",
                    tok.span.line, tok.span.col, tok.kind
                ));
            }
        } else {
            let tok = self.peek();
            return Err(format!(
                "Expected edge pattern at line {}, col {}, found {:?}",
                tok.span.line, tok.span.col, tok.kind
            ));
        }

        // 2. Parse target node
        let right_node = self.parse_node(bgp)?;

        // 3. Assemble variables or terms
        let edge_v = if let Some(eid) = edge_term {
            VarOr::Term(eid)
        } else if let Some(ev) = edge_var {
            VarOr::Var(ev)
        } else {
            let ev = self.var_mgr.create_anonymous_var(VarType::Edge);
            VarOr::Var(ev)
        };
        let edge_l = edge_label.unwrap_or_else(|| {
            let lvar = self.var_mgr.create_anonymous_var(VarType::Label);
            VarOr::Var(lvar)
        });

        // 4. Attach edge properties
        for (k, v) in edge_props {
            bgp.add_edge_property(edge_v.clone(), k, v);
        }

        // 5. Connect edge
        match direction {
            Direction::Outgoing => {
                bgp.add_edge(left_node, right_node.clone(), edge_l, edge_v);
            }
            Direction::Incoming => {
                bgp.add_edge(right_node.clone(), left_node, edge_l, edge_v);
            }
        }

        Ok(right_node)
    }

    fn parse_edge_inside(
        &mut self,
        edge_var: &mut Option<Var>,
        edge_term: &mut Option<EdgeId>,
        edge_label: &mut Option<VarOr<String>>,
        edge_props: &mut Vec<(String, Value)>,
    ) -> Result<(), String> {
        // Variable or fixed edge ID
        match self.peek_kind().clone() {
            TokenKind::Variable(name) => {
                self.advance();
                *edge_var = Some(self.var_mgr.get_or_create_var(&name, VarType::Edge));
            }
            TokenKind::Ident(name) => {
                self.advance();
                let graph_id = self.catalog.as_ref().map_or(0, |c| c.graph_id);
                if let Some(id_str) = name.strip_prefix("_e") {
                    let id = id_str
                        .parse::<u64>()
                        .map_err(|_| format!("Invalid edge ID: {}", name))?;
                    *edge_term = Some(EdgeId::new(id, graph_id));
                } else {
                    return Err(format!(
                        "Edge variables must begin with '?' (e.g. '?{}'). Found identifier '{}'",
                        name, name
                    ));
                }
            }
            _ => {}
        }

        // Optional label: `:Label` or `:?label`
        if let TokenKind::Label(name) = self.peek_kind().clone() {
            self.advance();
            *edge_label = Some(VarOr::Term(name));
        } else if *self.peek_kind() == TokenKind::Colon {
            self.advance();
            match self.peek_kind().clone() {
                TokenKind::Variable(name) => {
                    self.advance();
                    let lvar = self.var_mgr.get_or_create_var(&name, VarType::Label);
                    *edge_label = Some(VarOr::Var(lvar));
                }
                TokenKind::Ident(name) | TokenKind::Label(name) => {
                    self.advance();
                    *edge_label = Some(VarOr::Term(name));
                }
                other => {
                    return Err(format!(
                        "Expected edge label or variable after ':' but found {:?}",
                        other
                    ));
                }
            }
        }

        // Optional properties
        if *self.peek_kind() == TokenKind::LBrace {
            *edge_props = self.parse_properties()?;
        }

        Ok(())
    }

    fn parse_let_bindings(&mut self) -> Result<Vec<(Var, LogicalExpr)>, String> {
        let mut bindings = Vec::new();
        loop {
            let var_name = match self.advance().kind {
                TokenKind::Variable(name) => name,
                other => {
                    return Err(format!(
                        "Expected variable '?name' after LET, found {:?}",
                        other
                    ));
                }
            };
            self.expect(&TokenKind::Eq)?;
            let expr = self.parse_expr()?;
            let vt = match &expr {
                LogicalExpr::Literal(Value::Node(_)) => VarType::Node,
                LogicalExpr::Literal(Value::Edge(_)) => VarType::Edge,
                _ => VarType::Variant,
            };
            let var = self.var_mgr.get_or_create_var(&var_name, vt);
            bindings.push((var, expr));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }
        Ok(bindings)
    }

    fn parse_order_by(&mut self) -> Result<Vec<(LogicalExpr, bool)>, String> {
        self.expect(&TokenKind::Order)?;
        self.expect(&TokenKind::By)?;

        let mut items = Vec::new();
        loop {
            let expr = self.parse_expr()?;
            let asc = if *self.peek_kind() == TokenKind::Desc {
                self.advance();
                false
            } else {
                if *self.peek_kind() == TokenKind::Asc {
                    self.advance();
                }
                true
            };

            items.push((expr, asc));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }

        Ok(items)
    }

    fn build_star_projection(
        &mut self,
        current_op: &Op,
        extra_exprs: &[LogicalExpr],
    ) -> Vec<(LogicalExpr, Var)> {
        let mut sorted_vars: Vec<Var> = current_op
            .get_all_vars()
            .into_iter()
            .filter(|v| !v.is_anonymous())
            .collect();
        sorted_vars.sort_by_key(|v| v.id);

        let mut projection: Vec<(LogicalExpr, Var)> = sorted_vars
            .into_iter()
            .map(|v| (LogicalExpr::Var(v.clone()), v))
            .collect();

        let mut derived_exprs = current_op.get_all_derived_exprs();
        for expr in extra_exprs {
            expr.collect_derived_exprs(&mut derived_exprs);
        }

        for derived in derived_exprs {
            match derived {
                DerivedExpr::Property { var, key } => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let prop_name = format!("{}.{}", var.name, key);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&prop_name, VarType::Unassigned);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((LogicalExpr::Property { var, key }, out_var));
                    }
                }
                DerivedExpr::Labels(var) => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let labels_name = format!(".LABELS({})", var);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&labels_name, VarType::Variant);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((
                            LogicalExpr::Labels(Box::new(LogicalExpr::Var(var))),
                            out_var,
                        ));
                    }
                }
                DerivedExpr::Properties(var) => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let props_name = format!(".PROPERTIES({})", var);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&props_name, VarType::Variant);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((
                            LogicalExpr::Properties(Box::new(LogicalExpr::Var(var))),
                            out_var,
                        ));
                    }
                }
                DerivedExpr::QualifiedProperty { var, graph, key } => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let prop_name = format!("{}@{}.{}", var.name, graph, key);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&prop_name, VarType::Unassigned);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((
                            LogicalExpr::QualifiedProperty {
                                target: Box::new(LogicalExpr::Var(var)),
                                graph,
                                key,
                            },
                            out_var,
                        ));
                    }
                }
                DerivedExpr::QualifiedLabels { var, graph } => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let labels_name = format!(".LABELS({}@{})", var, graph);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&labels_name, VarType::Variant);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((
                            LogicalExpr::Labels(Box::new(LogicalExpr::Qualified {
                                target: Box::new(LogicalExpr::Var(var)),
                                graph,
                            })),
                            out_var,
                        ));
                    }
                }
                DerivedExpr::QualifiedProperties { var, graph } => {
                    if var.is_anonymous() {
                        continue;
                    }
                    let props_name = format!(".PROPERTIES({}@{})", var, graph);
                    let out_var = self
                        .var_mgr
                        .get_or_create_var(&props_name, VarType::Variant);
                    if !projection.iter().any(|(_, v)| v == &out_var) {
                        projection.push((
                            LogicalExpr::Properties(Box::new(LogicalExpr::Qualified {
                                target: Box::new(LogicalExpr::Var(var)),
                                graph,
                            })),
                            out_var,
                        ));
                    }
                }
            }
        }

        projection
    }

    fn parse_return_items(&mut self) -> Result<Vec<(LogicalExpr, Var)>, String> {
        let mut projection = Vec::new();
        loop {
            let expr = self.parse_expr()?;

            let out_var = if *self.peek_kind() == TokenKind::As {
                self.advance();
                match self.advance().kind {
                    TokenKind::Variable(name) => self.var_mgr.create_var(name, VarType::Variant),
                    TokenKind::Ident(name) => {
                        return Err(format!(
                            "Return alias must be a variable starting with '?' (e.g. 'AS ?{}')",
                            name
                        ));
                    }
                    other => {
                        return Err(format!(
                            "Expected variable alias after 'AS', found {:?}",
                            other
                        ));
                    }
                }
            } else {
                match &expr {
                    LogicalExpr::Var(v) => v.clone(),
                    LogicalExpr::Property { var, key } => {
                        let name = format!("{}.{}", var.name, key);
                        self.var_mgr.get_or_create_var(&name, VarType::Unassigned)
                    }
                    _ => self.var_mgr.create_anonymous_var(VarType::Variant),
                }
            };

            projection.push((expr, out_var));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }

        Ok(projection)
    }

    fn parse_limit_offset(&mut self) -> Result<(Option<u64>, Option<u64>), String> {
        let mut limit = None;
        let mut offset = None;

        loop {
            if *self.peek_kind() == TokenKind::Limit {
                self.advance();
                let tok = self.advance().clone();
                match tok.kind {
                    TokenKind::Integer(i) if i >= 0 => limit = Some(i as u64),
                    TokenKind::IntMinMagnitude => {
                        return Err(int_min_magnitude_out_of_range(tok.span));
                    }
                    TokenKind::Parameter(param_name) => {
                        let val = self.params.and_then(|p| p.get(&param_name)).ok_or_else(
                            || {
                                format!(
                                    "Missing query parameter '${}' after LIMIT at line {}, col {}",
                                    param_name, tok.span.line, tok.span.col
                                )
                            },
                        )?;
                        match val {
                            Value::Int(i) if *i >= 0 => limit = Some(*i as u64),
                            other => {
                                return Err(format!(
                                    "Expected non-negative integer for parameter '${}' after LIMIT, found {:?}",
                                    param_name, other
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(format!(
                            "Expected non-negative integer after LIMIT at line {}, col {}, found {:?}",
                            tok.span.line, tok.span.col, other
                        ));
                    }
                }
            } else if *self.peek_kind() == TokenKind::Offset
                || matches!(self.peek_kind(), TokenKind::Ident(s) if s.eq_ignore_ascii_case("SKIP"))
            {
                self.advance();
                let tok = self.advance().clone();
                match tok.kind {
                    TokenKind::Integer(i) if i >= 0 => offset = Some(i as u64),
                    TokenKind::IntMinMagnitude => {
                        return Err(int_min_magnitude_out_of_range(tok.span));
                    }
                    TokenKind::Parameter(param_name) => {
                        let val = self
                            .params
                            .and_then(|p| p.get(&param_name))
                            .ok_or_else(|| {
                                format!(
                                    "Missing query parameter '${}' after OFFSET/SKIP at line {}, col {}",
                                    param_name, tok.span.line, tok.span.col
                                )
                            })?;
                        match val {
                            Value::Int(i) if *i >= 0 => offset = Some(*i as u64),
                            other => {
                                return Err(format!(
                                    "Expected non-negative integer for parameter '${}' after OFFSET/SKIP, found {:?}",
                                    param_name, other
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(format!(
                            "Expected non-negative integer after OFFSET/SKIP at line {}, col {}, found {:?}",
                            tok.span.line, tok.span.col, other
                        ));
                    }
                }
            } else {
                break;
            }
        }

        Ok((limit, offset))
    }

    // ==================== Update Clause Parsers ====================

    fn parse_insert_clause(&mut self, actions: &mut Vec<UpdateAction>) -> Result<(), String> {
        loop {
            let mut left = self.parse_insert_node(actions)?;
            while self.is_edge_start() {
                left = self.parse_insert_edge_and_node(left, actions)?;
            }
            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_insert_node(
        &mut self,
        actions: &mut Vec<UpdateAction>,
    ) -> Result<InsertNodeTarget, String> {
        self.expect(&TokenKind::LPar)?;

        let target = match self.peek_kind().clone() {
            TokenKind::Variable(name) => {
                self.advance();
                InsertNodeTarget::Var(self.var_mgr.get_or_create_var(&name, VarType::Node))
            }
            TokenKind::Ident(name) => {
                self.advance();
                if let Some(id_str) = name.strip_prefix("_n") {
                    if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(format!(
                            "Invalid uint64 node identifier '{}': expected '_n<uint64>'",
                            name
                        ));
                    }
                    let id = id_str.parse::<u64>().map_err(|_| {
                        format!(
                            "uint64 node identifier '{}' overflows u64 range (0..={})",
                            name,
                            u64::MAX
                        )
                    })?;
                    InsertNodeTarget::Named(NodeName::Uint64(id))
                } else {
                    InsertNodeTarget::Named(NodeName::String(name))
                }
            }
            TokenKind::String(name) => {
                self.advance();
                InsertNodeTarget::Named(NodeName::String(name))
            }
            TokenKind::Hex(hex_str) => {
                self.advance();
                let name = NodeName::hex_from_str(&hex_str).map_err(|e| e.to_string())?;
                InsertNodeTarget::Named(name)
            }
            TokenKind::Uuid(uuid_str) => {
                self.advance();
                let name = NodeName::uuid_from_str(&uuid_str).map_err(|e| e.to_string())?;
                InsertNodeTarget::Named(name)
            }
            _ => {
                // Use an anonymous variable so chained edges in the same INSERT reuse this node
                let anon = self.var_mgr.create_anonymous_var(VarType::Node);
                InsertNodeTarget::Var(anon)
            }
        };

        let mut labels = Vec::new();
        loop {
            if let TokenKind::Label(name) = self.peek_kind().clone() {
                self.advance();
                labels.push(name);
            } else if *self.peek_kind() == TokenKind::Colon {
                self.advance();
                match self.advance().kind.clone() {
                    TokenKind::Ident(name) | TokenKind::Label(name) => labels.push(name),
                    other => {
                        return Err(format!(
                            "Expected label identifier after ':' in INSERT, found {:?}",
                            other
                        ));
                    }
                }
            } else {
                break;
            }
        }

        let properties = if *self.peek_kind() == TokenKind::LBrace {
            self.parse_expr_properties()?
        } else {
            Vec::new()
        };

        self.expect(&TokenKind::RPar)?;

        actions.push(UpdateAction::InsertNode {
            target: target.clone(),
            labels,
            properties,
        });

        Ok(target)
    }

    fn parse_insert_edge_and_node(
        &mut self,
        left_node: InsertNodeTarget,
        actions: &mut Vec<UpdateAction>,
    ) -> Result<InsertNodeTarget, String> {
        let mut edge_var: Option<Var> = None;
        let mut edge_label: Option<String> = None;
        let mut edge_props: Vec<(String, LogicalExpr)> = Vec::new();
        let outgoing: bool;

        if *self.peek_kind() == TokenKind::DashBracket {
            self.advance();
            self.parse_insert_edge_inside(&mut edge_var, &mut edge_label, &mut edge_props)?;
            if *self.peek_kind() == TokenKind::BracketRightArrow {
                self.advance();
                outgoing = true;
            } else if *self.peek_kind() == TokenKind::RBracket {
                self.advance();
                self.expect(&TokenKind::ArrowRight)?;
                outgoing = true;
            } else {
                return Err(format!(
                    "Expected ']->' closing outgoing edge in INSERT, found {:?}",
                    self.peek_kind()
                ));
            }
        } else if *self.peek_kind() == TokenKind::LeftArrowBracket {
            self.advance();
            self.parse_insert_edge_inside(&mut edge_var, &mut edge_label, &mut edge_props)?;
            if *self.peek_kind() == TokenKind::BracketDash {
                self.advance();
                outgoing = false;
            } else if *self.peek_kind() == TokenKind::RBracket {
                self.advance();
                self.expect(&TokenKind::Minus)?;
                outgoing = false;
            } else {
                return Err(format!(
                    "Expected ']-' closing incoming edge in INSERT, found {:?}",
                    self.peek_kind()
                ));
            }
        } else {
            let tok = self.peek();
            return Err(format!(
                "Edges in INSERT require a label (e.g. '-[:Label]->') at line {}, col {}, found {:?}",
                tok.span.line, tok.span.col, tok.kind
            ));
        }

        let label = edge_label.ok_or_else(|| {
            "Edges in INSERT must specify a label (e.g. '-[:Knows]->')".to_string()
        })?;

        let right_node = self.parse_insert_node(actions)?;
        let (from, to) = if outgoing {
            (left_node, right_node.clone())
        } else {
            (right_node.clone(), left_node)
        };

        actions.push(UpdateAction::InsertEdge {
            from,
            to,
            label,
            edge_var,
            properties: edge_props,
        });

        Ok(right_node)
    }

    fn parse_insert_edge_inside(
        &mut self,
        edge_var: &mut Option<Var>,
        edge_label: &mut Option<String>,
        edge_props: &mut Vec<(String, LogicalExpr)>,
    ) -> Result<(), String> {
        if let TokenKind::Variable(name) = self.peek_kind().clone() {
            self.advance();
            *edge_var = Some(self.var_mgr.get_or_create_var(&name, VarType::Edge));
        }

        if let TokenKind::Label(name) = self.peek_kind().clone() {
            self.advance();
            *edge_label = Some(name);
        } else if *self.peek_kind() == TokenKind::Colon {
            self.advance();
            match self.advance().kind.clone() {
                TokenKind::Ident(name) | TokenKind::Label(name) => {
                    *edge_label = Some(name);
                }
                other => {
                    return Err(format!(
                        "Expected edge label identifier after ':' in INSERT, found {:?}",
                        other
                    ));
                }
            }
        }

        if *self.peek_kind() == TokenKind::LBrace {
            *edge_props = self.parse_expr_properties()?;
        }

        Ok(())
    }

    fn parse_expr_properties(&mut self) -> Result<Vec<(String, LogicalExpr)>, String> {
        self.expect(&TokenKind::LBrace)?;
        let mut props = Vec::new();
        if *self.peek_kind() == TokenKind::RBrace {
            self.advance();
            return Ok(props);
        }

        loop {
            let key = match self.advance().kind.clone() {
                TokenKind::Ident(s) | TokenKind::PropertyKey(s) | TokenKind::String(s) => s,
                other => {
                    return Err(format!(
                        "Expected property key inside '{{...}}', found {:?}",
                        other
                    ));
                }
            };
            self.expect(&TokenKind::Colon)?;
            let expr = self.parse_expr()?;
            props.push((key, expr));

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                if *self.peek_kind() == TokenKind::RBrace {
                    self.advance();
                    break;
                }
            } else {
                self.expect(&TokenKind::RBrace)?;
                break;
            }
        }
        Ok(props)
    }

    fn parse_set_clause(&mut self, actions: &mut Vec<UpdateAction>) -> Result<(), String> {
        loop {
            let tok = self.advance().clone();
            let var = match tok.kind {
                TokenKind::Variable(name) => {
                    self.var_mgr.get_or_create_var(&name, VarType::Variant)
                }
                other => {
                    return Err(format!(
                        "Expected variable '?var' in SET at line {}, col {}, found {:?}",
                        tok.span.line, tok.span.col, other
                    ));
                }
            };

            match self.peek_kind().clone() {
                TokenKind::PropertyKey(key) => {
                    self.advance();
                    self.expect(&TokenKind::Eq)?;
                    let value = ExprParser::with_catalog(
                        &self.tokens,
                        &mut self.pos,
                        self.var_mgr,
                        self.catalog.as_deref(),
                    )
                    .parse(0)?;
                    actions.push(UpdateAction::SetProperty {
                        target: var,
                        key,
                        value,
                    });
                }
                TokenKind::Dot => {
                    self.advance();
                    let key = match self.advance().kind.clone() {
                        TokenKind::Ident(k) | TokenKind::PropertyKey(k) => k,
                        other => {
                            return Err(format!(
                                "Expected property key after '.' in SET, found {:?}",
                                other
                            ));
                        }
                    };
                    self.expect(&TokenKind::Eq)?;
                    let value = ExprParser::with_catalog(
                        &self.tokens,
                        &mut self.pos,
                        self.var_mgr,
                        self.catalog.as_deref(),
                    )
                    .parse(0)?;
                    actions.push(UpdateAction::SetProperty {
                        target: var,
                        key,
                        value,
                    });
                }
                TokenKind::Label(_) | TokenKind::Colon => {
                    let mut added_any = false;
                    loop {
                        if let TokenKind::Label(label) = self.peek_kind().clone() {
                            self.advance();
                            actions.push(UpdateAction::SetLabel {
                                target: var.clone(),
                                label,
                            });
                            added_any = true;
                        } else if *self.peek_kind() == TokenKind::Colon {
                            self.advance();
                            match self.advance().kind.clone() {
                                TokenKind::Ident(label) | TokenKind::Label(label) => {
                                    actions.push(UpdateAction::SetLabel {
                                        target: var.clone(),
                                        label,
                                    });
                                    added_any = true;
                                }
                                other => {
                                    return Err(format!(
                                        "Expected label identifier after ':' in SET, found {:?}",
                                        other
                                    ));
                                }
                            }
                        } else {
                            break;
                        }
                    }
                    if !added_any {
                        return Err("Expected label after ':' in SET".to_string());
                    }
                }
                other => {
                    return Err(format!(
                        "Expected '.property = expr' or ':Label' after '{}' in SET, found {:?}",
                        var, other
                    ));
                }
            }

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_remove_clause(&mut self, actions: &mut Vec<UpdateAction>) -> Result<(), String> {
        loop {
            let tok = self.advance().clone();
            let var = match tok.kind {
                TokenKind::Variable(name) => {
                    self.var_mgr.get_or_create_var(&name, VarType::Variant)
                }
                other => {
                    return Err(format!(
                        "Expected variable '?var' in REMOVE at line {}, col {}, found {:?}",
                        tok.span.line, tok.span.col, other
                    ));
                }
            };

            match self.peek_kind().clone() {
                TokenKind::PropertyKey(key) => {
                    self.advance();
                    actions.push(UpdateAction::RemoveProperty { target: var, key });
                }
                TokenKind::Dot => {
                    self.advance();
                    let key = match self.advance().kind.clone() {
                        TokenKind::Ident(k) | TokenKind::PropertyKey(k) => k,
                        other => {
                            return Err(format!(
                                "Expected property key after '.' in REMOVE, found {:?}",
                                other
                            ));
                        }
                    };
                    actions.push(UpdateAction::RemoveProperty { target: var, key });
                }
                TokenKind::Label(_) | TokenKind::Colon => loop {
                    if let TokenKind::Label(label) = self.peek_kind().clone() {
                        self.advance();
                        actions.push(UpdateAction::RemoveLabel {
                            target: var.clone(),
                            label,
                        });
                    } else if *self.peek_kind() == TokenKind::Colon {
                        self.advance();
                        match self.advance().kind.clone() {
                            TokenKind::Ident(label) | TokenKind::Label(label) => {
                                actions.push(UpdateAction::RemoveLabel {
                                    target: var.clone(),
                                    label,
                                });
                            }
                            other => {
                                return Err(format!(
                                    "Expected label identifier after ':' in REMOVE, found {:?}",
                                    other
                                ));
                            }
                        }
                    } else {
                        break;
                    }
                },
                other => {
                    return Err(format!(
                        "Expected '.property' or ':Label' after '{}' in REMOVE, found {:?}",
                        var, other
                    ));
                }
            }

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_delete_clause(
        &mut self,
        detach: bool,
        actions: &mut Vec<UpdateAction>,
    ) -> Result<(), String> {
        let mut targets = Vec::new();
        loop {
            let tok = self.advance().clone();
            match tok.kind {
                TokenKind::Variable(name) => {
                    targets.push(DeleteTarget::Var(
                        self.var_mgr.get_or_create_var(&name, VarType::Variant),
                    ));
                }
                TokenKind::Ident(name) => {
                    if let Some(id_str) = name.strip_prefix("_e")
                        && !id_str.is_empty()
                        && id_str.bytes().all(|b| b.is_ascii_digit())
                    {
                        let id = id_str.parse::<u64>().map_err(|_| {
                            format!(
                                "Edge identifier '{}' overflows u64 range (0..={}) at line {}, col {}",
                                name,
                                u64::MAX,
                                tok.span.line,
                                tok.span.col
                            )
                        })?;
                        targets.push(DeleteTarget::Edge(id));
                    } else if let Some(id_str) = name.strip_prefix("_n")
                        && !id_str.is_empty()
                        && id_str.bytes().all(|b| b.is_ascii_digit())
                    {
                        let id = id_str.parse::<u64>().map_err(|_| {
                            format!(
                                "uint64 node identifier '{}' overflows u64 range (0..={}) at line {}, col {}",
                                name,
                                u64::MAX,
                                tok.span.line,
                                tok.span.col
                            )
                        })?;
                        targets.push(DeleteTarget::Node(NodeName::Uint64(id)));
                    } else {
                        targets.push(DeleteTarget::Node(NodeName::String(name)));
                    }
                }
                TokenKind::String(name) => {
                    targets.push(DeleteTarget::Node(NodeName::String(name)));
                }
                TokenKind::Hex(hex_str) => {
                    let name = NodeName::hex_from_str(&hex_str).map_err(|e| e.to_string())?;
                    targets.push(DeleteTarget::Node(name));
                }
                TokenKind::Uuid(uuid_str) => {
                    let name = NodeName::uuid_from_str(&uuid_str).map_err(|e| e.to_string())?;
                    targets.push(DeleteTarget::Node(name));
                }
                other => {
                    return Err(format!(
                        "Expected variable '?var', node name, or edge id '_e<id>' in DELETE at line {}, col {}, found {:?}",
                        tok.span.line, tok.span.col, other
                    ));
                }
            }

            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
                continue;
            }
            break;
        }
        actions.push(UpdateAction::Delete { targets, detach });
        Ok(())
    }

    // ==================== GROUP BY & Aggregate Extraction ====================

    fn build_group_by_plan(
        &mut self,
        input: Op,
        group_exprs: Vec<LogicalExpr>,
        having: &mut Option<LogicalExpr>,
        order_by: &mut Option<Vec<(LogicalExpr, bool)>>,
        projection: &mut [(LogicalExpr, Var)],
    ) -> Result<Op, String> {
        // 1. Assign a target variable for each GROUP BY expression
        let mut group_items: Vec<(LogicalExpr, Var)> = Vec::with_capacity(group_exprs.len());
        let mut grouped_vars: HashSet<Var> = HashSet::new();
        for g_expr in group_exprs {
            let target_var = match &g_expr {
                LogicalExpr::Var(v) => {
                    grouped_vars.insert(v.clone());
                    v.clone()
                }
                _ => self.var_mgr.create_anonymous_var(VarType::Variant),
            };
            group_items.push((g_expr, target_var));
        }

        // 2. Extract all aggregate calls, validate post-group variable references,
        //    and rewrite matching group expressions to Var(target_var)
        let mut aggregates: Vec<AggregateSpec> = Vec::new();
        if let Some(h_expr) = having.as_mut() {
            *h_expr = self.rewrite_post_group_expr(
                h_expr.clone(),
                &group_items,
                &grouped_vars,
                &mut aggregates,
            )?;
        }
        if let Some(items) = order_by.as_mut() {
            for (o_expr, _) in items.iter_mut() {
                *o_expr = self.rewrite_post_group_expr(
                    o_expr.clone(),
                    &group_items,
                    &grouped_vars,
                    &mut aggregates,
                )?;
            }
        }
        for (p_expr, p_var) in projection.iter_mut() {
            let orig_display = if p_var.is_anonymous() {
                Some(format!("{}", p_expr))
            } else {
                None
            };
            *p_expr = self.rewrite_post_group_expr(
                p_expr.clone(),
                &group_items,
                &grouped_vars,
                &mut aggregates,
            )?;
            if let Some(label) = orig_display {
                *p_var = self
                    .var_mgr
                    .create_var(format!(".{}", label), VarType::Variant);
            }
        }

        let mut op = Op::GroupBy {
            op: Box::new(input),
            group_items,
            aggregates,
        };
        if let Some(h_expr) = having.take() {
            op = op.having(h_expr);
        }
        Ok(op)
    }

    fn rewrite_post_group_expr(
        &mut self,
        expr: LogicalExpr,
        group_items: &[(LogicalExpr, Var)],
        grouped_vars: &HashSet<Var>,
        aggregates: &mut Vec<AggregateSpec>,
    ) -> Result<LogicalExpr, String> {
        // If this expression matches a GROUP BY key directly, replace with its grouped Var
        if let Some((_, g_var)) = group_items.iter().find(|(ge, _)| ge == &expr) {
            return Ok(LogicalExpr::Var(g_var.clone()));
        }

        match expr {
            LogicalExpr::Aggregate {
                kind,
                expr: inner,
                distinct,
            } => {
                if let Some(inner_e) = &inner
                    && expr_has_aggregate(inner_e)
                {
                    return Err("Nested aggregate functions are not supported".to_string());
                }
                let inner_opt = inner.map(|b| *b);
                if let Some(existing) = aggregates
                    .iter()
                    .find(|a| a.kind == kind && a.distinct == distinct && a.expr == inner_opt)
                {
                    return Ok(LogicalExpr::Var(existing.target_var.clone()));
                }
                let target_var = self.var_mgr.create_anonymous_var(VarType::Variant);
                aggregates.push(AggregateSpec {
                    kind,
                    expr: inner_opt,
                    distinct,
                    target_var: target_var.clone(),
                });
                Ok(LogicalExpr::Var(target_var))
            }
            LogicalExpr::Var(v) => Err(format!(
                "Variable '{}' must appear in GROUP BY or be used inside an aggregate function",
                v
            )),
            LogicalExpr::Property { var, key } => {
                if grouped_vars.contains(&var) {
                    Ok(LogicalExpr::Property { var, key })
                } else {
                    Err(format!(
                        "Property '{}.{}' must appear in GROUP BY or be used inside an aggregate function",
                        var, key
                    ))
                }
            }
            LogicalExpr::Add(l, r) => Ok(LogicalExpr::Add(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Sub(l, r) => Ok(LogicalExpr::Sub(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Mul(l, r) => Ok(LogicalExpr::Mul(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Div(l, r) => Ok(LogicalExpr::Div(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Mod(l, r) => Ok(LogicalExpr::Mod(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Eq(l, r) => Ok(LogicalExpr::Eq(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Neq(l, r) => Ok(LogicalExpr::Neq(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Lt(l, r) => Ok(LogicalExpr::Lt(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Lte(l, r) => Ok(LogicalExpr::Lte(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Gt(l, r) => Ok(LogicalExpr::Gt(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Gte(l, r) => Ok(LogicalExpr::Gte(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::And(l, r) => Ok(LogicalExpr::And(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Or(l, r) => Ok(LogicalExpr::Or(
                Box::new(self.rewrite_post_group_expr(
                    *l,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                Box::new(self.rewrite_post_group_expr(
                    *r,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            )),
            LogicalExpr::Not(e) => Ok(LogicalExpr::Not(Box::new(self.rewrite_post_group_expr(
                *e,
                group_items,
                grouped_vars,
                aggregates,
            )?))),
            LogicalExpr::Labels(e) => Ok(LogicalExpr::Labels(Box::new(
                self.rewrite_post_group_expr(*e, group_items, grouped_vars, aggregates)?,
            ))),
            LogicalExpr::Qualified { target, graph } => Ok(LogicalExpr::Qualified {
                target: Box::new(self.rewrite_post_group_expr(
                    *target,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                graph,
            }),
            LogicalExpr::QualifiedProperty { target, graph, key } => {
                Ok(LogicalExpr::QualifiedProperty {
                    target: Box::new(self.rewrite_post_group_expr(
                        *target,
                        group_items,
                        grouped_vars,
                        aggregates,
                    )?),
                    graph,
                    key,
                })
            }
            LogicalExpr::Properties(e) => Ok(LogicalExpr::Properties(Box::new(
                self.rewrite_post_group_expr(*e, group_items, grouped_vars, aggregates)?,
            ))),
            LogicalExpr::Str {
                expr,
                include_edges,
            } => Ok(LogicalExpr::Str {
                expr: Box::new(self.rewrite_post_group_expr(
                    *expr,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                include_edges: include_edges
                    .map(|inc| {
                        self.rewrite_post_group_expr(*inc, group_items, grouped_vars, aggregates)
                            .map(Box::new)
                    })
                    .transpose()?,
            }),
            LogicalExpr::Len(e) => Ok(LogicalExpr::Len(Box::new(self.rewrite_post_group_expr(
                *e,
                group_items,
                grouped_vars,
                aggregates,
            )?))),
            LogicalExpr::Normalize { expr, form } => Ok(LogicalExpr::Normalize {
                expr: Box::new(self.rewrite_post_group_expr(
                    *expr,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                form: form
                    .map(|f| {
                        self.rewrite_post_group_expr(*f, group_items, grouped_vars, aggregates)
                            .map(Box::new)
                    })
                    .transpose()?,
            }),
            LogicalExpr::EditDistance { lhs, rhs, metric } => Ok(LogicalExpr::EditDistance {
                lhs: Box::new(self.rewrite_post_group_expr(
                    *lhs,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                rhs: Box::new(self.rewrite_post_group_expr(
                    *rhs,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                metric: metric
                    .map(|m| {
                        self.rewrite_post_group_expr(*m, group_items, grouped_vars, aggregates)
                            .map(Box::new)
                    })
                    .transpose()?,
            }),
            LogicalExpr::TensorDistance { metric, lhs, rhs } => Ok(LogicalExpr::TensorDistance {
                metric,
                lhs: Box::new(self.rewrite_post_group_expr(
                    *lhs,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                rhs: Box::new(self.rewrite_post_group_expr(
                    *rhs,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
            }),
            LogicalExpr::Bm25Score {
                object,
                index_name,
                query,
                k1,
                b,
            } => Ok(LogicalExpr::Bm25Score {
                object: Box::new(self.rewrite_post_group_expr(
                    *object,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                index_name: Box::new(self.rewrite_post_group_expr(
                    *index_name,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                query: Box::new(self.rewrite_post_group_expr(
                    *query,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                k1: k1
                    .map(|k| {
                        self.rewrite_post_group_expr(*k, group_items, grouped_vars, aggregates)
                            .map(Box::new)
                    })
                    .transpose()?,
                b: b.map(|b| {
                    self.rewrite_post_group_expr(*b, group_items, grouped_vars, aggregates)
                        .map(Box::new)
                })
                .transpose()?,
            }),
            LogicalExpr::List(items) => Ok(LogicalExpr::List(
                items
                    .into_iter()
                    .map(|e| self.rewrite_post_group_expr(e, group_items, grouped_vars, aggregates))
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            LogicalExpr::Coalesce(args) => Ok(LogicalExpr::Coalesce(
                args.into_iter()
                    .map(|e| self.rewrite_post_group_expr(e, group_items, grouped_vars, aggregates))
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            LogicalExpr::Dict(entries) => Ok(LogicalExpr::Dict(
                entries
                    .into_iter()
                    .map(|(k, v)| {
                        self.rewrite_post_group_expr(v, group_items, grouped_vars, aggregates)
                            .map(|v| (k, v))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            LogicalExpr::Regex {
                text,
                pattern,
                flags,
            } => Ok(LogicalExpr::Regex {
                text: Box::new(self.rewrite_post_group_expr(
                    *text,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                pattern: Box::new(self.rewrite_post_group_expr(
                    *pattern,
                    group_items,
                    grouped_vars,
                    aggregates,
                )?),
                flags: flags
                    .map(|fl| {
                        self.rewrite_post_group_expr(*fl, group_items, grouped_vars, aggregates)
                            .map(Box::new)
                    })
                    .transpose()?,
            }),
            other => Ok(other),
        }
    }
}

fn substitute_return_aliases(expr: LogicalExpr, projection: &[(LogicalExpr, Var)]) -> LogicalExpr {
    match expr {
        LogicalExpr::Var(ref v) => {
            if let Some((p_expr, _)) = projection.iter().find(|(pe, pv)| {
                !pv.is_anonymous()
                    && pv.name == v.name
                    && !matches!(pe, LogicalExpr::Var(ev) if ev.name == v.name)
            }) {
                p_expr.clone()
            } else {
                expr
            }
        }
        LogicalExpr::Add(l, r) => LogicalExpr::Add(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Sub(l, r) => LogicalExpr::Sub(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Mul(l, r) => LogicalExpr::Mul(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Div(l, r) => LogicalExpr::Div(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Mod(l, r) => LogicalExpr::Mod(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Eq(l, r) => LogicalExpr::Eq(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Neq(l, r) => LogicalExpr::Neq(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Lt(l, r) => LogicalExpr::Lt(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Lte(l, r) => LogicalExpr::Lte(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Gt(l, r) => LogicalExpr::Gt(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Gte(l, r) => LogicalExpr::Gte(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::And(l, r) => LogicalExpr::And(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Or(l, r) => LogicalExpr::Or(
            Box::new(substitute_return_aliases(*l, projection)),
            Box::new(substitute_return_aliases(*r, projection)),
        ),
        LogicalExpr::Not(e) => {
            LogicalExpr::Not(Box::new(substitute_return_aliases(*e, projection)))
        }
        LogicalExpr::Labels(e) => {
            LogicalExpr::Labels(Box::new(substitute_return_aliases(*e, projection)))
        }
        LogicalExpr::Qualified { target, graph } => LogicalExpr::Qualified {
            target: Box::new(substitute_return_aliases(*target, projection)),
            graph,
        },
        LogicalExpr::QualifiedProperty { target, graph, key } => LogicalExpr::QualifiedProperty {
            target: Box::new(substitute_return_aliases(*target, projection)),
            graph,
            key,
        },
        LogicalExpr::Properties(e) => {
            LogicalExpr::Properties(Box::new(substitute_return_aliases(*e, projection)))
        }
        LogicalExpr::Str {
            expr,
            include_edges,
        } => LogicalExpr::Str {
            expr: Box::new(substitute_return_aliases(*expr, projection)),
            include_edges: include_edges
                .map(|inc| Box::new(substitute_return_aliases(*inc, projection))),
        },
        LogicalExpr::Len(e) => {
            LogicalExpr::Len(Box::new(substitute_return_aliases(*e, projection)))
        }
        LogicalExpr::Normalize { expr, form } => LogicalExpr::Normalize {
            expr: Box::new(substitute_return_aliases(*expr, projection)),
            form: form.map(|f| Box::new(substitute_return_aliases(*f, projection))),
        },
        LogicalExpr::EditDistance { lhs, rhs, metric } => LogicalExpr::EditDistance {
            lhs: Box::new(substitute_return_aliases(*lhs, projection)),
            rhs: Box::new(substitute_return_aliases(*rhs, projection)),
            metric: metric.map(|m| Box::new(substitute_return_aliases(*m, projection))),
        },
        LogicalExpr::TensorDistance { metric, lhs, rhs } => LogicalExpr::TensorDistance {
            metric,
            lhs: Box::new(substitute_return_aliases(*lhs, projection)),
            rhs: Box::new(substitute_return_aliases(*rhs, projection)),
        },
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => LogicalExpr::Bm25Score {
            object: Box::new(substitute_return_aliases(*object, projection)),
            index_name: Box::new(substitute_return_aliases(*index_name, projection)),
            query: Box::new(substitute_return_aliases(*query, projection)),
            k1: k1.map(|k| Box::new(substitute_return_aliases(*k, projection))),
            b: b.map(|b| Box::new(substitute_return_aliases(*b, projection))),
        },
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => LogicalExpr::Regex {
            text: Box::new(substitute_return_aliases(*text, projection)),
            pattern: Box::new(substitute_return_aliases(*pattern, projection)),
            flags: flags.map(|fl| Box::new(substitute_return_aliases(*fl, projection))),
        },
        LogicalExpr::List(items) => LogicalExpr::List(
            items
                .into_iter()
                .map(|e| substitute_return_aliases(e, projection))
                .collect(),
        ),
        LogicalExpr::Coalesce(args) => LogicalExpr::Coalesce(
            args.into_iter()
                .map(|e| substitute_return_aliases(e, projection))
                .collect(),
        ),
        LogicalExpr::Dict(entries) => LogicalExpr::Dict(
            entries
                .into_iter()
                .map(|(k, v)| (k, substitute_return_aliases(v, projection)))
                .collect(),
        ),
        other => other,
    }
}

fn expr_has_aggregate(expr: &LogicalExpr) -> bool {
    match expr {
        LogicalExpr::Aggregate { .. } => true,
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_)
        | LogicalExpr::Exists(_) => false,
        LogicalExpr::Qualified { target, .. } | LogicalExpr::QualifiedProperty { target, .. } => {
            expr_has_aggregate(target)
        }
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => expr_has_aggregate(e),
        LogicalExpr::Str {
            expr,
            include_edges,
        } => expr_has_aggregate(expr) || include_edges.as_deref().is_some_and(expr_has_aggregate),
        LogicalExpr::Add(l, r)
        | LogicalExpr::Sub(l, r)
        | LogicalExpr::Mul(l, r)
        | LogicalExpr::Div(l, r)
        | LogicalExpr::Mod(l, r)
        | LogicalExpr::Eq(l, r)
        | LogicalExpr::Neq(l, r)
        | LogicalExpr::Lt(l, r)
        | LogicalExpr::Lte(l, r)
        | LogicalExpr::Gt(l, r)
        | LogicalExpr::Gte(l, r)
        | LogicalExpr::And(l, r)
        | LogicalExpr::Or(l, r)
        | LogicalExpr::TensorDistance { lhs: l, rhs: r, .. } => {
            expr_has_aggregate(l) || expr_has_aggregate(r)
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            expr_has_aggregate(lhs)
                || expr_has_aggregate(rhs)
                || metric.as_deref().is_some_and(expr_has_aggregate)
        }
        LogicalExpr::Normalize { expr, form } => {
            expr_has_aggregate(expr) || form.as_deref().is_some_and(expr_has_aggregate)
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            expr_has_aggregate(text)
                || expr_has_aggregate(pattern)
                || flags.as_deref().is_some_and(expr_has_aggregate)
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            expr_has_aggregate(object)
                || expr_has_aggregate(index_name)
                || expr_has_aggregate(query)
                || k1.as_deref().is_some_and(expr_has_aggregate)
                || b.as_deref().is_some_and(expr_has_aggregate)
        }
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            items.iter().any(expr_has_aggregate)
        }
        LogicalExpr::Dict(entries) => entries.iter().any(|(_, v)| expr_has_aggregate(v)),
    }
}

/// Rejects `SET`, `REMOVE` and `DELETE` on a variable that nothing binds: it would match no row
/// and silently do nothing. A target must come from the query before the update clauses (`MATCH`,
/// `OPTIONAL`, `LET`, `CALL ... YIELD`, ...) or from an `INSERT` in the same statement.
fn check_update_targets_bound(input: Option<&Op>, actions: &[UpdateAction]) -> Result<(), String> {
    let mut bound: HashSet<String> = input
        .map(|op| op.get_all_vars().into_iter().map(|v| v.name).collect())
        .unwrap_or_default();
    for action in actions {
        match action {
            UpdateAction::InsertNode {
                target: InsertNodeTarget::Var(v),
                ..
            } => {
                bound.insert(v.name.clone());
            }
            UpdateAction::InsertEdge {
                from, to, edge_var, ..
            } => {
                for t in [from, to] {
                    if let InsertNodeTarget::Var(v) = t {
                        bound.insert(v.name.clone());
                    }
                }
                if let Some(v) = edge_var {
                    bound.insert(v.name.clone());
                }
            }
            _ => {}
        }
    }
    let check = |clause: &str, v: &Var| {
        if bound.contains(&v.name) {
            Ok(())
        } else {
            Err(format!(
                "Variable ?{} in {clause} is not bound: it must come from MATCH, LET or INSERT",
                v.name
            ))
        }
    };
    for action in actions {
        match action {
            UpdateAction::SetProperty { target, .. } | UpdateAction::SetLabel { target, .. } => {
                check("SET", target)?
            }
            UpdateAction::RemoveProperty { target, .. }
            | UpdateAction::RemoveLabel { target, .. } => check("REMOVE", target)?,
            UpdateAction::Delete { targets, .. } => {
                for t in targets {
                    if let DeleteTarget::Var(v) = t {
                        check("DELETE", v)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Validates that within each query branch:
/// 1. Every path variable `?p` is bound at most once (no duplicate `?p` across patterns,
///    `OPTIONAL`, or `EXISTS` subqueries).
/// 2. No path variable `?p` is also used as a node/edge/non-path pattern variable.
///
/// `UNION` branches are validated independently: each has its own variables.
fn validate_path_vars(op: &Op) -> Result<(), String> {
    if let Op::Union { branches, .. } = op {
        for (branch_op, _) in branches {
            validate_path_vars(branch_op)?;
        }
        return Ok(());
    }
    if let Op::Explain { op: inner, .. } = op {
        return validate_path_vars(inner);
    }

    let mut seen_path_vars = HashSet::new();
    let mut non_path_vars = HashSet::new();
    collect_and_check_path_vars_op(op, &mut seen_path_vars, &mut non_path_vars)?;

    for name in &seen_path_vars {
        if non_path_vars.contains(name) {
            return Err(format!(
                "Variable ?{} cannot be used as both a path variable and a node/edge variable",
                name
            ));
        }
    }
    Ok(())
}

fn collect_and_check_path_vars_op(
    op: &Op,
    seen_path_vars: &mut HashSet<String>,
    non_path_vars: &mut HashSet<String>,
) -> Result<(), String> {
    match op {
        Op::BasicGraphPattern(bgp) => {
            for nl in &bgp.node_labels {
                if let Some(v) = nl.node.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for e in &bgp.edges {
                if let Some(v) = e.from.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
                if let Some(v) = e.to.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
                if let Some(v) = e.edge.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
                if let Some(v) = e.label.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for np in &bgp.node_properties {
                if let Some(v) = np.node.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for ep in &bgp.edge_properties {
                if let Some(v) = ep.edge.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for nr in &bgp.node_property_ranges {
                if let Some(v) = nr.node.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for er in &bgp.edge_property_ranges {
                if let Some(v) = er.edge.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
            }
            for dv in &bgp.disjoint_vars {
                non_path_vars.insert(dv.name.clone());
            }
            for p in &bgp.paths {
                if let Some(v) = p.from.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
                if let Some(v) = p.to.get_var() {
                    non_path_vars.insert(v.name.clone());
                }
                if let Some(pv) = &p.path_var {
                    if pv.var_type != VarType::Path {
                        return Err(format!(
                            "Variable ?{} cannot be used as both a path variable and a non-path variable",
                            pv.name
                        ));
                    }
                    if !seen_path_vars.insert(pv.name.clone()) {
                        return Err(format!(
                            "Path variable ?{} cannot be bound more than once in the same query",
                            pv.name
                        ));
                    }
                }
            }
        }
        Op::Where { op, expr } | Op::Having { op, expr } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
        }
        Op::Let { op, bindings } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            for (v, expr) in bindings {
                non_path_vars.insert(v.name.clone());
                collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
            }
        }
        Op::OrderBy { op, items, .. } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            for item in items {
                collect_and_check_path_vars_expr(item, seen_path_vars, non_path_vars)?;
            }
        }
        Op::TopK {
            op,
            items,
            distinct_exprs,
            ..
        } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            for item in items.iter().chain(distinct_exprs.iter()) {
                collect_and_check_path_vars_expr(item, seen_path_vars, non_path_vars)?;
            }
        }
        Op::GroupBy {
            op,
            group_items,
            aggregates,
        } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            for (expr, _) in group_items {
                collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
            }
            for agg in aggregates {
                if let Some(expr) = &agg.expr {
                    collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
                }
            }
        }
        Op::Return { op, projection, .. } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
            for (expr, _) in projection {
                collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
            }
        }
        Op::Sequence(ops) => {
            for child in ops {
                collect_and_check_path_vars_op(child, seen_path_vars, non_path_vars)?;
            }
        }
        Op::Optional { left, right }
        | Op::SemiJoin { left, right }
        | Op::AntiJoin { left, right } => {
            collect_and_check_path_vars_op(left, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_op(right, seen_path_vars, non_path_vars)?;
        }
        Op::HashJoin {
            left,
            right,
            left_keys,
            right_keys,
        } => {
            collect_and_check_path_vars_op(left, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_op(right, seen_path_vars, non_path_vars)?;
            for k in left_keys.iter().chain(right_keys.iter()) {
                collect_and_check_path_vars_expr(k, seen_path_vars, non_path_vars)?;
            }
        }
        Op::Union { .. } => validate_path_vars(op)?,
        Op::Explain { op, .. } | Op::GraphScope { op, .. } => {
            collect_and_check_path_vars_op(op, seen_path_vars, non_path_vars)?;
        }
        Op::Update { input, actions } => {
            if let Some(child) = input {
                collect_and_check_path_vars_op(child, seen_path_vars, non_path_vars)?;
            }
            for action in actions {
                match action {
                    UpdateAction::InsertNode {
                        target, properties, ..
                    } => {
                        if let InsertNodeTarget::Var(v) = target {
                            non_path_vars.insert(v.name.clone());
                        }
                        for (_, expr) in properties {
                            collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
                        }
                    }
                    UpdateAction::InsertEdge {
                        from,
                        to,
                        edge_var,
                        properties,
                        ..
                    } => {
                        if let InsertNodeTarget::Var(v) = from {
                            non_path_vars.insert(v.name.clone());
                        }
                        if let InsertNodeTarget::Var(v) = to {
                            non_path_vars.insert(v.name.clone());
                        }
                        if let Some(ev) = edge_var {
                            non_path_vars.insert(ev.name.clone());
                        }
                        for (_, expr) in properties {
                            collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
                        }
                    }
                    UpdateAction::SetProperty { target, value, .. } => {
                        non_path_vars.insert(target.name.clone());
                        collect_and_check_path_vars_expr(value, seen_path_vars, non_path_vars)?;
                    }
                    UpdateAction::SetLabel { target, .. }
                    | UpdateAction::RemoveProperty { target, .. }
                    | UpdateAction::RemoveLabel { target, .. } => {
                        non_path_vars.insert(target.name.clone());
                    }
                    UpdateAction::Delete { targets, .. } => {
                        for t in targets {
                            if let DeleteTarget::Var(v) = t {
                                non_path_vars.insert(v.name.clone());
                            }
                        }
                    }
                    UpdateAction::CreateTextIndex { .. }
                    | UpdateAction::DropTextIndex { .. }
                    | UpdateAction::CreateBm25Index { .. }
                    | UpdateAction::DropBm25Index { .. }
                    | UpdateAction::Reindex { .. } => {}
                }
            }
        }
        Op::Call { args, yield_vars } => {
            for arg in args.exprs() {
                collect_and_check_path_vars_expr(arg, seen_path_vars, non_path_vars)?;
            }
            for (_, v) in yield_vars {
                non_path_vars.insert(v.name.clone());
            }
        }
        Op::CallSubquery {
            input, subquery, ..
        } => {
            collect_and_check_path_vars_op(input, seen_path_vars, non_path_vars)?;
            validate_path_vars(subquery)?;
        }
        Op::Describe { input, .. } => {
            if let Some(child) = input {
                collect_and_check_path_vars_op(child, seen_path_vars, non_path_vars)?;
            }
        }
        Op::UnitTable
        | Op::ShowIndexes { .. }
        | Op::ShowTextIndexes { .. }
        | Op::ShowBm25Indexes { .. } => {}
    }
    Ok(())
}

fn collect_and_check_path_vars_expr(
    expr: &LogicalExpr,
    seen_path_vars: &mut HashSet<String>,
    non_path_vars: &mut HashSet<String>,
) -> Result<(), String> {
    match expr {
        LogicalExpr::Exists(sub_op) => {
            collect_and_check_path_vars_op(sub_op, seen_path_vars, non_path_vars)
        }
        LogicalExpr::Var(_)
        | LogicalExpr::Param(_)
        | LogicalExpr::Property { .. }
        | LogicalExpr::Literal(_) => Ok(()),
        LogicalExpr::Qualified { target, .. } | LogicalExpr::QualifiedProperty { target, .. } => {
            collect_and_check_path_vars_expr(target, seen_path_vars, non_path_vars)
        }
        LogicalExpr::Labels(e)
        | LogicalExpr::Properties(e)
        | LogicalExpr::Len(e)
        | LogicalExpr::Not(e) => collect_and_check_path_vars_expr(e, seen_path_vars, non_path_vars),
        LogicalExpr::Str {
            expr,
            include_edges,
        } => {
            collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
            if let Some(inc) = include_edges {
                collect_and_check_path_vars_expr(inc, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Aggregate { expr, .. } => {
            if let Some(e) = expr {
                collect_and_check_path_vars_expr(e, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Add(l, r)
        | LogicalExpr::Sub(l, r)
        | LogicalExpr::Mul(l, r)
        | LogicalExpr::Div(l, r)
        | LogicalExpr::Mod(l, r)
        | LogicalExpr::Eq(l, r)
        | LogicalExpr::Neq(l, r)
        | LogicalExpr::Lt(l, r)
        | LogicalExpr::Lte(l, r)
        | LogicalExpr::Gt(l, r)
        | LogicalExpr::Gte(l, r)
        | LogicalExpr::And(l, r)
        | LogicalExpr::Or(l, r)
        | LogicalExpr::TensorDistance { lhs: l, rhs: r, .. } => {
            collect_and_check_path_vars_expr(l, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(r, seen_path_vars, non_path_vars)
        }
        LogicalExpr::EditDistance { lhs, rhs, metric } => {
            collect_and_check_path_vars_expr(lhs, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(rhs, seen_path_vars, non_path_vars)?;
            if let Some(m) = metric {
                collect_and_check_path_vars_expr(m, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Normalize { expr, form } => {
            collect_and_check_path_vars_expr(expr, seen_path_vars, non_path_vars)?;
            if let Some(f) = form {
                collect_and_check_path_vars_expr(f, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Regex {
            text,
            pattern,
            flags,
        } => {
            collect_and_check_path_vars_expr(text, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(pattern, seen_path_vars, non_path_vars)?;
            if let Some(fl) = flags {
                collect_and_check_path_vars_expr(fl, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Bm25Score {
            object,
            index_name,
            query,
            k1,
            b,
        } => {
            collect_and_check_path_vars_expr(object, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(index_name, seen_path_vars, non_path_vars)?;
            collect_and_check_path_vars_expr(query, seen_path_vars, non_path_vars)?;
            if let Some(k) = k1 {
                collect_and_check_path_vars_expr(k, seen_path_vars, non_path_vars)?;
            }
            if let Some(b) = b {
                collect_and_check_path_vars_expr(b, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::List(items) | LogicalExpr::Coalesce(items) => {
            for item in items {
                collect_and_check_path_vars_expr(item, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
        LogicalExpr::Dict(entries) => {
            for (_, v) in entries {
                collect_and_check_path_vars_expr(v, seen_path_vars, non_path_vars)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_scan() {
        let mut var_mgr = VarManager::new();
        let op = parse_query("MATCH (?p :Person) RETURN ?p", &mut var_mgr).unwrap();

        match op {
            Op::Return {
                op,
                projection,
                distinct,
                limit,
                offset,
            } => {
                assert!(!distinct);
                assert_eq!(limit, None);
                assert_eq!(offset, None);
                assert_eq!(projection.len(), 1);
                assert_eq!(projection[0].1.name, "p");

                match *op {
                    Op::BasicGraphPattern(bgp) => {
                        assert_eq!(bgp.node_labels.len(), 1);
                        assert_eq!(bgp.node_labels[0].label.get_term().unwrap(), "Person");
                        assert_eq!(bgp.node_labels[0].node.get_var().unwrap().name, "p");
                    }
                    other => panic!("Expected BGP, got {:?}", other),
                }
            }
            other => panic!("Expected Op::Return, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_edge_pattern() {
        let mut var_mgr = VarManager::new();
        let op = parse_query(
            "MATCH (?a :Person)-[?e :Knows]->(?b :Person) RETURN ?a, ?b",
            &mut var_mgr,
        )
        .unwrap();

        match op {
            Op::Return { op, projection, .. } => {
                assert_eq!(projection.len(), 2);
                match *op {
                    Op::BasicGraphPattern(bgp) => {
                        assert_eq!(bgp.node_labels.len(), 2);
                        assert_eq!(bgp.edges.len(), 1);
                        let edge = &bgp.edges[0];
                        assert_eq!(edge.from.get_var().unwrap().name, "a");
                        assert_eq!(edge.to.get_var().unwrap().name, "b");
                        assert_eq!(edge.label.get_term().unwrap(), "Knows");
                        assert_eq!(edge.edge.get_var().unwrap().name, "e");
                    }
                    other => panic!("Expected BGP, got {:?}", other),
                }
            }
            other => panic!("Expected Op::Return, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_where_clause() {
        let mut var_mgr = VarManager::new();
        let op = parse_query(
            "MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age",
            &mut var_mgr,
        )
        .unwrap();

        match op {
            Op::Return { op, .. } => match *op {
                Op::Where { op, expr } => {
                    match expr {
                        LogicalExpr::Gte(lhs, rhs) => {
                            assert_eq!(
                                *lhs,
                                LogicalExpr::Property {
                                    var: var_mgr.vars()[0].clone(),
                                    key: "age".to_string()
                                }
                            );
                            assert_eq!(*rhs, LogicalExpr::Literal(Value::Int(50)));
                        }
                        other => panic!("Expected Gte, got {:?}", other),
                    }
                    assert!(matches!(*op, Op::BasicGraphPattern(_)));
                }
                other => panic!("Expected Op::Where, got {:?}", other),
            },
            other => panic!("Expected Op::Return, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_order_by_and_limit() {
        let mut var_mgr = VarManager::new();
        let op = parse_query(
            "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN ?p LIMIT 2 OFFSET 1",
            &mut var_mgr,
        )
        .unwrap();

        match op {
            Op::Return {
                op, limit, offset, ..
            } => {
                assert_eq!(limit, Some(2));
                assert_eq!(offset, Some(1));
                match *op {
                    Op::OrderBy {
                        op,
                        items,
                        ascending,
                    } => {
                        assert_eq!(items.len(), 1);
                        assert_eq!(ascending, vec![false]);
                        assert!(matches!(*op, Op::BasicGraphPattern(_)));
                    }
                    other => panic!("Expected Op::OrderBy, got {:?}", other),
                }
            }
            other => panic!("Expected Op::Return, got {:?}", other),
        }
    }

    #[test]
    fn test_fixed_node_pattern() {
        let mut var_mgr = VarManager::new();
        let op = parse_query("MATCH (_n1 :Person) RETURN _n1", &mut var_mgr).unwrap();
        match op {
            Op::Return { op, .. } => match *op {
                Op::BasicGraphPattern(bgp) => {
                    assert_eq!(bgp.node_labels.len(), 1);
                    assert_eq!(
                        bgp.node_labels[0].node.get_term().unwrap(),
                        &NodeId::new(1, 0)
                    );
                }
                other => panic!("Expected BGP, got {:?}", other),
            },
            other => panic!("Expected Op::Return, got {:?}", other),
        }
    }

    #[test]
    fn test_error_on_missing_question_mark_for_variable() {
        let mut var_mgr = VarManager::new();
        // Here 'p' is an identifier without '?' and no catalog exists, so it fails
        let res = parse_query("MATCH (p :Person) RETURN p", &mut var_mgr);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Variables must begin with '?'"));
    }
}
