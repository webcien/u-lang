//! Zero-dependency token-based declarative macro expander (`macro_rules!`) for U-Lang.
//!
//! Syntax:
//! ```ul
//! macro_rules! double {
//!     ($x:expr) => { ($x) * 2 };
//! }
//! ```
//!
//! Multiple arms are separated by `;` (with an optional trailing `;`).
//! Pattern, template, and invocation delimiters may be `(...)`, `[...]`, or `{...}`.
//!
//! Supported fragment specifiers:
//! - `$name:expr`  — balanced tokens up to the next separator (`,`, `;`, or closing delimiter)
//! - `$name:ident` — single `TokenKind::Ident`
//! - `$name:lit`   — single literal (`Int`, `Float`, `Str`, `FStr`, `True`, `False`)
//! - `$name:ty`    — type tokens up to `,`, `;`, `)`, `=`, or top-level `>`
//! - `$name:tt`    — single token or balanced `(...)` / `[...]` / `{...}` token tree
//!
//! Note on `$`: `compiler/src/lexer.rs` does not yet emit a `TokenKind::Dollar` variant.
//! Until it does, this expander recognizes a metavariable prefix as `TokenKind::Ident("$")`
//! (so unit tests can exercise the full expander directly without modifying `lexer.rs`).

use crate::diagnostics::{Diagnostic, Span};
use crate::lexer::{Token, TokenKind};
use std::collections::HashMap;

/// Maximum recursive macro expansion depth before emitting `E0150`.
pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentSpec {
    Expr,
    Ident,
    Lit,
    Ty,
    Tt,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternItem {
    Literal(TokenKind),
    MetaVar {
        name: String,
        spec: FragmentSpec,
    },
    Group {
        open: TokenKind,
        close: TokenKind,
        items: Vec<PatternItem>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MacroArm {
    pub pattern: Vec<PatternItem>,
    pub template: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MacroDef {
    pub name: String,
    pub arms: Vec<MacroArm>,
    pub span: Span,
}

/// Expand all `macro_rules!` definitions and known `name!(...)` invocations in `tokens`.
///
/// - `macro_rules! ... { ... }` definitions are registered in `macros` and stripped from the output.
/// - Invocations of macros present in `macros` are expanded recursively up to `MAX_DEPTH`.
/// - Unknown `ident!(...)` invocations are left completely untouched.
pub fn expand_tokens(
    tokens: Vec<Token>,
    macros: &mut HashMap<String, MacroDef>,
) -> Result<Vec<Token>, Vec<Diagnostic>> {
    expand_slice(&tokens, macros, 0)
}

fn expand_slice(
    tokens: &[Token],
    macros: &mut HashMap<String, MacroDef>,
    depth: usize,
) -> Result<Vec<Token>, Vec<Diagnostic>> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;

    while i < tokens.len() {
        // Check for `macro_rules! <name> { ... }`
        if matches!(&tokens[i].kind, TokenKind::Ident(s) if s == "macro_rules")
            && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::Bang))
        {
            let (def, next_idx) = parse_macro_def(tokens, i)?;
            macros.insert(def.name.clone(), def);
            i = next_idx;
            continue;
        }

        // Check for `<name> ! <delim> ... <matching_delim>`
        if let TokenKind::Ident(name) = &tokens[i].kind {
            if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::Bang)) {
                if let Some(open_tok) = tokens.get(i + 2) {
                    if let Some(close_kind) = matching_close(&open_tok.kind) {
                        if let Some(mac) = macros.get(name).cloned() {
                            if depth >= MAX_DEPTH {
                                return Err(vec![Diagnostic::error(
                                    "E0150",
                                    format!(
                                        "macro recursion limit ({}) exceeded while expanding '{}!'",
                                        MAX_DEPTH, name
                                    ),
                                    Some(tokens[i].span),
                                )]);
                            }

                            let close_idx = find_matching_delim(tokens, i + 2, &open_tok.kind, &close_kind)
                                .ok_or_else(|| {
                                    vec![Diagnostic::error(
                                        "E0152",
                                        format!("unclosed delimiter in invocation of macro '{}!'", name),
                                        Some(open_tok.span),
                                    )]
                                })?;

                            let arg_slice = &tokens[i + 3..close_idx];
                            let call_span = tokens[i].span;

                            let mut expanded_arm: Option<Vec<Token>> = None;
                            for arm in &mac.arms {
                                let mut bindings = HashMap::new();
                                if match_items(&arm.pattern, arg_slice, &mut bindings) {
                                    let substituted = substitute(&arm.template, &bindings, call_span);
                                    let recursively_expanded =
                                        expand_slice(&substituted, macros, depth + 1)?;
                                    expanded_arm = Some(recursively_expanded);
                                    break;
                                }
                            }

                            match expanded_arm {
                                Some(mut expanded) => {
                                    out.append(&mut expanded);
                                    i = close_idx + 1;
                                    continue;
                                }
                                None => {
                                    return Err(vec![Diagnostic::error(
                                        "E0151",
                                        format!("no matching arm in macro '{}!'", name),
                                        Some(call_span),
                                    )]);
                                }
                            }
                        }
                    }
                }
            }
        }

        out.push(tokens[i].clone());
        i += 1;
    }

    Ok(out)
}

