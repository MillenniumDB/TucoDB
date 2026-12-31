use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, NodeId};
use crate::catalog::{
    DateTime, Decimal, DistanceMetric, GraphCatalog, NodeName, Value, string_tensor_syntax_error,
};
use crate::query::expr::{EditDistanceMetric, NormalizeForm, compile_regex, validate_regex_flags};
use crate::query::logical::expr::{AggregateKind, LogicalExpr};
use crate::query::logical::graph::GraphRef;
use crate::query::params::Params;
use crate::query::parser::lexer::{Span, Token, TokenKind, int_min_magnitude_out_of_range};
use crate::query::parser::{MAX_PARSE_DEPTH, QueryParser};
use crate::query::var::{VarManager, VarType};

/// Parsed `BM25_SCORE` arguments: object, index name, query, and optional `k1`/`b`.
type Bm25ScoreArgs = (
    LogicalExpr,
    LogicalExpr,
    LogicalExpr,
    Option<LogicalExpr>,
    Option<LogicalExpr>,
);

/// Pratt parser for MQL expressions.
pub struct ExprParser<'a, 'b> {
    tokens: &'a [Token],
    pos: &'b mut usize,
    var_mgr: &'b mut VarManager,
    catalog: Option<&'b GraphCatalog>,
    catalog_arc: Option<Arc<GraphCatalog>>,
    catalogs: Option<&'b HashMap<String, Arc<GraphCatalog>>>,
    graph_aliases: Option<&'b HashMap<String, String>>,
    params: Option<&'b Params>,
    depth: usize,
}

impl<'a, 'b> ExprParser<'a, 'b> {
    pub fn new(tokens: &'a [Token], pos: &'b mut usize, var_mgr: &'b mut VarManager) -> Self {
        Self {
            tokens,
            pos,
            var_mgr,
            catalog: None,
            catalog_arc: None,
            catalogs: None,
            graph_aliases: None,
            params: None,
            depth: 0,
        }
    }

    pub fn with_catalog(
        tokens: &'a [Token],
        pos: &'b mut usize,
        var_mgr: &'b mut VarManager,
        catalog: Option<&'b GraphCatalog>,
    ) -> Self {
        Self {
            tokens,
            pos,
            var_mgr,
            catalog,
            catalog_arc: None,
            catalogs: None,
            graph_aliases: None,
            params: None,
            depth: 0,
        }
    }

    pub fn with_context(
        tokens: &'a [Token],
        pos: &'b mut usize,
        var_mgr: &'b mut VarManager,
        catalog_arc: Option<Arc<GraphCatalog>>,
        params: Option<&'b Params>,
    ) -> Self {
        Self {
            tokens,
            pos,
            var_mgr,
            catalog: None,
            catalog_arc,
            catalogs: None,
            graph_aliases: None,
            params,
            depth: 0,
        }
    }

    pub(crate) fn with_graphs(
        mut self,
        catalogs: Option<&'b HashMap<String, Arc<GraphCatalog>>>,
        graph_aliases: &'b HashMap<String, String>,
    ) -> Self {
        self.catalogs = catalogs;
        self.graph_aliases = Some(graph_aliases);
        self
    }

    pub(crate) fn with_depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    fn catalog_ref(&self) -> Option<&GraphCatalog> {
        self.catalog.or(self.catalog_arc.as_deref())
    }

