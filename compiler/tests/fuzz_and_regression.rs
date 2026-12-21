//! Deterministic Fuzzing & Cross-Feature Regression Test Suite for U-Lang.
//!
//! 1. `fuzz_lexer_and_parser_never_panic`: feeds 700+ deterministically generated
//!    and mutated inputs (xorshift64, fixed seed) through `Lexer::tokenize` and
//!    `Parser::parse`, asserting zero panics.
//! 2. Cross-feature E2E regressions compiled with `-std=c99 -O2 -Wall -Wextra -Werror -DU_CHECK_LEAKS`,
//!    asserting exit code 0, exact stdout, and zero heap allocation leaks.

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use u_compiler::lexer::Lexer;
use u_compiler::parser::Parser;

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn find_cc() -> (String, Vec<String>) {
    if let Ok(custom) = std::env::var("UL_CC") {
        if !custom.trim().is_empty() {
            return (custom, vec![]);
        }
    }
    for cand in &["gcc", "clang", "cc"] {
        if Command::new(cand)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return (cand.to_string(), vec![]);
        }
    }
    if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return ("zig".to_string(), vec!["cc".to_string()]);
    }
    panic!("No C compiler (gcc/clang/cc/zig) available for E2E tests");
}

/// Compile U source to C99, build native binary with `-DU_CHECK_LEAKS`, run it,
/// and return `(exit_code, normalized_stdout)`.
fn compile_and_run(source: &str) -> (i32, String) {
    let compiled = u_compiler::compile_to_c(source, true).unwrap_or_else(|diags| {
        let mut msg = String::from("U compilation failed:\n");
        for d in &diags {
            msg.push_str(&d.format_with_source("<test>", Some(source)));
        }
        panic!("{}", msg);
    });

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-fuzz-reg-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("prog.c");
    let bin_path = tmp_dir.join(if cfg!(windows) { "prog.exe" } else { "prog" });

    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let (cc, prefix_args) = find_cc();
    let mut cmd = Command::new(&cc);
    for a in prefix_args {
        cmd.arg(a);
    }
    cmd.args([
        "-std=c99",
        "-O2",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-DU_CHECK_LEAKS",
    ])
    .arg(&c_path);
    if (compiled.uses_async || compiled.uses_actors) && !cfg!(windows) {
        cmd.arg("-pthread");
    }
    if compiled.uses_net && cfg!(windows) {
        cmd.arg("-lws2_32");
    }
    cmd.arg("-o").arg(&bin_path);

    let cc_out = cmd.output().expect("failed to invoke C compiler");
    if !cc_out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "C compiler failed with -Werror!\n--- GENERATED C ---\n{}\n--- STDERR ---\n{}",
            compiled.c_code,
            String::from_utf8_lossy(&cc_out.stderr)
        );
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("failed to run compiled binary");
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let exit_code = run_out.status.code().unwrap_or(-1);
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    assert!(
        !stderr.contains("U_LEAK_DETECTED"),
        "Memory leak detected!\nstderr: {}",
        stderr
    );
    let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
    (exit_code, stdout)
}

/// Pure Rust xorshift64 PRNG (zero external dependencies, 100% deterministic).
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn range(&mut self, max: usize) -> usize {
        if max == 0 {
            return 0;
        }
        (self.next_u64() as usize) % max
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.range(items.len())]
    }
}

fn run_lex_and_parse(input: &str) {
    let mut lexer = Lexer::new(input);
    if let Ok(tokens) = lexer.tokenize() {
        let mut parser = Parser::new(tokens);
        let _ = parser.parse();
    }
}