fn parse_macro_def(tokens: &[Token], start: usize) -> Result<(MacroDef, usize), Vec<Diagnostic>> {
    let def_span = tokens[start].span;
    let name_tok = tokens.get(start + 2).ok_or_else(|| {
        vec![Diagnostic::error(
            "E0152",
            "expected macro name after 'macro_rules!'",
            Some(def_span),
        )]
    })?;

    let name = match &name_tok.kind {
        TokenKind::Ident(n) => n.clone(),
        _ => {
            return Err(vec![Diagnostic::error(
                "E0152",
                "expected identifier as macro name after 'macro_rules!'",
                Some(name_tok.span),
            )]);
        }
    };

    let body_open = tokens.get(start + 3).ok_or_else(|| {
        vec![Diagnostic::error(
            "E0152",
            format!("expected delimiter opening body of macro '{}'", name),
            Some(name_tok.span),
        )]
    })?;

    let body_close_kind = matching_close(&body_open.kind).ok_or_else(|| {
        vec![Diagnostic::error(
            "E0152",
            format!(
                "expected '(', '[', or '{{' opening body of macro '{}'",
                name
            ),
            Some(body_open.span),
        )]
    })?;

    let body_close_idx =
        find_matching_delim(tokens, start + 3, &body_open.kind, &body_close_kind).ok_or_else(
            || {
                vec![Diagnostic::error(
                    "E0152",
                    format!("unclosed body delimiter in macro '{}'", name),
                    Some(body_open.span),
                )]
            },
        )?;

    let body = &tokens[start + 4..body_close_idx];
    let arms = parse_arms(body, &name, def_span)?;

    Ok((
        MacroDef {
            name,
            arms,
            span: def_span,
        },
        body_close_idx + 1,
    ))
}

