//! Pure-Rust documentation generator for U-Lang (Markdown, self-contained HTML, and JSON).

use serde::Serialize;
use u_compiler::ast::{
    ActorDecl, ConstDecl, Declaration, EnumDecl, FunctionDecl, ImplDecl, Param, Program,
    StructDecl, TraitDecl, TraitMethodSig, Type, TypeParam,
};
use u_compiler::diagnostics::Diagnostic;
use u_compiler::lexer::Lexer;
use u_compiler::parser::Parser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocFormat {
    Markdown,
    Html,
    Json,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocIndex {
    pub schema_version: u32,
    pub modules: Vec<ModuleDoc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModuleDoc {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub items: Vec<DocItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocItem {
    pub kind: &'static str,
    pub name: String,
    pub visibility: &'static str,
    pub signature: String,
    pub doc: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assoc_types: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<DocMember>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<DocMember>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<DocMember>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocMember {
    pub name: String,
    pub signature: String,
    pub doc: String,
    pub line: usize,
}

/// Lex, parse, and render API documentation for a U-Lang source module.
pub fn generate_docs(
    source: &str,
    module_name: &str,
    format: DocFormat,
) -> Result<String, Vec<Diagnostic>> {
    let tokens = Lexer::new(source).tokenize().map_err(|d| vec![d])?;
    let program = Parser::new(tokens).parse().map_err(|d| vec![d])?;
    let lines: Vec<&str> = source.lines().collect();

    Ok(match format {
        DocFormat::Markdown => render_markdown(&program, &lines, module_name),
        DocFormat::Html => render_html(&program, &lines, module_name),
        DocFormat::Json => {
            let module = build_module_doc(&program, &lines, module_name, None);
            render_modules_json(&[module])
        }
    })
}

/// Lex, parse, and extract a structured symbol index for a single U-Lang module.
pub fn extract_module_doc(
    source: &str,
    module_name: &str,
    path: Option<&str>,
) -> Result<ModuleDoc, Vec<Diagnostic>> {
    let tokens = Lexer::new(source).tokenize().map_err(|d| vec![d])?;
    let program = Parser::new(tokens).parse().map_err(|d| vec![d])?;
    let lines: Vec<&str> = source.lines().collect();
    Ok(build_module_doc(&program, &lines, module_name, path))
}

/// Render one or more extracted modules as a single JSON symbol index document.
pub fn render_modules_json(modules: &[ModuleDoc]) -> String {
    let index = DocIndex {
        schema_version: 1,
        modules: modules.to_vec(),
    };
    let mut json =
        serde_json::to_string_pretty(&index).expect("DocIndex serialization should not fail");
    json.push('\n');
    json
}

/// Extract contiguous preceding `///` or `//` comment lines above a 1-based line number.
fn extract_doc_comment(lines: &[&str], decl_line: usize) -> String {
    if decl_line <= 1 || lines.is_empty() {
        return String::new();
    }

    let mut idx = (decl_line - 2).min(lines.len() - 1);
    let mut collected = Vec::new();

    loop {
        let trimmed = lines[idx].trim_start();
        if let Some(rest) = trimmed.strip_prefix("///") {
            let text = rest.strip_prefix(' ').unwrap_or(rest);
            collected.push(text.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("//") {
            let text = rest.strip_prefix(' ').unwrap_or(rest);
            collected.push(text.to_string());
        } else if trimmed.starts_with("#[") && collected.is_empty() {
            // Skip attribute lines immediately above the declaration so doc comments above `#[cfg(...)]` attach.
        } else {
            break;
        }

        if idx == 0 {
            break;
        }
        idx -= 1;
    }

    collected.reverse();
    collected.join("\n").trim().to_string()
}

fn fmt_type_params(type_params: &[TypeParam]) -> String {
    if type_params.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = type_params
        .iter()
        .map(|tp| {
            if tp.bounds.is_empty() {
                tp.name.clone()
            } else {
                format!("{}: {}", tp.name, tp.bounds.join(" + "))
            }
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

fn fmt_params(params: &[Param]) -> String {
    params
        .iter()
        .map(|p| {
            if p.is_self {
                match &p.ty {
                    Type::Ref { mutable: true, .. } => "&mut self".to_string(),
                    Type::Ref { mutable: false, .. } => "&self".to_string(),
                    _ => "self".to_string(),
                }
            } else {
                format!("{}: {}", p.name, p.ty)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_fn_sig(f: &FunctionDecl) -> String {
    let vis = if f.is_pub { "pub " } else { "" };
    let async_kw = if f.is_async { "async " } else { "" };
    let tp = fmt_type_params(&f.type_params);
    let params = fmt_params(&f.params);
    if f.return_type == Type::Void {
        format!("{}{}fn {}{}({})", vis, async_kw, f.name, tp, params)
    } else {
        format!(
            "{}{}fn {}{}({}) -> {}",
            vis, async_kw, f.name, tp, params, f.return_type
        )
    }
}

fn fmt_const_sig(c: &ConstDecl) -> String {
    let vis = if c.is_pub { "pub " } else { "" };
    format!("{}const {}: {}", vis, c.name, c.ty)
}

fn fmt_struct_header(s: &StructDecl) -> String {
    let vis = if s.is_pub { "pub " } else { "" };
    format!("{}type {}{}", vis, s.name, fmt_type_params(&s.type_params))
}

fn fmt_enum_header(e: &EnumDecl) -> String {
    let vis = if e.is_pub { "pub " } else { "" };
    format!("{}enum {}{}", vis, e.name, fmt_type_params(&e.type_params))
}

fn fmt_trait_header(t: &TraitDecl) -> String {
    let vis = if t.is_pub { "pub " } else { "" };
    format!("{}trait {}", vis, t.name)
}

fn fmt_actor_header(a: &ActorDecl) -> String {
    let vis = if a.is_pub { "pub " } else { "" };
    format!("{}actor {}", vis, a.name)
}

fn build_module_doc(
    program: &Program,
    lines: &[&str],
    module_name: &str,
    path: Option<&str>,
) -> ModuleDoc {
    let mut items = Vec::new();
    for decl in &program.declarations {
        match decl {
            Declaration::Const(c) => items.push(DocItem {
                kind: "const",
                name: c.name.clone(),
                visibility: if c.is_pub { "pub" } else { "private" },
                signature: fmt_const_sig(c),
                doc: extract_doc_comment(lines, c.span.line),
                line: c.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Function(f) => items.push(DocItem {
                kind: "fn",
                name: f.name.clone(),
                visibility: if f.is_pub { "pub" } else { "private" },
                signature: fmt_fn_sig(f),
                doc: extract_doc_comment(lines, f.span.line),
                line: f.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Struct(s) => items.push(DocItem {
                kind: "struct",
                name: s.name.clone(),
                visibility: if s.is_pub { "pub" } else { "private" },
                signature: fmt_struct_header(s),
                doc: extract_doc_comment(lines, s.span.line),
                line: s.span.line,
                assoc_types: Vec::new(),
                fields: s
                    .fields
                    .iter()
                    .map(|field| DocMember {
                        name: field.name.clone(),
                        signature: format!("{}: {}", field.name, field.ty),
                        doc: extract_doc_comment(lines, field.span.line),
                        line: field.span.line,
                    })
                    .collect(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Enum(e) => items.push(DocItem {
                kind: "enum",
                name: e.name.clone(),
                visibility: if e.is_pub { "pub" } else { "private" },
                signature: fmt_enum_header(e),
                doc: extract_doc_comment(lines, e.span.line),
                line: e.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| DocMember {
                        name: v.name.clone(),
                        signature: match &v.payload {
                            Some(ty) => format!("{}({})", v.name, ty),
                            None => v.name.clone(),
                        },
                        doc: extract_doc_comment(lines, v.span.line),
                        line: v.span.line,
                    })
                    .collect(),
                methods: Vec::new(),
            }),
            Declaration::Trait(t) => items.push(DocItem {
                kind: "trait",
                name: t.name.clone(),
                visibility: if t.is_pub { "pub" } else { "private" },
                signature: fmt_trait_header(t),
                doc: extract_doc_comment(lines, t.span.line),
                line: t.span.line,
                assoc_types: t.assoc_types.clone(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: t
                    .methods
                    .iter()
                    .map(|m| DocMember {
                        name: m.name.clone(),
                        signature: fmt_trait_method_sig(m),
                        doc: extract_doc_comment(lines, m.span.line),
                        line: m.span.line,
                    })
                    .collect(),
            }),
            Declaration::Actor(a) => items.push(DocItem {
                kind: "actor",
                name: a.name.clone(),
                visibility: if a.is_pub { "pub" } else { "private" },
                signature: fmt_actor_header(a),
                doc: extract_doc_comment(lines, a.span.line),
                line: a.span.line,
                assoc_types: Vec::new(),
                fields: a
                    .state_vars
                    .iter()
                    .map(|sv| DocMember {
                        name: sv.name.clone(),
                        signature: match &sv.ty {
                            Some(ty) => format!("{}: {}", sv.name, ty),
                            None => sv.name.clone(),
                        },
                        doc: extract_doc_comment(lines, sv.span.line),
                        line: sv.span.line,
                    })
                    .collect(),
                variants: Vec::new(),
                methods: a
                    .methods
                    .iter()
                    .map(|m| DocMember {
                        name: m.name.clone(),
                        signature: fmt_fn_sig(m),
                        doc: extract_doc_comment(lines, m.span.line),
                        line: m.span.line,
                    })
                    .collect(),
            }),
            Declaration::Import(_)
            | Declaration::Impl(_)
            | Declaration::ExternBlock(_)
            | Declaration::UiBlock(_) => {}
        }
    }

    ModuleDoc {
        name: module_name.to_string(),
        path: path.map(str::to_string),
        items,
    }
}

fn fmt_trait_method_sig(m: &TraitMethodSig) -> String {
    let params = fmt_params(&m.params);
    let ret = if m.return_type == Type::Void {
        String::new()
    } else {
        format!(" -> {}", m.return_type)
    };
    if m.body.is_some() {
        format!("fn {}({}){} {{ /* default */ }}", m.name, params, ret)
    } else {
        format!("fn {}({}){};", m.name, params, ret)
    }
}

fn fmt_impl_header(i: &ImplDecl) -> String {
    let tp = fmt_type_params(&i.type_params);
    let target = if i.target_type_args.is_empty() {
        i.target_type.clone()
    } else {
        let args: Vec<String> = i.target_type_args.iter().map(|t| t.to_string()).collect();
        format!("{}<{}>", i.target_type, args.join(", "))
    };
    match &i.trait_name {
        Some(trait_name) => format!("impl{} {} for {}", tp, trait_name, target),
        None => format!("impl{} {}", tp, target),
    }
}

struct CollectedDocs<'a> {
    consts: Vec<&'a ConstDecl>,
    functions: Vec<&'a FunctionDecl>,
    structs: Vec<&'a StructDecl>,
    enums: Vec<&'a EnumDecl>,
    traits: Vec<&'a TraitDecl>,
    impls: Vec<&'a ImplDecl>,
}

fn collect_docs(program: &Program) -> CollectedDocs<'_> {
    let mut consts = Vec::new();
    let mut functions = Vec::new();
    let mut structs = Vec::new();
    let mut enums = Vec::new();
    let mut traits = Vec::new();
    let mut impls = Vec::new();

    for decl in &program.declarations {
        match decl {
            Declaration::Const(c) => consts.push(c),
            Declaration::Function(f) => functions.push(f),
            Declaration::Struct(s) => structs.push(s),
            Declaration::Enum(e) => enums.push(e),
            Declaration::Trait(t) => traits.push(t),
            Declaration::Impl(i) => impls.push(i),
            Declaration::Import(_)
            | Declaration::Actor(_)
            | Declaration::ExternBlock(_)
            | Declaration::UiBlock(_) => {}
        }
    }

    consts.sort_by_key(|c| !c.is_pub);
    functions.sort_by_key(|f| !f.is_pub);
    structs.sort_by_key(|s| !s.is_pub);
    enums.sort_by_key(|e| !e.is_pub);
    traits.sort_by_key(|t| !t.is_pub);

    CollectedDocs {
        consts,
        functions,
        structs,
        enums,
        traits,
        impls,
    }
}

fn render_markdown(program: &Program, lines: &[&str], module_name: &str) -> String {
    let docs = collect_docs(program);
    let mut out = String::new();

    out.push_str(&format!("# Module `{}`\n", module_name));

    if !docs.consts.is_empty() {
        out.push_str("\n## Constants\n");
        for c in docs.consts {
            let doc = extract_doc_comment(lines, c.span.line);
            let vis_badge = if c.is_pub { "pub" } else { "private" };
            out.push_str(&format!("\n### `{}` ({})\n\n", c.name, vis_badge));
            out.push_str(&format!("```u\n{}\n```\n", fmt_const_sig(c)));
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
        }
    }

    if !docs.functions.is_empty() {
        out.push_str("\n## Functions\n");
        for f in docs.functions {
            let doc = extract_doc_comment(lines, f.span.line);
            let vis_badge = if f.is_pub { "pub" } else { "private" };
            out.push_str(&format!("\n### `{}` ({})\n\n", f.name, vis_badge));
            out.push_str(&format!("```u\n{}\n```\n", fmt_fn_sig(f)));
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
        }
    }

    if !docs.structs.is_empty() {
        out.push_str("\n## Structs\n");
        for s in docs.structs {
            let doc = extract_doc_comment(lines, s.span.line);
            let vis_badge = if s.is_pub { "pub" } else { "private" };
            out.push_str(&format!("\n### `{}` ({})\n\n", s.name, vis_badge));
            out.push_str("```u\n");
            out.push_str(&fmt_struct_header(s));
            out.push_str(" {\n");
            for field in &s.fields {
                out.push_str(&format!("    {}: {},\n", field.name, field.ty));
            }
            out.push_str("}\n```\n");
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
            if !s.fields.is_empty() {
                out.push_str("\n**Fields:**\n\n");
                for field in &s.fields {
                    let fdoc = extract_doc_comment(lines, field.span.line);
                    if fdoc.is_empty() {
                        out.push_str(&format!("- `{}: {}`\n", field.name, field.ty));
                    } else {
                        out.push_str(&format!("- `{}: {}` — {}\n", field.name, field.ty, fdoc));
                    }
                }
            }
        }
    }

    if !docs.enums.is_empty() {
        out.push_str("\n## Enums\n");
        for e in docs.enums {
            let doc = extract_doc_comment(lines, e.span.line);
            let vis_badge = if e.is_pub { "pub" } else { "private" };
            out.push_str(&format!("\n### `{}` ({})\n\n", e.name, vis_badge));
            out.push_str("```u\n");
            out.push_str(&fmt_enum_header(e));
            out.push_str(" {\n");
            for variant in &e.variants {
                match &variant.payload {
                    Some(ty) => out.push_str(&format!("    {}({}),\n", variant.name, ty)),
                    None => out.push_str(&format!("    {},\n", variant.name)),
                }
            }
            out.push_str("}\n```\n");
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
            if !e.variants.is_empty() {
                out.push_str("\n**Variants:**\n\n");
                for variant in &e.variants {
                    let vdoc = extract_doc_comment(lines, variant.span.line);
                    let sig = match &variant.payload {
                        Some(ty) => format!("{}({})", variant.name, ty),
                        None => variant.name.clone(),
                    };
                    if vdoc.is_empty() {
                        out.push_str(&format!("- `{}`\n", sig));
                    } else {
                        out.push_str(&format!("- `{}` — {}\n", sig, vdoc));
                    }
                }
            }
        }
    }

    if !docs.traits.is_empty() {
        out.push_str("\n## Traits\n");
        for t in docs.traits {
            let doc = extract_doc_comment(lines, t.span.line);
            let vis_badge = if t.is_pub { "pub" } else { "private" };
            out.push_str(&format!("\n### `{}` ({})\n\n", t.name, vis_badge));
            out.push_str("```u\n");
            out.push_str(&fmt_trait_header(t));
            out.push_str(" {\n");
            for assoc in &t.assoc_types {
                out.push_str(&format!("    type {};\n", assoc));
            }
            for method in &t.methods {
                out.push_str(&format!("    {}\n", fmt_trait_method_sig(method)));
            }
            out.push_str("}\n```\n");
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
            if !t.assoc_types.is_empty() {
                out.push_str("\n**Associated Types:**\n\n");
                for assoc in &t.assoc_types {
                    out.push_str(&format!("- `type {}`\n", assoc));
                }
            }
            let required: Vec<&TraitMethodSig> =
                t.methods.iter().filter(|m| m.body.is_none()).collect();
            let defaults: Vec<&TraitMethodSig> =
                t.methods.iter().filter(|m| m.body.is_some()).collect();
            if !required.is_empty() {
                out.push_str("\n**Required Methods:**\n\n");
                for method in required {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    if mdoc.is_empty() {
                        out.push_str(&format!("- `{}`\n", fmt_trait_method_sig(method)));
                    } else {
                        out.push_str(&format!(
                            "- `{}` — {}\n",
                            fmt_trait_method_sig(method),
                            mdoc
                        ));
                    }
                }
            }
            if !defaults.is_empty() {
                out.push_str("\n**Default Methods:**\n\n");
                for method in defaults {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    if mdoc.is_empty() {
                        out.push_str(&format!("- `{}`\n", fmt_trait_method_sig(method)));
                    } else {
                        out.push_str(&format!(
                            "- `{}` — {}\n",
                            fmt_trait_method_sig(method),
                            mdoc
                        ));
                    }
                }
            }
        }
    }

    if !docs.impls.is_empty() {
        out.push_str("\n## Implementations\n");
        for imp in docs.impls {
            let doc = extract_doc_comment(lines, imp.span.line);
            let header = fmt_impl_header(imp);
            out.push_str(&format!("\n### `{}`\n", header));
            if !doc.is_empty() {
                out.push_str(&format!("\n{}\n", doc));
            }
            if !imp.assoc_types.is_empty() {
                out.push_str("\n**Associated Types:**\n\n");
                for (name, ty) in &imp.assoc_types {
                    out.push_str(&format!("- `type {} = {}`\n", name, ty));
                }
            }
            if !imp.methods.is_empty() {
                out.push_str("\n**Methods:**\n\n");
                for method in &imp.methods {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    out.push_str(&format!("- `{}`", fmt_fn_sig(method)));
                    if !mdoc.is_empty() {
                        out.push_str(&format!(" — {}", mdoc));
                    }
                    out.push('\n');
                }
            }
        }
    }

    out
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_html(program: &Program, lines: &[&str], module_name: &str) -> String {
    let docs = collect_docs(program);
    let mut out = String::new();
    let escaped_mod = escape_html(module_name);

    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n");
    out.push_str("<meta charset=\"utf-8\">\n");
    out.push_str(&format!("<title>Module {} — U-Lang Docs</title>\n", escaped_mod));
    out.push_str(
        "<style>\n\
         body { font-family: -apple-system, BlinkMacSystemFont, \"Segoe UI\", Roboto, sans-serif; \
         max-width: 920px; margin: 2rem auto; padding: 0 1.25rem; line-height: 1.55; \
         color: #1f2328; background: #ffffff; }\n\
         h1 { border-bottom: 2px solid #d0d7de; padding-bottom: 0.4rem; }\n\
         h2 { margin-top: 2rem; border-bottom: 1px solid #e6ebf1; padding-bottom: 0.25rem; color: #0969da; }\n\
         h3 { margin-top: 1.25rem; margin-bottom: 0.4rem; }\n\
         pre { background: #f6f8fa; border: 1px solid #d0d7de; border-radius: 6px; padding: 0.75rem 1rem; overflow-x: auto; }\n\
         code { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size: 0.92em; }\n\
         .badge { display: inline-block; font-size: 0.75rem; font-weight: 600; padding: 0.1rem 0.45rem; \
         border-radius: 12px; margin-left: 0.4rem; vertical-align: middle; }\n\
         .badge-pub { background: #dafbe1; color: #116329; }\n\
         .badge-priv { background: #eaeef2; color: #57606a; }\n\
         .doc { color: #3d444d; white-space: pre-wrap; margin: 0.5rem 0; }\n\
         .item { margin-bottom: 1.25rem; }\n\
         ul { margin: 0.35rem 0 0.75rem; }\n\
         </style>\n</head>\n<body>\n",
    );

    out.push_str(&format!("<h1>Module <code>{}</code></h1>\n", escaped_mod));

    let badge = |is_pub: bool| -> &'static str {
        if is_pub {
            "<span class=\"badge badge-pub\">pub</span>"
        } else {
            "<span class=\"badge badge-priv\">private</span>"
        }
    };

    if !docs.consts.is_empty() {
        out.push_str("<section><h2>Constants</h2>\n");
        for c in docs.consts {
            let doc = extract_doc_comment(lines, c.span.line);
            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code> {}</h3>\n<pre><code>{}</code></pre>\n",
                escape_html(&c.name),
                badge(c.is_pub),
                escape_html(&fmt_const_sig(c))
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    if !docs.functions.is_empty() {
        out.push_str("<section><h2>Functions</h2>\n");
        for f in docs.functions {
            let doc = extract_doc_comment(lines, f.span.line);
            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code> {}</h3>\n<pre><code>{}</code></pre>\n",
                escape_html(&f.name),
                badge(f.is_pub),
                escape_html(&fmt_fn_sig(f))
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    if !docs.structs.is_empty() {
        out.push_str("<section><h2>Structs</h2>\n");
        for s in docs.structs {
            let doc = extract_doc_comment(lines, s.span.line);
            let mut body = String::new();
            body.push_str(&fmt_struct_header(s));
            body.push_str(" {\n");
            for field in &s.fields {
                body.push_str(&format!("    {}: {},\n", field.name, field.ty));
            }
            body.push('}');

            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code> {}</h3>\n<pre><code>{}</code></pre>\n",
                escape_html(&s.name),
                badge(s.is_pub),
                escape_html(&body)
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            if !s.fields.is_empty() {
                out.push_str("<h4>Fields</h4><ul>\n");
                for field in &s.fields {
                    let fdoc = extract_doc_comment(lines, field.span.line);
                    if fdoc.is_empty() {
                        out.push_str(&format!(
                            "<li><code>{}: {}</code></li>\n",
                            escape_html(&field.name),
                            escape_html(&field.ty.to_string())
                        ));
                    } else {
                        out.push_str(&format!(
                            "<li><code>{}: {}</code> — {}</li>\n",
                            escape_html(&field.name),
                            escape_html(&field.ty.to_string()),
                            escape_html(&fdoc)
                        ));
                    }
                }
                out.push_str("</ul>\n");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    if !docs.enums.is_empty() {
        out.push_str("<section><h2>Enums</h2>\n");
        for e in docs.enums {
            let doc = extract_doc_comment(lines, e.span.line);
            let mut body = String::new();
            body.push_str(&fmt_enum_header(e));
            body.push_str(" {\n");
            for variant in &e.variants {
                match &variant.payload {
                    Some(ty) => body.push_str(&format!("    {}({}),\n", variant.name, ty)),
                    None => body.push_str(&format!("    {},\n", variant.name)),
                }
            }
            body.push('}');

            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code> {}</h3>\n<pre><code>{}</code></pre>\n",
                escape_html(&e.name),
                badge(e.is_pub),
                escape_html(&body)
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            if !e.variants.is_empty() {
                out.push_str("<h4>Variants</h4><ul>\n");
                for variant in &e.variants {
                    let vdoc = extract_doc_comment(lines, variant.span.line);
                    let sig = match &variant.payload {
                        Some(ty) => format!("{}({})", variant.name, ty),
                        None => variant.name.clone(),
                    };
                    if vdoc.is_empty() {
                        out.push_str(&format!("<li><code>{}</code></li>\n", escape_html(&sig)));
                    } else {
                        out.push_str(&format!(
                            "<li><code>{}</code> — {}</li>\n",
                            escape_html(&sig),
                            escape_html(&vdoc)
                        ));
                    }
                }
                out.push_str("</ul>\n");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    if !docs.traits.is_empty() {
        out.push_str("<section><h2>Traits</h2>\n");
        for t in docs.traits {
            let doc = extract_doc_comment(lines, t.span.line);
            let mut body = String::new();
            body.push_str(&fmt_trait_header(t));
            body.push_str(" {\n");
            for assoc in &t.assoc_types {
                body.push_str(&format!("    type {};\n", assoc));
            }
            for method in &t.methods {
                body.push_str(&format!("    {}\n", fmt_trait_method_sig(method)));
            }
            body.push('}');

            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code> {}</h3>\n<pre><code>{}</code></pre>\n",
                escape_html(&t.name),
                badge(t.is_pub),
                escape_html(&body)
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            if !t.assoc_types.is_empty() {
                out.push_str("<h4>Associated Types</h4><ul>\n");
                for assoc in &t.assoc_types {
                    out.push_str(&format!("<li><code>type {}</code></li>\n", escape_html(assoc)));
                }
                out.push_str("</ul>\n");
            }
            let required: Vec<&TraitMethodSig> =
                t.methods.iter().filter(|m| m.body.is_none()).collect();
            let defaults: Vec<&TraitMethodSig> =
                t.methods.iter().filter(|m| m.body.is_some()).collect();
            if !required.is_empty() {
                out.push_str("<h4>Required Methods</h4><ul>\n");
                for method in required {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    if mdoc.is_empty() {
                        out.push_str(&format!(
                            "<li><code>{}</code></li>\n",
                            escape_html(&fmt_trait_method_sig(method))
                        ));
                    } else {
                        out.push_str(&format!(
                            "<li><code>{}</code> — {}</li>\n",
                            escape_html(&fmt_trait_method_sig(method)),
                            escape_html(&mdoc)
                        ));
                    }
                }
                out.push_str("</ul>\n");
            }
            if !defaults.is_empty() {
                out.push_str("<h4>Default Methods</h4><ul>\n");
                for method in defaults {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    if mdoc.is_empty() {
                        out.push_str(&format!(
                            "<li><code>{}</code></li>\n",
                            escape_html(&fmt_trait_method_sig(method))
                        ));
                    } else {
                        out.push_str(&format!(
                            "<li><code>{}</code> — {}</li>\n",
                            escape_html(&fmt_trait_method_sig(method)),
                            escape_html(&mdoc)
                        ));
                    }
                }
                out.push_str("</ul>\n");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    if !docs.impls.is_empty() {
        out.push_str("<section><h2>Implementations</h2>\n");
        for imp in docs.impls {
            let doc = extract_doc_comment(lines, imp.span.line);
            out.push_str(&format!(
                "<div class=\"item\"><h3><code>{}</code></h3>\n",
                escape_html(&fmt_impl_header(imp))
            ));
            if !doc.is_empty() {
                out.push_str(&format!("<p class=\"doc\">{}</p>\n", escape_html(&doc)));
            }
            if !imp.assoc_types.is_empty() {
                out.push_str("<h4>Associated Types</h4><ul>\n");
                for (name, ty) in &imp.assoc_types {
                    out.push_str(&format!(
                        "<li><code>type {} = {}</code></li>\n",
                        escape_html(name),
                        escape_html(&ty.to_string())
                    ));
                }
                out.push_str("</ul>\n");
            }
            if !imp.methods.is_empty() {
                out.push_str("<h4>Methods</h4><ul>\n");
                for method in &imp.methods {
                    let mdoc = extract_doc_comment(lines, method.span.line);
                    if mdoc.is_empty() {
                        out.push_str(&format!(
                            "<li><code>{}</code></li>\n",
                            escape_html(&fmt_fn_sig(method))
                        ));
                    } else {
                        out.push_str(&format!(
                            "<li><code>{}</code> — {}</li>\n",
                            escape_html(&fmt_fn_sig(method)),
                            escape_html(&mdoc)
                        ));
                    }
                }
                out.push_str("</ul>\n");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</section>\n");
    }

    out.push_str("</body>\n</html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{generate_docs, DocFormat};

    #[test]
    fn test_generate_docs_markdown() {
        let src = r#"
/// Maximum allowed items.
pub const MAX_ITEMS: i32 = 100;

/// Internal helper.
fn helper(x: i32) -> i32 {
    return x + 1;
}

/// Public greeting function.
pub fn greet(name: str) -> void {
    print(name);
}

/// 2D point in space.
pub type Point {
    /// Horizontal coordinate.
    x: f64,
    y: f64,
}

/// Geometric shape.
pub enum Shape {
    Circle(f64),
    Unit,
}

/// Trait with associated type and default method.
pub trait Summary {
    type Output;
    fn summarize(&self) -> str;
    fn label(&self) -> str {
        return "summary";
    }
}

impl Summary for Point {
    type Output = str;
    fn summarize(&self) -> str {
        return "point";
    }
}
"#;
        let md = generate_docs(src, "geometry", DocFormat::Markdown).expect("docs should generate");
        assert!(md.contains("# Module `geometry`"));
        assert!(md.contains("## Constants"));
        assert!(md.contains("Maximum allowed items."));
        assert!(md.contains("## Functions"));
        assert!(md.contains("Public greeting function."));
        // pub functions should appear before private functions
        let greet_pos = md.find("### `greet` (pub)").unwrap();
        let helper_pos = md.find("### `helper` (private)").unwrap();
        assert!(greet_pos < helper_pos);
        assert!(md.contains("## Structs"));
        assert!(md.contains("x: f64"));
        assert!(md.contains("## Enums"));
        assert!(md.contains("Circle(f64)"));
        assert!(md.contains("## Traits"));
        assert!(md.contains("type Output;"));
        assert!(md.contains("**Required Methods:**"));
        assert!(md.contains("**Default Methods:**"));
        assert!(md.contains("/* default */"));
        assert!(md.contains("## Implementations"));
        assert!(md.contains("impl Summary for Point"));
    }

    #[test]
    fn test_generate_docs_html_and_escaping() {
        let src = r#"
/// Container with <script>alert("xss") & 'quotes'</script>
pub type Bag {
    items: Vec<i32>,
}

/// Summarizable values.
pub trait Printable {
    type Repr;
    fn fmt_val(&self) -> str;
    fn debug(&self) -> str {
        return "debug";
    }
}
"#;
        let html = generate_docs(src, "bag<mod>", DocFormat::Html).expect("html docs should generate");
        assert!(html.contains("<!DOCTYPE html>"));
        assert!(html.contains("<style>"));
        assert!(html.contains("bag&lt;mod&gt;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;alert(&quot;xss&quot;) &amp; &#39;quotes&#39;&lt;/script&gt;"));
        assert!(html.contains("Vec&lt;i32&gt;"));
        assert!(html.contains("Associated Types"));
        assert!(html.contains("type Repr"));
        assert!(html.contains("Required Methods"));
        assert!(html.contains("Default Methods"));
    }

    #[test]
    fn test_generate_docs_json_symbol_index() {
        let src = r#"
/// Maximum retries.
pub const MAX_RETRIES: i32 = 3;

/// Computes sum.
pub fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

/// 2D point.
pub type Point {
    /// X coordinate.
    x: f64,
    y: f64,
}

/// Result status.
pub enum Status {
    Ok,
    Err(str),
}

/// Printable trait.
pub trait Show {
    fn show(&self) -> str;
}

/// Concurrent counter.
pub actor Counter {
    var count: i32 = 0;
    pub fn get(&self) -> i32 {
        return self.count;
    }
}
"#;
        let json = generate_docs(src, "sample", DocFormat::Json).expect("json docs should generate");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(parsed["schema_version"], 1);
        let modules = parsed["modules"].as_array().expect("modules array");
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0]["name"], "sample");
        let items = modules[0]["items"].as_array().expect("items array");
        assert_eq!(items.len(), 6);

        let kinds: Vec<&str> = items
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, vec!["const", "fn", "struct", "enum", "trait", "actor"]);
        assert_eq!(items[1]["name"], "add");
        assert_eq!(items[1]["visibility"], "pub");
        assert_eq!(items[1]["doc"], "Computes sum.");
        assert_eq!(items[5]["name"], "Counter");
        assert_eq!(items[5]["methods"][0]["name"], "get");
    }
}
