//! Lexer/state-aware source formatter for U-Lang.
//!
//! Normalizes indentation, blank lines, trailing whitespace, and conservative
//! intra-line spacing while strictly preserving strings, f-strings, comments
//! (including nested multi-line `/* ... */` blocks and `///` doc comments),
//! and multi-character operators (`::`, `..`, `..=`, `...`, `->`, `=>`,
//! `==`, `!=`, `<=`, `>=`, `&&`, `||`, `<<`, `>>`, compound assignments).

pub struct FormatterConfig {
    pub indent_size: usize,
    pub use_tabs: bool,
}

impl Default for FormatterConfig {
    fn default() -> Self {
        Self {
            indent_size: 4,
            use_tabs: false,
        }
    }
}

pub struct Formatter {
    config: FormatterConfig,
}

impl Formatter {
    pub fn new(config: FormatterConfig) -> Self {
        Self { config }
    }

    pub fn format(&self, source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut indent_level: usize = 0;
        let mut comment_depth: usize = 0;
        let mut comment_base_indent: usize = 0;
        let mut comment_old_indent_cols: usize = 0;
        let mut blank_pending: usize = 0;
        let mut emitted_any = false;
        let tab_width = self.config.indent_size.max(1);

        for raw_line in source.lines() {
            let trimmed_end = raw_line.trim_end();
            let trimmed = trimmed_end.trim_start();

            if trimmed.is_empty() {
                if comment_depth > 0 {
                    out.push('\n');
                    emitted_any = true;
                } else if emitted_any {
                    blank_pending = (blank_pending + 1).min(1);
                }
                continue;
            }

            if comment_depth > 0 {
                // Continuing a multi-line block comment; flush any pending blank line.
                for _ in 0..blank_pending {
                    out.push('\n');
                }
                blank_pending = 0;

                if trimmed.starts_with('*') {
                    // Align leading `*` / `*/` directly under the `*` of `/*`.
                    self.write_indent(&mut out, comment_base_indent);
                    out.push(' ');
                } else {
                    // Preserve relative indentation for non-`*` lines inside block comments.
                    let line_cols = leading_whitespace_cols(trimmed_end, tab_width);
                    if line_cols >= comment_old_indent_cols {
                        self.write_indent(&mut out, comment_base_indent);
                        for _ in 0..(line_cols - comment_old_indent_cols) {
                            out.push(' ');
                        }
                    } else {
                        out.push_str(&trimmed_end[..trimmed_end.len() - trimmed.len()]);
                    }
                }

                let items = scan_line(trimmed, &mut comment_depth);
                write_items(&mut out, &items);
                out.push('\n');
                emitted_any = true;

                let (opens, closes) = count_braces(&items);
                indent_level = indent_level.saturating_add(opens).saturating_sub(closes);
                continue;
            }

            // Outside block comments: flush at most one collapsed blank line.
            for _ in 0..blank_pending {
                out.push('\n');
            }
            blank_pending = 0;

            let old_cols = leading_whitespace_cols(trimmed_end, tab_width);
            let mut line_comment_depth = 0usize;
            let items = scan_line(trimmed, &mut line_comment_depth);

            // Dedent leading closing braces/brackets (skipping leading inline block comments).
            let leading_closes = count_leading_closes(&items);
            let line_indent = indent_level.saturating_sub(leading_closes);
            self.write_indent(&mut out, line_indent);
            write_items(&mut out, &items);
            out.push('\n');
            emitted_any = true;

            if line_comment_depth > 0 {
                comment_depth = line_comment_depth;
                comment_base_indent = line_indent;
                comment_old_indent_cols = old_cols;
            }

            let (opens, closes) = count_braces(&items);
            let remaining_closes = closes.saturating_sub(leading_closes);
            indent_level = line_indent
                .saturating_add(opens)
                .saturating_sub(remaining_closes);
        }

        out
    }

    fn write_indent(&self, out: &mut String, level: usize) {
        if self.config.use_tabs {
            for _ in 0..level {
                out.push('\t');
            }
        } else {
            for _ in 0..(level * self.config.indent_size) {
                out.push(' ');
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    StringLit,
    CharLit,
    LineComment,
    BlockComment,
    Comma,
    Semicolon,
    SpacedOp,
    OtherOp,
    Atom,
}

#[derive(Debug, Clone, Copy)]
struct Item<'a> {
    kind: ItemKind,
    text: &'a str,
    ws_before: bool,
}

fn leading_whitespace_cols(line: &str, tab_width: usize) -> usize {
    let mut cols = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => cols += 1,
            b'\t' => cols += tab_width,
            _ => break,
        }
    }
    cols
}