fn parse_arms(
    body: &[Token],
    macro_name: &str,
    def_span: Span,
) -> Result<Vec<MacroArm>, Vec<Diagnostic>> {
    let mut arms = Vec::new();
    let mut i = 0;

    while i < body.len() {
        let pat_open = &body[i];
        let pat_close_kind = matching_close(&pat_open.kind).ok_or_else(|| {
            vec![Diagnostic::error(
                "E0152",
                format!(
                    "expected pattern delimiter ('(', '[', or '{{') in macro '{}'",
                    macro_name
                ),
                Some(pat_open.span),
            )]
        })?;

        let pat_close_idx =
            find_matching_delim(body, i, &pat_open.kind, &pat_close_kind).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!("unclosed pattern delimiter in macro '{}'", macro_name),
                    Some(pat_open.span),
                )]
            })?;

        let pattern = parse_pattern(&body[i + 1..pat_close_idx], macro_name)?;
        i = pat_close_idx + 1;

        match body.get(i) {
            Some(Token {
                kind: TokenKind::FatArrow,
                ..
            }) => {
                i += 1;
            }
            Some(tok) => {
                return Err(vec![Diagnostic::error(
                    "E0152",
                    format!("expected '=>' after pattern in macro '{}'", macro_name),
                    Some(tok.span),
                )]);
            }
            None => {
                return Err(vec![Diagnostic::error(
                    "E0152",
                    format!("expected '=>' after pattern in macro '{}'", macro_name),
                    Some(def_span),
                )]);
            }
        }

        let tpl_open = body.get(i).ok_or_else(|| {
            vec![Diagnostic::error(
                "E0152",
                format!(
                    "expected template delimiter after '=>' in macro '{}'",
                    macro_name
                ),
                Some(def_span),
            )]
        })?;

        let tpl_close_kind = matching_close(&tpl_open.kind).ok_or_else(|| {
            vec![Diagnostic::error(
                "E0152",
                format!(
                    "expected template delimiter ('(', '[', or '{{') in macro '{}'",
                    macro_name
                ),
                Some(tpl_open.span),
            )]
        })?;

        let tpl_close_idx =
            find_matching_delim(body, i, &tpl_open.kind, &tpl_close_kind).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!("unclosed template delimiter in macro '{}'", macro_name),
                    Some(tpl_open.span),
                )]
            })?;

        let template = body[i + 1..tpl_close_idx].to_vec();
        i = tpl_close_idx + 1;

        arms.push(MacroArm { pattern, template });

        if i < body.len() {
            if matches!(body[i].kind, TokenKind::Semicolon) {
                i += 1;
            } else {
                return Err(vec![Diagnostic::error(
                    "E0152",
                    format!("expected ';' between arms in macro '{}'", macro_name),
                    Some(body[i].span),
                )]);
            }
        }
    }

    Ok(arms)
}

fn parse_pattern(tokens: &[Token], macro_name: &str) -> Result<Vec<PatternItem>, Vec<Diagnostic>> {
    let mut items = Vec::new();
    let mut i = 0;

    while i < tokens.len() {
        if is_dollar(&tokens[i]) {
            let name_tok = tokens.get(i + 1).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected metavariable name after '$' in macro '{}'",
                        macro_name
                    ),
                    Some(tokens[i].span),
                )]
            })?;
            let var_name = match &name_tok.kind {
                TokenKind::Ident(n) => n.clone(),
                _ => {
                    return Err(vec![Diagnostic::error(
                        "E0152",
                        format!(
                            "expected identifier after '$' in macro '{}'",
                            macro_name
                        ),
                        Some(name_tok.span),
                    )]);
                }
            };

            let colon_tok = tokens.get(i + 2).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected ':' after '${}' in macro '{}'",
                        var_name, macro_name
                    ),
                    Some(name_tok.span),
                )]
            })?;
            if !matches!(colon_tok.kind, TokenKind::Colon) {
                return Err(vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected ':' after '${}' in macro '{}'",
                        var_name, macro_name
                    ),
                    Some(colon_tok.span),
                )]);
            }

            let spec_tok = tokens.get(i + 3).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected fragment specifier after '${}:' in macro '{}'",
                        var_name, macro_name
                    ),
                    Some(colon_tok.span),
                )]
            })?;
            let spec = match &spec_tok.kind {
                TokenKind::Ident(s) => match s.as_str() {
                    "expr" => FragmentSpec::Expr,
                    "ident" => FragmentSpec::Ident,
                    "lit" => FragmentSpec::Lit,
                    "ty" => FragmentSpec::Ty,
                    "tt" => FragmentSpec::Tt,
                    other => {
                        return Err(vec![Diagnostic::error(
                            "E0152",
                            format!(
                                "unknown fragment specifier '{}' in macro '{}' (expected expr, ident, lit, ty, or tt)",
                                other, macro_name
                            ),
                            Some(spec_tok.span),
                        )]);
                    }
                },
                _ => {
                    return Err(vec![Diagnostic::error(
                        "E0152",
                        format!(
                            "expected fragment specifier identifier after '${}:' in macro '{}'",
                            var_name, macro_name
                        ),
                        Some(spec_tok.span),
                    )]);
                }
            };

            items.push(PatternItem::MetaVar {
                name: var_name,
                spec,
            });
            i += 4;
            continue;
        }

        if let Some(close_kind) = matching_close(&tokens[i].kind) {
            let close_idx =
                find_matching_delim(tokens, i, &tokens[i].kind, &close_kind).ok_or_else(|| {
                    vec![Diagnostic::error(
                        "E0152",
                        format!("unclosed delimiter in pattern of macro '{}'", macro_name),
                        Some(tokens[i].span),
                    )]
                })?;
            let inner = parse_pattern(&tokens[i + 1..close_idx], macro_name)?;
            items.push(PatternItem::Group {
                open: tokens[i].kind.clone(),
                close: close_kind,
                items: inner,
            });
            i = close_idx + 1;
            continue;
        }

        items.push(PatternItem::Literal(tokens[i].kind.clone()));
        i += 1;
    }

    Ok(items)
}

