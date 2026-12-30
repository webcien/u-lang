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
use std::collections::{HashMap, HashSet};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepetitionKind {
    /// `$(...)*` — zero or more repetitions.
    ZeroOrMore,
    /// `$(...)+` — one or more repetitions.
    OneOrMore,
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
    Repeat {
        items: Vec<PatternItem>,
        sep: Option<TokenKind>,
        kind: RepetitionKind,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum BindingValue {
    Single(Vec<Token>),
    Repeated(Vec<Vec<Token>>),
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
    let mut hygiene_id = 0u64;
    expand_slice(&tokens, macros, 0, &mut hygiene_id)
}

fn expand_slice(
    tokens: &[Token],
    macros: &mut HashMap<String, MacroDef>,
    depth: usize,
    hygiene_id: &mut u64,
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
                                    *hygiene_id += 1;
                                    let id = *hygiene_id;
                                    let substituted =
                                        substitute(&arm.template, &bindings, call_span, name, None)?;
                                    let hygienic = apply_hygiene(substituted, id);
                                    let recursively_expanded =
                                        expand_slice(&hygienic, macros, depth + 1, hygiene_id)?;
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
            // Repetition pattern: `$( <inner> ) <optional sep> <* or +>`
            if matches!(tokens.get(i + 1).map(|t| &t.kind), Some(TokenKind::LParen)) {
                let close_idx = find_matching_delim(
                    tokens,
                    i + 1,
                    &TokenKind::LParen,
                    &TokenKind::RParen,
                )
                .ok_or_else(|| {
                    vec![Diagnostic::error(
                        "E0152",
                        format!(
                            "unclosed repetition delimiter '(' in pattern of macro '{}'",
                            macro_name
                        ),
                        Some(tokens[i + 1].span),
                    )]
                })?;

                let inner = parse_pattern(&tokens[i + 2..close_idx], macro_name)?;
                let (sep, kind, next_i) =
                    parse_repetition_suffix(tokens, close_idx, macro_name, "pattern")?;
                items.push(PatternItem::Repeat {
                    items: inner,
                    sep,
                    kind,
                });
                i = next_i;
                continue;
            }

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

fn parse_repetition_suffix(
    tokens: &[Token],
    close_idx: usize,
    macro_name: &str,
    context: &str,
) -> Result<(Option<TokenKind>, RepetitionKind, usize), Vec<Diagnostic>> {
    let tok1 = tokens.get(close_idx + 1).ok_or_else(|| {
        vec![Diagnostic::error(
            "E0152",
            format!(
                "expected '*' or '+' after repetition in {} of macro '{}'",
                context, macro_name
            ),
            Some(tokens[close_idx].span),
        )]
    })?;

    match &tok1.kind {
        TokenKind::Star => Ok((None, RepetitionKind::ZeroOrMore, close_idx + 2)),
        TokenKind::Plus => Ok((None, RepetitionKind::OneOrMore, close_idx + 2)),
        sep_kind => {
            let tok2 = tokens.get(close_idx + 2).ok_or_else(|| {
                vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected '*' or '+' after repetition separator in {} of macro '{}'",
                        context, macro_name
                    ),
                    Some(tok1.span),
                )]
            })?;
            match &tok2.kind {
                TokenKind::Star => {
                    Ok((Some(sep_kind.clone()), RepetitionKind::ZeroOrMore, close_idx + 3))
                }
                TokenKind::Plus => {
                    Ok((Some(sep_kind.clone()), RepetitionKind::OneOrMore, close_idx + 3))
                }
                _ => Err(vec![Diagnostic::error(
                    "E0152",
                    format!(
                        "expected '*' or '+' after repetition separator in {} of macro '{}'",
                        context, macro_name
                    ),
                    Some(tok2.span),
                )]),
            }
        }
    }
}

