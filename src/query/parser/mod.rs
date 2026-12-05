pub mod expr_parser;
pub mod lexer;

use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, NodeId};
use crate::catalog::{DateTime, GraphCatalog, IndexTarget, NodeName, Value, parse_typed_tensor};
use crate::query::logical::expr::{DerivedExpr, LogicalExpr};
use crate::query::logical::op::{AggregateSpec, Op, ProcedureKind};
use crate::query::logical::path::{PathExpr, PathMode, PathPattern};
use crate::query::logical::pattern::{OpBasicGraphPattern, VarOr};
use crate::query::logical::update::{InsertNodeTarget, UpdateAction};
use crate::query::params::Params;
use crate::query::parser::expr_parser::ExprParser;
use crate::query::parser::lexer::{Lexer, Token, TokenKind};
use crate::query::var::{Var, VarManager, VarType};
use crate::storage::text_search::{NormalizeType, TokenizeType};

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

pub struct QueryParser<'a> {
    tokens: Vec<Token>,
    pos: usize,
    var_mgr: &'a mut VarManager,
    catalog: Option<Arc<GraphCatalog>>,
    params: Option<&'a Params>,
}

impl<'a> QueryParser<'a> {
    pub fn new(tokens: Vec<Token>, var_mgr: &'a mut VarManager) -> Self {
        Self {
            tokens,
            pos: 0,
            var_mgr,
            catalog: None,
            params: None,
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
            params: None,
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
            params: Some(params),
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

            let inner = self.parse_union_or_query()?;
            return Ok(Op::explain(inner, analyze));
        }

        self.parse_union_or_query()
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
            branches_raw.push(self.parse_query_body()?);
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

        let mut branches: Vec<(Op, Vec<Var>)> = Vec::with_capacity(branches_raw.len());
        let mut expected_headers: Option<Vec<String>> = None;

        for branch_op in branches_raw {
            let (b_headers, b_vars) = match &branch_op {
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
                        "Each branch of a UNION query must end with a RETURN clause".to_string(),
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
        })
    }

    /// Parses an embedded graph pattern block (`<pattern> [OPTIONAL { ... }]* [WHERE <expr>]`)
    /// inside `EXISTS { ... }` or `OPTIONAL { ... }`.
    pub(crate) fn parse_embedded_pattern_block(
        tokens: &[Token],
        pos: &mut usize,
        var_mgr: &mut VarManager,
        catalog: Option<Arc<GraphCatalog>>,
        params: Option<&Params>,
    ) -> Result<Op, String> {
        let mut sub_parser = QueryParser {
            tokens: tokens.to_vec(),
            pos: *pos,
            var_mgr,
            catalog,
            params,
        };
        let op = sub_parser.parse_pattern_block()?;
        *pos = sub_parser.pos;
        Ok(op)
    }