fn match_items(
    pattern: &[PatternItem],
    input: &[Token],
    bindings: &mut HashMap<String, Vec<Token>>,
) -> bool {
    if pattern.is_empty() {
        return input.is_empty();
    }

    match &pattern[0] {
        PatternItem::Literal(expected) => {
            if let Some(tok) = input.first() {
                if &tok.kind == expected {
                    return match_items(&pattern[1..], &input[1..], bindings);
                }
            }
            false
        }
        PatternItem::Group { open, close, items } => {
            if let Some(tok) = input.first() {
                if &tok.kind == open {
                    if let Some(close_idx) = find_matching_delim(input, 0, open, close) {
                        let mut saved = bindings.clone();
                        if match_items(items, &input[1..close_idx], &mut saved)
                            && match_items(&pattern[1..], &input[close_idx + 1..], &mut saved)
                        {
                            *bindings = saved;
                            return true;
                        }
                    }
                }
            }
            false
        }
        PatternItem::MetaVar { name, spec } => {
            if input.is_empty() {
                return false;
            }
            match spec {
                FragmentSpec::Ident => {
                    if matches!(input[0].kind, TokenKind::Ident(_)) {
                        let mut saved = bindings.clone();
                        saved.insert(name.clone(), vec![input[0].clone()]);
                        if match_items(&pattern[1..], &input[1..], &mut saved) {
                            *bindings = saved;
                            return true;
                        }
                    }
                    false
                }
                FragmentSpec::Lit => {
                    if is_literal(&input[0].kind) {
                        let mut saved = bindings.clone();
                        saved.insert(name.clone(), vec![input[0].clone()]);
                        if match_items(&pattern[1..], &input[1..], &mut saved) {
                            *bindings = saved;
                            return true;
                        }
                    }
                    false
                }
                FragmentSpec::Tt => {
                    let end = if let Some(close_kind) = matching_close(&input[0].kind) {
                        match find_matching_delim(input, 0, &input[0].kind, &close_kind) {
                            Some(close_idx) => close_idx + 1,
                            None => return false,
                        }
                    } else {
                        1
                    };
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), input[..end].to_vec());
                    if match_items(&pattern[1..], &input[end..], &mut saved) {
                        *bindings = saved;
                        return true;
                    }
                    false
                }
                FragmentSpec::Expr => {
                    let next_lit = match pattern.get(1) {
                        Some(PatternItem::Literal(k)) => Some(k),
                        _ => None,
                    };
                    let end = scan_expr_end(input, next_lit);
                    if end == 0 {
                        return false;
                    }
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), input[..end].to_vec());
                    if match_items(&pattern[1..], &input[end..], &mut saved) {
                        *bindings = saved;
                        return true;
                    }
                    false
                }
                FragmentSpec::Ty => {
                    let end = scan_ty_end(input);
                    if end == 0 {
                        return false;
                    }
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), input[..end].to_vec());
                    if match_items(&pattern[1..], &input[end..], &mut saved) {
                        *bindings = saved;
                        return true;
                    }
                    false
                }
            }
        }
    }
}