    fn peek(&self) -> &'a Token {
        self.tokens.get(*self.pos).unwrap_or_else(|| {
            self.tokens
                .last()
                .expect("token stream must have at least EOF")
        })
    }

    fn peek_next(&self) -> Option<&'a Token> {
        self.tokens.get(*self.pos + 1)
    }

    fn advance(&mut self) -> &'a Token {
        let idx = *self.pos;
        if self
            .tokens
            .get(idx)
            .is_some_and(|t| t.kind != TokenKind::Eof)
        {
            *self.pos += 1;
        }
        &self.tokens[idx]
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

    /// Parses an expression using Pratt parsing with the given minimum binding power.
    pub fn parse(&mut self, min_bp: u8) -> Result<LogicalExpr, String> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(format!(
                "Maximum query nesting depth ({MAX_PARSE_DEPTH}) exceeded"
            ));
        }
        self.depth += 1;
        let res = self.parse_inner(min_bp);
        self.depth -= 1;
        res
    }

    fn parse_inner(&mut self, min_bp: u8) -> Result<LogicalExpr, String> {
        let mut lhs = self.parse_prefix()?;

        loop {
            // 1. Postfix operators (property access `.key`, `IS NULL`, `IS NOT NULL`)
            let next_tok = self.peek().clone();
            if let Some(lbp) = postfix_binding_power(&next_tok.kind) {
                if lbp < min_bp {
                    break;
                }
                self.advance();
                lhs = self.apply_postfix(lhs, next_tok)?;
                continue;
            }

            // 2. Infix binary operators
            if let Some((lbp, rbp)) = infix_binding_power(&next_tok.kind) {
                if lbp < min_bp {
                    break;
                }
                self.advance();
                let rhs = self.parse(rbp)?;
                lhs = self.apply_infix(lhs, next_tok, rhs)?;
                continue;
            }

            break;
        }

        Ok(lhs)
    }

    fn parse_prefix(&mut self) -> Result<LogicalExpr, String> {
        let tok = self.peek().clone();
        match &tok.kind {
            TokenKind::Integer(i) => {
                let val = *i;
                self.advance();
                Ok(LogicalExpr::Literal(Value::Int(val)))
            }
            TokenKind::IntMinMagnitude => Err(int_min_magnitude_out_of_range(tok.span)),
            TokenKind::Float(f) => {
                let val = *f;
                self.advance();
                Ok(LogicalExpr::Literal(Value::Double(val)))
            }
            TokenKind::String(s) => {
                let val = s.clone();
                self.advance();
                Ok(LogicalExpr::Literal(Value::string(val)))
            }
            TokenKind::Parameter(name) => {
                let param_name = name.clone();
                self.advance();
                Ok(LogicalExpr::Param(param_name))
            }
            TokenKind::Hex(hex_str) => {
                let hex_str = hex_str.clone();
                if self.peek_next().is_some_and(|t| t.kind == TokenKind::At) {
                    let node_name = NodeName::hex_from_str(&hex_str).map_err(|e| {
                        format!(
                            "Invalid hex node '{}' at line {}, col {}: {}",
                            hex_str, tok.span.line, tok.span.col, e
                        )
                    })?;
                    self.advance();
                    return Ok(LogicalExpr::Literal(Value::NodeName(Arc::new(node_name))));
                }
                if let Some(catalog) = self.catalog_ref() {
                    match catalog.get_node_by_hex(&hex_str) {
                        Ok(Some(nid)) => {
                            self.advance();
                            Ok(LogicalExpr::Literal(Value::Node(nid)))
                        }
                        Ok(None) => Err(format!(
                            "Fixed node '{}' not found at line {}, col {}",
                            hex_str, tok.span.line, tok.span.col
                        )),
                        Err(e) => Err(format!(
                            "Catalog error resolving node '{}' at line {}, col {}: {}",
                            hex_str, tok.span.line, tok.span.col, e
                        )),
                    }
                } else {
                    Err(format!(
                        "Fixed node '{}' requires a catalog to resolve at line {}, col {}",
                        hex_str, tok.span.line, tok.span.col
                    ))
                }
            }
            TokenKind::Tensor(value) => {
                let value = value.clone();
                self.advance();
                Ok(LogicalExpr::Literal(value))
            }
            TokenKind::Uuid(uuid_str) => {
                let uuid_str = uuid_str.clone();
                if self.peek_next().is_some_and(|t| t.kind == TokenKind::At) {
                    let node_name = NodeName::uuid_from_str(&uuid_str).map_err(|e| {
                        format!(
                            "Invalid UUID node '{}' at line {}, col {}: {}",
                            uuid_str, tok.span.line, tok.span.col, e
                        )
                    })?;
                    self.advance();
                    return Ok(LogicalExpr::Literal(Value::NodeName(Arc::new(node_name))));
                }
                if let Some(catalog) = self.catalog_ref() {
                    match catalog.get_node_by_uuid(&uuid_str) {
                        Ok(Some(nid)) => {
                            self.advance();
                            Ok(LogicalExpr::Literal(Value::Node(nid)))
                        }
                        Ok(None) => Err(format!(
                            "Fixed node '{}' not found at line {}, col {}",
                            uuid_str, tok.span.line, tok.span.col
                        )),
                        Err(e) => Err(format!(
                            "Catalog error resolving node '{}' at line {}, col {}: {}",
                            uuid_str, tok.span.line, tok.span.col, e
                        )),
                    }
                } else {
                    Err(format!(
                        "Fixed node '{}' requires a catalog to resolve at line {}, col {}",
                        uuid_str, tok.span.line, tok.span.col
                    ))
                }
            }
            TokenKind::True => {
                self.advance();
                Ok(LogicalExpr::Literal(Value::Bool(true)))
            }
            TokenKind::False => {
                self.advance();
                Ok(LogicalExpr::Literal(Value::Bool(false)))
            }
            TokenKind::Null => {
                self.advance();
                Ok(LogicalExpr::Literal(Value::Null))
            }
            TokenKind::Exists => {
                self.advance(); // consume EXISTS
                self.expect(&TokenKind::LBrace)?;
                let sub_op = QueryParser::parse_embedded_pattern_block(
                    self.tokens,
                    self.pos,
                    self.var_mgr,
                    self.catalog_arc.clone(),
                    self.catalogs,
                    self.graph_aliases,
                    self.params,
                    self.depth,
                )?;
                self.expect(&TokenKind::RBrace)?;
                Ok(LogicalExpr::Exists(Box::new(sub_op)))
            }
            TokenKind::Count
            | TokenKind::Sum
            | TokenKind::Avg
            | TokenKind::Min
            | TokenKind::Max
            | TokenKind::Collect => {
                let kind = match tok.kind {
                    TokenKind::Count => AggregateKind::Count,
                    TokenKind::Sum => AggregateKind::Sum,
                    TokenKind::Avg => AggregateKind::Avg,
                    TokenKind::Min => AggregateKind::Min,
                    TokenKind::Max => AggregateKind::Max,
                    TokenKind::Collect => AggregateKind::Collect,
                    _ => unreachable!(),
                };
                self.advance(); // consume aggregate keyword
                self.expect(&TokenKind::LPar)?;

                let distinct = if self.peek().kind == TokenKind::Distinct {
                    self.advance();
                    true
                } else {
                    false
                };
                let expr = if kind == AggregateKind::Count && self.peek().kind == TokenKind::Star {
                    self.advance(); // consume '*'
                    None
                } else {
                    Some(Box::new(self.parse(0)?))
                };

                self.expect(&TokenKind::RPar)?;
                Ok(LogicalExpr::Aggregate {
                    kind,
                    expr,
                    distinct,
                })
            }
            TokenKind::Variable(name) => {
                let var = self.var_mgr.get_or_create_var(name, VarType::Unassigned);
                self.advance();
                Ok(LogicalExpr::Var(var))
            }
            TokenKind::Ident(name) => {
                if self.peek_next().is_some_and(|t| t.kind == TokenKind::LPar) {
                    return self.parse_function_call(name.clone(), tok.span);
                }
                // In MQL, identifiers without '?' are fixed node names (String or uint64 _nN) or edge IDs (_eN)
                let graph_id = self.catalog_ref().map_or(0, |c| c.graph_id);
                if let Some(id_str) = name.strip_prefix("_n")
                    && !id_str.is_empty()
                    && id_str.bytes().all(|b| b.is_ascii_digit())
                {
                    let id = id_str.parse::<u64>().map_err(|_| {
                        format!(
                            "Invalid uint64 node name '{}': value exceeds u64::MAX ({}) at line {}, col {}",
                            name,
                            u64::MAX,
                            tok.span.line,
                            tok.span.col
                        )
                    })?;
                    if self.peek_next().is_some_and(|t| t.kind == TokenKind::At) {
                        self.advance();
                        return Ok(LogicalExpr::Literal(Value::NodeName(Arc::new(
                            NodeName::Uint64(id),
                        ))));
                    }
                    if let Some(catalog) = self.catalog_ref() {
                        match catalog.get_node_by_uint64(id) {
                            Ok(Some(nid)) => {
                                self.advance();
                                return Ok(LogicalExpr::Literal(Value::Node(nid)));
                            }
                            Ok(None) => {
                                return Err(format!(
                                    "Fixed node '{}' not found at line {}, col {}",
                                    name, tok.span.line, tok.span.col
                                ));
                            }
                            Err(e) => {
                                return Err(format!(
                                    "Catalog error resolving node '{}' at line {}, col {}: {}",
                                    name, tok.span.line, tok.span.col, e
                                ));
                            }
                        }
                    } else {
                        self.advance();
                        return Ok(LogicalExpr::Literal(Value::Node(NodeId::new(id, graph_id))));
                    }
                }
                if let Some(id_str) = name.strip_prefix("_e")
                    && let Ok(id) = id_str.parse::<u64>()
                {
                    self.advance();
                    return Ok(LogicalExpr::Literal(Value::Edge(EdgeId::new(id, graph_id))));
                }
                if self.peek_next().is_some_and(|t| t.kind == TokenKind::At) {
                    let node_name = NodeName::string(name.clone());
                    self.advance();
                    return Ok(LogicalExpr::Literal(Value::NodeName(Arc::new(node_name))));
                }
                if let Some(catalog) = self.catalog_ref()
                    && let Ok(Some(nid)) = catalog.get_node(name)
                {
                    self.advance();
                    return Ok(LogicalExpr::Literal(Value::Node(nid)));
                }
                Err(format!(
                    "Fixed node '{}' not found (variables must begin with '?', e.g. '?{}') at line {}, col {}",
                    name, name, tok.span.line, tok.span.col
                ))
            }
            TokenKind::LPar => {
                self.advance();
                let inner = self.parse(0)?;
                self.expect(&TokenKind::RPar)?;
                Ok(inner)
            }
            TokenKind::LBracket => self.parse_list_literal(),
            TokenKind::LBrace => self.parse_dict_literal(),
            TokenKind::Not => {
                self.advance();
                let inner = self.parse(30)?;
                Ok(LogicalExpr::Not(Box::new(inner)))
            }
            TokenKind::Minus => {
                self.advance();
                match self.peek().kind {
                    TokenKind::Integer(i) => {
                        self.advance();
                        Ok(LogicalExpr::Literal(Value::Int(-i)))
                    }
                    TokenKind::IntMinMagnitude => {
                        self.advance();
                        Ok(LogicalExpr::Literal(Value::Int(i64::MIN)))
                    }
                    TokenKind::Float(f) => {
                        self.advance();
                        Ok(LogicalExpr::Literal(Value::Double(-f)))
                    }
                    _ => {
                        let inner = self.parse(60)?;
                        Ok(LogicalExpr::Sub(
                            Box::new(LogicalExpr::Literal(Value::Int(0))),
                            Box::new(inner),
                        ))
                    }
                }
            }
            TokenKind::Plus => {
                self.advance();
                let inner = self.parse(60)?;
                Ok(inner)
            }
            other => Err(format!(
                "Unexpected token '{:?}' in expression at line {}, col {}",
                other, tok.span.line, tok.span.col
            )),
        }
    }

    fn parse_list_literal(&mut self) -> Result<LogicalExpr, String> {
        self.expect(&TokenKind::LBracket)?;
        let mut items = Vec::new();
        if self.peek().kind == TokenKind::RBracket {
            self.advance();
            return Ok(LogicalExpr::Literal(Value::List(Vec::new())));
        }
        loop {
            items.push(self.parse(0)?);
            if self.peek().kind == TokenKind::Comma {
                self.advance();
                if self.peek().kind == TokenKind::RBracket {
                    self.advance();
                    break;
                }
            } else {
                self.expect(&TokenKind::RBracket)?;
                break;
            }
        }
        if items.iter().all(|e| matches!(e, LogicalExpr::Literal(_))) {
            let vals = items
                .into_iter()
                .map(|e| match e {
                    LogicalExpr::Literal(v) => v,
                    _ => unreachable!(),
                })
                .collect();
            Ok(LogicalExpr::Literal(Value::List(vals)))
        } else {
            Ok(LogicalExpr::List(items))
        }
    }

    fn parse_dict_literal(&mut self) -> Result<LogicalExpr, String> {
        self.expect(&TokenKind::LBrace)?;
        let mut entries = Vec::new();
        if self.peek().kind == TokenKind::RBrace {
            self.advance();
            return Ok(LogicalExpr::Literal(Value::Dict(BTreeMap::new())));
        }
        loop {
            let key_tok = self.advance().clone();
            let key = match key_tok.kind {
                TokenKind::Ident(s) | TokenKind::String(s) => s,
                other => {
                    return Err(format!(
                        "Expected dict key (identifier or string literal) inside '{{...}}', found '{:?}' at line {}, col {} (quote keywords like \"key\")",
                        other, key_tok.span.line, key_tok.span.col
                    ));
                }
            };
            self.expect(&TokenKind::Colon)?;
            let val = self.parse(0)?;
            entries.push((key, val));

            if self.peek().kind == TokenKind::Comma {
                self.advance();
                if self.peek().kind == TokenKind::RBrace {
                    self.advance();
                    break;
                }
            } else {
                self.expect(&TokenKind::RBrace)?;
                break;
            }
        }
        if entries
            .iter()
            .all(|(_, v)| matches!(v, LogicalExpr::Literal(_)))
        {
            let mut map = BTreeMap::new();
            for (k, v) in entries {
                let LogicalExpr::Literal(val) = v else {
                    unreachable!();
                };
                map.insert(k, val);
            }
            Ok(LogicalExpr::Literal(Value::Dict(map)))
        } else {
            Ok(LogicalExpr::Dict(entries))
        }
    }

    fn parse_function_call(&mut self, name: String, span: Span) -> Result<LogicalExpr, String> {
        self.advance(); // consume function name
        self.expect(&TokenKind::LPar)?;

        match name.to_uppercase().as_str() {
            "LABELS" => {
                let arg = self.parse_single_fn_arg("LABELS", span)?;
                Ok(LogicalExpr::Labels(Box::new(arg)))
            }
            "PROPERTIES" => {
                let arg = self.parse_single_fn_arg("PROPERTIES", span)?;
                Ok(LogicalExpr::Properties(Box::new(arg)))
            }
            "STR" => {
                let (expr, include_edges) = self.parse_str_fn_args(span)?;
                Ok(LogicalExpr::Str {
                    expr: Box::new(expr),
                    include_edges: include_edges.map(Box::new),
                })
            }
            "LEN" => {
                let arg = self.parse_single_fn_arg("LEN", span)?;
                Ok(LogicalExpr::Len(Box::new(arg)))
            }
            "COALESCE" => {
                let args = self.parse_coalesce_fn_args(span)?;
                Ok(LogicalExpr::Coalesce(args))
            }
            "NORMALIZE" => {
                let (expr, form) = self.parse_normalize_fn_args(span)?;
                Ok(LogicalExpr::Normalize {
                    expr: Box::new(expr),
                    form: form.map(Box::new),
                })
            }
            "REGEX" => {
                let (text, pattern, flags) = self.parse_regex_fn_args(span)?;
                Ok(LogicalExpr::Regex {
                    text: Box::new(text),
                    pattern: Box::new(pattern),
                    flags: flags.map(Box::new),
                })
            }
            "EDIT_DISTANCE" => {
                let (lhs, rhs, metric) = self.parse_edit_distance_fn_args(span)?;
                Ok(LogicalExpr::EditDistance {
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                    metric: metric.map(Box::new),
                })
            }
            "DATE" | "TIME" | "DATETIME" | "DATETIMESTAMP" => {
                let dt = self.parse_temporal_literal_args(&name, span)?;
                Ok(LogicalExpr::Literal(Value::DateTime(dt)))
            }
            "DECIMAL" => {
                let d = self.parse_decimal_literal_args(span)?;
                Ok(LogicalExpr::Literal(Value::Decimal(d)))
            }
            "COSINE_DISTANCE" => {
                let (lhs, rhs) = self.parse_two_fn_args("COSINE_DISTANCE", span)?;
                Ok(LogicalExpr::TensorDistance {
                    metric: DistanceMetric::Cosine,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            "COSINE_SIMILARITY" => {
                let (lhs, rhs) = self.parse_two_fn_args("COSINE_SIMILARITY", span)?;
                Ok(LogicalExpr::TensorDistance {
                    metric: DistanceMetric::CosineSimilarity,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            "EUCLIDEAN_DISTANCE" => {
                let (lhs, rhs) = self.parse_two_fn_args("EUCLIDEAN_DISTANCE", span)?;
                Ok(LogicalExpr::TensorDistance {
                    metric: DistanceMetric::Euclidean,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            "MANHATTAN_DISTANCE" => {
                let (lhs, rhs) = self.parse_two_fn_args("MANHATTAN_DISTANCE", span)?;
                Ok(LogicalExpr::TensorDistance {
                    metric: DistanceMetric::Manhattan,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            "DOT_PRODUCT" => {
                let (lhs, rhs) = self.parse_two_fn_args("DOT_PRODUCT", span)?;
                Ok(LogicalExpr::TensorDistance {
                    metric: DistanceMetric::DotProduct,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                })
            }
            "BM25_SCORE" => {
                let (object, index_name, query, k1, b) = self.parse_bm25_score_fn_args(span)?;
                Ok(LogicalExpr::Bm25Score {
                    object: Box::new(object),
                    index_name: Box::new(index_name),
                    query: Box::new(query),
                    k1: k1.map(Box::new),
                    b: b.map(Box::new),
                })
            }
            _ => {
                let msg = string_tensor_syntax_error(&name)
                    .unwrap_or_else(|| format!("Unknown function '{}'", name));
                Err(format!("{} at line {}, col {}", msg, span.line, span.col))
            }
        }
    }

    /// `DECIMAL("2.75")`, `DECIMAL(3)` or `DECIMAL(2.75)`: a fixed-point literal. Strings are
    /// parsed exactly; a Double literal uses its shortest decimal digits.
    fn parse_decimal_literal_args(&mut self, span: Span) -> Result<Decimal, String> {
        let tok = self.peek().clone();
        let parsed = match &tok.kind {
            TokenKind::String(s) => {
                self.advance();
                Decimal::parse(s)
            }
            TokenKind::Integer(i) => {
                let v = *i;
                self.advance();
                Decimal::from_int(v).ok_or_else(|| format!("'{}' is out of the decimal range", v))
            }
            TokenKind::IntMinMagnitude => return Err(int_min_magnitude_out_of_range(tok.span)),
            TokenKind::Float(f) => {
                let v = *f;
                self.advance();
                Decimal::from_f64(v).ok_or_else(|| format!("'{}' is out of the decimal range", v))
            }
            TokenKind::Minus => {
                self.advance();
                let next = self.peek().clone();
                match next.kind {
                    TokenKind::Integer(i) => {
                        self.advance();
                        Decimal::from_int(-i)
                            .ok_or_else(|| format!("'{}' is out of the decimal range", -i))
                    }
                    TokenKind::IntMinMagnitude => {
                        self.advance();
                        Decimal::from_int(i64::MIN)
                            .ok_or_else(|| format!("'{}' is out of the decimal range", i64::MIN))
                    }
                    TokenKind::Float(f) => {
                        self.advance();
                        Decimal::from_f64(-f)
                            .ok_or_else(|| format!("'{}' is out of the decimal range", -f))
                    }
                    other => {
                        return Err(format!(
                            "DECIMAL() expects a number after '-', found '{:?}' at line {}, col {}",
                            other, next.span.line, next.span.col
                        ));
                    }
                }
            }
            other => {
                return Err(format!(
                    "DECIMAL() expects a string or number literal argument, found '{:?}' at line {}, col {}",
                    other, tok.span.line, tok.span.col
                ));
            }
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "DECIMAL() accepts exactly 1 argument at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        parsed.map_err(|msg| {
            format!(
                "Invalid DECIMAL literal: {} at line {}, col {}",
                msg, span.line, span.col
            )
        })
    }

    fn parse_coalesce_fn_args(&mut self, span: Span) -> Result<Vec<LogicalExpr>, String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "COALESCE() requires at least 1 argument at line {}, col {}",
                span.line, span.col
            ));
        }
        let mut args = vec![self.parse(0)?];
        while self.peek().kind == TokenKind::Comma {
            self.advance();
            args.push(self.parse(0)?);
        }
        self.expect(&TokenKind::RPar)?;
        Ok(args)
    }

    fn parse_two_fn_args(
        &mut self,
        fn_name: &str,
        span: Span,
    ) -> Result<(LogicalExpr, LogicalExpr), String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "{}() requires 2 arguments at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        let lhs = self.parse(0)?;
        if self.peek().kind != TokenKind::Comma {
            return Err(format!(
                "{}() requires 2 arguments separated by ',' at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        self.advance(); // consume ','
        let rhs = self.parse(0)?;
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "{}() accepts exactly 2 arguments at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        Ok((lhs, rhs))
    }

    /// `BM25_SCORE(object, index_name, query [, k1 [, b]])`: 3 required arguments,
    /// up to 2 optional scoring-parameter overrides.
    fn parse_bm25_score_fn_args(&mut self, span: Span) -> Result<Bm25ScoreArgs, String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "BM25_SCORE() requires 3 to 5 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        let object = self.parse(0)?;
        if self.peek().kind != TokenKind::Comma {
            return Err(format!(
                "BM25_SCORE() requires 3 to 5 arguments separated by ',' at line {}, col {}",
                span.line, span.col
            ));
        }
        self.advance(); // consume ','
        let index_name = self.parse(0)?;
        if self.peek().kind != TokenKind::Comma {
            return Err(format!(
                "BM25_SCORE() requires 3 to 5 arguments separated by ',' at line {}, col {}",
                span.line, span.col
            ));
        }
        self.advance(); // consume ','
        let query = self.parse(0)?;
        let k1 = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            Some(self.parse(0)?)
        } else {
            None
        };
        let b = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            Some(self.parse(0)?)
        } else {
            None
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "BM25_SCORE() accepts at most 5 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        Ok((object, index_name, query, k1, b))
    }

    fn parse_temporal_literal_args(
        &mut self,
        fn_name: &str,
        span: Span,
    ) -> Result<DateTime, String> {
        let tok = self.peek().clone();
        if tok.kind == TokenKind::RPar {
            return Err(format!(
                "{}() requires 1 string literal argument at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        let val_str = match tok.kind {
            TokenKind::String(s) => {
                self.advance();
                s
            }
            other => {
                return Err(format!(
                    "{}() expects a string literal argument, found '{:?}' at line {}, col {}",
                    fn_name, other, tok.span.line, tok.span.col
                ));
            }
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "{}() accepts exactly 1 argument at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        DateTime::parse_typed(fn_name, &val_str)
            .expect("caller checked temporal constructor name")
            .map_err(|msg| {
                format!(
                    "Invalid {} literal '{}': {} at line {}, col {}",
                    fn_name, val_str, msg, span.line, span.col
                )
            })
    }

    fn parse_str_fn_args(
        &mut self,
        span: Span,
    ) -> Result<(LogicalExpr, Option<LogicalExpr>), String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "STR() requires 1 or 2 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        let expr = self.parse(0)?;
        let include_edges = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            let flag = self.parse(0)?;
            if let LogicalExpr::Literal(val) = &flag
                && !matches!(val, Value::Bool(_))
            {
                return Err(format!(
                    "STR() second argument (include_edges) must be a boolean at line {}, col {}",
                    span.line, span.col
                ));
            }
            Some(flag)
        } else {
            None
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "STR() accepts at most 2 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        Ok((expr, include_edges))
    }

    fn parse_single_fn_arg(&mut self, fn_name: &str, span: Span) -> Result<LogicalExpr, String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "{}() requires 1 argument at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        let arg = self.parse(0)?;
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "{}() accepts exactly 1 argument at line {}, col {}",
                fn_name, span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;
        Ok(arg)
    }

    fn parse_regex_fn_args(
        &mut self,
        span: Span,
    ) -> Result<(LogicalExpr, LogicalExpr, Option<LogicalExpr>), String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "REGEX() requires 2 or 3 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        let text = self.parse(0)?;
        if self.peek().kind != TokenKind::Comma {
            return Err(format!(
                "REGEX() requires 2 or 3 arguments separated by ',' at line {}, col {}",
                span.line, span.col
            ));
        }
        self.advance(); // consume ','
        let pattern = self.parse(0)?;
        let flags = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            Some(self.parse(0)?)
        } else {
            None
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "REGEX() accepts at most 3 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;

        // Validate constant pattern/flags at parse time for immediate error reporting.
        match (&pattern, &flags) {
            (LogicalExpr::Literal(Value::String(pat)), None) => {
                compile_regex(pat, "")
                    .map_err(|msg| format!("{} at line {}, col {}", msg, span.line, span.col))?;
            }
            (
                LogicalExpr::Literal(Value::String(pat)),
                Some(LogicalExpr::Literal(Value::String(fl))),
            ) => {
                compile_regex(pat, fl)
                    .map_err(|msg| format!("{} at line {}, col {}", msg, span.line, span.col))?;
            }
            (_, Some(LogicalExpr::Literal(Value::String(fl)))) => {
                validate_regex_flags(fl)
                    .map_err(|msg| format!("{} at line {}, col {}", msg, span.line, span.col))?;
            }
            _ => {}
        }

        Ok((text, pattern, flags))
    }

    fn parse_edit_distance_fn_args(
        &mut self,
        span: Span,
    ) -> Result<(LogicalExpr, LogicalExpr, Option<LogicalExpr>), String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "EDIT_DISTANCE() requires 2 or 3 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        let lhs = self.parse(0)?;
        if self.peek().kind != TokenKind::Comma {
            return Err(format!(
                "EDIT_DISTANCE() requires 2 or 3 arguments separated by ',' at line {}, col {}",
                span.line, span.col
            ));
        }
        self.advance(); // consume ','
        let rhs = self.parse(0)?;
        let metric = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            Some(self.parse(0)?)
        } else {
            None
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "EDIT_DISTANCE() accepts at most 3 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;

        // Validate constant string metric at parse time for immediate error reporting.
        if let Some(LogicalExpr::Literal(Value::String(m))) = &metric {
            EditDistanceMetric::parse(m)
                .map_err(|msg| format!("{} at line {}, col {}", msg, span.line, span.col))?;
        }

        Ok((lhs, rhs, metric))
    }

    fn parse_normalize_fn_args(
        &mut self,
        span: Span,
    ) -> Result<(LogicalExpr, Option<LogicalExpr>), String> {
        if self.peek().kind == TokenKind::RPar {
            return Err(format!(
                "NORMALIZE() requires 1 or 2 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        let expr = self.parse(0)?;
        let form = if self.peek().kind == TokenKind::Comma {
            self.advance(); // consume ','
            Some(self.parse(0)?)
        } else {
            None
        };
        if self.peek().kind == TokenKind::Comma {
            return Err(format!(
                "NORMALIZE() accepts at most 2 arguments at line {}, col {}",
                span.line, span.col
            ));
        }
        self.expect(&TokenKind::RPar)?;

        // Validate constant string form at parse time for immediate error reporting.
        if let Some(LogicalExpr::Literal(Value::String(f))) = &form {
            NormalizeForm::parse(f)
                .map_err(|msg| format!("{} at line {}, col {}", msg, span.line, span.col))?;
        }

        Ok((expr, form))
    }

    fn apply_postfix(&mut self, lhs: LogicalExpr, op_token: Token) -> Result<LogicalExpr, String> {
        match op_token.kind {
            TokenKind::At => {
                let valid_target = matches!(
                    &lhs,
                    LogicalExpr::Var(_)
                        | LogicalExpr::Literal(
                            Value::Node(_) | Value::NodeName(_) | Value::Edge(_)
                        )
                );
                if !valid_target {
                    return Err(format!(
                        "Graph qualifier '@' is only supported on variables or fixed node/edge identifiers at line {}, col {}",
                        op_token.span.line, op_token.span.col
                    ));
                }
                let next = self.peek().clone();
                let graph = match next.kind {
                    TokenKind::Ident(name) | TokenKind::String(name) => {
                        self.advance();
                        GraphRef::Name(name)
                    }
                    TokenKind::Parameter(param) => {
                        self.advance();
                        GraphRef::Param(param)
                    }
                    TokenKind::Variable(v) => {
                        return Err(format!(
                            "Graph variables (?{}) are not supported after '@'; use a graph name or $param at line {}, col {}",
                            v, next.span.line, next.span.col
                        ));
                    }
                    other => {
                        return Err(format!(
                            "Expected graph name or $param after '@', found '{:?}' at line {}, col {}",
                            other, next.span.line, next.span.col
                        ));
                    }
                };
                Ok(LogicalExpr::Qualified {
                    target: Box::new(lhs),
                    graph,
                })
            }
            TokenKind::PropertyKey(key) => match lhs {
                LogicalExpr::Var(var) => Ok(LogicalExpr::Property { var, key }),
                LogicalExpr::Qualified { target, graph } => {
                    Ok(LogicalExpr::QualifiedProperty { target, graph, key })
                }
                _ => Err(format!(
                    "Property access '.{}' is only supported on variables or graph-qualified entities at line {}, col {}",
                    key, op_token.span.line, op_token.span.col
                )),
            },
            TokenKind::Dot => {
                let next = self.peek().clone();
                let key = match next.kind {
                    TokenKind::Ident(k) | TokenKind::PropertyKey(k) => {
                        self.advance();
                        k
                    }
                    _ => {
                        return Err(format!(
                            "Expected property name after '.' at line {}, col {}",
                            next.span.line, next.span.col
                        ));
                    }
                };
                match lhs {
                    LogicalExpr::Var(var) => Ok(LogicalExpr::Property { var, key }),
                    LogicalExpr::Qualified { target, graph } => {
                        Ok(LogicalExpr::QualifiedProperty { target, graph, key })
                    }
                    _ => Err(format!(
                        "Property access '.{}' is only supported on variables or graph-qualified entities at line {}, col {}",
                        key, op_token.span.line, op_token.span.col
                    )),
                }
            }
            TokenKind::Is => {
                let next = self.peek().clone();
                if next.kind == TokenKind::Not {
                    self.advance();
                    self.expect(&TokenKind::Null)?;
                    Ok(LogicalExpr::Neq(
                        Box::new(lhs),
                        Box::new(LogicalExpr::Literal(Value::Null)),
                    ))
                } else if next.kind == TokenKind::Null {
                    self.advance();
                    Ok(LogicalExpr::Eq(
                        Box::new(lhs),
                        Box::new(LogicalExpr::Literal(Value::Null)),
                    ))
                } else {
                    Err(format!(
                        "Expected NULL or NOT NULL after IS at line {}, col {}",
                        next.span.line, next.span.col
                    ))
                }
            }
            _ => unreachable!(),
        }
    }

    fn apply_infix(
        &mut self,
        lhs: LogicalExpr,
        op_token: Token,
        rhs: LogicalExpr,
    ) -> Result<LogicalExpr, String> {
        let boxed_l = Box::new(lhs);
        let boxed_r = Box::new(rhs);

        match op_token.kind {
            TokenKind::Or => Ok(LogicalExpr::Or(boxed_l, boxed_r)),
            TokenKind::And => Ok(LogicalExpr::And(boxed_l, boxed_r)),
            TokenKind::Eq => Ok(LogicalExpr::Eq(boxed_l, boxed_r)),
            TokenKind::Neq => Ok(LogicalExpr::Neq(boxed_l, boxed_r)),
            TokenKind::Lt => Ok(LogicalExpr::Lt(boxed_l, boxed_r)),
            TokenKind::Lte => Ok(LogicalExpr::Lte(boxed_l, boxed_r)),
            TokenKind::Gt => Ok(LogicalExpr::Gt(boxed_l, boxed_r)),
            TokenKind::Gte => Ok(LogicalExpr::Gte(boxed_l, boxed_r)),
            TokenKind::Plus => Ok(LogicalExpr::Add(boxed_l, boxed_r)),
            TokenKind::Minus => Ok(LogicalExpr::Sub(boxed_l, boxed_r)),
            TokenKind::Star => Ok(LogicalExpr::Mul(boxed_l, boxed_r)),
            TokenKind::Slash => Ok(LogicalExpr::Div(boxed_l, boxed_r)),
            TokenKind::Percent => Ok(LogicalExpr::Mod(boxed_l, boxed_r)),
            _ => Err(format!(
                "Unexpected infix operator '{:?}' at line {}, col {}",
                op_token.kind, op_token.span.line, op_token.span.col
            )),
        }
    }
}

fn postfix_binding_power(kind: &TokenKind) -> Option<u8> {
    match kind {
        TokenKind::At => Some(90),
        TokenKind::PropertyKey(_) | TokenKind::Dot => Some(80),
        TokenKind::Is => Some(40),
        _ => None,
    }
}

fn infix_binding_power(kind: &TokenKind) -> Option<(u8, u8)> {
    match kind {
        TokenKind::Or => Some((10, 11)),
        TokenKind::And => Some((20, 21)),
        TokenKind::Eq
        | TokenKind::Neq
        | TokenKind::Lt
        | TokenKind::Lte
        | TokenKind::Gt
        | TokenKind::Gte => Some((40, 41)),
        TokenKind::Plus | TokenKind::Minus => Some((50, 51)),
        TokenKind::Star | TokenKind::Slash | TokenKind::Percent => Some((55, 56)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::parser::lexer::Lexer;

    fn parse_test_expr(input: &str) -> (LogicalExpr, VarManager) {
        let mut lexer = Lexer::new(input);
        let tokens = lexer.tokenize().expect("lexing failed");
        let mut pos = 0;
        let mut var_mgr = VarManager::new();
        let expr = ExprParser::new(&tokens, &mut pos, &mut var_mgr)
            .parse(0)
            .expect("expr parsing failed");
        (expr, var_mgr)
    }

    #[test]
    fn test_parse_literals_and_variables() {
        let (expr, _) = parse_test_expr("123");
        assert_eq!(expr, LogicalExpr::Literal(Value::Int(123)));

        let (expr, _) = parse_test_expr("2.75");
        assert_eq!(expr, LogicalExpr::Literal(Value::Double(2.75)));

        let (expr, _) = parse_test_expr("\"hello\"");
        assert_eq!(expr, LogicalExpr::Literal(Value::string("hello")));

        let (expr, _) = parse_test_expr("true");
        assert_eq!(expr, LogicalExpr::Literal(Value::Bool(true)));

        let (expr, _) = parse_test_expr("null");
        assert_eq!(expr, LogicalExpr::Literal(Value::Null));

        let (expr, var_mgr) = parse_test_expr("?person");
        let var = var_mgr.vars()[0].clone();
        assert_eq!(expr, LogicalExpr::Var(var));
    }

    #[test]
    fn test_parse_property_access() {
        let (expr, var_mgr) = parse_test_expr("?p.age");
        let var = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Property {
                var,
                key: "age".to_string()
            }
        );
    }

    #[test]
    fn test_parse_comparison_and_precedence() {
        let (expr, var_mgr) = parse_test_expr("?p.age >= 50 AND ?p.active == true");
        let var = var_mgr.vars()[0].clone();
        let expected = LogicalExpr::And(
            Box::new(LogicalExpr::Gte(
                Box::new(LogicalExpr::Property {
                    var: var.clone(),
                    key: "age".to_string(),
                }),
                Box::new(LogicalExpr::Literal(Value::Int(50))),
            )),
            Box::new(LogicalExpr::Eq(
                Box::new(LogicalExpr::Property {
                    var,
                    key: "active".to_string(),
                }),
                Box::new(LogicalExpr::Literal(Value::Bool(true))),
            )),
        );
        assert_eq!(expr, expected);
    }

    #[test]
    fn test_parse_multiplicative_precedence_and_associativity() {
        let cases = [
            ("2 + 3 * 4", "(Int(2) + (Int(3) * Int(4)))"),
            ("10 - 6 / 4", "(Int(10) - (Int(6) / Int(4)))"),
            ("2 * 3 % 4", "((Int(2) * Int(3)) % Int(4))"),
            ("20 / 2 / 5", "((Int(20) / Int(2)) / Int(5))"),
            ("(2 + 3) * 4", "((Int(2) + Int(3)) * Int(4))"),
            ("?a * 2 > 5", "((?a * Int(2)) > Int(5))"),
            ("-?a * 2", "((Int(0) - ?a) * Int(2))"),
        ];
        for (input, expected) in cases {
            let (expr, _) = parse_test_expr(input);
            assert_eq!(expr.to_string(), expected, "{input}");
        }
    }

    #[test]
    fn test_parse_arithmetic_precedence() {
        let (expr, var_mgr) = parse_test_expr("?p.age + 10 >= 50");
        let var = var_mgr.vars()[0].clone();
        let expected = LogicalExpr::Gte(
            Box::new(LogicalExpr::Add(
                Box::new(LogicalExpr::Property {
                    var,
                    key: "age".to_string(),
                }),
                Box::new(LogicalExpr::Literal(Value::Int(10))),
            )),
            Box::new(LogicalExpr::Literal(Value::Int(50))),
        );
        assert_eq!(expr, expected);
    }

    #[test]
    fn test_parse_parentheses_and_not() {
        let (expr, var_mgr) = parse_test_expr("NOT (?p.age < 18 OR ?p.age > 65)");
        let var = var_mgr.vars()[0].clone();
        let expected = LogicalExpr::Not(Box::new(LogicalExpr::Or(
            Box::new(LogicalExpr::Lt(
                Box::new(LogicalExpr::Property {
                    var: var.clone(),
                    key: "age".to_string(),
                }),
                Box::new(LogicalExpr::Literal(Value::Int(18))),
            )),
            Box::new(LogicalExpr::Gt(
                Box::new(LogicalExpr::Property {
                    var,
                    key: "age".to_string(),
                }),
                Box::new(LogicalExpr::Literal(Value::Int(65))),
            )),
        )));
        assert_eq!(expr, expected);
    }

    #[test]
    fn test_parse_is_null_and_is_not_null() {
        let (expr, var_mgr) = parse_test_expr("?p.email IS NOT NULL");
        let var = var_mgr.vars()[0].clone();
        let expected = LogicalExpr::Neq(
            Box::new(LogicalExpr::Property {
                var,
                key: "email".to_string(),
            }),
            Box::new(LogicalExpr::Literal(Value::Null)),
        );
        assert_eq!(expr, expected);
    }

    #[test]
    fn test_rejects_variable_without_question_mark() {
        let mut lexer = Lexer::new("p.age >= 50");
        let tokens = lexer.tokenize().expect("lexing failed");
        let mut pos = 0;
        let mut var_mgr = VarManager::new();
        let res = ExprParser::new(&tokens, &mut pos, &mut var_mgr).parse(0);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("variables must begin with '?'"));
    }

    #[test]
    fn test_parse_labels_function() {
        let (expr, var_mgr) = parse_test_expr("LABELS(?x)");
        let x = var_mgr.vars()[0].clone();
        assert_eq!(expr, LogicalExpr::Labels(Box::new(LogicalExpr::Var(x))));

        // Case-insensitive
        let (expr_lower, var_mgr2) = parse_test_expr("labels(?x) != Labels(?y)");
        let x2 = var_mgr2.vars()[0].clone();
        let y2 = var_mgr2.vars()[1].clone();
        assert_eq!(
            expr_lower,
            LogicalExpr::Neq(
                Box::new(LogicalExpr::Labels(Box::new(LogicalExpr::Var(x2)))),
                Box::new(LogicalExpr::Labels(Box::new(LogicalExpr::Var(y2)))),
            )
        );
    }

    #[test]
    fn test_parse_labels_errors() {
        for (input, expected_err) in [
            ("LABELS()", "requires 1 argument"),
            ("LABELS(?x, ?y)", "accepts exactly 1 argument"),
            ("PROPERTIES()", "requires 1 argument"),
            ("PROPERTIES(?x, ?y)", "accepts exactly 1 argument"),
            ("UNKNOWN_FN(?x)", "Unknown function"),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut var_mgr = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut var_mgr).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }

    #[test]
    fn test_parse_properties_function() {
        let (expr, var_mgr) = parse_test_expr("PROPERTIES(?x)");
        let x = var_mgr.vars()[0].clone();
        assert_eq!(expr, LogicalExpr::Properties(Box::new(LogicalExpr::Var(x))));

        // Case-insensitive
        let (expr_lower, var_mgr2) = parse_test_expr("properties(?x) != Properties(?y)");
        let x2 = var_mgr2.vars()[0].clone();
        let y2 = var_mgr2.vars()[1].clone();
        assert_eq!(
            expr_lower,
            LogicalExpr::Neq(
                Box::new(LogicalExpr::Properties(Box::new(LogicalExpr::Var(x2)))),
                Box::new(LogicalExpr::Properties(Box::new(LogicalExpr::Var(y2)))),
            )
        );
    }

    #[test]
    fn test_parse_regex_function() {
        let (expr, var_mgr) = parse_test_expr(r#"REGEX(?x.key, r"^\d{4}-\d{2}-\d{2}$", "i")"#);
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Regex {
                text: Box::new(LogicalExpr::Property {
                    var: x,
                    key: "key".to_string(),
                }),
                pattern: Box::new(LogicalExpr::Literal(Value::string(r"^\d{4}-\d{2}-\d{2}$"))),
                flags: Some(Box::new(LogicalExpr::Literal(Value::string("i")))),
            }
        );

        // 2-arg form and case-insensitive function name
        let (expr2, var_mgr2) = parse_test_expr(r#"regex(?x.name, r"^A")"#);
        let x2 = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr2,
            LogicalExpr::Regex {
                text: Box::new(LogicalExpr::Property {
                    var: x2,
                    key: "name".to_string(),
                }),
                pattern: Box::new(LogicalExpr::Literal(Value::string("^A"))),
                flags: None,
            }
        );

        // Dynamic $param pattern and flags
        let (expr3, var_mgr3) = parse_test_expr(r#"Regex(?x.name, $pat, $flags)"#);
        let x3 = var_mgr3.vars()[0].clone();
        assert_eq!(
            expr3,
            LogicalExpr::Regex {
                text: Box::new(LogicalExpr::Property {
                    var: x3,
                    key: "name".to_string(),
                }),
                pattern: Box::new(LogicalExpr::Param("pat".to_string())),
                flags: Some(Box::new(LogicalExpr::Param("flags".to_string()))),
            }
        );
    }

    #[test]
    fn test_parse_regex_errors() {
        for (input, expected_err) in [
            ("REGEX()", "requires 2 or 3 arguments"),
            ("REGEX(?x)", "requires 2 or 3 arguments"),
            (r#"REGEX(?x, "a", "i", "m")"#, "accepts at most 3 arguments"),
            (r#"REGEX(?x, "[unclosed")"#, "Invalid regular expression"),
            (r#"REGEX(?x, "abc", "z")"#, "Invalid REGEX flag 'z'"),
            (r#"REGEX(?x, $pat, "g")"#, "Invalid REGEX flag 'g'"),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut var_mgr = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut var_mgr).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            let err = res.unwrap_err();
            assert!(
                err.contains(expected_err),
                "Unexpected error for '{}': got '{}'",
                input,
                err
            );
        }
    }

    #[test]
    fn test_parse_bm25_score_function() {
        let (expr, var_mgr) = parse_test_expr(r#"BM25_SCORE(?p, "paper_bm25", "graph joins")"#);
        let p = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Bm25Score {
                object: Box::new(LogicalExpr::Var(p)),
                index_name: Box::new(LogicalExpr::Literal(Value::string("paper_bm25"))),
                query: Box::new(LogicalExpr::Literal(Value::string("graph joins"))),
                k1: None,
                b: None,
            }
        );

        // 5-arg form, case-insensitive name, $param index and query
        let (expr2, var_mgr2) = parse_test_expr(r#"bm25_score(?p, $idx, $q, 1.5, 0.6)"#);
        let p2 = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr2,
            LogicalExpr::Bm25Score {
                object: Box::new(LogicalExpr::Var(p2)),
                index_name: Box::new(LogicalExpr::Param("idx".to_string())),
                query: Box::new(LogicalExpr::Param("q".to_string())),
                k1: Some(Box::new(LogicalExpr::Literal(Value::Double(1.5)))),
                b: Some(Box::new(LogicalExpr::Literal(Value::Double(0.6)))),
            }
        );
    }

    #[test]
    fn test_parse_bm25_score_errors() {
        for (input, expected_err) in [
            ("BM25_SCORE()", "requires 3 to 5 arguments"),
            ("BM25_SCORE(?p)", "requires 3 to 5 arguments"),
            (r#"BM25_SCORE(?p, "idx")"#, "requires 3 to 5 arguments"),
            (
                r#"BM25_SCORE(?p, "idx", "q", 1.2, 0.75, 3)"#,
                "accepts at most 5 arguments",
            ),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut var_mgr = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut var_mgr).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            let err = res.unwrap_err();
            assert!(
                err.contains(expected_err),
                "Unexpected error for '{}': got '{}'",
                input,
                err
            );
        }
    }

    #[test]
    fn test_parse_edit_distance_function() {
        let (expr, var_mgr) = parse_test_expr(r#"EDIT_DISTANCE(?x.name, "Beta")"#);
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::EditDistance {
                lhs: Box::new(LogicalExpr::Property {
                    var: x,
                    key: "name".to_string(),
                }),
                rhs: Box::new(LogicalExpr::Literal(Value::string("Beta"))),
                metric: None,
            }
        );

        let (expr2, var_mgr2) = parse_test_expr(r#"edit_distance(?x.a, $target, "damerau")"#);
        let x2 = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr2,
            LogicalExpr::EditDistance {
                lhs: Box::new(LogicalExpr::Property {
                    var: x2,
                    key: "a".to_string(),
                }),
                rhs: Box::new(LogicalExpr::Param("target".to_string())),
                metric: Some(Box::new(LogicalExpr::Literal(Value::string("damerau")))),
            }
        );

        let (expr3, var_mgr3) = parse_test_expr(r#"EDIT_DISTANCE(?x.a, "b", $metric)"#);
        let x3 = var_mgr3.vars()[0].clone();
        assert_eq!(
            expr3,
            LogicalExpr::EditDistance {
                lhs: Box::new(LogicalExpr::Property {
                    var: x3,
                    key: "a".to_string(),
                }),
                rhs: Box::new(LogicalExpr::Literal(Value::string("b"))),
                metric: Some(Box::new(LogicalExpr::Param("metric".to_string()))),
            }
        );

        for (input, expected_err) in [
            ("EDIT_DISTANCE()", "requires 2 or 3 arguments"),
            ("EDIT_DISTANCE(?x)", "requires 2 or 3 arguments"),
            (
                r#"EDIT_DISTANCE(?x, "a", "LCS", "extra")"#,
                "accepts at most 3 arguments",
            ),
            (
                r#"EDIT_DISTANCE(?x, "a", "BOGUS")"#,
                "Invalid EDIT_DISTANCE metric 'BOGUS'",
            ),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut vm = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut vm).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }

    #[test]
    fn test_parse_str_function() {
        let (expr, var_mgr) = parse_test_expr("STR(?x.count)");
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Str {
                expr: Box::new(LogicalExpr::Property {
                    var: x,
                    key: "count".to_string(),
                }),
                include_edges: None,
            }
        );

        let (expr2, var_mgr2) = parse_test_expr("str(?n)");
        let n = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr2,
            LogicalExpr::Str {
                expr: Box::new(LogicalExpr::Var(n)),
                include_edges: None,
            }
        );

        let (expr3, var_mgr3) = parse_test_expr("STR(?p, true)");
        let p = var_mgr3.vars()[0].clone();
        assert_eq!(
            expr3,
            LogicalExpr::Str {
                expr: Box::new(LogicalExpr::Var(p)),
                include_edges: Some(Box::new(LogicalExpr::Literal(Value::Bool(true)))),
            }
        );

        for (input, expected_err) in [
            ("STR()", "requires 1 or 2 arguments"),
            ("STR(?x, 42)", "must be a boolean"),
            ("STR(?x, true, false)", "accepts at most 2 arguments"),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut vm = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut vm).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }

    #[test]
    fn test_parse_len_function() {
        let (expr, var_mgr) = parse_test_expr("LEN(?x.tags)");
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Len(Box::new(LogicalExpr::Property {
                var: x,
                key: "tags".to_string(),
            }))
        );

        let (expr2, var_mgr2) = parse_test_expr("len(?p)");
        let p = var_mgr2.vars()[0].clone();
        assert_eq!(expr2, LogicalExpr::Len(Box::new(LogicalExpr::Var(p))));

        let (expr3, var_mgr3) = parse_test_expr("Len(LABELS(?n))");
        let n = var_mgr3.vars()[0].clone();
        assert_eq!(
            expr3,
            LogicalExpr::Len(Box::new(LogicalExpr::Labels(Box::new(LogicalExpr::Var(n)))))
        );

        for (input, expected_err) in [
            ("LEN()", "requires 1 argument"),
            ("LEN(?x, ?y)", "accepts exactly 1 argument"),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut vm = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut vm).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }

    #[test]
    fn test_parse_coalesce_function() {
        let (expr, var_mgr) = parse_test_expr(r#"COALESCE(?x.a, ?x.b, "default")"#);
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Coalesce(vec![
                LogicalExpr::Property {
                    var: x.clone(),
                    key: "a".to_string(),
                },
                LogicalExpr::Property {
                    var: x,
                    key: "b".to_string(),
                },
                LogicalExpr::Literal(Value::string("default")),
            ])
        );

        let (expr_single, var_mgr2) = parse_test_expr("coalesce(?p)");
        let p = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr_single,
            LogicalExpr::Coalesce(vec![LogicalExpr::Var(p)])
        );

        for (input, expected_err) in [
            ("COALESCE()", "requires at least 1 argument"),
            ("COALESCE(?x,)", "Unexpected token"),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut vm = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut vm).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }

    #[test]
    fn test_parse_normalize_function() {
        let (expr, var_mgr) = parse_test_expr("NORMALIZE(?x.name)");
        let x = var_mgr.vars()[0].clone();
        assert_eq!(
            expr,
            LogicalExpr::Normalize {
                expr: Box::new(LogicalExpr::Property {
                    var: x,
                    key: "name".to_string(),
                }),
                form: None,
            }
        );

        let (expr2, var_mgr2) = parse_test_expr(r#"normalize(?x.name, "nfc_casefold")"#);
        let x2 = var_mgr2.vars()[0].clone();
        assert_eq!(
            expr2,
            LogicalExpr::Normalize {
                expr: Box::new(LogicalExpr::Property {
                    var: x2,
                    key: "name".to_string(),
                }),
                form: Some(Box::new(LogicalExpr::Literal(Value::string(
                    "nfc_casefold"
                )))),
            }
        );

        let (expr3, var_mgr3) = parse_test_expr("NORMALIZE(?x.name, $form)");
        let x3 = var_mgr3.vars()[0].clone();
        assert_eq!(
            expr3,
            LogicalExpr::Normalize {
                expr: Box::new(LogicalExpr::Property {
                    var: x3,
                    key: "name".to_string(),
                }),
                form: Some(Box::new(LogicalExpr::Param("form".to_string()))),
            }
        );

        for (input, expected_err) in [
            ("NORMALIZE()", "requires 1 or 2 arguments"),
            (
                r#"NORMALIZE(?x, "NFC", "extra")"#,
                "accepts at most 2 arguments",
            ),
            (
                r#"NORMALIZE(?x, "BOGUS")"#,
                "Invalid NORMALIZE form 'BOGUS'",
            ),
        ] {
            let mut lexer = Lexer::new(input);
            let tokens = lexer.tokenize().expect("lexing failed");
            let mut pos = 0;
            let mut vm = VarManager::new();
            let res = ExprParser::new(&tokens, &mut pos, &mut vm).parse(0);
            assert!(res.is_err(), "Expected error for '{}'", input);
            assert!(
                res.unwrap_err().contains(expected_err),
                "Unexpected error for '{}'",
                input
            );
        }
    }
}