    fn parse_pattern_block(&mut self) -> Result<Op, String> {
        let bgp = self.parse_match()?;
        let mut op = Op::bgp(bgp);

        while *self.peek_kind() == TokenKind::Optional {
            self.advance();
            self.expect(&TokenKind::LBrace)?;
            let right = self.parse_pattern_block()?;
            self.expect(&TokenKind::RBrace)?;
            op = op.optional(right);
        }

        if *self.peek_kind() == TokenKind::Where {
            self.advance();
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;
            op = op.r#where(expr);
        }

        Ok(op)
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
        if !index_kind.eq_ignore_ascii_case("TEXT") {
            return Err(format!(
                "Unknown index type \"{}\". Supported index types: TEXT",
                index_kind
            ));
        }
        self.expect_ident_ci("INDEX")?;

        let index_name = match self.advance().kind {
            TokenKind::String(s) => s,
            other => {
                return Err(format!(
                    "Expected string literal index name after CREATE TEXT INDEX, found {:?}",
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
                    return Err(format!("Duplicate TEXT INDEX option: \"{}\"", opt_key));
                }

                // Accept '=' (MillenniumDB syntax) or ':'
                match self.peek_kind() {
                    TokenKind::Eq | TokenKind::Colon => {
                        self.advance();
                    }
                    other => {
                        return Err(format!(
                            "Expected '=' after option \"{}\" in CREATE TEXT INDEX, found {:?}",
                            opt_key, other
                        ));
                    }
                }

                let opt_val = match self.advance().kind {
                    TokenKind::String(s) => s,
                    other => {
                        return Err(format!(
                            "Option \"{}\" expects a string value, found {:?}",
                            opt_key, other
                        ));
                    }
                };

                match opt_key.as_str() {
                    "property" => {
                        if opt_val.is_empty() {
                            return Err("TEXT INDEX option \"property\" cannot be empty".into());
                        }
                        property = Some(opt_val);
                    }
                    "normalization" => {
                        normalization = NormalizeType::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid normalization: \"{}\". Expected one of: {{ identity, nfkdCasefold }}",
                                opt_val
                            )
                        })?;
                    }
                    "tokenization" => {
                        tokenization = TokenizeType::from_option_str(&opt_val).ok_or_else(|| {
                            format!(
                                "Invalid tokenization: \"{}\". Expected one of: {{ identity, wsSplitPunc, wsRmPunc, wsKeepPunc }}",
                                opt_val
                            )
                        })?;
                    }
                    "target" => {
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
                    other => {
                        return Err(format!(
                            "Unknown TEXT INDEX option: \"{}\". Expected one of: {{ property, normalization, tokenization, target }}",
                            other
                        ));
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

        let property = property
            .ok_or_else(|| "Missing required TEXT INDEX option: \"property\"".to_string())?;

        Ok(Op::update(
            None,
            vec![UpdateAction::CreateTextIndex {
                name: index_name,
                property,
                target,
                normalization,
                tokenization,
            }],
        ))
    }

    fn parse_drop_index(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("DROP")?;
        let index_kind = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected index type (e.g. 'TEXT') after DROP, found {:?}",
                    other
                ));
            }
        };
        if !index_kind.eq_ignore_ascii_case("TEXT") {
            return Err(format!(
                "Unknown index type \"{}\". Supported index types: TEXT",
                index_kind
            ));
        }
        self.expect_ident_ci("INDEX")?;

        let index_name = match self.advance().kind {
            TokenKind::String(s) => s,
            other => {
                return Err(format!(
                    "Expected string literal index name after DROP TEXT INDEX, found {:?}",
                    other
                ));
            }
        };