/// Scan balanced tokens for `$x:expr`, stopping before top-level `,`, `;`, closing delimiters,
/// or the explicit next literal token in the pattern if present.
fn scan_expr_end(input: &[Token], stop_lit: Option<&TokenKind>) -> usize {
    let mut i = 0;
    while i < input.len() {
        let kind = &input[i].kind;
        if let Some(sep) = stop_lit {
            if kind == sep {
                break;
            }
        }
        if matches!(
            kind,
            TokenKind::Comma
                | TokenKind::Semicolon
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace
        ) {
            break;
        }
        if let Some(close_kind) = matching_close(kind) {
            if let Some(close_idx) = find_matching_delim(input, i, kind, &close_kind) {
                i = close_idx + 1;
                continue;
            } else {
                return 0;
            }
        }
        i += 1;
    }
    i
}

/// Scan tokens for `$t:ty`, stopping before top-level `,`, `;`, `)`, `=`, or `>`.
fn scan_ty_end(input: &[Token]) -> usize {
    let mut i = 0;
    let mut angle_depth = 0usize;
    while i < input.len() {
        let kind = &input[i].kind;
        if angle_depth == 0
            && matches!(
                kind,
                TokenKind::Comma
                    | TokenKind::Semicolon
                    | TokenKind::RParen
                    | TokenKind::Eq
                    | TokenKind::Gt
            )
        {
            break;
        }
        match kind {
            TokenKind::Lt => angle_depth += 1,
            TokenKind::Gt if angle_depth > 0 => angle_depth -= 1,
            _ => {
                if let Some(close_kind) = matching_close(kind) {
                    if let Some(close_idx) = find_matching_delim(input, i, kind, &close_kind) {
                        i = close_idx + 1;
                        continue;
                    } else {
                        return 0;
                    }
                }
            }
        }
        i += 1;
    }
    i
}

fn substitute(
    template: &[Token],
    bindings: &HashMap<String, Vec<Token>>,
    call_span: Span,
) -> Vec<Token> {
    let mut out = Vec::with_capacity(template.len());
    let mut i = 0;

    while i < template.len() {
        if is_dollar(&template[i]) {
            if let Some(Token {
                kind: TokenKind::Ident(var_name),
                ..
            }) = template.get(i + 1)
            {
                if let Some(captured) = bindings.get(var_name) {
                    for tok in captured {
                        out.push(tok.clone());
                    }
                    i += 2;
                    continue;
                }
            }
        }
        out.push(Token {
            kind: template[i].kind.clone(),
            span: call_span,
        });
        i += 1;
    }

    out
}

fn is_dollar(tok: &Token) -> bool {
    matches!(tok.kind, TokenKind::Dollar)
}

fn is_literal(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Int(_)
            | TokenKind::Float(_)
            | TokenKind::Str(_)
            | TokenKind::FStr(_)
            | TokenKind::True
            | TokenKind::False
    )
}

fn matching_close(open: &TokenKind) -> Option<TokenKind> {
    match open {
        TokenKind::LParen => Some(TokenKind::RParen),
        TokenKind::LBracket => Some(TokenKind::RBracket),
        TokenKind::LBrace => Some(TokenKind::RBrace),
        _ => None,
    }
}

