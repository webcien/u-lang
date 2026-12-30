//! Recursive-descent Parser for U-Lang producing a spanned AST with unique NodeIds.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, Span};
use crate::lexer::{Token, TokenKind};
use std::collections::HashSet;

struct ParsedAttrs {
    cfgs: Vec<CfgExpr>,
    is_export: bool,
    export_name: Option<String>,
    is_no_mangle: bool,
    is_repr_c: bool,
    is_test: bool,
    is_ignore: bool,
    allows: Vec<String>,
    fn_attr_span: Option<Span>,
    repr_attr_span: Option<Span>,
}

impl ParsedAttrs {
    fn none() -> Self {
        Self {
            cfgs: Vec::new(),
            is_export: false,
            export_name: None,
            is_no_mangle: false,
            is_repr_c: false,
            is_test: false,
            is_ignore: false,
            allows: Vec::new(),
            fn_attr_span: None,
            repr_attr_span: None,
        }
    }

    fn has_fn_attr(&self) -> bool {
        self.is_export || self.is_no_mangle || self.is_test || self.is_ignore
    }
}

enum GenericFollow {
    Call,
    EnumInit,
    StructInit,
}

pub struct Parser {
    tokens: Vec<Token>,
    current: usize,
    next_id: NodeId,
    allow_struct_literal: bool,
    pending_gt: bool,
    enabled_features: HashSet<String>,
    target_os: String,
    target_arch: String,
    target_pointer_width: String,
    target_env: String,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self::with_start_id(tokens, 1)
    }

    pub fn with_start_id(tokens: Vec<Token>, start_id: NodeId) -> Self {
        Self {
            tokens,
            current: 0,
            next_id: start_id,
            allow_struct_literal: true,
            pending_gt: false,
            enabled_features: HashSet::new(),
            target_os: default_target_os().to_string(),
            target_arch: default_target_arch().to_string(),
            target_pointer_width: default_target_pointer_width().to_string(),
            target_env: default_target_env().to_string(),
        }
    }

    pub fn with_cfg(mut self, features: HashSet<String>, target_os: impl Into<String>) -> Self {
        self.enabled_features = features;
        self.target_os = target_os.into();
        if self.target_os == "wasm" && self.target_env == default_target_env() {
            self.target_env = "wasm".to_string();
        }
        self
    }

    pub fn with_target_meta(
        mut self,
        target_arch: impl Into<String>,
        target_pointer_width: impl Into<String>,
        target_env: impl Into<String>,
    ) -> Self {
        self.target_arch = target_arch.into();
        self.target_pointer_width = target_pointer_width.into();
        self.target_env = target_env.into();
        self
    }

    pub fn next_node_id(&self) -> NodeId {
        self.next_id
    }

    fn alloc_id(&mut self) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn parse(&mut self) -> Result<Program, Diagnostic> {
        let mut declarations = Vec::new();
        while !self.is_at_end() {
            let attrs = self.parse_attributes()?;
            let decl = self.parse_declaration(&attrs)?;
            let active = attrs.cfgs.iter().all(|cfg| {
                cfg.eval_with_target(
                    &self.enabled_features,
                    &self.target_os,
                    &self.target_arch,
                    &self.target_pointer_width,
                    &self.target_env,
                )
            });
            if active {
                declarations.push(decl);
            }
        }
        Ok(Program { declarations })
    }

    fn is_at_end(&self) -> bool {
        !self.pending_gt && matches!(self.peek().kind, TokenKind::Eof)
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.current)
            .or_else(|| self.tokens.last())
            .expect("token stream must contain at least Eof")
    }

    fn peek_next(&self) -> Option<&Token> {
        self.tokens.get(self.current + 1)
    }

    fn peek_nth(&self, offset: usize) -> Option<&Token> {
        self.tokens.get(self.current + offset)
    }

    fn previous(&self) -> &Token {
        &self.tokens[self.current.saturating_sub(1)]
    }

    fn advance(&mut self) -> &Token {
        if !self.is_at_end() {
            self.current += 1;
        }
        self.previous()
    }

    fn check(&self, kind: &TokenKind) -> bool {
        if self.pending_gt {
            return matches!(kind, TokenKind::Gt);
        }
        std::mem::discriminant(&self.peek().kind) == std::mem::discriminant(kind)
    }

    fn match_kind(&mut self, kind: &TokenKind) -> bool {
        if self.pending_gt {
            if matches!(kind, TokenKind::Gt) {
                self.pending_gt = false;
                return true;
            }
            return false;
        }
        if self.check(kind) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, msg: &str) -> Result<&Token, Diagnostic> {
        if self.pending_gt {
            if matches!(kind, TokenKind::Gt) {
                self.pending_gt = false;
                return Ok(self.previous());
            }
            return Err(Diagnostic::error(
                "E0101",
                format!("{}, got Gt", msg),
                Some(self.previous().span),
            ));
        }
        if self.check(kind) {
            Ok(self.advance())
        } else {
            Err(Diagnostic::error(
                "E0101",
                format!("{}, got {:?}", msg, self.peek().kind),
                Some(self.peek().span),
            ))
        }
    }

    fn check_generic_gt(&self) -> bool {
        self.pending_gt || matches!(self.peek().kind, TokenKind::Gt | TokenKind::Shr)
    }

    fn match_generic_gt(&mut self) -> bool {
        if self.pending_gt {
            self.pending_gt = false;
            true
        } else if matches!(self.peek().kind, TokenKind::Gt) {
            self.advance();
            true
        } else if matches!(self.peek().kind, TokenKind::Shr) {
            self.advance();
            self.pending_gt = true;
            true
        } else {
            false
        }
    }

    fn expect_generic_gt(&mut self, msg: &str) -> Result<Span, Diagnostic> {
        if self.pending_gt {
            self.pending_gt = false;
            Ok(self.previous().span)
        } else if matches!(self.peek().kind, TokenKind::Gt) {
            Ok(self.advance().span)
        } else if matches!(self.peek().kind, TokenKind::Shr) {
            let span = self.advance().span;
            self.pending_gt = true;
            Ok(span)
        } else {
            Err(Diagnostic::error(
                "E0101",
                format!("{}, got {:?}", msg, self.peek().kind),
                Some(self.peek().span),
            ))
        }
    }

    fn expect_ident(&mut self, msg: &str) -> Result<(String, Span), Diagnostic> {
        match self.peek().kind.clone() {
            TokenKind::Ident(name) => {
                let span = self.advance().span;
                Ok((name, span))
            }
            _ => Err(Diagnostic::error(
                "E0101",
                format!("{}, got {:?}", msg, self.peek().kind),
                Some(self.peek().span),
            )),
        }
    }

    fn expect_string(&mut self, msg: &str) -> Result<String, Diagnostic> {
        match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.advance();
                Ok(s)
            }
            _ => Err(Diagnostic::error(
                "E0101",
                format!("{}, got {:?}", msg, self.peek().kind),
                Some(self.peek().span),
            )),
        }
    }

    // ==================== Attributes (`#[cfg(...)]`, `#[export]`, `#[repr(C)]`, etc.) ====================

    fn parse_attributes(&mut self) -> Result<ParsedAttrs, Diagnostic> {
        let mut attrs = ParsedAttrs::none();
        while self.match_kind(&TokenKind::Hash) {
            self.expect(&TokenKind::LBracket, "expected '[' after '#' in attribute")?;
            let (attr_name, attr_span) =
                self.expect_ident("expected attribute name after '#['")?;
            match attr_name.as_str() {
                "cfg" => {
                    self.expect(&TokenKind::LParen, "expected '(' after 'cfg'")?;
                    let expr = self.parse_cfg_expr()?;
                    self.expect(&TokenKind::RParen, "expected ')' after cfg expression")?;
                    attrs.cfgs.push(expr);
                }
                "export" => {
                    if attrs.is_export {
                        return Err(Diagnostic::error(
                            "E0101",
                            "duplicate '#[export]' attribute",
                            Some(attr_span),
                        ));
                    }
                    attrs.is_export = true;
                    attrs.fn_attr_span.get_or_insert(attr_span);
                    if self.match_kind(&TokenKind::LParen) {
                        let name =
                            self.expect_string("expected symbol name string inside 'export(...)'")?;
                        self.expect(&TokenKind::RParen, "expected ')' after export symbol name")?;
                        attrs.export_name = Some(name);
                    }
                }
                "no_mangle" => {
                    attrs.is_no_mangle = true;
                    attrs.fn_attr_span.get_or_insert(attr_span);
                }
                "repr" => {
                    self.expect(&TokenKind::LParen, "expected '(' after 'repr'")?;
                    let (arg, arg_span) =
                        self.expect_ident("expected repr layout identifier (e.g. 'C')")?;
                    if arg != "C" {
                        return Err(Diagnostic::error(
                            "E0101",
                            format!("unsupported repr '{}'; only 'C' is supported", arg),
                            Some(arg_span),
                        ));
                    }
                    self.expect(&TokenKind::RParen, "expected ')' after repr argument")?;
                    attrs.is_repr_c = true;
                    attrs.repr_attr_span.get_or_insert(attr_span);
                }
                "test" => {
                    attrs.is_test = true;
                    attrs.fn_attr_span.get_or_insert(attr_span);
                }
                "ignore" => {
                    attrs.is_ignore = true;
                    attrs.fn_attr_span.get_or_insert(attr_span);
                }
                "allow" => {
                    self.expect(&TokenKind::LParen, "expected '(' after 'allow'")?;
                    if self.check(&TokenKind::RParen) {
                        return Err(Diagnostic::error(
                            "E0101",
                            "expected at least one lint code or name inside 'allow(...)'",
                            Some(self.peek().span),
                        ));
                    }
                    loop {
                        let item = match self.peek().kind.clone() {
                            TokenKind::Ident(s) => {
                                self.advance();
                                s
                            }
                            TokenKind::Str(s) => {
                                self.advance();
                                s
                            }
                            _ => {
                                return Err(Diagnostic::error(
                                    "E0101",
                                    format!(
                                        "expected lint code or name inside 'allow(...)', got {:?}",
                                        self.peek().kind
                                    ),
                                    Some(self.peek().span),
                                ));
                            }
                        };
                        attrs.allows.push(item);
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                        if self.check(&TokenKind::RParen) {
                            break;
                        }
                    }
                    self.expect(&TokenKind::RParen, "expected ')' after 'allow(...)'")?;
                }
                other => {
                    return Err(Diagnostic::error(
                        "E0101",
                        format!(
                            "unsupported attribute '{}'; expected 'cfg', 'export', 'no_mangle', 'repr', 'test', 'ignore', or 'allow'",
                            other
                        ),
                        Some(attr_span),
                    ));
                }
            }
            self.expect(&TokenKind::RBracket, "expected ']' to close attribute")?;
        }
        Ok(attrs)
    }

    fn parse_cfg_expr(&mut self) -> Result<CfgExpr, Diagnostic> {
        let (pred, span) = self.expect_ident(
            "expected cfg predicate ('feature', 'target_os', 'target_arch', 'target_pointer_width', 'target_env', 'not', 'all', or 'any')",
        )?;
        match pred.as_str() {
            "feature" => {
                self.expect(&TokenKind::Eq, "expected '=' after 'feature' in cfg")?;
                let val = self.expect_string("expected feature name string after 'feature ='")?;
                Ok(CfgExpr::Feature(val))
            }
            "target_os" => {
                self.expect(&TokenKind::Eq, "expected '=' after 'target_os' in cfg")?;
                let val = self.expect_string("expected target OS string after 'target_os ='")?;
                Ok(CfgExpr::TargetOs(val))
            }
            "target_arch" => {
                self.expect(&TokenKind::Eq, "expected '=' after 'target_arch' in cfg")?;
                let val = self.expect_string("expected target arch string after 'target_arch ='")?;
                Ok(CfgExpr::TargetArch(val))
            }
            "target_pointer_width" => {
                self.expect(
                    &TokenKind::Eq,
                    "expected '=' after 'target_pointer_width' in cfg",
                )?;
                let val = self.expect_string(
                    "expected target pointer width string after 'target_pointer_width ='",
                )?;
                Ok(CfgExpr::TargetPointerWidth(val))
            }
            "target_env" => {
                self.expect(&TokenKind::Eq, "expected '=' after 'target_env' in cfg")?;
                let val = self.expect_string("expected target env string after 'target_env ='")?;
                Ok(CfgExpr::TargetEnv(val))
            }
            "not" => {
                self.expect(&TokenKind::LParen, "expected '(' after 'not' in cfg")?;
                let inner = self.parse_cfg_expr()?;
                self.expect(&TokenKind::RParen, "expected ')' after 'not(...)' in cfg")?;
                Ok(CfgExpr::Not(Box::new(inner)))
            }
            "all" | "any" => {
                self.expect(
                    &TokenKind::LParen,
                    &format!("expected '(' after '{}' in cfg", pred),
                )?;
                let mut items = Vec::new();
                if !self.check(&TokenKind::RParen) {
                    loop {
                        items.push(self.parse_cfg_expr()?);
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                        if self.check(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                self.expect(
                    &TokenKind::RParen,
                    &format!("expected ')' after '{}(...)' in cfg", pred),
                )?;
                if pred == "all" {
                    Ok(CfgExpr::All(items))
                } else {
                    Ok(CfgExpr::Any(items))
                }
            }
            other => Err(Diagnostic::error(
                "E0101",
                format!(
                    "unknown cfg predicate '{}'; expected 'feature', 'target_os', 'target_arch', 'target_pointer_width', 'target_env', 'not', 'all', or 'any'",
                    other
                ),
                Some(span),
            )),
        }
    }

    // ==================== Declarations ====================

    fn parse_declaration(&mut self, attrs: &ParsedAttrs) -> Result<Declaration, Diagnostic> {
        let is_pub = self.match_kind(&TokenKind::Pub);
        let is_fn = matches!(self.peek().kind, TokenKind::Async | TokenKind::Fn);
        let is_struct_or_enum = matches!(
            self.peek().kind,
            TokenKind::Type | TokenKind::Struct | TokenKind::Enum
        );
        if attrs.has_fn_attr() && !is_fn {
            return Err(Diagnostic::error(
                "E0101",
                "attributes '#[export]', '#[no_mangle]', '#[test]', and '#[ignore]' are only allowed on functions",
                attrs.fn_attr_span.or_else(|| Some(self.peek().span)),
            ));
        }
        if attrs.is_repr_c && !is_struct_or_enum {
            return Err(Diagnostic::error(
                "E0101",
                "attribute '#[repr(C)]' is only allowed on structs/types and enums",
                attrs.repr_attr_span.or_else(|| Some(self.peek().span)),
            ));
        }
        match &self.peek().kind {
            TokenKind::Import => Ok(Declaration::Import(self.parse_import()?)),
            TokenKind::Const => Ok(Declaration::Const(self.parse_const(is_pub)?)),
            TokenKind::Async | TokenKind::Fn => {
                Ok(Declaration::Function(self.parse_function(None, is_pub, attrs)?))
            }
            TokenKind::Type | TokenKind::Struct => {
                Ok(Declaration::Struct(self.parse_struct(is_pub, attrs.is_repr_c)?))
            }
            TokenKind::Enum => Ok(Declaration::Enum(self.parse_enum(is_pub, attrs.is_repr_c)?)),
            TokenKind::Trait => Ok(Declaration::Trait(self.parse_trait(is_pub)?)),
            TokenKind::Impl => Ok(Declaration::Impl(self.parse_impl()?)),
            TokenKind::Actor => Ok(Declaration::Actor(self.parse_actor(is_pub)?)),
            TokenKind::Extern => Ok(Declaration::ExternBlock(self.parse_extern_block()?)),
            TokenKind::Ui => Ok(Declaration::UiBlock(self.parse_ui_block()?)),
            other => Err(Diagnostic::error(
                "E0102",
                format!("expected top-level declaration, got {:?}", other),
                Some(self.peek().span),
            )),
        }
    }

    fn parse_import(&mut self) -> Result<ImportDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Import, "expected 'import'")?.span;
        let (path, is_std) = match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.advance();
                (s, false)
            }
            TokenKind::Ident(first) => {
                self.advance();
                let mut parts = vec![first];
                while self.match_kind(&TokenKind::Dot) {
                    let (seg, _) = self.expect_ident("expected module name after '.'")?;
                    parts.push(seg);
                }
                let is_std = parts.first().map(|s| s == "std").unwrap_or(false);
                (parts.join("."), is_std)
            }
            other => {
                return Err(Diagnostic::error(
                    "E0108",
                    format!(
                        "expected module path string or identifier after 'import', got {:?}",
                        other
                    ),
                    Some(self.peek().span),
                ));
            }
        };
        let end = self
            .expect(&TokenKind::Semicolon, "expected ';' after import declaration")?
            .span;
        Ok(ImportDecl {
            path,
            is_std,
            span: start.merge(end),
        })
    }

    fn parse_const(&mut self, is_pub: bool) -> Result<ConstDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Const, "expected 'const'")?.span;
        let (name, _) = self.expect_ident("expected constant name after 'const'")?;
        self.expect(&TokenKind::Colon, "expected ':' and type annotation on 'const'")?;
        let ty = self.parse_type()?;
        self.expect(&TokenKind::Eq, "expected '=' in 'const' declaration")?;
        let value = self.parse_expression()?;
        let end = self
            .expect(&TokenKind::Semicolon, "expected ';' after 'const' declaration")?
            .span;
        Ok(ConstDecl {
            id: self.alloc_id(),
            name,
            ty,
            value,
            is_pub,
            module_id: 0,
            span: start.merge(end),
        })
    }

    fn parse_type_param_list(&mut self) -> Result<Vec<TypeParam>, Diagnostic> {
        if !self.match_kind(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let mut params = Vec::new();
        while !self.check_generic_gt() && !self.is_at_end() {
            let (tp_name, start_span) = self.expect_ident("expected generic type parameter name")?;
            let mut bounds = Vec::new();
            let mut end_span = start_span;
            if self.match_kind(&TokenKind::Colon) {
                loop {
                    let (b_name, b_span) =
                        self.expect_ident("expected trait bound name after ':' or '+'")?;
                    bounds.push(b_name);
                    end_span = b_span;
                    if !self.match_kind(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            params.push(TypeParam {
                name: tp_name,
                bounds,
                span: start_span.merge(end_span),
            });
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_generic_gt("expected '>' after generic type parameters")?;
        Ok(params)
    }

    fn parse_struct(&mut self, is_pub: bool, is_repr_c: bool) -> Result<StructDecl, Diagnostic> {
        let start = self.advance().span; // consume `type` or `struct`
        let (name, _) = self.expect_ident("expected struct/type name")?;
        let type_params = self.parse_type_param_list()?;
        self.expect(&TokenKind::LBrace, "expected '{' to start struct body")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (field_name, field_start) = self.expect_ident("expected field name")?;
            self.expect(&TokenKind::Colon, "expected ':' after field name")?;
            let ty = self.parse_type()?;
            let field_end = self.previous().span;
            fields.push(StructField {
                name: field_name,
                ty,
                span: field_start.merge(field_end),
            });
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after struct fields")?
            .span;
        Ok(StructDecl {
            name,
            is_pub,
            is_repr_c,
            module_id: 0,
            type_params,
            fields,
            span: start.merge(end),
        })
    }

    fn parse_enum(&mut self, is_pub: bool, is_repr_c: bool) -> Result<EnumDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Enum, "expected 'enum'")?.span;
        let (name, _) = self.expect_ident("expected enum name")?;
        let type_params = self.parse_type_param_list()?;
        self.expect(&TokenKind::LBrace, "expected '{' to start enum body")?;
        let mut variants = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (v_name, v_start) = self.expect_ident("expected enum variant name")?;
            let payload = if self.match_kind(&TokenKind::LParen) {
                let ty = self.parse_type()?;
                self.expect(&TokenKind::RParen, "expected ')' after variant payload type")?;
                Some(ty)
            } else {
                None
            };
            let v_end = self.previous().span;
            variants.push(EnumVariant {
                name: v_name,
                payload,
                span: v_start.merge(v_end),
            });
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after enum variants")?
            .span;
        Ok(EnumDecl {
            name,
            is_pub,
            is_repr_c,
            module_id: 0,
            type_params,
            variants,
            span: start.merge(end),
        })
    }

    fn parse_trait(&mut self, is_pub: bool) -> Result<TraitDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Trait, "expected 'trait'")?.span;
        let (name, _) = self.expect_ident("expected trait name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after trait name")?;
        let mut assoc_types = Vec::new();
        let mut methods = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            if self.match_kind(&TokenKind::Type) {
                let (assoc_name, _) = self.expect_ident("expected associated type name")?;
                self.expect(
                    &TokenKind::Semicolon,
                    "expected ';' after associated type declaration",
                )?;
                assoc_types.push(assoc_name);
                continue;
            }
            let m_start = self.expect(&TokenKind::Fn, "expected 'fn' in trait")?.span;
            let (m_name, _) = self.expect_ident("expected trait method name")?;
            self.expect(&TokenKind::LParen, "expected '(' after method name")?;
            let (params, mut param_stmts) = self.parse_param_list(Some("Self"))?;
            self.expect(&TokenKind::RParen, "expected ')' after parameters")?;
            let return_type = if self.match_kind(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                Type::Void
            };
            let (body, m_end) = if self.check(&TokenKind::LBrace) {
                let (stmts, end) = self.parse_block()?;
                let stmts = if param_stmts.is_empty() {
                    stmts
                } else {
                    param_stmts.extend(stmts);
                    param_stmts
                };
                (Some(stmts), end)
            } else {
                let end = self
                    .expect(
                        &TokenKind::Semicolon,
                        "expected ';' or '{' after trait method signature",
                    )?
                    .span;
                (None, end)
            };
            methods.push(TraitMethodSig {
                name: m_name,
                params,
                return_type,
                body,
                span: m_start.merge(m_end),
            });
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after trait body")?
            .span;
        Ok(TraitDecl {
            name,
            is_pub,
            module_id: 0,
            assoc_types,
            methods,
            span: start.merge(end),
        })
    }

    fn parse_impl(&mut self) -> Result<ImplDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Impl, "expected 'impl'")?.span;
        let type_params = self.parse_type_param_list()?;
        let (first_name, _) = self.expect_ident("expected trait or type name after 'impl'")?;

        let (trait_name, target_type, target_type_args) = if self.match_kind(&TokenKind::For) {
            let (target, _) = self.expect_ident("expected target type name after 'for'")?;
            let targs = self.parse_optional_type_args()?;
            (Some(first_name), target, targs)
        } else {
            let targs = self.parse_optional_type_args()?;
            (None, first_name, targs)
        };

        self.expect(&TokenKind::LBrace, "expected '{' to start impl block")?;
        let mut assoc_types = Vec::new();
        let mut methods = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            if self.match_kind(&TokenKind::Type) {
                let (assoc_name, _) = self.expect_ident("expected associated type name")?;
                self.expect(&TokenKind::Eq, "expected '=' after associated type name")?;
                let ty = self.parse_type()?;
                self.expect(
                    &TokenKind::Semicolon,
                    "expected ';' after associated type binding",
                )?;
                assoc_types.push((assoc_name, ty));
                continue;
            }
            let _method_pub = self.match_kind(&TokenKind::Pub);
            methods.push(self.parse_function(Some(&target_type), true, &ParsedAttrs::none())?);
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after impl block")?
            .span;
        Ok(ImplDecl {
            type_params,
            trait_name,
            target_type,
            target_type_args,
            assoc_types,
            methods,
            module_id: 0,
            span: start.merge(end),
        })
    }

    fn parse_optional_type_args(&mut self) -> Result<Vec<Type>, Diagnostic> {
        if !self.match_kind(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let mut args = Vec::new();
        while !self.check_generic_gt() && !self.is_at_end() {
            args.push(self.parse_type()?);
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_generic_gt("expected '>' after type arguments")?;
        Ok(args)
    }

    fn parse_actor(&mut self, is_pub: bool) -> Result<ActorDecl, Diagnostic> {
        let start = self.expect(&TokenKind::Actor, "expected 'actor'")?.span;
        let (name, _) = self.expect_ident("expected actor name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after actor name")?;

        let mut state_vars = Vec::new();
        let mut methods = Vec::new();

        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            match &self.peek().kind {
                TokenKind::Var | TokenKind::Let => {
                    let mutable = matches!(self.peek().kind, TokenKind::Var);
                    let v_start = self.advance().span;
                    let (v_name, _) = self.expect_ident("expected actor state variable name")?;
                    let ty = if self.match_kind(&TokenKind::Colon) {
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    self.expect(&TokenKind::Eq, "expected '=' in actor state variable")?;
                    let initializer = self.parse_expression()?;
                    let v_end = self
                        .expect(&TokenKind::Semicolon, "expected ';' after actor state variable")?
                        .span;
                    let id = self.alloc_id();
                    state_vars.push(ActorStateVar {
                        id,
                        name: v_name,
                        mutable,
                        ty,
                        initializer,
                        span: v_start.merge(v_end),
                    });
                }
                TokenKind::Pub | TokenKind::Fn => {
                    let _method_pub = self.match_kind(&TokenKind::Pub);
                    methods.push(self.parse_function(Some(&name), true, &ParsedAttrs::none())?);
                }
                other => {
                    return Err(Diagnostic::error(
                        "E0103",
                        format!(
                            "expected state variable ('var'/'let') or method ('fn') in actor '{}', got {:?}",
                            name, other
                        ),
                        Some(self.peek().span),
                    ));
                }
            }
        }

        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after actor body")?
            .span;
        Ok(ActorDecl {
            name,
            is_pub,
            module_id: 0,
            state_vars,
            methods,
            span: start.merge(end),
        })
    }

    fn parse_extern_block(&mut self) -> Result<ExternBlock, Diagnostic> {
        let start = self.expect(&TokenKind::Extern, "expected 'extern'")?.span;
        let abi = match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.advance();
                s
            }
            _ => "C".to_string(),
        };
        self.expect(&TokenKind::LBrace, "expected '{' to start extern block")?;
        let mut functions = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let f_start = self.expect(&TokenKind::Fn, "expected 'fn' in extern block")?.span;
            let (f_name, _) = self.expect_ident("expected extern function name")?;
            self.expect(&TokenKind::LParen, "expected '(' after extern function name")?;
            let mut params = Vec::new();
            let mut is_variadic = false;
            if !self.check(&TokenKind::RParen) {
                loop {
                    if self.match_kind(&TokenKind::Ellipsis) {
                        is_variadic = true;
                        break;
                    }
                    let (p_name, p_start) = self.expect_ident("expected parameter name")?;
                    self.expect(&TokenKind::Colon, "expected ':' after parameter name")?;
                    let p_ty = self.parse_type()?;
                    let p_end = self.previous().span;
                    params.push(Param {
                        name: p_name,
                        ty: p_ty,
                        is_self: false,
                        span: p_start.merge(p_end),
                    });
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "expected ')' after extern parameters")?;
            let return_type = if self.match_kind(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                Type::Void
            };
            let f_end = self
                .expect(&TokenKind::Semicolon, "expected ';' after extern function")?
                .span;
            functions.push(ExternFn {
                name: f_name,
                params,
                return_type,
                is_variadic,
                span: f_start.merge(f_end),
            });
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after extern block")?
            .span;
        Ok(ExternBlock {
            abi,
            functions,
            span: start.merge(end),
        })
    }

    fn parse_function(
        &mut self,
        self_type: Option<&str>,
        is_pub: bool,
        attrs: &ParsedAttrs,
    ) -> Result<FunctionDecl, Diagnostic> {
        let mut is_async = false;
        let start = if self.match_kind(&TokenKind::Async) {
            is_async = true;
            let async_span = self.previous().span;
            self.expect(&TokenKind::Fn, "expected 'fn' after 'async'")?;
            async_span
        } else {
            self.expect(&TokenKind::Fn, "expected 'fn'")?.span
        };
        let (name, _) = self.expect_ident("expected function name")?;
        let type_params = self.parse_type_param_list()?;
        self.expect(&TokenKind::LParen, "expected '(' after function name")?;
        let (params, mut param_stmts) = self.parse_param_list(self_type)?;
        self.expect(&TokenKind::RParen, "expected ')' after parameters")?;
        let return_type = if self.match_kind(&TokenKind::Arrow) {
            self.parse_type()?
        } else {
            Type::Void
        };
        let (body, end) = self.parse_block()?;
        let body = if param_stmts.is_empty() {
            body
        } else {
            param_stmts.extend(body);
            param_stmts
        };
        let id = self.alloc_id();
        Ok(FunctionDecl {
            id,
            name,
            is_async,
            is_pub,
            is_export: attrs.is_export,
            export_name: attrs.export_name.clone(),
            is_no_mangle: attrs.is_no_mangle,
            is_test: attrs.is_test,
            is_ignore: attrs.is_ignore,
            module_id: 0,
            type_params,
            params,
            return_type,
            body,
            span: start.merge(end),
        })
    }

    fn parse_param_list(
        &mut self,
        self_type: Option<&str>,
    ) -> Result<(Vec<Param>, Vec<Statement>), Diagnostic> {
        let mut params = Vec::new();
        let mut prologue = Vec::new();
        if self.check(&TokenKind::RParen) {
            return Ok((params, prologue));
        }
        loop {
            let p_start = self.peek().span;
            // Support `&self`, `&mut self`, `self`, and `self: Type`
            if self.match_kind(&TokenKind::Amp) {
                let mutable = self.match_kind(&TokenKind::Mut);
                if self.match_kind(&TokenKind::SelfValue) {
                    let st = self_type.ok_or_else(|| {
                        Diagnostic::error(
                            "E0104",
                            "'self' parameter is only allowed inside impl, trait, or actor methods",
                            Some(p_start),
                        )
                    })?;
                    let p_end = self.previous().span;
                    params.push(Param {
                        name: "self".to_string(),
                        ty: Type::Ref {
                            mutable,
                            inner: Box::new(Type::Named(st.to_string())),
                        },
                        is_self: true,
                        span: p_start.merge(p_end),
                    });
                } else {
                    return Err(Diagnostic::error(
                        "E0104",
                        "expected 'self' after '&' in parameter list",
                        Some(self.peek().span),
                    ));
                }
            } else if self.match_kind(&TokenKind::SelfValue) {
                let st = self_type.ok_or_else(|| {
                    Diagnostic::error(
                        "E0104",
                        "'self' parameter is only allowed inside impl, trait, or actor methods",
                        Some(p_start),
                    )
                })?;
                let ty = if self.match_kind(&TokenKind::Colon) {
                    self.parse_type()?
                } else {
                    Type::Ref {
                        mutable: true,
                        inner: Box::new(Type::Named(st.to_string())),
                    }
                };
                let p_end = self.previous().span;
                params.push(Param {
                    name: "self".to_string(),
                    ty,
                    is_self: true,
                    span: p_start.merge(p_end),
                });
            } else if self.match_kind(&TokenKind::LParen) {
                let bindings = self.parse_tuple_pattern(false)?;
                self.expect(&TokenKind::Colon, "expected ':' after tuple parameter pattern")?;
                let ty = self.parse_type()?;
                let p_end = self.previous().span;
                let param_span = p_start.merge(p_end);
                let synth_name = format!("__u_param_{}", params.len());
                params.push(Param {
                    name: synth_name.clone(),
                    ty: ty.clone(),
                    is_self: false,
                    span: param_span,
                });
                let ident_expr = Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Ident(synth_name),
                    span: param_span,
                };
                prologue.push(Statement {
                    id: self.alloc_id(),
                    kind: StmtKind::LetTuple {
                        bindings,
                        ty: Some(ty),
                        value: ident_expr,
                    },
                    span: param_span,
                });
            } else {
                let (p_name, _) = self.expect_ident("expected parameter name")?;
                self.expect(&TokenKind::Colon, "expected ':' after parameter name")?;
                let ty = self.parse_type()?;
                let p_end = self.previous().span;
                params.push(Param {
                    name: p_name,
                    ty,
                    is_self: false,
                    span: p_start.merge(p_end),
                });
            }

            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
            if self.check(&TokenKind::RParen) {
                break; // allow trailing comma
            }
        }
        Ok((params, prologue))
    }

    // ==================== Types ====================

    fn parse_type(&mut self) -> Result<Type, Diagnostic> {
        if self.match_kind(&TokenKind::Amp) {
            let mutable = self.match_kind(&TokenKind::Mut);
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "dyn") {
                self.advance();
                let (trait_name, _) = self.expect_ident("expected trait name after 'dyn'")?;
                return Ok(Type::Ref {
                    mutable,
                    inner: Box::new(Type::DynTrait(trait_name)),
                });
            }
            let inner = self.parse_type()?;
            return Ok(Type::Ref {
                mutable,
                inner: Box::new(inner),
            });
        }
        if self.match_kind(&TokenKind::LParen) {
            if self.match_kind(&TokenKind::RParen) {
                return Ok(Type::Void);
            }
            let first = self.parse_type()?;
            if self.match_kind(&TokenKind::Comma) {
                let mut elems = vec![first];
                while !self.check(&TokenKind::RParen) && !self.is_at_end() {
                    elems.push(self.parse_type()?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "expected ')' after tuple type")?;
                return Ok(Type::Tuple(elems));
            }
            self.expect(&TokenKind::RParen, "expected ')' after grouped type")?;
            return Ok(first);
        }
        if self.match_kind(&TokenKind::Fn) {
            self.expect(&TokenKind::LParen, "expected '(' in fn type")?;
            let mut params = Vec::new();
            if !self.check(&TokenKind::RParen) {
                loop {
                    params.push(self.parse_type()?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                    if self.check(&TokenKind::RParen) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen, "expected ')' in fn type")?;
            let ret = if self.match_kind(&TokenKind::Arrow) {
                self.parse_type()?
            } else {
                Type::Void
            };
            return Ok(Type::Function {
                params,
                ret: Box::new(ret),
            });
        }

        let (name, span) = self.expect_ident("expected type name")?;
        match name.as_str() {
            "i8" => Ok(Type::I8),
            "i16" => Ok(Type::I16),
            "i32" | "int" => Ok(Type::I32),
            "i64" => Ok(Type::I64),
            "u8" => Ok(Type::U8),
            "u16" => Ok(Type::U16),
            "u32" => Ok(Type::U32),
            "u64" => Ok(Type::U64),
            "usize" => Ok(Type::USize),
            "f32" => Ok(Type::F32),
            "f64" | "float" => Ok(Type::F64),
            "bool" => Ok(Type::Bool),
            "char" => Ok(Type::Char),
            "void" => Ok(Type::Void),
            "str" => Ok(Type::Str),
            "String" => Ok(Type::OwnedStr),
            "ptr" => Ok(Type::Ptr),
            "Box" => {
                self.expect(&TokenKind::Lt, "expected '<' after 'Box'")?;
                let inner = self.parse_type()?;
                self.expect_generic_gt("expected '>' after Box inner type")?;
                Ok(Type::Box(Box::new(inner)))
            }
            "Vec" => {
                self.expect(&TokenKind::Lt, "expected '<' after 'Vec'")?;
                let inner = self.parse_type()?;
                self.expect_generic_gt("expected '>' after Vec element type")?;
                Ok(Type::Vec(Box::new(inner)))
            }
            "HashMap" => {
                self.expect(&TokenKind::Lt, "expected '<' after 'HashMap'")?;
                let key = self.parse_type()?;
                self.expect(&TokenKind::Comma, "expected ',' between HashMap key and value types")?;
                let val = self.parse_type()?;
                self.expect_generic_gt("expected '>' after HashMap value type")?;
                Ok(Type::HashMap(Box::new(key), Box::new(val)))
            }
            "Future" => {
                self.expect(&TokenKind::Lt, "expected '<' after 'Future'")?;
                let inner = self.parse_type()?;
                self.expect_generic_gt("expected '>' after Future inner type")?;
                Ok(Type::Future(Box::new(inner)))
            }
            "dyn" if matches!(self.peek().kind, TokenKind::Ident(_)) => Err(Diagnostic::error(
                "E0101",
                "trait object type 'dyn Trait' must be behind a reference ('&dyn Trait' or '&mut dyn Trait')",
                Some(span),
            )),
            other => {
                if other.is_empty() {
                    return Err(Diagnostic::error("E0105", "empty type name", Some(span)));
                }
                if self.match_kind(&TokenKind::ColonColon) {
                    let (assoc, _) =
                        self.expect_ident("expected associated type name after '::'")?;
                    Ok(Type::Named(format!("{}::{}", other, assoc)))
                } else if self.check(&TokenKind::Lt) {
                    let args = self.parse_optional_type_args()?;
                    Ok(Type::Generic {
                        name: other.to_string(),
                        args,
                    })
                } else {
                    Ok(Type::Named(other.to_string()))
                }
            }
        }
    }

    // ==================== UI DSL (preserved cleanly) ====================

    fn parse_ui_block(&mut self) -> Result<UiBlock, Diagnostic> {
        let start = self.expect(&TokenKind::Ui, "expected 'ui'")?.span;
        let (name, _) = self.expect_ident("expected UI block name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after UI block name")?;
        let root = self.parse_widget()?;
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after UI block")?
            .span;
        Ok(UiBlock {
            name,
            root,
            span: start.merge(end),
        })
    }

    fn parse_widget(&mut self) -> Result<Widget, Diagnostic> {
        let (kind, start) = self.expect_ident("expected widget name")?;
        self.expect(&TokenKind::LBrace, "expected '{' after widget name")?;
        let mut properties = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (prop_name, _) = self.expect_ident("expected widget property name")?;
            self.expect(&TokenKind::Colon, "expected ':' after widget property name")?;
            let val = self.parse_widget_value()?;
            properties.push((prop_name, val));
            self.match_kind(&TokenKind::Comma);
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after widget properties")?
            .span;
        Ok(Widget {
            kind,
            properties,
            span: start.merge(end),
        })
    }

    fn parse_widget_value(&mut self) -> Result<WidgetValue, Diagnostic> {
        match self.peek().kind.clone() {
            TokenKind::Str(s) => {
                self.advance();
                Ok(WidgetValue::String(s))
            }
            TokenKind::Int(n) => {
                self.advance();
                Ok(WidgetValue::Int(n))
            }
            TokenKind::Float(f) => {
                self.advance();
                Ok(WidgetValue::Float(f))
            }
            TokenKind::True => {
                self.advance();
                Ok(WidgetValue::Bool(true))
            }
            TokenKind::False => {
                self.advance();
                Ok(WidgetValue::Bool(false))
            }
            TokenKind::LBracket => {
                self.advance();
                let mut items = Vec::new();
                while !self.check(&TokenKind::RBracket) && !self.is_at_end() {
                    items.push(self.parse_widget_value()?);
                    self.match_kind(&TokenKind::Comma);
                }
                self.expect(&TokenKind::RBracket, "expected ']' after list")?;
                Ok(WidgetValue::List(items))
            }
            TokenKind::Ident(s) => {
                if matches!(self.peek_next().map(|t| &t.kind), Some(TokenKind::LBrace)) {
                    Ok(WidgetValue::Widget(Box::new(self.parse_widget()?)))
                } else {
                    self.advance();
                    Ok(WidgetValue::Ident(s))
                }
            }
            other => Err(Diagnostic::error(
                "E0106",
                format!("unexpected widget value {:?}", other),
                Some(self.peek().span),
            )),
        }
    }

    // ==================== Statements ====================

    fn parse_block(&mut self) -> Result<(Vec<Statement>, Span), Diagnostic> {
        self.expect(&TokenKind::LBrace, "expected '{'")?;
        let mut stmts = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            stmts.push(self.parse_statement()?);
        }
        let end = self.expect(&TokenKind::RBrace, "expected '}'")?.span;
        Ok((stmts, end))
    }

    fn parse_statement(&mut self) -> Result<Statement, Diagnostic> {
        match &self.peek().kind {
            TokenKind::Let | TokenKind::Var => self.parse_let_or_var(),
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::While => self.parse_while(),
            TokenKind::Loop => self.parse_loop(),
            TokenKind::For => self.parse_for(),
            TokenKind::Return => self.parse_return(),
            TokenKind::Break => {
                let start = self.advance().span;
                let end = self
                    .expect(&TokenKind::Semicolon, "expected ';' after 'break'")?
                    .span;
                Ok(Statement {
                    id: self.alloc_id(),
                    kind: StmtKind::Break,
                    span: start.merge(end),
                })
            }
            TokenKind::Continue => {
                let start = self.advance().span;
                let end = self
                    .expect(&TokenKind::Semicolon, "expected ';' after 'continue'")?
                    .span;
                Ok(Statement {
                    id: self.alloc_id(),
                    kind: StmtKind::Continue,
                    span: start.merge(end),
                })
            }
            TokenKind::Unsafe => {
                let start = self.advance().span;
                let (body, end) = self.parse_block()?;
                Ok(Statement {
                    id: self.alloc_id(),
                    kind: StmtKind::Unsafe(body),
                    span: start.merge(end),
                })
            }
            _ => self.parse_expr_or_assign_stmt(),
        }
    }

    fn parse_tuple_pattern(&mut self, outer_mut: bool) -> Result<Vec<TuplePattern>, Diagnostic> {
        let mut bindings = Vec::new();
        while !self.check(&TokenKind::RParen) && !self.is_at_end() {
            let elem_mut = if self.match_kind(&TokenKind::Mut) {
                true
            } else {
                outer_mut
            };
            if self.match_kind(&TokenKind::LParen) {
                let inner = self.parse_tuple_pattern(elem_mut)?;
                bindings.push(TuplePattern::Tuple(inner));
            } else {
                let (bname, _) =
                    self.expect_ident("expected binding name or '_' in tuple destructuring")?;
                if bname == "_" {
                    bindings.push(TuplePattern::Wildcard);
                } else {
                    bindings.push(TuplePattern::Ident {
                        name: bname,
                        mutable: elem_mut,
                    });
                }
            }
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(
            &TokenKind::RParen,
            "expected ')' after tuple destructuring bindings",
        )?;
        Ok(bindings)
    }

    fn parse_let_or_var(&mut self) -> Result<Statement, Diagnostic> {
        let mut mutable = matches!(self.peek().kind, TokenKind::Var);
        let start = self.advance().span;
        if !mutable && self.match_kind(&TokenKind::Mut) {
            mutable = true; // also accept `let mut x = ...;`
        }
        if self.match_kind(&TokenKind::LParen) {
            let bindings = self.parse_tuple_pattern(mutable)?;
            let ty = if self.match_kind(&TokenKind::Colon) {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect(
                &TokenKind::Eq,
                "expected '=' in tuple destructuring declaration",
            )?;
            let value = self.parse_expression()?;
            let end = self
                .expect(
                    &TokenKind::Semicolon,
                    "expected ';' after tuple destructuring declaration",
                )?
                .span;
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::LetTuple {
                    bindings,
                    ty,
                    value,
                },
                span: start.merge(end),
            });
        }
        let (name, _) = self.expect_ident("expected variable name")?;
        let ty = if self.match_kind(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "expected '=' in variable declaration")?;
        let value = self.parse_expression()?;
        let end = self
            .expect(&TokenKind::Semicolon, "expected ';' after variable declaration")?
            .span;
        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::Let {
                name,
                mutable,
                ty,
                value,
            },
            span: start.merge(end),
        })
    }

    fn parse_if(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::If, "expected 'if'")?.span;
        if self.match_kind(&TokenKind::Let) {
            let pattern = self.parse_match_pattern()?;
            self.expect(&TokenKind::Eq, "expected '=' after pattern in 'if let'")?;
            let prev = self.allow_struct_literal;
            self.allow_struct_literal = false;
            let scrutinee = self.parse_expression()?;
            self.allow_struct_literal = prev;

            let (then_branch, mut end) = self.parse_block()?;
            let else_branch = if self.match_kind(&TokenKind::Else) {
                if self.check(&TokenKind::If) {
                    let nested = self.parse_if()?;
                    end = nested.span;
                    vec![nested]
                } else {
                    let (else_stmts, else_end) = self.parse_block()?;
                    end = else_end;
                    else_stmts
                }
            } else {
                Vec::new()
            };

            let span = start.merge(end);
            let arms = vec![
                MatchArm {
                    id: self.alloc_id(),
                    pattern,
                    guard: None,
                    body: then_branch,
                    span,
                },
                MatchArm {
                    id: self.alloc_id(),
                    pattern: MatchPattern::Wildcard,
                    guard: None,
                    body: else_branch,
                    span,
                },
            ];
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::Match { scrutinee, arms },
                span,
            });
        }

        let prev = self.allow_struct_literal;
        self.allow_struct_literal = false;
        let condition = self.parse_expression()?;
        self.allow_struct_literal = prev;

        let (then_branch, mut end) = self.parse_block()?;
        let else_branch = if self.match_kind(&TokenKind::Else) {
            if self.check(&TokenKind::If) {
                let nested = self.parse_if()?;
                end = nested.span;
                Some(vec![nested])
            } else {
                let (else_stmts, else_end) = self.parse_block()?;
                end = else_end;
                Some(else_stmts)
            }
        } else {
            None
        };

        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::If {
                condition,
                then_branch,
                else_branch,
            },
            span: start.merge(end),
        })
    }

    fn parse_match(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::Match, "expected 'match'")?.span;
        let prev = self.allow_struct_literal;
        self.allow_struct_literal = false;
        let scrutinee = self.parse_expression()?;
        self.allow_struct_literal = prev;

        self.expect(&TokenKind::LBrace, "expected '{' after match scrutinee")?;
        let mut arms = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let arm_start = self.peek().span;
            let pattern = self.parse_match_pattern()?;
            let guard = if self.match_kind(&TokenKind::If) {
                let prev_g = self.allow_struct_literal;
                self.allow_struct_literal = false;
                let g = self.parse_expression()?;
                self.allow_struct_literal = prev_g;
                Some(g)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow, "expected '=>' after match pattern")?;
            let (body, arm_end) = if self.check(&TokenKind::LBrace) {
                self.parse_block()?
            } else {
                let s = self.parse_statement()?;
                let sp = s.span;
                (vec![s], sp)
            };
            self.match_kind(&TokenKind::Comma);
            arms.push(MatchArm {
                id: self.alloc_id(),
                pattern,
                guard,
                body,
                span: arm_start.merge(arm_end),
            });
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after match arms")?
            .span;
        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::Match { scrutinee, arms },
            span: start.merge(end),
        })
    }

    fn parse_match_pattern(&mut self) -> Result<MatchPattern, Diagnostic> {
        self.parse_match_pattern_inner(false)
    }

    fn parse_match_pattern_inner(&mut self, in_tuple: bool) -> Result<MatchPattern, Diagnostic> {
        match self.peek().kind.clone() {
            TokenKind::LParen => {
                self.advance();
                let mut elems = Vec::new();
                while !self.check(&TokenKind::RParen) && !self.is_at_end() {
                    elems.push(self.parse_match_pattern_inner(true)?);
                    if !self.match_kind(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RParen, "expected ')' after tuple pattern")?;
                return Ok(MatchPattern::Tuple(elems));
            }
            TokenKind::Int(n) => {
                self.advance();
                return Ok(MatchPattern::Literal(Literal::Int(n)));
            }
            TokenKind::Minus => {
                let minus_span = self.advance().span;
                match self.peek().kind.clone() {
                    TokenKind::Int(n) => {
                        self.advance();
                        let neg = n.checked_neg().ok_or_else(|| {
                            Diagnostic::error(
                                "E0101",
                                format!("integer literal -{} out of 64-bit range in match pattern", n),
                                Some(minus_span),
                            )
                        })?;
                        return Ok(MatchPattern::Literal(Literal::Int(neg)));
                    }
                    other => {
                        return Err(Diagnostic::error(
                            "E0101",
                            format!(
                                "expected integer literal after '-' in match pattern, got {:?}",
                                other
                            ),
                            Some(self.peek().span),
                        ));
                    }
                }
            }
            TokenKind::True => {
                self.advance();
                return Ok(MatchPattern::Literal(Literal::Bool(true)));
            }
            TokenKind::False => {
                self.advance();
                return Ok(MatchPattern::Literal(Literal::Bool(false)));
            }
            TokenKind::Char(c) => {
                self.advance();
                return Ok(MatchPattern::Literal(Literal::Char(c)));
            }
            TokenKind::Str(s) => {
                self.advance();
                return Ok(MatchPattern::Literal(Literal::Str(s)));
            }
            _ => {}
        }
        let (first, _) =
            self.expect_ident("expected match pattern (literal, variant name, or '_')")?;
        if first == "_" {
            return Ok(MatchPattern::Wildcard);
        }
        if in_tuple && !self.check(&TokenKind::ColonColon) && !self.check(&TokenKind::LParen) {
            return Ok(MatchPattern::Ident(first));
        }
        let (enum_name, variant_name) = if self.match_kind(&TokenKind::ColonColon) {
            let (v, _) = self.expect_ident("expected variant name after '::'")?;
            (Some(first), v)
        } else {
            (None, first)
        };
        let binding = if self.match_kind(&TokenKind::LParen) {
            let (b, _) = self.expect_ident("expected binding name inside variant pattern")?;
            self.expect(&TokenKind::RParen, "expected ')' after variant binding")?;
            Some(b)
        } else {
            None
        };
        Ok(MatchPattern::Variant {
            enum_name,
            variant_name,
            binding,
        })
    }

    fn parse_loop(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::Loop, "expected 'loop'")?.span;
        let (body, end) = self.parse_block()?;
        let condition = Expression {
            id: self.alloc_id(),
            kind: ExprKind::Literal(Literal::Bool(true)),
            span: start,
        };
        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::While { condition, body },
            span: start.merge(end),
        })
    }

    fn parse_while(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::While, "expected 'while'")?.span;
        if self.match_kind(&TokenKind::Let) {
            let pattern = self.parse_match_pattern()?;
            self.expect(&TokenKind::Eq, "expected '=' after pattern in 'while let'")?;
            let prev = self.allow_struct_literal;
            self.allow_struct_literal = false;
            let scrutinee = self.parse_expression()?;
            self.allow_struct_literal = prev;

            let (body, end) = self.parse_block()?;
            let span = start.merge(end);
            let break_stmt = Statement {
                id: self.alloc_id(),
                kind: StmtKind::Break,
                span,
            };
            let match_stmt = Statement {
                id: self.alloc_id(),
                kind: StmtKind::Match {
                    scrutinee,
                    arms: vec![
                        MatchArm {
                            id: self.alloc_id(),
                            pattern,
                            guard: None,
                            body,
                            span,
                        },
                        MatchArm {
                            id: self.alloc_id(),
                            pattern: MatchPattern::Wildcard,
                            guard: None,
                            body: vec![break_stmt],
                            span,
                        },
                    ],
                },
                span,
            };
            let condition = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Literal(Literal::Bool(true)),
                span: start,
            };
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::While {
                    condition,
                    body: vec![match_stmt],
                },
                span,
            });
        }
        let prev = self.allow_struct_literal;
        self.allow_struct_literal = false;
        let condition = self.parse_expression()?;
        self.allow_struct_literal = prev;

        let (body, end) = self.parse_block()?;
        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::While { condition, body },
            span: start.merge(end),
        })
    }

    fn parse_for(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::For, "expected 'for'")?.span;
        let (variable, _) = self.expect_ident("expected loop variable name after 'for'")?;
        self.expect(&TokenKind::In, "expected 'in' after loop variable")?;

        let prev = self.allow_struct_literal;
        self.allow_struct_literal = false;
        let first_expr = self.parse_expression()?;
        let is_range = self.match_kind(&TokenKind::DotDot);
        let range_end = if is_range {
            Some(self.parse_expression()?)
        } else {
            None
        };
        self.allow_struct_literal = prev;

        let (body, end) = self.parse_block()?;
        let span = start.merge(end);

        if let Some(end_expr) = range_end {
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::ForRange {
                    variable,
                    start: first_expr,
                    end: end_expr,
                    body,
                },
                span,
            });
        }

        // Support `for i in range(a, b)` and `for i in 10` (0..10), otherwise `for item in collection`
        if let ExprKind::Call {
            ref callee,
            ref args,
            ..
        } = first_expr.kind
        {
            if callee == "range" && args.len() == 2 {
                return Ok(Statement {
                    id: self.alloc_id(),
                    kind: StmtKind::ForRange {
                        variable,
                        start: args[0].clone(),
                        end: args[1].clone(),
                        body,
                    },
                    span,
                });
            }
        }
        if matches!(first_expr.kind, ExprKind::Literal(Literal::Int(_))) {
            let zero_span = first_expr.span;
            let zero = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Literal(Literal::Int(0)),
                span: zero_span,
            };
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::ForRange {
                    variable,
                    start: zero,
                    end: first_expr,
                    body,
                },
                span,
            });
        }

        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::ForEach {
                variable,
                iterable: first_expr,
                body,
            },
            span,
        })
    }

    fn parse_return(&mut self) -> Result<Statement, Diagnostic> {
        let start = self.expect(&TokenKind::Return, "expected 'return'")?.span;
        if self.match_kind(&TokenKind::Semicolon) {
            let end = self.previous().span;
            return Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::Return(None),
                span: start.merge(end),
            });
        }
        let expr = self.parse_expression()?;
        let end = self
            .expect(&TokenKind::Semicolon, "expected ';' after return value")?
            .span;
        Ok(Statement {
            id: self.alloc_id(),
            kind: StmtKind::Return(Some(expr)),
            span: start.merge(end),
        })
    }

    fn parse_expr_or_assign_stmt(&mut self) -> Result<Statement, Diagnostic> {
        let expr = self.parse_expression()?;
        if self.match_kind(&TokenKind::Eq) {
            let value = self.parse_expression()?;
            let end = self
                .expect(&TokenKind::Semicolon, "expected ';' after assignment")?
                .span;
            let span = expr.span.merge(end);
            Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::Assign {
                    target: expr,
                    value,
                },
                span,
            })
        } else if let Some(bin_op) = self.match_compound_assign_op() {
            let rhs = self.parse_expression()?;
            let end = self
                .expect(&TokenKind::Semicolon, "expected ';' after compound assignment")?
                .span;
            let span = expr.span.merge(end);
            let lhs_copy = self.clone_expr_fresh_ids(&expr);
            let value = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(lhs_copy),
                    op: bin_op,
                    right: Box::new(rhs),
                },
                span,
            };
            Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::Assign {
                    target: expr,
                    value,
                },
                span,
            })
        } else {
            let end = self
                .expect(&TokenKind::Semicolon, "expected ';' after expression")?
                .span;
            let span = expr.span.merge(end);
            Ok(Statement {
                id: self.alloc_id(),
                kind: StmtKind::Expr(expr),
                span,
            })
        }
    }

    fn match_compound_assign_op(&mut self) -> Option<BinaryOp> {
        if self.match_kind(&TokenKind::PlusEq) {
            Some(BinaryOp::Add)
        } else if self.match_kind(&TokenKind::MinusEq) {
            Some(BinaryOp::Sub)
        } else if self.match_kind(&TokenKind::StarEq) {
            Some(BinaryOp::Mul)
        } else if self.match_kind(&TokenKind::SlashEq) {
            Some(BinaryOp::Div)
        } else if self.match_kind(&TokenKind::PercentEq) {
            Some(BinaryOp::Mod)
        } else {
            None
        }
    }

    fn clone_expr_fresh_ids(&mut self, expr: &Expression) -> Expression {
        let kind = match &expr.kind {
            ExprKind::Literal(l) => ExprKind::Literal(l.clone()),
            ExprKind::FormatString { parts } => ExprKind::FormatString {
                parts: parts
                    .iter()
                    .map(|p| match p {
                        FormatPart::Literal(s) => FormatPart::Literal(s.clone()),
                        FormatPart::Expr(e) => FormatPart::Expr(self.clone_expr_fresh_ids(e)),
                    })
                    .collect(),
            },
            ExprKind::Ident(s) => ExprKind::Ident(s.clone()),
            ExprKind::SelfValue => ExprKind::SelfValue,
            ExprKind::FieldAccess { receiver, field } => ExprKind::FieldAccess {
                receiver: Box::new(self.clone_expr_fresh_ids(receiver)),
                field: field.clone(),
            },
            ExprKind::Tuple(elems) => ExprKind::Tuple(
                elems
                    .iter()
                    .map(|e| self.clone_expr_fresh_ids(e))
                    .collect(),
            ),
            ExprKind::TupleIndex { receiver, index } => ExprKind::TupleIndex {
                receiver: Box::new(self.clone_expr_fresh_ids(receiver)),
                index: *index,
            },
            ExprKind::Index { target, index } => ExprKind::Index {
                target: Box::new(self.clone_expr_fresh_ids(target)),
                index: Box::new(self.clone_expr_fresh_ids(index)),
            },
            ExprKind::Unary { op, operand } => ExprKind::Unary {
                op: *op,
                operand: Box::new(self.clone_expr_fresh_ids(operand)),
            },
            other => other.clone(),
        };
        Expression {
            id: self.alloc_id(),
            kind,
            span: expr.span,
        }
    }

    // ==================== Expressions (Precedence Climbing) ====================

    fn parse_expression(&mut self) -> Result<Expression, Diagnostic> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_and()?;
        while self.match_kind(&TokenKind::PipePipe) {
            let right = self.parse_and()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op: BinaryOp::Or,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_bitor()?;
        while self.match_kind(&TokenKind::AmpAmp) {
            let right = self.parse_bitor()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op: BinaryOp::And,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_bitor(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_bitxor()?;
        while self.match_kind(&TokenKind::Pipe) {
            let right = self.parse_bitxor()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op: BinaryOp::BitOr,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_bitxor(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_bitand()?;
        while self.match_kind(&TokenKind::Caret) {
            let right = self.parse_bitand()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op: BinaryOp::BitXor,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_bitand(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_equality()?;
        while self.match_kind(&TokenKind::Amp) {
            let right = self.parse_equality()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op: BinaryOp::BitAnd,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_comparison()?;
        loop {
            let op = if self.match_kind(&TokenKind::EqEq) {
                BinaryOp::Eq
            } else if self.match_kind(&TokenKind::BangEq) {
                BinaryOp::Ne
            } else {
                break;
            };
            let right = self.parse_comparison()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_shift()?;
        loop {
            let op = if self.match_kind(&TokenKind::Lt) {
                BinaryOp::Lt
            } else if self.match_kind(&TokenKind::LtEq) {
                BinaryOp::Le
            } else if self.match_kind(&TokenKind::Gt) {
                BinaryOp::Gt
            } else if self.match_kind(&TokenKind::GtEq) {
                BinaryOp::Ge
            } else {
                break;
            };
            let right = self.parse_shift()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_shift(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_term()?;
        loop {
            let op = if self.match_kind(&TokenKind::Shl) {
                BinaryOp::Shl
            } else if self.match_kind(&TokenKind::Shr) {
                BinaryOp::Shr
            } else {
                break;
            };
            let right = self.parse_term()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_term(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_factor()?;
        loop {
            let op = if self.match_kind(&TokenKind::Plus) {
                BinaryOp::Add
            } else if self.match_kind(&TokenKind::Minus) {
                BinaryOp::Sub
            } else {
                break;
            };
            let right = self.parse_factor()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_factor(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_cast()?;
        loop {
            let op = if self.match_kind(&TokenKind::Star) {
                BinaryOp::Mul
            } else if self.match_kind(&TokenKind::Slash) {
                BinaryOp::Div
            } else if self.match_kind(&TokenKind::Percent) {
                BinaryOp::Mod
            } else {
                break;
            };
            let right = self.parse_cast()?;
            let span = expr.span.merge(right.span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Binary {
                    left: Box::new(expr),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_cast(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_unary()?;
        while self.match_kind(&TokenKind::As) {
            let ty = self.parse_type()?;
            let span = expr.span.merge(self.previous().span);
            expr = Expression {
                id: self.alloc_id(),
                kind: ExprKind::Cast {
                    expr: Box::new(expr),
                    ty,
                },
                span,
            };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expression, Diagnostic> {
        let start = self.peek().span;
        if self.match_kind(&TokenKind::Minus) {
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        if self.match_kind(&TokenKind::Bang) {
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        if self.match_kind(&TokenKind::Tilde) {
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Unary {
                    op: UnaryOp::BitNot,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        if self.match_kind(&TokenKind::Star) {
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Unary {
                    op: UnaryOp::Deref,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        if self.match_kind(&TokenKind::Await) {
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Await(Box::new(operand)),
                span,
            });
        }
        if self.match_kind(&TokenKind::Amp) {
            let mutable = self.match_kind(&TokenKind::Mut);
            let operand = self.parse_unary()?;
            let span = start.merge(operand.span);
            return Ok(Expression {
                id: self.alloc_id(),
                kind: ExprKind::Borrow {
                    mutable,
                    operand: Box::new(operand),
                },
                span,
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expression, Diagnostic> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.match_kind(&TokenKind::Dot) {
                if let TokenKind::Int(n) = self.peek().kind {
                    let idx_span = self.advance().span;
                    if n < 0 {
                        return Err(Diagnostic::error(
                            "E0101",
                            format!("tuple index must be non-negative, got {}", n),
                            Some(idx_span),
                        ));
                    }
                    let span = expr.span.merge(idx_span);
                    expr = Expression {
                        id: self.alloc_id(),
                        kind: ExprKind::TupleIndex {
                            receiver: Box::new(expr),
                            index: n as usize,
                        },
                        span,
                    };
                } else {
                    let (member, member_span) =
                        self.expect_ident("expected field, method name, or tuple index after '.'")?;
                    if self.match_kind(&TokenKind::LParen) {
                        let args = self.parse_arg_list()?;
                        let end = self
                            .expect(&TokenKind::RParen, "expected ')' after method arguments")?
                            .span;
                        let span = expr.span.merge(end);
                        expr = Expression {
                            id: self.alloc_id(),
                            kind: ExprKind::MethodCall {
                                receiver: Box::new(expr),
                                method: member,
                                args,
                            },
                            span,
                        };
                    } else {
                        let span = expr.span.merge(member_span);
                        expr = Expression {
                            id: self.alloc_id(),
                            kind: ExprKind::FieldAccess {
                                receiver: Box::new(expr),
                                field: member,
                            },
                            span,
                        };
                    }
                }
            } else if self.match_kind(&TokenKind::LBracket) {
                let prev = self.allow_struct_literal;
                self.allow_struct_literal = true;
                let idx = self.parse_expression()?;
                self.allow_struct_literal = prev;
                let end = self
                    .expect(&TokenKind::RBracket, "expected ']' after index expression")?
                    .span;
                let span = expr.span.merge(end);
                expr = Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Index {
                        target: Box::new(expr),
                        index: Box::new(idx),
                    },
                    span,
                };
            } else if self.match_kind(&TokenKind::LParen) {
                let args = self.parse_arg_list()?;
                let end = self
                    .expect(&TokenKind::RParen, "expected ')' after call arguments")?
                    .span;
                let span = expr.span.merge(end);
                expr = Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::CallExpr {
                        callee: Box::new(expr),
                        args,
                    },
                    span,
                };
            } else if self.match_kind(&TokenKind::Question) {
                let q_span = self.previous().span;
                let span = expr.span.merge(q_span);
                expr = Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Try(Box::new(expr)),
                    span,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expression, Diagnostic> {
        let tok = self.peek().clone();
        match tok.kind {
            TokenKind::Int(n) => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Int(n)),
                    span: tok.span,
                })
            }
            TokenKind::Float(f) => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Float(f)),
                    span: tok.span,
                })
            }
            TokenKind::True => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Bool(true)),
                    span: tok.span,
                })
            }
            TokenKind::False => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Bool(false)),
                    span: tok.span,
                })
            }
            TokenKind::Char(c) => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Char(c)),
                    span: tok.span,
                })
            }
            TokenKind::Str(s) => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Str(s)),
                    span: tok.span,
                })
            }
            TokenKind::FStr(raw) => {
                self.advance();
                self.parse_format_string(&raw, tok.span)
            }
            TokenKind::Null => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Literal(Literal::Null),
                    span: tok.span,
                })
            }
            TokenKind::SelfValue => {
                self.advance();
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::SelfValue,
                    span: tok.span,
                })
            }
            TokenKind::Spawn => {
                self.advance();
                let (actor_name, name_span) = self.expect_ident("expected actor name after 'spawn'")?;
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Spawn { actor_name },
                    span: tok.span.merge(name_span),
                })
            }
            TokenKind::Match => {
                let start = self.advance().span;
                let prev = self.allow_struct_literal;
                self.allow_struct_literal = false;
                let scrutinee = self.parse_expression()?;
                self.allow_struct_literal = prev;

                self.expect(&TokenKind::LBrace, "expected '{' after match scrutinee")?;
                let mut arms = Vec::new();
                while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
                    let arm_start = self.peek().span;
                    let pattern = self.parse_match_pattern()?;
                    let guard = if self.match_kind(&TokenKind::If) {
                        let prev_g = self.allow_struct_literal;
                        self.allow_struct_literal = false;
                        let g = self.parse_expression()?;
                        self.allow_struct_literal = prev_g;
                        Some(g)
                    } else {
                        None
                    };
                    self.expect(&TokenKind::FatArrow, "expected '=>' after match pattern")?;
                    let prev_arm = self.allow_struct_literal;
                    self.allow_struct_literal = true;
                    let (value, arm_end) = if self.match_kind(&TokenKind::LBrace) {
                        let open_span = self.previous().span;
                        self.parse_block_expr_inner(open_span)?
                    } else {
                        let e = self.parse_expression()?;
                        let sp = e.span;
                        (e, sp)
                    };
                    self.allow_struct_literal = prev_arm;
                    self.match_kind(&TokenKind::Comma);
                    arms.push(MatchExprArm {
                        id: self.alloc_id(),
                        pattern,
                        guard,
                        value,
                        span: arm_start.merge(arm_end),
                    });
                }
                let end = self
                    .expect(&TokenKind::RBrace, "expected '}' after match expression")?
                    .span;
                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Match {
                        scrutinee: Box::new(scrutinee),
                        arms,
                    },
                    span: start.merge(end),
                })
            }
            TokenKind::PipePipe => {
                let start = self.advance().span;
                self.parse_closure_after_params(start, Vec::new())
            }
            TokenKind::Pipe => {
                let start = self.advance().span;
                let mut params = Vec::new();
                if !self.check(&TokenKind::Pipe) {
                    loop {
                        let p_start = self.peek().span;
                        let (p_name, _) = self.expect_ident("expected closure parameter name")?;
                        self.expect(
                            &TokenKind::Colon,
                            "expected ':' and type annotation for closure parameter",
                        )?;
                        let ty = self.parse_type()?;
                        let p_end = self.previous().span;
                        params.push(Param {
                            name: p_name,
                            ty,
                            is_self: false,
                            span: p_start.merge(p_end),
                        });
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                        if self.check(&TokenKind::Pipe) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::Pipe, "expected '|' after closure parameters")?;
                self.parse_closure_after_params(start, params)
            }
            TokenKind::If => self.parse_if_expr(),
            TokenKind::LParen => {
                let start = self.advance().span;
                let prev = self.allow_struct_literal;
                self.allow_struct_literal = true;
                if self.check(&TokenKind::RParen) {
                    self.allow_struct_literal = prev;
                    let rp = self.advance().span;
                    return Err(Diagnostic::error(
                        "E0107",
                        "empty tuple '()' is not supported as a value expression",
                        Some(start.merge(rp)),
                    ));
                }
                let first = self.parse_expression()?;
                if self.match_kind(&TokenKind::Comma) {
                    let mut elems = vec![first];
                    while !self.check(&TokenKind::RParen) && !self.is_at_end() {
                        elems.push(self.parse_expression()?);
                        if !self.match_kind(&TokenKind::Comma) {
                            break;
                        }
                    }
                    self.allow_struct_literal = prev;
                    let end = self
                        .expect(&TokenKind::RParen, "expected ')' after tuple expression")?
                        .span;
                    Ok(Expression {
                        id: self.alloc_id(),
                        kind: ExprKind::Tuple(elems),
                        span: start.merge(end),
                    })
                } else {
                    self.allow_struct_literal = prev;
                    self.expect(&TokenKind::RParen, "expected ')' after grouped expression")?;
                    Ok(first)
                }
            }
            TokenKind::Ident(name) => {
                self.advance();

                // Non-generic enum variant: `Enum::Variant` or `Enum::Variant(payload)`
                if self.match_kind(&TokenKind::ColonColon) {
                    return self.parse_enum_init(name, Vec::new(), tok.span);
                }

                // Speculative generic type args: `Name<T, U>(...)`, `Name<T>::Variant`, or `Name<T> { ... }`
                if let Some((type_args, follow)) = self.try_parse_generic_suffix() {
                    match follow {
                        GenericFollow::Call => {
                            let args = self.parse_arg_list()?;
                            let end = self
                                .expect(&TokenKind::RParen, "expected ')' after arguments")?
                                .span;
                            return Ok(Expression {
                                id: self.alloc_id(),
                                kind: ExprKind::Call {
                                    callee: name,
                                    type_args,
                                    args,
                                },
                                span: tok.span.merge(end),
                            });
                        }
                        GenericFollow::EnumInit => {
                            return self.parse_enum_init(name, type_args, tok.span);
                        }
                        GenericFollow::StructInit => {
                            return self.parse_struct_init(name, type_args, tok.span);
                        }
                    }
                }

                // Function call: `name(...)`
                if self.match_kind(&TokenKind::LParen) {
                    let args = self.parse_arg_list()?;
                    let end = self
                        .expect(&TokenKind::RParen, "expected ')' after arguments")?
                        .span;
                    return Ok(Expression {
                        id: self.alloc_id(),
                        kind: ExprKind::Call {
                            callee: name,
                            type_args: Vec::new(),
                            args,
                        },
                        span: tok.span.merge(end),
                    });
                }

                // Struct literal: `TypeName { field: expr, ... }`
                if self.allow_struct_literal && self.looks_like_struct_init() {
                    return self.parse_struct_init(name, Vec::new(), tok.span);
                }

                Ok(Expression {
                    id: self.alloc_id(),
                    kind: ExprKind::Ident(name),
                    span: tok.span,
                })
            }
            other => Err(Diagnostic::error(
                "E0107",
                format!("unexpected token in expression: {:?}", other),
                Some(tok.span),
            )),
        }
    }

    fn parse_format_string(&mut self, raw: &str, span: Span) -> Result<Expression, Diagnostic> {
        let mut parts = Vec::new();
        let mut lit = String::new();
        let mut chars = raw.chars().peekable();

        while let Some(ch) = chars.next() {
            match ch {
                '{' => {
                    if chars.peek() == Some(&'{') {
                        chars.next();
                        lit.push('{');
                    } else {
                        if !lit.is_empty() {
                            parts.push(FormatPart::Literal(std::mem::take(&mut lit)));
                        }
                        let mut inner = String::new();
                        let mut depth = 1usize;
                        let mut in_str = false;
                        let mut escaped = false;
                        while let Some(c) = chars.next() {
                            if in_str {
                                inner.push(c);
                                if escaped {
                                    escaped = false;
                                } else if c == '\\' {
                                    escaped = true;
                                } else if c == '"' {
                                    in_str = false;
                                }
                            } else {
                                match c {
                                    '"' => {
                                        in_str = true;
                                        inner.push(c);
                                    }
                                    '{' => {
                                        depth += 1;
                                        inner.push(c);
                                    }
                                    '}' => {
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                        inner.push(c);
                                    }
                                    other => inner.push(other),
                                }
                            }
                        }
                        if depth != 0 {
                            return Err(Diagnostic::error(
                                "E0109",
                                "unclosed '{' in format string",
                                Some(span),
                            ));
                        }
                        if inner.trim().is_empty() {
                            return Err(Diagnostic::error(
                                "E0109",
                                "empty interpolation '{}' in format string",
                                Some(span),
                            ));
                        }
                        let inner_tokens = crate::lexer::Lexer::new(&inner)
                            .tokenize()
                            .map_err(|e| {
                                Diagnostic::error(
                                    "E0109",
                                    format!("invalid expression in format string: {}", e.message),
                                    Some(span),
                                )
                            })?;
                        let mut sub = Parser::with_start_id(inner_tokens, self.next_id);
                        sub.enabled_features = self.enabled_features.clone();
                        sub.target_os = self.target_os.clone();
                        sub.target_arch = self.target_arch.clone();
                        sub.target_pointer_width = self.target_pointer_width.clone();
                        sub.target_env = self.target_env.clone();
                        let expr = sub.parse_expression().map_err(|e| {
                            Diagnostic::error(
                                "E0109",
                                format!("invalid expression in format string: {}", e.message),
                                Some(span),
                            )
                        })?;
                        if !sub.is_at_end() {
                            return Err(Diagnostic::error(
                                "E0109",
                                format!(
                                    "unexpected token {:?} in format string interpolation",
                                    sub.peek().kind
                                ),
                                Some(span),
                            ));
                        }
                        self.next_id = sub.next_node_id();
                        parts.push(FormatPart::Expr(expr));
                    }
                }
                '}' => {
                    if chars.peek() == Some(&'}') {
                        chars.next();
                        lit.push('}');
                    } else {
                        return Err(Diagnostic::error(
                            "E0109",
                            "unmatched '}' in format string",
                            Some(span),
                        ));
                    }
                }
                other => lit.push(other),
            }
        }

        if !lit.is_empty() {
            parts.push(FormatPart::Literal(lit));
        }

        Ok(Expression {
            id: self.alloc_id(),
            kind: ExprKind::FormatString { parts },
            span,
        })
    }

    fn parse_closure_after_params(
        &mut self,
        start: Span,
        params: Vec<Param>,
    ) -> Result<Expression, Diagnostic> {
        let return_type = if self.match_kind(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let (body, end) = if self.match_kind(&TokenKind::LBrace) {
            let open_span = self.previous().span;
            let prev = self.allow_struct_literal;
            self.allow_struct_literal = true;
            let res = self.parse_block_expr_inner(open_span);
            self.allow_struct_literal = prev;
            res?
        } else {
            let e = self.parse_expression()?;
            let sp = e.span;
            (e, sp)
        };
        Ok(Expression {
            id: self.alloc_id(),
            kind: ExprKind::Closure {
                params,
                return_type,
                body: Box::new(body),
            },
            span: start.merge(end),
        })
    }

    fn parse_if_expr(&mut self) -> Result<Expression, Diagnostic> {
        let start = self.expect(&TokenKind::If, "expected 'if'")?.span;
        let prev = self.allow_struct_literal;
        self.allow_struct_literal = false;
        let condition = self.parse_expression()?;
        self.allow_struct_literal = prev;

        let then_open = self
            .expect(&TokenKind::LBrace, "expected '{' after 'if' expression condition")?
            .span;
        let prev_inner = self.allow_struct_literal;
        self.allow_struct_literal = true;
        let (then_expr, _) = self.parse_block_expr_inner(then_open)?;

        self.expect(&TokenKind::Else, "expected 'else' in 'if' expression")?;
        let (else_expr, end) = if self.check(&TokenKind::If) {
            let nested = self.parse_if_expr()?;
            let sp = nested.span;
            (nested, sp)
        } else {
            let else_open = self
                .expect(&TokenKind::LBrace, "expected '{' after 'else' in 'if' expression")?
                .span;
            self.parse_block_expr_inner(else_open)?
        };
        self.allow_struct_literal = prev_inner;

        Ok(Expression {
            id: self.alloc_id(),
            kind: ExprKind::If {
                condition: Box::new(condition),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            },
            span: start.merge(end),
        })
    }

    /// Parses the inside of `{ stmt1; stmt2; tail_expr }` after `{` has been consumed,
    /// consuming the closing `}` and returning `(expr, rbrace_span)`.
    fn parse_block_expr_inner(
        &mut self,
        open_span: Span,
    ) -> Result<(Expression, Span), Diagnostic> {
        let mut stmts = Vec::new();
        loop {
            if self.check(&TokenKind::RBrace) || self.is_at_end() {
                return Err(Diagnostic::error(
                    "E0107",
                    "expected tail expression at end of block expression",
                    Some(self.peek().span),
                ));
            }
            match &self.peek().kind {
                TokenKind::Let
                | TokenKind::Var
                | TokenKind::While
                | TokenKind::Loop
                | TokenKind::For
                | TokenKind::Return
                | TokenKind::Break
                | TokenKind::Continue
                | TokenKind::Unsafe => {
                    stmts.push(self.parse_statement()?);
                }
                TokenKind::If | TokenKind::Match => {
                    let saved_pos = self.current;
                    let saved_pending_gt = self.pending_gt;
                    let saved_struct_lit = self.allow_struct_literal;
                    if let Ok(expr) = self.parse_expression() {
                        let had_semi = self.match_kind(&TokenKind::Semicolon);
                        if self.check(&TokenKind::RBrace) {
                            let rb = self.advance().span;
                            let result = if stmts.is_empty() {
                                expr
                            } else {
                                Expression {
                                    id: self.alloc_id(),
                                    kind: ExprKind::Block {
                                        stmts,
                                        tail: Box::new(expr),
                                    },
                                    span: open_span.merge(rb),
                                }
                            };
                            return Ok((result, rb));
                        }
                        if had_semi {
                            let end = self.previous().span;
                            let span = expr.span.merge(end);
                            stmts.push(Statement {
                                id: self.alloc_id(),
                                kind: StmtKind::Expr(expr),
                                span,
                            });
                            continue;
                        }
                    }
                    self.current = saved_pos;
                    self.pending_gt = saved_pending_gt;
                    self.allow_struct_literal = saved_struct_lit;
                    stmts.push(self.parse_statement()?);
                }
                _ => {
                    let expr = self.parse_expression()?;
                    if self.match_kind(&TokenKind::Eq) {
                        let value = self.parse_expression()?;
                        let end = self
                            .expect(&TokenKind::Semicolon, "expected ';' after assignment")?
                            .span;
                        let span = expr.span.merge(end);
                        stmts.push(Statement {
                            id: self.alloc_id(),
                            kind: StmtKind::Assign {
                                target: expr,
                                value,
                            },
                            span,
                        });
                    } else if let Some(bin_op) = self.match_compound_assign_op() {
                        let rhs = self.parse_expression()?;
                        let end = self
                            .expect(
                                &TokenKind::Semicolon,
                                "expected ';' after compound assignment",
                            )?
                            .span;
                        let span = expr.span.merge(end);
                        let lhs_copy = self.clone_expr_fresh_ids(&expr);
                        let value = Expression {
                            id: self.alloc_id(),
                            kind: ExprKind::Binary {
                                left: Box::new(lhs_copy),
                                op: bin_op,
                                right: Box::new(rhs),
                            },
                            span,
                        };
                        stmts.push(Statement {
                            id: self.alloc_id(),
                            kind: StmtKind::Assign {
                                target: expr,
                                value,
                            },
                            span,
                        });
                    } else if self.match_kind(&TokenKind::Semicolon) {
                        let semi_span = self.previous().span;
                        if self.check(&TokenKind::RBrace) {
                            let rb = self.advance().span;
                            let result = if stmts.is_empty() {
                                expr
                            } else {
                                Expression {
                                    id: self.alloc_id(),
                                    kind: ExprKind::Block {
                                        stmts,
                                        tail: Box::new(expr),
                                    },
                                    span: open_span.merge(rb),
                                }
                            };
                            return Ok((result, rb));
                        } else {
                            let span = expr.span.merge(semi_span);
                            stmts.push(Statement {
                                id: self.alloc_id(),
                                kind: StmtKind::Expr(expr),
                                span,
                            });
                        }
                    } else {
                        let rb = self
                            .expect(&TokenKind::RBrace, "expected '}' or ';' in block expression")?
                            .span;
                        let result = if stmts.is_empty() {
                            expr
                        } else {
                            Expression {
                                id: self.alloc_id(),
                                kind: ExprKind::Block {
                                    stmts,
                                    tail: Box::new(expr),
                                },
                                span: open_span.merge(rb),
                            }
                        };
                        return Ok((result, rb));
                    }
                }
            }
        }
    }

    fn parse_enum_init(
        &mut self,
        enum_name: String,
        type_args: Vec<Type>,
        start: Span,
    ) -> Result<Expression, Diagnostic> {
        let (variant_name, v_span) = self.expect_ident("expected enum variant name after '::'")?;
        let (payload, end) = if self.match_kind(&TokenKind::LParen) {
            let prev = self.allow_struct_literal;
            self.allow_struct_literal = true;
            let val = self.parse_expression()?;
            self.allow_struct_literal = prev;
            let rp = self
                .expect(&TokenKind::RParen, "expected ')' after enum payload")?
                .span;
            (Some(Box::new(val)), rp)
        } else {
            (None, v_span)
        };
        Ok(Expression {
            id: self.alloc_id(),
            kind: ExprKind::EnumInit {
                enum_name,
                type_args,
                variant_name,
                payload,
            },
            span: start.merge(end),
        })
    }

    fn parse_struct_init(
        &mut self,
        name: String,
        type_args: Vec<Type>,
        start: Span,
    ) -> Result<Expression, Diagnostic> {
        self.expect(&TokenKind::LBrace, "expected '{'")?;
        let mut fields = Vec::new();
        while !self.check(&TokenKind::RBrace) && !self.is_at_end() {
            let (fname, _) = self.expect_ident("expected field name in struct literal")?;
            self.expect(&TokenKind::Colon, "expected ':' after field name")?;
            let fval = self.parse_expression()?;
            fields.push((fname, fval));
            if !self.match_kind(&TokenKind::Comma) {
                break;
            }
        }
        let end = self
            .expect(&TokenKind::RBrace, "expected '}' after struct literal")?
            .span;
        Ok(Expression {
            id: self.alloc_id(),
            kind: ExprKind::StructInit {
                name,
                type_args,
                fields,
            },
            span: start.merge(end),
        })
    }

    /// Speculatively parses `<Type, ...>` followed by `(`, `::`, or `{`,
    /// rolling back completely if it's actually a `<` comparison.
    fn try_parse_generic_suffix(&mut self) -> Option<(Vec<Type>, GenericFollow)> {
        if !self.check(&TokenKind::Lt) {
            return None;
        }
        let saved_pos = self.current;
        let saved_pending_gt = self.pending_gt;
        self.advance(); // consume `<`
        let mut type_args = Vec::new();
        loop {
            match self.parse_type() {
                Ok(ty) => type_args.push(ty),
                Err(_) => {
                    self.current = saved_pos;
                    self.pending_gt = saved_pending_gt;
                    return None;
                }
            }
            if self.match_kind(&TokenKind::Comma) {
                continue;
            }
            break;
        }
        if !self.match_generic_gt() {
            self.current = saved_pos;
            self.pending_gt = saved_pending_gt;
            return None;
        }
        if self.match_kind(&TokenKind::LParen) {
            Some((type_args, GenericFollow::Call))
        } else if self.match_kind(&TokenKind::ColonColon) {
            Some((type_args, GenericFollow::EnumInit))
        } else if self.allow_struct_literal && self.looks_like_struct_init() {
            Some((type_args, GenericFollow::StructInit))
        } else {
            self.current = saved_pos;
            self.pending_gt = saved_pending_gt;
            None
        }
    }

    fn looks_like_struct_init(&self) -> bool {
        if !self.check(&TokenKind::LBrace) {
            return false;
        }
        // Empty struct literal `{}` OR `{ ident : ... }`
        match self.peek_nth(1).map(|t| &t.kind) {
            Some(TokenKind::RBrace) => true,
            Some(TokenKind::Ident(_)) => {
                matches!(self.peek_nth(2).map(|t| &t.kind), Some(TokenKind::Colon))
            }
            _ => false,
        }
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expression>, Diagnostic> {
        let prev = self.allow_struct_literal;
        self.allow_struct_literal = true;
        let mut args = Vec::new();
        if !self.check(&TokenKind::RParen) {
            loop {
                args.push(self.parse_expression()?);
                if !self.match_kind(&TokenKind::Comma) {
                    break;
                }
                if self.check(&TokenKind::RParen) {
                    break;
                }
            }
        }
        self.allow_struct_literal = prev;
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse_ok(src: &str) -> Program {
        let tokens = Lexer::new(src).tokenize().expect("lex failed");
        Parser::new(tokens).parse().expect("parse failed")
    }

    #[test]
    fn test_parse_trait_struct_impl_and_struct_literal() {
        let src = r#"
            trait Drawable {
                fn draw(&self);
            }
            type Rect {
                x: i32,
                y: i32,
            }
            impl Drawable for Rect {
                fn draw(&self) {
                    print(self.x);
                }
            }
            fn main() {
                let r = Rect { x: 1, y: 2 };
                r.draw();
            }
        "#;
        let prog = parse_ok(src);
        assert_eq!(prog.declarations.len(), 4);
    }

    #[test]
    fn test_parse_borrows_deref_else_if_and_actor_self() {
        let src = r#"
            actor Counter {
                var count = 0;
                fn inc(self) {
                    self.count = self.count + 1;
                }
            }
            fn bump(p: &mut i32) {
                *p = *p + 1;
            }
            fn main() {
                var x: i32 = 1;
                let r = &mut x;
                bump(r);
                if x == 2 {
                    print(true);
                } else if x == 3 {
                    print(false);
                } else {
                    return;
                }
            }
        "#;
        let prog = parse_ok(src);
        assert_eq!(prog.declarations.len(), 3);
    }

    #[test]
    fn test_parse_cfg_attributes_and_inactive_syntax_check() {
        let src = r#"
            #[cfg(feature = "extra")]
            fn extra_fn() -> i32 { return 1; }

            #[cfg(not(feature = "extra"))]
            fn fallback_fn() -> i32 { return 2; }

            #[cfg(all(feature = "a", any(feature = "b", target_os = "linux")))]
            fn combo_fn() -> i32 { return 3; }
        "#;

        let tokens = Lexer::new(src).tokenize().unwrap();
        let mut feats = HashSet::new();
        feats.insert("a".to_string());
        let prog = Parser::new(tokens)
            .with_cfg(feats, "linux")
            .parse()
            .unwrap();
        let names: Vec<String> = prog
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["fallback_fn", "combo_fn"]);

        // Syntax errors inside inactive #[cfg] declarations must still be caught!
        let bad_inactive = r#"
            #[cfg(feature = "never_enabled")]
            fn broken( -> i32 { return 0; }
        "#;
        let bad_tokens = Lexer::new(bad_inactive).tokenize().unwrap();
        assert!(Parser::new(bad_tokens).parse().is_err());
    }

    #[test]
    fn test_parse_cfg_target_meta() {
        let src = r#"
            #[cfg(all(target_arch = "riscv32", target_pointer_width = "32", target_env = "freestanding"))]
            fn rv32_bare() -> i32 { return 32; }

            #[cfg(all(target_arch = "riscv64", target_pointer_width = "64"))]
            fn rv64_only() -> i32 { return 64; }

            #[cfg(not(target_env = "linux"))]
            fn non_linux() -> i32 { return 1; }
        "#;

        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens)
            .with_cfg(HashSet::new(), "none")
            .with_target_meta("riscv32", "32", "freestanding")
            .parse()
            .unwrap();
        let names: Vec<String> = prog
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["rv32_bare", "non_linux"]);

        let tokens2 = Lexer::new(src).tokenize().unwrap();
        let prog2 = Parser::new(tokens2)
            .with_cfg(HashSet::new(), "linux")
            .with_target_meta("riscv64", "64", "linux")
            .parse()
            .unwrap();
        let names2: Vec<String> = prog2
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names2, vec!["rv64_only"]);
    }

    #[test]
    fn test_parse_abi_test_and_allow_attributes() {
        let src = r#"
            #[export]
            pub fn exported_plain() -> i32 { return 1; }

            #[export("c_add")]
            pub fn add(a: i32, b: i32) -> i32 { return a + b; }

            #[no_mangle]
            fn raw_sym() {}

            #[repr(C)]
            struct CPoint { x: i32, y: i32 }

            #[repr(C)]
            enum CState { Idle, Busy }

            #[test]
            #[allow(W0101)]
            fn checks_math() {}

            #[test]
            #[ignore]
            fn slow_case() {}

            #[allow(dead_code, W0102)]
            #[cfg(target_os = "linux")]
            #[export]
            fn linux_export() {}
        "#;

        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens)
            .with_cfg(HashSet::new(), "linux")
            .parse()
            .unwrap();

        let mut found_exported_plain = false;
        let mut found_c_add = false;
        let mut found_raw_sym = false;
        let mut found_cpoint = false;
        let mut found_cstate = false;
        let mut found_checks_math = false;
        let mut found_slow_case = false;
        let mut found_linux_export = false;

        for decl in &prog.declarations {
            match decl {
                Declaration::Function(f) => match f.name.as_str() {
                    "exported_plain" => {
                        assert!(f.is_export && f.export_name.is_none() && !f.is_no_mangle);
                        found_exported_plain = true;
                    }
                    "add" => {
                        assert!(f.is_export && f.export_name.as_deref() == Some("c_add"));
                        found_c_add = true;
                    }
                    "raw_sym" => {
                        assert!(f.is_no_mangle && !f.is_export);
                        found_raw_sym = true;
                    }
                    "checks_math" => {
                        assert!(f.is_test && !f.is_ignore);
                        found_checks_math = true;
                    }
                    "slow_case" => {
                        assert!(f.is_test && f.is_ignore);
                        found_slow_case = true;
                    }
                    "linux_export" => {
                        assert!(f.is_export);
                        found_linux_export = true;
                    }
                    _ => {}
                },
                Declaration::Struct(s) if s.name == "CPoint" => {
                    assert!(s.is_repr_c);
                    found_cpoint = true;
                }
                Declaration::Enum(e) if e.name == "CState" => {
                    assert!(e.is_repr_c);
                    found_cstate = true;
                }
                _ => {}
            }
        }

        assert!(found_exported_plain);
        assert!(found_c_add);
        assert!(found_raw_sym);
        assert!(found_cpoint);
        assert!(found_cstate);
        assert!(found_checks_math);
        assert!(found_slow_case);
        assert!(found_linux_export);

        // Inactive #[cfg] + #[export] must be filtered out.
        let tokens_win = Lexer::new(src).tokenize().unwrap();
        let prog_win = Parser::new(tokens_win)
            .with_cfg(HashSet::new(), "windows")
            .parse()
            .unwrap();
        assert!(!prog_win
            .declarations
            .iter()
            .any(|d| matches!(d, Declaration::Function(f) if f.name == "linux_export")));
    }

    #[test]
    fn test_parse_attribute_validation_errors() {
        let cases = [
            "#[export] struct Bad { x: i32 }",
            "#[no_mangle] enum Bad { A }",
            "#[test] struct Bad { x: i32 }",
            "#[ignore] const X: i32 = 1;",
            "#[repr(C)] fn bad() {}",
            "#[repr(packed)] struct Bad { x: i32 }",
            "#[export] #[export(\"dup\")] fn bad() {}",
            "#[allow()] fn bad() {}",
            "#[no_mangle(foo)] fn bad() {}",
            "#[unknown_attr] fn bad() {}",
        ];
        for src in cases {
            let tokens = Lexer::new(src).tokenize().unwrap();
            let err = Parser::new(tokens).parse().unwrap_err();
            assert_eq!(err.code, "E0101", "expected E0101 for `{src}`, got {err:?}");
        }
    }

    #[test]
    fn test_parse_loop_while_let_guards_u64_char() {
        let src = r#"
            enum Opt { Some(i32), None }
            fn demo(o: Opt, c: char, n: u64, flag: bool) -> i32 {
                loop {
                    break;
                }
                while let Opt::Some(v) = o {
                    break;
                }
                match o {
                    Opt::Some(v) if v > 0 => { return v; },
                    _ if flag => { return 1; },
                    _ => { return 0; },
                }
                let x = match c {
                    'a' if flag => 1,
                    'b' => 2,
                    _ => 0,
                };
                return x + (n as i32);
            }
        "#;
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let func = match &prog.declarations[1] {
            Declaration::Function(f) => f,
            _ => panic!("expected function"),
        };
        assert!(matches!(func.body[0].kind, StmtKind::While { .. }));
        assert!(matches!(func.body[1].kind, StmtKind::While { .. }));
        if let StmtKind::Match { arms, .. } = &func.body[2].kind {
            assert!(arms[0].guard.is_some());
            assert!(arms[1].guard.is_some());
            assert!(arms[2].guard.is_none());
        } else {
            panic!("expected match stmt");
        }
        if let StmtKind::Let { value, .. } = &func.body[3].kind {
            if let ExprKind::Match { arms, .. } = &value.kind {
                assert!(arms[0].guard.is_some());
                assert!(arms[1].guard.is_none());
                assert_eq!(arms[1].pattern, MatchPattern::Literal(Literal::Char('b')));
            } else {
                panic!("expected match expr");
            }
        } else {
            panic!("expected let stmt");
        }
    }
}