        Ok(Op::update(
            None,
            vec![UpdateAction::DropTextIndex { name: index_name }],
        ))
    }

    fn parse_show_index(&mut self) -> Result<Op, String> {
        self.expect_ident_ci("SHOW")?;
        let index_kind = match self.advance().kind {
            TokenKind::Ident(s) => s,
            other => {
                return Err(format!(
                    "Expected index type (e.g. 'TEXT') after SHOW, found {:?}",
                    other
                ));
            }
        };
        if !index_kind.eq_ignore_ascii_case("TEXT") {
            return Err(format!(
                "Unknown index type \"{}\". Supported index types: TEXT",
                index_kind
            ));
        }
        if self.is_ident_ci("INDEX") || self.is_ident_ci("INDEXES") {
            self.advance();
        } else {
            let tok = self.peek();
            return Err(format!(
                "Expected 'INDEX' or 'INDEXES' after SHOW TEXT, found '{:?}' at line {}, col {}",
                tok.kind, tok.span.line, tok.span.col
            ));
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

        let procedure = if proc_name.eq_ignore_ascii_case("TEXT_SEARCH") {
            ProcedureKind::TextSearch
        } else {
            return Err(format!("Unknown procedure: \"{}\"", proc_name));
        };

        self.expect(&TokenKind::LPar)?;
        let mut args = Vec::new();
        if *self.peek_kind() != TokenKind::RPar {
            loop {
                let expr = ExprParser::with_context(
                    &self.tokens,
                    &mut self.pos,
                    self.var_mgr,
                    self.catalog.clone(),
                    self.params,
                )
                .parse(0)?;
                args.push(expr);
                if *self.peek_kind() == TokenKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RPar)?;

        match procedure {
            ProcedureKind::TextSearch => {
                if args.len() < 2 || args.len() > 4 {
                    return Err(format!(
                        "TEXT_SEARCH expects between 2 and 4 arguments, got {}",
                        args.len()
                    ));
                }
            }
        }

        const VALID_SLOTS: &[&str] = &["object", "match", "score", "errors"];
        const DEFAULT_SLOTS: &[&str] = &["object", "match"];

        let mut yield_vars: Vec<(String, Var)> = Vec::new();
        if self.is_ident_ci("YIELD") {
            self.advance();
            if *self.peek_kind() == TokenKind::Star {
                self.advance();
                for &slot in DEFAULT_SLOTS {
                    let vt = if slot == "object" {
                        VarType::Node
                    } else {
                        VarType::Variant
                    };
                    let v = self.var_mgr.get_or_create_var(slot, vt);
                    yield_vars.push((slot.to_string(), v));
                }
            } else {
                let mut seen_slots = HashSet::new();
                loop {
                    let slot_raw = match self.advance().kind {
                        TokenKind::Variable(name) => name,
                        other => {
                            return Err(format!(
                                "Expected variable after YIELD, found {:?}",
                                other
                            ));
                        }
                    };
                    let slot = slot_raw.to_ascii_lowercase();
                    if !VALID_SLOTS.contains(&slot.as_str()) {
                        return Err(format!(
                            "TEXT_SEARCH has an unexpected yield variable: \"{}\". Valid yield variables: {{ object, match, score, errors }}",
                            slot_raw
                        ));
                    }
                    if !seen_slots.insert(slot.clone()) {
                        return Err(format!(
                            "Duplicate yield variable \"{}\" in CALL {}",
                            slot_raw, procedure
                        ));
                    }

                    let target_name = if *self.peek_kind() == TokenKind::As {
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
                        slot_raw
                    };

                    // Reserve 6 bytes in BindingId for `object` so downstream MATCH patterns
                    // can probe NodeId/EdgeId directly without BindingId overlap.
                    let vt = if slot == "object" {
                        VarType::Node
                    } else {
                        VarType::Variant
                    };
                    let v = self.var_mgr.get_or_create_var(&target_name, vt);
                    yield_vars.push((slot, v));

                    if *self.peek_kind() == TokenKind::Comma {
                        self.advance();
                    } else {
                        break;
                    }
                }
            }
        } else {
            for &slot in DEFAULT_SLOTS {
                let vt = if slot == "object" {
                    VarType::Node
                } else {
                    VarType::Variant
                };
                let v = self.var_mgr.get_or_create_var(slot, vt);
                yield_vars.push((slot.to_string(), v));
            }
        }

        Ok(Op::Call {
            procedure,
            args,
            yield_vars,
        })
    }

    fn parse_query_body(&mut self) -> Result<Op, String> {
        // DDL / metadata statements
        if self.is_ident_ci("CREATE") {
            return self.parse_create_index();
        }
        if self.is_ident_ci("DROP") {
            return self.parse_drop_index();
        }
        if self.is_ident_ci("SHOW") {
            return self.parse_show_index();
        }

        // Parse sequence of primitive statements: MATCH ... [OPTIONAL ...], CALL ... [YIELD ...], WHERE ...
        let mut sequence: Vec<Op> = Vec::new();
        loop {
            if *self.peek_kind() == TokenKind::Match {
                self.advance();
                let bgp = self.parse_match()?;
                let mut op = Op::bgp(bgp);
                while *self.peek_kind() == TokenKind::Optional {
                    self.advance();
                    self.expect(&TokenKind::LBrace)?;
                    let right = self.parse_pattern_block()?;
                    self.expect(&TokenKind::RBrace)?;
                    op = op.optional(right);
                }
                sequence.push(op);
            } else if self.is_ident_ci("CALL") {
                let call_op = self.parse_call_statement()?;
                sequence.push(call_op);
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
                let expr = ExprParser::with_context(
                    &self.tokens,
                    &mut self.pos,
                    self.var_mgr,
                    self.catalog.clone(),
                    self.params,
                )
                .parse(0)?;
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
            if *self.peek_kind() != TokenKind::Eof {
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
            return Ok(Op::update(input, actions));
        }

        // Optional GROUP BY & HAVING clauses
        let mut group_by_exprs: Option<Vec<LogicalExpr>> = None;
        if *self.peek_kind() == TokenKind::Group {
            self.advance();
            self.expect(&TokenKind::By)?;
            let mut items = Vec::new();
            loop {
                let expr = ExprParser::with_context(
                    &self.tokens,
                    &mut self.pos,
                    self.var_mgr,
                    self.catalog.clone(),
                    self.params,
                )
                .parse(0)?;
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
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;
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

            let mut projection = match explicit_projection {
                Some(proj) => proj,
                None => {
                    let extra_exprs: Vec<LogicalExpr> = order_by_items
                        .as_ref()
                        .map(|items| items.iter().map(|(e, _)| e.clone()).collect())
                        .unwrap_or_default();
                    self.build_star_projection(&current_op, &extra_exprs)
                }
            };

            // Resolve RETURN aliases referenced in ORDER BY (e.g. `RETURN COUNT(?p) AS ?cnt ORDER BY ?cnt DESC`)
            if let Some(items) = order_by_items.as_mut() {
                for (o_expr, _) in items.iter_mut() {
                    *o_expr = substitute_return_aliases(o_expr.clone(), &projection);
                }
            }

            // Detect whether GROUP BY / HAVING / aggregate functions are present
            let has_agg = group_by_exprs.is_some()
                || having_expr.is_some()
                || projection.iter().any(|(e, _)| expr_has_aggregate(e))
                || order_by_items
                    .as_ref()
                    .is_some_and(|items| items.iter().any(|(e, _)| expr_has_aggregate(e)));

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
                let proj = self.build_star_projection(&current_op, &[]);
                current_op = current_op.r#return(proj, false, limit, offset);
            }
        }

        Ok(current_op)
    }

    fn parse_match(&mut self) -> Result<OpBasicGraphPattern, String> {
        let mut bgp = OpBasicGraphPattern::new();
        let mut all_nodes = HashSet::new();

        loop {
            self.parse_linear_pattern(&mut bgp, &mut all_nodes)?;
            if *self.peek_kind() == TokenKind::Comma {
                self.advance();
            } else {
                break;
            }
        }

        // Mark any completely disjoint node variable (no label, no edge)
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

        Ok(bgp)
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

        // 1. Optional mode: ANY | ANY SHORTEST | ALL SHORTEST
        let mode = match self.peek_kind() {
            TokenKind::Ident(s) if s.eq_ignore_ascii_case("ANY") => {
                self.advance();
                if matches!(self.peek_kind(), TokenKind::Ident(s2) if s2.eq_ignore_ascii_case("SHORTEST"))
                {
                    self.advance();
                    PathMode::AnyShortest
                } else {
                    PathMode::Any
                }
            }
            TokenKind::All => {
                self.advance();
                match self.peek_kind() {
                    TokenKind::Ident(s2) if s2.eq_ignore_ascii_case("SHORTEST") => {
                        self.advance();
                        PathMode::AllShortest
                    }
                    other => {
                        return Err(format!(
                            "Expected 'SHORTEST' after 'ALL' in path pattern, found {:?}",
                            other
                        ));
                    }
                }
            }
            _ => PathMode::Any,
        };

        // 2. Optional path variable `?p`
        let path_var = match self.peek_kind().clone() {
            TokenKind::Variable(name) if !name.is_empty() => {
                self.advance();
                Some(self.var_mgr.get_or_create_var(&name, VarType::Variant))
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

        bgp.paths.push(PathPattern::new(from, to, path_var, mode, expr));
        Ok(right_node)
    }

    fn parse_rpq_alt(&mut self) -> Result<PathExpr, String> {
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
                        TokenKind::Integer(i) if i >= 0 => i as u32,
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
                                TokenKind::Integer(i) if i >= 0 => {
                                    let m = i as u32;
                                    if m < min {
                                        return Err(format!(
                                            "RPQ bound max ({}) cannot be less than min ({})",
                                            m, min
                                        ));
                                    }
                                    Some(m)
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
        let inverse = if *self.peek_kind() == TokenKind::Caret {
            self.advance();
            true
        } else {
            false
        };

        match self.peek_kind().clone() {
            TokenKind::Label(label) => {
                self.advance();
                Ok(PathExpr::Label { label, inverse })
            }
            TokenKind::Colon => {
                self.advance();
                match self.advance().kind.clone() {
                    TokenKind::Ident(label) | TokenKind::Label(label) => {
                        Ok(PathExpr::Label { label, inverse })
                    }
                    other => Err(format!(
                        "Expected edge label after ':' in RPQ, found {:?}",
                        other
                    )),
                }
            }
            TokenKind::LPar if !inverse => {
                self.advance();
                let inner = self.parse_rpq_alt()?;
                self.expect(&TokenKind::RPar)?;
                Ok(inner)
            }
            other => Err(format!(
                "Expected ':Label', '^:Label', or '(' in RPQ expression, found {:?}",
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

            let val = match self.advance().kind.clone() {
                TokenKind::Integer(i) => Value::Int(i),
                TokenKind::Float(f) => Value::Double(f),
                TokenKind::String(s) => Value::string(s),
                TokenKind::True => Value::Bool(true),
                TokenKind::False => Value::Bool(false),
                TokenKind::Null => Value::Null,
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
                    })?
                }
                TokenKind::Minus => {
                    // Check next token for negative number
                    let next = self.advance().clone();
                    match next.kind {
                        TokenKind::Integer(i) => Value::Int(-i),
                        TokenKind::Float(f) => Value::Double(-f),
                        other => {
                            return Err(format!(
                                "Expected number after '-' in property value, found {:?}",
                                other
                            ));
                        }
                    }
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
                    Value::DateTime(dt)
                }
                TokenKind::Ident(name)
                    if (name.eq_ignore_ascii_case("tensorFloat")
                        || name.eq_ignore_ascii_case("tensorDouble"))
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
                    parse_typed_tensor(&name, &val_str)
                        .expect("tensor constructor checked above")
                        .map_err(|msg| {
                            format!(
                                "Invalid {} literal for property '{}': {}",
                                name, key, msg
                            )
                        })?
                }
                other => {
                    return Err(format!(
                        "Expected literal value for property '{}', found {:?}",
                        key, other
                    ));
                }
            };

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
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;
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
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;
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
                    let out_var = self.var_mgr.get_or_create_var(&prop_name, VarType::Unassigned);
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
            }
        }

        projection
    }

    fn parse_return_items(&mut self) -> Result<Vec<(LogicalExpr, Var)>, String> {
        let mut projection = Vec::new();
        loop {
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;

            let out_var = if *self.peek_kind() == TokenKind::As {
                self.advance();
                match self.advance().kind {
                    TokenKind::Variable(name) => {
                        self.var_mgr.get_or_create_var(&name, VarType::Unassigned)
                    }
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
                    TokenKind::Parameter(param_name) => {
                        let val = self
                            .params
                            .and_then(|p| p.get(&param_name))
                            .ok_or_else(|| {
                                format!(
                                    "Missing query parameter '${}' after LIMIT at line {}, col {}",
                                    param_name, tok.span.line, tok.span.col
                                )
                            })?;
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
            let expr = ExprParser::with_context(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.clone(),
                self.params,
            )
            .parse(0)?;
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
                    targets.push(self.var_mgr.get_or_create_var(&name, VarType::Variant));
                }
                other => {
                    return Err(format!(
                        "Expected variable '?var' in DELETE at line {}, col {}, found {:?}",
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
        for g_expr in group_exprs {
            let target_var = match &g_expr {
                LogicalExpr::Var(v) => v.clone(),
                _ => self.var_mgr.create_anonymous_var(VarType::Variant),
            };
            group_items.push((g_expr, target_var));
        }

        // 2. Extract all aggregate calls and rewrite matching group expressions to Var(target_var)
        let mut aggregates: Vec<AggregateSpec> = Vec::new();
        if let Some(h_expr) = having.as_mut() {
            *h_expr = self.rewrite_post_group_expr(h_expr.clone(), &group_items, &mut aggregates)?;
        }
        if let Some(items) = order_by.as_mut() {
            for (o_expr, _) in items.iter_mut() {
                *o_expr =
                    self.rewrite_post_group_expr(o_expr.clone(), &group_items, &mut aggregates)?;
            }
        }
        for (p_expr, p_var) in projection.iter_mut() {
            let orig_display = if p_var.is_anonymous() {
                Some(format!("{}", p_expr))
            } else {
                None
            };
            *p_expr = self.rewrite_post_group_expr(p_expr.clone(), &group_items, &mut aggregates)?;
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
            op = op.r#where(h_expr);
        }
        Ok(op)
    }

    fn rewrite_post_group_expr(
        &mut self,
        expr: LogicalExpr,
        group_items: &[(LogicalExpr, Var)],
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
                if let Some(existing) = aggregates.iter().find(|a| {
                    a.kind == kind && a.distinct == distinct && a.expr == inner_opt
                }) {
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
            LogicalExpr::Add(l, r) => Ok(LogicalExpr::Add(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Sub(l, r) => Ok(LogicalExpr::Sub(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Eq(l, r) => Ok(LogicalExpr::Eq(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Neq(l, r) => Ok(LogicalExpr::Neq(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Lt(l, r) => Ok(LogicalExpr::Lt(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Lte(l, r) => Ok(LogicalExpr::Lte(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Gt(l, r) => Ok(LogicalExpr::Gt(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Gte(l, r) => Ok(LogicalExpr::Gte(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::And(l, r) => Ok(LogicalExpr::And(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Or(l, r) => Ok(LogicalExpr::Or(
                Box::new(self.rewrite_post_group_expr(*l, group_items, aggregates)?),
                Box::new(self.rewrite_post_group_expr(*r, group_items, aggregates)?),
            )),
            LogicalExpr::Not(e) => Ok(LogicalExpr::Not(Box::new(
                self.rewrite_post_group_expr(*e, group_items, aggregates)?,
            ))),
            LogicalExpr::Labels(e) => Ok(LogicalExpr::Labels(Box::new(
                self.rewrite_post_group_expr(*e, group_items, aggregates)?,
            ))),
            LogicalExpr::Properties(e) => Ok(LogicalExpr::Properties(Box::new(
                self.rewrite_post_group_expr(*e, group_items, aggregates)?,
            ))),
            LogicalExpr::TensorDistance { metric, lhs, rhs } => Ok(LogicalExpr::TensorDistance {
                metric,
                lhs: Box::new(self.rewrite_post_group_expr(*lhs, group_items, aggregates)?),
                rhs: Box::new(self.rewrite_post_group_expr(*rhs, group_items, aggregates)?),
            }),
            other => Ok(other),
        }
    }
}

fn substitute_return_aliases(
    expr: LogicalExpr,
    projection: &[(LogicalExpr, Var)],
) -> LogicalExpr {
    match expr {
        LogicalExpr::Var(ref v) => {
            if let Some((p_expr, _)) = projection
                .iter()
                .find(|(pe, pv)| !pv.is_anonymous() && pv == v && !matches!(pe, LogicalExpr::Var(ev) if ev == v))
            {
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
        LogicalExpr::Properties(e) => {
            LogicalExpr::Properties(Box::new(substitute_return_aliases(*e, projection)))
        }
        LogicalExpr::TensorDistance { metric, lhs, rhs } => LogicalExpr::TensorDistance {
            metric,
            lhs: Box::new(substitute_return_aliases(*lhs, projection)),
            rhs: Box::new(substitute_return_aliases(*rhs, projection)),
        },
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
        LogicalExpr::Labels(e) | LogicalExpr::Properties(e) | LogicalExpr::Not(e) => {
            expr_has_aggregate(e)
        }
        LogicalExpr::Add(l, r)
        | LogicalExpr::Sub(l, r)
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
