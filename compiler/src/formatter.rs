//! Safe source formatter for U-Lang.
//!
//! Normalizes indentation and trailing whitespace while strictly preserving
//! strings, comments, and multi-character operators (`->`, `==`, `!=`, `<=`, `>=`, `&&`, `||`).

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

        for raw_line in source.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                out.push('\n');
                continue;
            }

            // Dedent leading closing braces/brackets before printing the line
            let leading_closes = trimmed.chars().take_while(|&c| c == '}' || c == ']').count();
            let line_indent = indent_level.saturating_sub(leading_closes);
            self.write_indent(&mut out, line_indent);
            out.push_str(trimmed);
            out.push('\n');

            // Update brace/bracket depth while ignoring strings and comments
            let (opens, closes) = count_braces_outside_strings_and_comments(trimmed);
            indent_level = indent_level.saturating_add(opens).saturating_sub(closes);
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

fn count_braces_outside_strings_and_comments(line: &str) -> (usize, usize) {
    let mut opens = 0usize;
    let mut closes = 0usize;
    let mut in_string = false;
    let mut escape = false;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break; // rest of line is comment
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => opens += 1,
            '}' | ']' => closes += 1,
            _ => {}
        }
        i += 1;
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
}