fn collect_pattern_vars(items: &[PatternItem], out: &mut Vec<String>) {
    for item in items {
        match item {
            PatternItem::MetaVar { name, .. } => out.push(name.clone()),
            PatternItem::Group { items, .. } | PatternItem::Repeat { items, .. } => {
                collect_pattern_vars(items, out);
            }
            PatternItem::Literal(_) => {}
        }
    }
}

fn match_items(
    pattern: &[PatternItem],
    input: &[Token],
    bindings: &mut HashMap<String, BindingValue>,
) -> bool {
    match match_items_prefix(pattern, input, bindings, None) {
        Some(consumed) => consumed == input.len(),
        None => false,
    }
}

fn match_items_prefix(
    pattern: &[PatternItem],
    input: &[Token],
    bindings: &mut HashMap<String, BindingValue>,
    outer_stop: Option<&TokenKind>,
) -> Option<usize> {
    if pattern.is_empty() {
        return Some(0);
    }

    match &pattern[0] {
        PatternItem::Literal(expected) => {
            if let Some(tok) = input.first() {
                if &tok.kind == expected {
                    return match_items_prefix(&pattern[1..], &input[1..], bindings, outer_stop)
                        .map(|n| 1 + n);
                }
            }
            None
        }
        PatternItem::Group { open, close, items } => {
            if let Some(tok) = input.first() {
                if &tok.kind == open {
                    if let Some(close_idx) = find_matching_delim(input, 0, open, close) {
                        let mut saved = bindings.clone();
                        let inner_ok = match_items(items, &input[1..close_idx], &mut saved);
                        if inner_ok {
                            if let Some(rest_consumed) = match_items_prefix(
                                &pattern[1..],
                                &input[close_idx + 1..],
                                &mut saved,
                                outer_stop,
                            ) {
                                *bindings = saved;
                                return Some(close_idx + 1 + rest_consumed);
                            }
                        }
                    }
                }
            }
            None
        }
        PatternItem::Repeat { items, sep, kind } => {
            let mut rep_vars = Vec::new();
            collect_pattern_vars(items, &mut rep_vars);

            let mut collected: HashMap<String, Vec<Vec<Token>>> = HashMap::new();
            for v in &rep_vars {
                collected.insert(v.clone(), Vec::new());
            }

            let mut pos = 0usize;
            let mut count = 0usize;

            loop {
                if count == 0 && input.is_empty() {
                    break;
                }

                let mut iter_pos = pos;
                if count > 0 {
                    if let Some(sep_kind) = sep {
                        if matches!(input.get(iter_pos).map(|t| &t.kind), Some(k) if k == sep_kind) {
                            iter_pos += 1;
                            if iter_pos >= input.len() {
                                pos = iter_pos;
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }

                let mut iter_bindings: HashMap<String, BindingValue> = HashMap::new();
                let Some(consumed) = match_items_prefix(
                    items,
                    &input[iter_pos..],
                    &mut iter_bindings,
                    sep.as_ref(),
                ) else {
                    break;
                };

                if consumed == 0 && sep.is_none() && iter_pos == pos {
                    break;
                }

                for v in &rep_vars {
                    let entry = collected.entry(v.clone()).or_default();
                    match iter_bindings.remove(v) {
                        Some(BindingValue::Single(toks)) => entry.push(toks),
                        Some(BindingValue::Repeated(nested)) => {
                            let mut flat = Vec::new();
                            for part in nested {
                                flat.extend(part);
                            }
                            entry.push(flat);
                        }
                        None => entry.push(Vec::new()),
                    }
                }

                pos = iter_pos + consumed;
                count += 1;
            }

            // Allow a lone trailing separator (e.g., `,`) when matching an empty `*` repetition.
            if count == 0 && *kind == RepetitionKind::ZeroOrMore {
                if let Some(sep_kind) = sep {
                    if matches!(input.get(pos).map(|t| &t.kind), Some(k) if k == sep_kind)
                        && pos + 1 == input.len()
                    {
                        pos += 1;
                    }
                }
            }

            if *kind == RepetitionKind::OneOrMore && count == 0 {
                return None;
            }

            let mut saved = bindings.clone();
            for (v, vals) in collected {
                saved.insert(v, BindingValue::Repeated(vals));
            }

            if let Some(rest_consumed) =
                match_items_prefix(&pattern[1..], &input[pos..], &mut saved, outer_stop)
            {
                *bindings = saved;
                return Some(pos + rest_consumed);
            }
            None
        }
        PatternItem::MetaVar { name, spec } => {
            if input.is_empty() {
                return None;
            }
            match spec {
                FragmentSpec::Ident => {
                    if matches!(input[0].kind, TokenKind::Ident(_)) {
                        let mut saved = bindings.clone();
                        saved.insert(name.clone(), BindingValue::Single(vec![input[0].clone()]));
                        if let Some(rest) =
                            match_items_prefix(&pattern[1..], &input[1..], &mut saved, outer_stop)
                        {
                            *bindings = saved;
                            return Some(1 + rest);
                        }
                    }
                    None
                }
                FragmentSpec::Lit => {
                    if is_literal(&input[0].kind) {
                        let mut saved = bindings.clone();
                        saved.insert(name.clone(), BindingValue::Single(vec![input[0].clone()]));
                        if let Some(rest) =
                            match_items_prefix(&pattern[1..], &input[1..], &mut saved, outer_stop)
                        {
                            *bindings = saved;
                            return Some(1 + rest);
                        }
                    }
                    None
                }
                FragmentSpec::Tt => {
                    let end = if let Some(close_kind) = matching_close(&input[0].kind) {
                        match find_matching_delim(input, 0, &input[0].kind, &close_kind) {
                            Some(close_idx) => close_idx + 1,
                            None => return None,
                        }
                    } else {
                        1
                    };
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), BindingValue::Single(input[..end].to_vec()));
                    if let Some(rest) =
                        match_items_prefix(&pattern[1..], &input[end..], &mut saved, outer_stop)
                    {
                        *bindings = saved;
                        return Some(end + rest);
                    }
                    None
                }
                FragmentSpec::Expr => {
                    let next_lit = match pattern.get(1) {
                        Some(PatternItem::Literal(k)) => Some(k),
                        _ => outer_stop,
                    };
                    let end = scan_expr_end(input, next_lit);
                    if end == 0 {
                        return None;
                    }
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), BindingValue::Single(input[..end].to_vec()));
                    if let Some(rest) =
                        match_items_prefix(&pattern[1..], &input[end..], &mut saved, outer_stop)
                    {
                        *bindings = saved;
                        return Some(end + rest);
                    }
                    None
                }
                FragmentSpec::Ty => {
                    let end = scan_ty_end(input);
                    if end == 0 {
                        return None;
                    }
                    let mut saved = bindings.clone();
                    saved.insert(name.clone(), BindingValue::Single(input[..end].to_vec()));
                    if let Some(rest) =
                        match_items_prefix(&pattern[1..], &input[end..], &mut saved, outer_stop)
                    {
                        *bindings = saved;
                        return Some(end + rest);
                    }
                    None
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

fn collect_template_vars(tokens: &[Token]) -> Vec<String> {
    let mut vars = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if is_dollar(&tokens[i]) {
            if let Some(Token {
                kind: TokenKind::Ident(name),
                ..
            }) = tokens.get(i + 1)
            {
                vars.push(name.clone());
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    vars
}

/// Expand a macro template, returning `(token, from_template)` pairs so hygiene
/// only renames identifiers originating in the macro template itself.
fn substitute(
    template: &[Token],
    bindings: &HashMap<String, BindingValue>,
    call_span: Span,
    macro_name: &str,
    repeat_index: Option<usize>,
) -> Result<Vec<(Token, bool)>, Vec<Diagnostic>> {
    let mut out = Vec::with_capacity(template.len());
    let mut i = 0;

    while i < template.len() {
        if is_dollar(&template[i]) {
            // Repetition expansion: `$( <inner> ) <optional sep> <* or +>`
            if matches!(template.get(i + 1).map(|t| &t.kind), Some(TokenKind::LParen)) {
                let close_idx = find_matching_delim(
                    template,
                    i + 1,
                    &TokenKind::LParen,
                    &TokenKind::RParen,
                )
                .ok_or_else(|| {
                    vec![Diagnostic::error(
                        "E0152",
                        format!(
                            "unclosed repetition delimiter '(' in template of macro '{}'",
                            macro_name
                        ),
                        Some(template[i + 1].span),
                    )]
                })?;

                let inner = &template[i + 2..close_idx];
                let (sep, _kind, next_i) =
                    parse_repetition_suffix(template, close_idx, macro_name, "template")?;

                let mut rep_len: Option<(usize, String)> = None;
                let referenced = collect_template_vars(inner);
                for var_name in &referenced {
                    if let Some(BindingValue::Repeated(vals)) = bindings.get(var_name) {
                        match &rep_len {
                            None => rep_len = Some((vals.len(), var_name.clone())),
                            Some((expected_len, first_var)) => {
                                if vals.len() != *expected_len {
                                    return Err(vec![Diagnostic::error(
                                        "E0152",
                                        format!(
                                            "mismatched repetition lengths in macro '{}': '{}' has {} item(s) but '{}' has {} item(s)",
                                            macro_name,
                                            first_var,
                                            expected_len,
                                            var_name,
                                            vals.len()
                                        ),
                                        Some(call_span),
                                    )]);
                                }
                            }
                        }
                    }
                }

                let count = rep_len.map(|(n, _)| n).unwrap_or(0);
                for iter in 0..count {
                    if iter > 0 {
                        if let Some(ref sep_kind) = sep {
                            out.push((
                                Token {
                                    kind: sep_kind.clone(),
                                    span: call_span,
                                },
                                true,
                            ));
                        }
                    }
                    let mut expanded =
                        substitute(inner, bindings, call_span, macro_name, Some(iter))?;
                    out.append(&mut expanded);
                }

                i = next_i;
                continue;
            }

            if let Some(Token {
                kind: TokenKind::Ident(var_name),
                ..
            }) = template.get(i + 1)
            {
                if let Some(binding) = bindings.get(var_name) {
                    match binding {
                        BindingValue::Single(captured) => {
                            for tok in captured {
                                out.push((tok.clone(), false));
                            }
                        }
                        BindingValue::Repeated(items) => {
                            if let Some(idx) = repeat_index {
                                if let Some(captured) = items.get(idx) {
                                    for tok in captured {
                                        out.push((tok.clone(), false));
                                    }
                                }
                            } else {
                                return Err(vec![Diagnostic::error(
                                    "E0152",
                                    format!(
                                        "metavariable '{}' is still repeating in template of macro '{}'",
                                        var_name, macro_name
                                    ),
                                    Some(template[i].span),
                                )]);
                            }
                        }
                    }
                    i += 2;
                    continue;
                }
            }
        }
        out.push((
            Token {
                kind: template[i].kind.clone(),
                span: call_span,
            },
            true,
        ));
        i += 1;
    }

    Ok(out)
}

/// Rename template-originated `let`/`var` local declarations (skipping `mut`) and their
/// matching template-originated identifier references to `<name>__m<hygiene_id>`.
fn apply_hygiene(tokens: Vec<(Token, bool)>, hygiene_id: u64) -> Vec<Token> {
    let mut locals: HashSet<String> = HashSet::new();

    for i in 0..tokens.len() {
        if tokens[i].1 && matches!(tokens[i].0.kind, TokenKind::Let | TokenKind::Var) {
            let mut j = i + 1;
            if j < tokens.len() && tokens[j].1 && matches!(tokens[j].0.kind, TokenKind::Mut) {
                j += 1;
            }
            if j < tokens.len() && tokens[j].1 {
                if let TokenKind::Ident(ref local_name) = tokens[j].0.kind {
                    locals.insert(local_name.clone());
                }
            }
        }
    }

    if locals.is_empty() {
        return tokens.into_iter().map(|(tok, _)| tok).collect();
    }

    tokens
        .into_iter()
        .map(|(mut tok, from_template)| {
            if from_template {
                if let TokenKind::Ident(ref name) = tok.kind {
                    if locals.contains(name) {
                        tok.kind = TokenKind::Ident(format!("{}__m{}", name, hygiene_id));
                    }
                }
            }
            tok
        })
        .collect()
}

fn is_dollar(tok: &Token) -> bool {
    matches!(tok.kind, TokenKind::Dollar)
}

fn is_literal(kind: &TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Int(_)
            | TokenKind::Float(_)
            | TokenKind::Char(_)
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

    #[test]
    fn test_repetition_star_and_plus() {
        let src = r#"
            macro_rules! list {
                ($($x:expr),*) => { [ $($x),* ] };
            }
            macro_rules! sum_plus {
                ($($x:expr),+) => { 0 $(+ $x)+ };
            }
            let a = list!();
            let b = list!(1, 2, 3);
            let c = sum_plus!(4, 5, 6);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::Let,
                TokenKind::Ident("a".into()),
                TokenKind::Eq,
                TokenKind::LBracket,
                TokenKind::RBracket,
                TokenKind::Semicolon,
                TokenKind::Let,
                TokenKind::Ident("b".into()),
                TokenKind::Eq,
                TokenKind::LBracket,
                TokenKind::Int(1),
                TokenKind::Comma,
                TokenKind::Int(2),
                TokenKind::Comma,
                TokenKind::Int(3),
                TokenKind::RBracket,
                TokenKind::Semicolon,
                TokenKind::Let,
                TokenKind::Ident("c".into()),
                TokenKind::Eq,
                TokenKind::Int(0),
                TokenKind::Plus,
                TokenKind::Int(4),
                TokenKind::Plus,
                TokenKind::Int(5),
                TokenKind::Plus,
                TokenKind::Int(6),
                TokenKind::Semicolon,
            ]
        );
    }

    #[test]
    fn test_repetition_plus_requires_one() {
        let src = r#"
            macro_rules! at_least_one {
                ($($x:expr),+) => { 0 $(+ $x)+ };
            }
            at_least_one!();
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let errs = expand_tokens(tokens, &mut macros).expect_err("empty + repetition should fail");
        assert_eq!(errs[0].code, "E0151");
    }

    #[test]
    fn test_hygiene_prevents_local_collision() {
        let src = r#"
            macro_rules! add_one {
                ($x:expr) => { { let tmp = $x; tmp + 1 } };
            }
            let tmp = 99;
            let r = add_one!(tmp);
        "#;
        let tokens = lex_with_dollar(src);
        let mut macros = HashMap::new();
        let expanded = expand_tokens(tokens, &mut macros).expect("expand should succeed");
        assert_eq!(
            kinds(&expanded),
            vec![
                TokenKind::Let,
                TokenKind::Ident("tmp".into()),
                TokenKind::Eq,
                TokenKind::Int(99),
                TokenKind::Semicolon,
                TokenKind::Let,
                TokenKind::Ident("r".into()),
                TokenKind::Eq,
                TokenKind::LBrace,
                TokenKind::Let,
                TokenKind::Ident("tmp__m1".into()),
                TokenKind::Eq,
                TokenKind::Ident("tmp".into()),
                TokenKind::Semicolon,
                TokenKind::Ident("tmp__m1".into()),
                TokenKind::Plus,
                TokenKind::Int(1),
                TokenKind::RBrace,
                TokenKind::Semicolon,
            ]
        );
    }
}