fn scan_line<'a>(trimmed: &'a str, comment_depth: &mut usize) -> Vec<Item<'a>> {
    let bytes = trimmed.as_bytes();
    let mut items = Vec::new();
    let mut i = 0usize;
    let mut ws_before = false;

    if *comment_depth > 0 {
        let end = scan_block_comment_fragment(trimmed, 0, comment_depth);
        items.push(Item {
            kind: ItemKind::BlockComment,
            text: &trimmed[..end],
            ws_before: false,
        });
        i = end;
    }

    while i < bytes.len() {
        let b = bytes[i];
        if b == b' ' || b == b'\t' || b == b'\r' {
            ws_before = true;
            i += 1;
            continue;
        }

        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            items.push(Item {
                kind: ItemKind::LineComment,
                text: &trimmed[i..],
                ws_before,
            });
            break;
        }

        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            *comment_depth += 1;
            let end = scan_block_comment_fragment(trimmed, i + 2, comment_depth);
            items.push(Item {
                kind: ItemKind::BlockComment,
                text: &trimmed[i..end],
                ws_before,
            });
            i = end;
            ws_before = false;
            continue;
        }

        if b == b'\'' {
            let end = scan_char_literal(trimmed, i);
            items.push(Item {
                kind: ItemKind::CharLit,
                text: &trimmed[i..end],
                ws_before,
            });
            i = end;
            ws_before = false;
            continue;
        }

        if b == b'"' || (b == b'f' && bytes.get(i + 1) == Some(&b'"')) {
            let end = scan_string_literal(trimmed, i);
            items.push(Item {
                kind: ItemKind::StringLit,
                text: &trimmed[i..end],
                ws_before,
            });
            i = end;
            ws_before = false;
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            items.push(Item {
                kind: ItemKind::Atom,
                text: &trimmed[start..i],
                ws_before,
            });
            ws_before = false;
            continue;
        }

        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'_') {
                i += 1;
            }
            items.push(Item {
                kind: ItemKind::Atom,
                text: &trimmed[start..i],
                ws_before,
            });
            ws_before = false;
            continue;
        }

        if let Some((op, kind)) = match_operator(&trimmed[i..]) {
            let end = i + op.len();
            items.push(Item {
                kind,
                text: &trimmed[i..end],
                ws_before,
            });
            i = end;
            ws_before = false;
            continue;
        }

        let ch_len = if b.is_ascii() {
            1
        } else {
            trimmed[i..].chars().next().map_or(1, char::len_utf8)
        };
        items.push(Item {
            kind: ItemKind::Atom,
            text: &trimmed[i..i + ch_len],
            ws_before,
        });
        i += ch_len;
        ws_before = false;
    }

    items
}