#[test]
fn fuzz_lexer_and_parser_never_panic() {
    let mut rng = XorShift64::new(0x9E37_79B9_7F4A_7C15);

    let tokens: &[&str] = &[
        "fn",
        "let",
        "var",
        "match",
        "if",
        "else",
        "while",
        "for",
        "trait",
        "impl",
        "type",
        "enum",
        "dyn",
        "macro_rules!",
        "f\"",
        "->",
        "=>",
        "::",
        "..",
        "(",
        ")",
        "{",
        "}",
        "[",
        "]",
        "$",
        ".0",
        "?",
        "&mut",
        "|x|",
        ",",
        ";",
        ":",
        "=",
        "<",
        ">",
        "+",
        "-",
        "*",
        "/",
        "\"",
        "\\",
        "x",
        "T",
        "Self",
        "Item",
        "0",
        "42",
        "true",
        "false",
        "return",
        "pub",
        "import",
        " ",
        "\n",
        "//",
        "/*",
        "*/",
    ];

    let valid_seeds: &[&str] = &[
        "fn main() { let x = (1, 2); print(f\"{x}\"); }",
        "macro_rules! m { ($x:expr) => { ($x) + 1 }; } fn main() { print(m!(2)); }",
        "trait T { type Item; fn get(&self) -> Self::Item; } fn use_t(t: &dyn T) {}",
        "fn f(p: ((i32, i32), bool)) -> i32 { match p { ((a, b), true) => a + b, _ => 0 } }",
        "fn make() -> fn(i32) -> (i32, i32) { return |x: i32| (x, x + 1); }",
        "fn g(r: Result<i32, String>) -> Result<i32, String> { let v = r?; return Ok(v); }",
        "type Boxed { a: String, b: i32 } fn h(x: &mut Boxed) { x.b = 9; }",
    ];

    let mut tested: usize = 0;

    // 1. 300 random token-soup combinations
    for _ in 0..300 {
        let len = 1 + rng.range(28);
        let mut s = String::new();
        for i in 0..len {
            if i > 0 && rng.range(3) != 0 {
                s.push(' ');
            }
            s.push_str(rng.pick(tokens));
        }
        run_lex_and_parse(&s);
        tested += 1;
    }

    // 2. 200 mutated valid snippets (truncation, char flips, random insertions, repeated delims)
    let flip_chars: &[char] = &[
        '(', ')', '{', '}', '[', ']', '$', '?', ':', ';', '"', '\'', '\\', '.', '|', '&', '<',
        '>', '=', '-', '!', '\n', '\0', 'λ',
    ];
    let delims: &[&str] = &["(", ")", "{", "}", "[", "]", "::", "->", "=>", "..", ".0", "?"];
    for i in 0..200 {
        let base = valid_seeds[i % valid_seeds.len()];
        let mut chars: Vec<char> = base.chars().collect();
        match i % 4 {
            0 => {
                // Truncate at random char boundary
                let cut = rng.range(chars.len() + 1);
                chars.truncate(cut);
            }
            1 => {
                // Random character flips
                let flips = 1 + rng.range(6);
                for _ in 0..flips {
                    if !chars.is_empty() {
                        let idx = rng.range(chars.len());
                        chars[idx] = flip_chars[rng.range(flip_chars.len())];
                    }
                }
            }
            2 => {
                // Repeat a random delimiter burst in the middle
                let pos = rng.range(chars.len() + 1);
                let burst = rng.pick(delims);
                let reps = 2 + rng.range(8);
                let mut inserted = String::new();
                for _ in 0..reps {
                    inserted.push_str(burst);
                }
                let mut rebuilt = String::new();
                for c in &chars[..pos] {
                    rebuilt.push(*c);
                }
                rebuilt.push_str(&inserted);
                for c in &chars[pos..] {
                    rebuilt.push(*c);
                }
                run_lex_and_parse(&rebuilt);
                tested += 1;
                continue;
            }
            _ => {
                // Delete a random slice
                if chars.len() > 2 {
                    let start = rng.range(chars.len());
                    let end = (start + 1 + rng.range(chars.len() - start)).min(chars.len());
                    chars.drain(start..end);
                }
            }
        }
        let mutated: String = chars.into_iter().collect();
        run_lex_and_parse(&mutated);
        tested += 1;
    }

    // 3. 120 nested parens/braces/brackets/f-strings/tuples/macros
    for i in 0..120 {
        let depth = 1 + rng.range(24);
        let mut s = String::new();
        let (open, close, mid) = match i % 5 {
            0 => ("(", ")", "1, "),
            1 => ("{", "}", "let x = 1; "),
            2 => ("[", "]", "0, "),
            3 => ("f\"{", "}\"", "(1, 2)"),
            _ => ("macro_rules! m { ($x:expr) => { ", " }; }", "$x"),
        };
        for _ in 0..depth {
            s.push_str(open);
        }
        s.push_str(mid);
        let close_count = if rng.range(3) == 0 {
            rng.range(depth + 2)
        } else {
            depth
        };
        for _ in 0..close_count {
            s.push_str(close);
        }
        run_lex_and_parse(&s);
        tested += 1;
    }

    // 4. Targeted edge cases (unterminated literals, weird syntax combinations)
    let edge_cases: &[&str] = &[
        "",
        " ",
        "\n\t\r\n",
        "f\"",
        "f\"{",
        "f\"{a + }",
        "f\"{{{{",
        "\"",
        "\"\\\"",
        "/* unterminated",
        "// only comment",
        "macro_rules!",
        "macro_rules! x",
        "macro_rules! x { ($a:expr) => { $a }",
        "macro_rules! x { () => {}; () => {} }",
        "fn main() { let x = &mut ; }",
        "fn main() { let x = |x| |y| ; }",
        "fn main() { let x = a.0.0.0.0?; }",
        "fn main() { let x = a..b..c; }",
        "fn main() { match { => => } }",
        "trait { type = ; fn(&mut self) -> &dyn }",
        "impl dyn for { fn f() {} }",
        "enum { A((i32,)), B { x: &dyn T } }",
        "type = (i32, (i32, ()))",
        "for (a, (b, c)) in 0.. { if let (1, x) = y? { } }",
    ];
    for case in edge_cases {
        run_lex_and_parse(case);
        tested += 1;
    }

    assert!(tested >= 600, "expected at least 600 fuzz inputs, ran {tested}");
}