fn find_matching_delim(
    tokens: &[Token],
    open_idx: usize,
    open: &TokenKind,
    close: &TokenKind,
) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        if &tok.kind == open {
            depth += 1;
        } else if &tok.kind == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn lex_with_dollar(src: &str) -> Vec<Token> {
        Lexer::new(src).tokenize().expect("lex should succeed")
    }

    fn kinds(tokens: &[Token]) -> Vec<TokenKind> {
        tokens
            .iter()
            .filter(|t| t.kind != TokenKind::Eof)
            .map(|t| t.kind.clone())
            .collect()
    }

    #[test]
    fn test_single_arm_double() {
        let src = r#"
            macro_rules! double {
                ($x:expr) => { ($x) * 2 };
            }
            let v = double!(5);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::Let,
                TokenKind::Ident("v".into()),
                TokenKind::Eq,
                TokenKind::LParen,
                TokenKind::Int(5),
                TokenKind::RParen,
                TokenKind::Star,
                TokenKind::Int(2),
                TokenKind::Semicolon,
            ]
        );
    }

    #[test]
    fn test_multi_arm_arity_dispatch() {
        let src = r#"
            macro_rules! add {
                ($a:expr) => { $a };
                ($a:expr, $b:expr) => { ($a) + ($b) };
            }
            let x = add!(1);
            let y = add!(2, 3);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::Let,
                TokenKind::Ident("x".into()),
                TokenKind::Eq,
                TokenKind::Int(1),
                TokenKind::Semicolon,
                TokenKind::Let,
                TokenKind::Ident("y".into()),
                TokenKind::Eq,
                TokenKind::LParen,
                TokenKind::Int(2),
                TokenKind::RParen,
                TokenKind::Plus,
                TokenKind::LParen,
                TokenKind::Int(3),
                TokenKind::RParen,
                TokenKind::Semicolon,
            ]
        );
    }

    #[test]
    fn test_nested_macro_invocation() {
        let src = r#"
            macro_rules! a {
                ($x:expr) => { ($x) + 1 };
            }
            macro_rules! b {
                ($y:expr) => { ($y) * 2 };
            }
            a!(b!(3))
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::LParen,
                TokenKind::LParen,
                TokenKind::Int(3),
                TokenKind::RParen,
                TokenKind::Star,
                TokenKind::Int(2),
                TokenKind::RParen,
                TokenKind::Plus,
                TokenKind::Int(1),
            ]
        );
    }

    #[test]
    fn test_ident_and_lit_fragments() {
        let src = r#"
            macro_rules! def_const {
                ($name:ident, $val:lit) => { const $name = $val; };
            }
            def_const!(ANSWER, 42);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::Const,
                TokenKind::Ident("ANSWER".into()),
                TokenKind::Eq,
                TokenKind::Int(42),
                TokenKind::Semicolon,
                TokenKind::Semicolon,
            ]
        );
    }

    #[test]
    fn test_recursion_depth_guard_e0150() {
        let src = r#"
            macro_rules! loop_mac {
                ($x:expr) => { loop_mac!($x) };
            }
            loop_mac!(1);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let errs = expand_tokens(tokens, &mut macros).expect_err("should hit recursion limit");
        assert_eq!(errs[0].code, "E0150");
    }

    #[test]
    fn test_no_matching_arm_e0151() {
        let src = r#"
            macro_rules! only_ident {
                ($id:ident) => { $id };
            }
            only_ident!(123);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let errs = expand_tokens(tokens, &mut macros).expect_err("should fail with E0151");
        assert_eq!(errs[0].code, "E0151");
    }

    #[test]
    fn test_unknown_macro_left_untouched() {
        let src = "let z = unknown_mac!(1, 2);";
        let tokens = lex_with_dollar(src);
        let expected = kinds(&tokens);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("should leave unknown intact");
        assert_eq!(kinds(&expanded), expected);
    }
}