fn scan_block_comment_fragment(s: &str, start: usize, comment_depth: &mut usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() && *comment_depth > 0 {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            *comment_depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            *comment_depth -= 1;
            i += 2;
        } else if bytes[i].is_ascii() {
            i += 1;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    i
}

fn scan_char_literal(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    if bytes.get(i) != Some(&b'\'') {
        return start;
    }
    i += 1;

    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escape {
            escape = false;
            if b.is_ascii() {
                i += 1;
            } else {
                i += s[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        if b == b'\\' {
            escape = true;
            i += 1;
        } else if b == b'\'' {
            i += 1;
            break;
        } else if b.is_ascii() {
            i += 1;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    i
}

fn scan_string_literal(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let mut i = start;
    if bytes.get(i) == Some(&b'f') && bytes.get(i + 1) == Some(&b'"') {
        i += 2;
    } else if bytes.get(i) == Some(&b'"') {
        i += 1;
    } else {
        return start;
    }

    let mut escape = false;
    while i < bytes.len() {
        let b = bytes[i];
        if escape {
            escape = false;
            if b.is_ascii() {
                i += 1;
            } else {
                i += s[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        if b == b'\\' {
            escape = true;
            i += 1;
        } else if b == b'"' {
            i += 1;
            break;
        } else if b.is_ascii() {
            i += 1;
        } else {
            i += s[i..].chars().next().map_or(1, char::len_utf8);
        }
    }
    i
}

fn match_operator(rest: &str) -> Option<(&'static str, ItemKind)> {
    const OPS: &[(&str, ItemKind)] = &[
        // 3-char operators (must precede 2-char prefixes)
        ("..=", ItemKind::OtherOp),
        ("...", ItemKind::OtherOp),
        ("<<=", ItemKind::OtherOp),
        (">>=", ItemKind::OtherOp),
        // 2-char operators (must precede 1-char prefixes)
        ("::", ItemKind::OtherOp),
        ("..", ItemKind::OtherOp),
        ("&&", ItemKind::OtherOp),
        ("||", ItemKind::OtherOp),
        ("<<", ItemKind::OtherOp),
        (">>", ItemKind::OtherOp),
        ("+=", ItemKind::OtherOp),
        ("-=", ItemKind::OtherOp),
        ("*=", ItemKind::OtherOp),
        ("/=", ItemKind::OtherOp),
        ("%=", ItemKind::OtherOp),
        ("->", ItemKind::SpacedOp),
        ("=>", ItemKind::SpacedOp),
        ("==", ItemKind::SpacedOp),
        ("!=", ItemKind::SpacedOp),
        ("<=", ItemKind::SpacedOp),
        (">=", ItemKind::SpacedOp),
        // 1-char punctuation/operators
        (",", ItemKind::Comma),
        (";", ItemKind::Semicolon),
        ("=", ItemKind::SpacedOp),
        ("{", ItemKind::OtherOp),
        ("}", ItemKind::OtherOp),
        ("[", ItemKind::OtherOp),
        ("]", ItemKind::OtherOp),
    ];
    OPS.iter().copied().find(|(op, _)| rest.starts_with(op))
}

fn write_items(out: &mut String, items: &[Item<'_>]) {
    for (idx, curr) in items.iter().enumerate() {
        if idx > 0 {
            let prev = &items[idx - 1];
            let need_space = if matches!(curr.kind, ItemKind::Comma | ItemKind::Semicolon) {
                false
            } else if matches!(curr.kind, ItemKind::LineComment | ItemKind::BlockComment) {
                curr.ws_before
            } else if curr.kind == ItemKind::SpacedOp || prev.kind == ItemKind::SpacedOp {
                true
            } else if prev.kind == ItemKind::Comma {
                if matches!(curr.text, ")" | "]" | "}") {
                    curr.ws_before
                } else {
                    true
                }
            } else {
                curr.ws_before
            };
            if need_space {
                out.push(' ');
            }
        }
        out.push_str(curr.text);
    }
}

fn count_leading_closes(items: &[Item<'_>]) -> usize {
    let mut closes = 0usize;
    for item in items {
        if item.kind == ItemKind::BlockComment {
            continue;
        }
        if item.kind == ItemKind::OtherOp && matches!(item.text, "}" | "]") {
            closes += 1;
        } else {
            break;
        }
    }
    closes
}

fn count_braces(items: &[Item<'_>]) -> (usize, usize) {
    let mut opens = 0usize;
    let mut closes = 0usize;
    for item in items {
        if item.kind == ItemKind::OtherOp {
            match item.text {
                "{" | "[" => opens += 1,
                "}" | "]" => closes += 1,
                _ => {}
            }
        }
    }
    (opens, closes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_formatter_preserves_operators_and_comments() {
        let src = "fn add(a: i32, b: i32) -> i32 {\n// comment == != && ||\nif a == b && a != 0 {\nreturn a + b;\n}\nreturn 0;\n}\n";
        let formatted = Formatter::new(FormatterConfig::default()).format(src);
        assert!(formatted.contains("-> i32"));
        assert!(formatted.contains("// comment == != && ||"));
        assert!(formatted.contains("    if a == b && a != 0 {"));
        assert!(formatted.contains("        return a + b;"));
    }

    #[test]
    fn test_formatter_modern_syntax_and_idempotency() {
        let src = "pub async fn fetch(s: &String) -> Result<i64, String> {\nlet n = str_parse_int(s)?;\nlet out = match Option<i64>::Some(n) {\nOption::Some(v) => v as i64,\nOption::None => 0,\n};\nreturn Result<i64, String>::Ok(out);\n}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice, "formatter must be idempotent");
        assert!(once.contains("    let n = str_parse_int(s)?;"));
        assert!(once.contains("        Option::Some(v) => v as i64,"));
        assert!(once.contains("    return Result<i64, String>::Ok(out);"));
    }

    #[test]
    fn test_formatter_fstrings_and_idempotency() {
        let src = "fn greet(name: str, a: i32, b: i32) -> String {\nlet msg = f\"hello {name}, sum = {a + b}\";\nlet esc = f\"{{literal}} {a} // not comment\";\nif true {\nreturn msg;\n}\nreturn esc;\n}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice, "formatter must be idempotent for f-strings");
        assert!(once.contains("    let msg = f\"hello {name}, sum = {a + b}\";"));
        assert!(once.contains("    let esc = f\"{{literal}} {a} // not comment\";"));
        assert!(once.contains("        return msg;"));
        assert!(once.contains("    return esc;"));
    }

    #[test]
    fn test_formatter_tuples_and_idempotency() {
        let src = "fn make(x: i32, y: String) -> (i32, String) {\nlet single_ty: (i32,) = (x,);\nlet nested: ((i32, i32), i32) = ((1, 2), 3);\nlet deep = nested.0.1;\nlet (a, b) = (x, y);\nlet (mut c, _) = (single_ty.0, deep);\nlet mut (d, e): (i32, i32) = (1, 2);\nreturn (a + c + d + e, b);\n}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice, "formatter must be idempotent for tuples");
        assert!(once.contains("fn make(x: i32, y: String) -> (i32, String) {"));
        assert!(once.contains("    let single_ty: (i32,) = (x,);"));
        assert!(once.contains("    let deep = nested.0.1;"));
        assert!(once.contains("    let (a, b) = (x, y);"));
        assert!(once.contains("    let (mut c, _) = (single_ty.0, deep);"));
        assert!(once.contains("    let mut (d, e): (i32, i32) = (1, 2);"));
        assert!(once.contains("    return (a + c + d + e, b);"));
    }

    #[test]
    fn test_formatter_multiline_and_nested_block_comments() {
        let src = concat!(
            "fn demo() {\n",
            "/* outer {\n",
            "  /* inner }\n",
            "   * a=1,b=2 -> untouched\n",
            "   */\n",
            "  still outer {\n",
            "    */\n",
            "let x=1;\n",
            "/* inline { } */ if x==1 {\n",
            "return;\n",
            "}\n",
            "}\n",
        );
        let expected = concat!(
            "fn demo() {\n",
            "    /* outer {\n",
            "      /* inner }\n",
            "     * a=1,b=2 -> untouched\n",
            "     */\n",
            "      still outer {\n",
            "     */\n",
            "    let x = 1;\n",
            "    /* inline { } */ if x == 1 {\n",
            "        return;\n",
            "    }\n",
            "}\n",
        );
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, expected);
        assert_eq!(once, twice, "block comment formatting must be idempotent");
    }

    #[test]
    fn test_formatter_block_comment_closing_followed_by_code() {
        let src = "fn demo() {\n/* start\n * body\n */ let x=1;\nif x==1 {\nreturn;\n}\n}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice);
        assert!(once.contains("     */ let x = 1;\n"));
        assert!(once.contains("    if x == 1 {\n"));
        assert!(once.contains("        return;\n"));
    }

    #[test]
    fn test_formatter_line_and_doc_comments_preserved() {
        let src = "/// doc: a=1,b=2 { }   \nfn f() {   \n// raw: x=1,y=2 /* not block   \nlet x = 1;   // trailing   \n}\n";
        let expected = "/// doc: a=1,b=2 { }\nfn f() {\n    // raw: x=1,y=2 /* not block\n    let x = 1; // trailing\n}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, expected);
        assert_eq!(once, twice);
    }

    #[test]
    fn test_formatter_braces_and_escapes_in_strings_and_fstrings() {
        let src = concat!(
            "fn s(a: i32) -> String {\n",
            "let q = \"escaped \\\" { } /* not comment */ \\\\\";\n",
            "let b = \"tail backslash \\\\\";\n",
            "let f1 = f\"val={a},x=1,y=2 {{literal}} /* still string */\";\n",
            "let f2 = f\"quote \\\" {a} // not comment\";\n",
            "let ok = true;\n",
            "if ok {\n",
            "return f1;\n",
            "}\n",
            "return q;\n",
            "}\n",
        );
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice);
        assert!(once.contains("    let q = \"escaped \\\" { } /* not comment */ \\\\\";\n"));
        assert!(once.contains("    let b = \"tail backslash \\\\\";\n"));
        assert!(once.contains("    let f1 = f\"val={a},x=1,y=2 {{literal}} /* still string */\";\n"));
        assert!(once.contains("    let f2 = f\"quote \\\" {a} // not comment\";\n"));
        assert!(once.contains("    let ok = true;\n"));
        assert!(once.contains("        return f1;\n"));
    }

    #[test]
    fn test_formatter_blank_lines_and_eof_newline() {
        let src = "\n\nfn a() {}   \n\n\n\nfn b() {}\n\nfn c() {}   \n\n\n";
        let expected = "fn a() {}\n\nfn b() {}\n\nfn c() {}\n";
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, expected);
        assert_eq!(once, twice);

        // Missing trailing newline is added
        assert_eq!(fmt.format("fn main() {}"), "fn main() {}\n");

        // Empty or whitespace-only input produces empty string
        assert_eq!(fmt.format(""), "");
        assert_eq!(fmt.format("   \n\t\n  "), "");

        // Blank lines inside block comments are preserved
        let with_comment_blanks = "/*\nline 1\n\n\nline 2\n*/\n";
        let c_once = fmt.format(with_comment_blanks);
        let c_twice = fmt.format(&c_once);
        assert_eq!(c_once, "/*\nline 1\n\n\nline 2\n */\n");
        assert_eq!(c_once, c_twice);
    }

    #[test]
    fn test_formatter_safe_spacing_normalization() {
        let src = concat!(
            "fn calc(a: i32 ,b: i32)->Result<i32,String>{\n",
            "let mut x=a+1 ;\n",
            "x += 2;\n",
            "let y=-1;\n",
            "let z=1.0e-15;\n",
            "let r=&x;\n",
            "let f=|| 42;\n",
            "let flag=!false;\n",
            "for i in 0..10 {\n",
            "if i==0&&x!=y&&i<=5&&i>=0&&flag {\n",
            "let v=match Option<i32>::Some(i){\n",
            "Option::Some(n)=>n ,\n",
            "Option::None=>0,\n",
            "};\n",
            "x+=v;\n",
            "}\n",
            "}\n",
            "let range_incl = 0..=3;\n",
            "return Result<i32, String>::Ok(x);\n",
            "}\n",
        );
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice, "spacing normalization must be idempotent");
        assert!(once.contains("fn calc(a: i32, b: i32) -> Result<i32, String>{"));
        assert!(once.contains("    let mut x = a+1;"));
        assert!(once.contains("    x += 2;"));
        assert!(once.contains("    let y = -1;"));
        assert!(once.contains("    let z = 1.0e-15;"));
        assert!(once.contains("    let r = &x;"));
        assert!(once.contains("    let f = || 42;"));
        assert!(once.contains("    let flag = !false;"));
        assert!(once.contains("    for i in 0..10 {"));
        assert!(once.contains("        if i == 0&&x != y&&i <= 5&&i >= 0&&flag {"));
        assert!(once.contains("                Option::Some(n) => n,"));
        assert!(once.contains("                Option::None => 0,"));
        assert!(once.contains("    let range_incl = 0..=3;"));
        assert!(once.contains("    return Result<i32, String>::Ok(x);"));
    }

    #[test]
    fn test_formatter_tabs_config_and_idempotency() {
        let src = "fn demo() {\n/*\n * note\n */\nlet x=1;\n}\n";
        let fmt = Formatter::new(FormatterConfig {
            indent_size: 4,
            use_tabs: true,
        });
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, "fn demo() {\n\t/*\n\t * note\n\t */\n\tlet x = 1;\n}\n");
        assert_eq!(once, twice);
    }

    #[test]
    fn test_formatter_preserves_char_literals_and_idempotency() {
        let src = concat!(
            "fn demo(c: char) {\n",
            "let comma = ',';\n",
            "let open = '{';\n",
            "let close = '}';\n",
            "let sq = '\\'';\n",
            "let heart = '\\u{2764}';\n",
            "if c == ',' || c == '{' {\n",
            "loop {\n",
            "break;\n",
            "}\n",
            "}\n",
            "}\n",
        );
        let fmt = Formatter::new(FormatterConfig::default());
        let once = fmt.format(src);
        let twice = fmt.format(&once);
        assert_eq!(once, twice);
        assert!(once.contains("    let comma = ',';\n"));
        assert!(once.contains("    let open = '{';\n"));
        assert!(once.contains("    let close = '}';\n"));
        assert!(once.contains("    let sq = '\\'';\n"));
        assert!(once.contains("    let heart = '\\u{2764}';\n"));
        assert!(once.contains("    if c == ',' || c == '{' {\n"));
        assert!(once.contains("        loop {\n"));
        assert!(once.contains("            break;\n"));
        assert!(once.contains("        }\n"));
        assert!(once.contains("    }\n"));
        assert!(once.ends_with("}\n"));
    }
}
