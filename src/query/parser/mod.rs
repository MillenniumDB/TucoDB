pub mod expr_parser;
pub mod lexer;

use std::collections::HashSet;
use std::sync::Arc;

use crate::catalog::ids::{EdgeId, NodeId};
use crate::catalog::{DateTime, GraphCatalog, NodeName, Value};
use crate::query::logical::expr::{DerivedExpr, LogicalExpr};
use crate::query::logical::op::Op;
use crate::query::logical::pattern::{OpBasicGraphPattern, VarOr};
use crate::query::logical::update::{InsertNodeTarget, UpdateAction};
use crate::query::params::Params;
use crate::query::parser::expr_parser::ExprParser;
use crate::query::parser::lexer::{Lexer, Token, TokenKind};
use crate::query::var::{Var, VarManager, VarType};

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

    /// Parses an entire MQL / Cypher query string into an `Op` AST.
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

            let inner = self.parse_query_body()?;
            return Ok(Op::explain(inner, analyze));
        }

        self.parse_query_body()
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

    fn parse_query_body(&mut self) -> Result<Op, String> {
        let has_match = *self.peek_kind() == TokenKind::Match;
        let mut current_op = if has_match {
            self.advance();
            let bgp = self.parse_match()?;
            Op::bgp(bgp)
        } else {
            Op::unit_table()
        };

        // Optional WHERE clause
        if *self.peek_kind() == TokenKind::Where {
            self.advance();
            let expr = ExprParser::with_catalog(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.as_deref(),
            )
            .parse(0)?;
            current_op = current_op.r#where(expr);
        }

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

            let input = if has_match { Some(current_op) } else { None };
            return Ok(Op::update(input, actions));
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

            if let Some(items) = order_by_items {
                current_op = current_op.order_by(items);
            }

            let projection = match explicit_projection {
                Some(proj) => proj,
                None => self.build_star_projection(&current_op),
            };

            current_op = current_op.r#return(projection, distinct, limit, offset);
        } else {
            // No RETURN clause
            if let Some(items) = order_by_items {
                current_op = current_op.order_by(items);
            }

            let (limit, offset) = self.parse_limit_offset()?;
            if limit.is_some() || offset.is_some() {
                let proj = self.build_star_projection(&current_op);
                current_op = current_op.r#return(proj, false, limit, offset);
            }
        }

        // Optional trailing semicolon
        if *self.peek_kind() == TokenKind::Semicolon {
            self.advance();
        }

        // Must be EOF
        if *self.peek_kind() != TokenKind::Eof {
            let tok = self.peek();
            return Err(format!(
                "Unexpected trailing token '{:?}' at line {}, col {}",
                tok.kind, tok.span.line, tok.span.col
            ));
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

        while self.is_edge_start() {
            current_node = self.parse_edge_pattern(current_node, bgp)?;
            if let Some(v) = current_node.get_var() {
                all_nodes.insert(v.clone());
            }
        }

        Ok(())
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

    fn parse_order_by(&mut self) -> Result<Vec<(LogicalExpr, bool)>, String> {
        self.expect(&TokenKind::Order)?;
        self.expect(&TokenKind::By)?;

        let mut items = Vec::new();
        loop {
            let expr = ExprParser::with_catalog(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.as_deref(),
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

    fn build_star_projection(&mut self, current_op: &Op) -> Vec<(LogicalExpr, Var)> {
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

        for derived in current_op.get_all_derived_exprs() {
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
            let expr = ExprParser::with_catalog(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.as_deref(),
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
            let expr = ExprParser::with_catalog(
                &self.tokens,
                &mut self.pos,
                self.var_mgr,
                self.catalog.as_deref(),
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