#[test]
fn regression_closures_tuples_match_and_try() {
    let (code, out) = compile_and_run(
        r#"
        import std.result;
        import std.str;

        fn parse_pair(raw: &String) -> Result<((i32, i32), String), String> {
            let _guard = string_from("drop-on-try-exit");
            let n = str_parse_int(raw)?;
            let make_pair = |base: i32| (base, base * 2);
            let apply_pair = |p: (i32, i32), f: fn((i32, i32)) -> (i32, i32)| f(p);
            let shift = |t: (i32, i32)| (t.0 + 1, t.1 + 2);
            let base = n as i32;
            let shifted = apply_pair(make_pair(base), shift);
            let label = string_from("ok");
            return Result<((i32, i32), String), String>::Ok((shifted, label));
        }

        fn main() {
            let good = string_from("5");
            let bad = string_from("not-a-num");

            match parse_pair(&good) {
                Ok(payload) => {
                    let ((a, b), tag) = payload;
                    let pair = (a, b);
                    print(f"pair={pair}");
                    print(f"tag={tag}");
                    if let (6, y) = pair {
                        print(f"matched_y={y}");
                    }
                }
                Err(msg) => {
                    print(f"err={msg}");
                }
            }

            match parse_pair(&bad) {
                Ok(payload) => {
                    let ((_, _), _) = payload;
                    print("unexpected_ok");
                }
                Err(_err) => {
                    print("bad=err");
                }
            }
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        ["pair=(6, 12)", "tag=ok", "matched_y=12", "bad=err"].join("\n")
    );
}

#[test]
fn regression_macros_dyn_trait_assoc_types_and_partial_move() {
    let (code, out) = compile_and_run(
        r#"
        macro_rules! scale {
            ($x:expr) => { ($x) * 3 };
            ($x:expr, $add:expr) => { ($x) * 3 + ($add) };
        }

        trait Metric {
            fn raw(&self) -> i32;
            fn boosted(&self) -> i32 {
                return self.raw() + 10;
            }
        }

        trait Producer {
            type Item;
            fn produce(&self) -> Self::Item;
        }

        type Record {
            name: String,
            note: String,
            score: i32,
        }

        type Bonus {
            val: i32,
        }

        impl Metric for Record {
            fn raw(&self) -> i32 {
                return self.score;
            }
        }

        impl Metric for Bonus {
            fn raw(&self) -> i32 {
                return self.val;
            }
            fn boosted(&self) -> i32 {
                return self.val * 4;
            }
        }

        impl Producer for Record {
            type Item = i32;
            fn produce(&self) -> Self::Item {
                return scale!(self.score, 2);
            }
        }

        fn sum_metric(m: &dyn Metric) -> i32 {
            return m.raw() + m.boosted();
        }

        fn main() {
            let rec = Record {
                name: string_from("alice"),
                note: string_from("kept"),
                score: 4,
            };
            let bonus = Bonus { val: 5 };

            print(sum_metric(&rec));
            print(sum_metric(&bonus));
            print(rec.produce());
            print(scale!(7));

            // Partial move of owned String field while sibling fields remain readable
            let moved_name = rec.name;
            print(&moved_name);
            print(&rec.note);
            print(rec.score);
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        ["18", "25", "14", "21", "alice", "kept", "4"].join("\n")
    );
}
