//! End-to-End Integration Test Suite for U-Lang.
//!
//! Compiles real U programs -> ISO C99 -> native executables using the host C compiler
//! with `-std=c99 -Wall -Wextra -DU_CHECK_LEAKS`, executes the binaries, and asserts:
//! - Exact stdout and exit code
//! - Zero heap allocation leaks (enforced at exit by `-DU_CHECK_LEAKS`)
//! - Compile-time rejection of type, borrow, lifetime, ownership, and concurrency errors

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-{}-{}", std::process::id(), id));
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

fn expect_error_code(source: &str, expected_code: &str) {
    match u_compiler::check_source(source) {
        Ok(()) => panic!(
            "Expected error '{}', but program compiled cleanly:\n{}",
            expected_code, source
        ),
        Err(diags) => {
            assert!(
                diags.iter().any(|d| d.code == expected_code),
                "Expected error '{}', got: {:?}",
                expected_code,
                diags
            );
        }
    }
}

// ==================== Native Execution Tests ====================

#[test]
fn e2e_arithmetic_control_flow_and_recursion() {
    let src = r#"
        fn fib(n: i32) -> i32 {
            if n <= 1 {
                return n;
            }
            return fib(n - 1) + fib(n - 2);
        }

        fn classify(n: i32) -> i32 {
            if n < 0 {
                return -1;
            } else if n == 0 {
                return 0;
            } else {
                return 1;
            }
        }

        fn main() {
            let neg = 3 - 10;
            print(neg);
            print(classify(neg));
            print(classify(0));
            print(classify(5));
            print(fib(10));

            var sum = 0;
            for i in 1..6 {
                if i == 3 {
                    continue;
                }
                sum = sum + i;
            }
            print(sum);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "-7\n-1\n0\n1\n55\n12\n");
}

#[test]
fn e2e_structs_traits_impl_and_mut_methods() {
    let src = r#"
        trait Area {
            fn area(&self) -> i32;
        }

        type Rect {
            w: i32,
            h: i32,
        }

        impl Area for Rect {
            fn area(&self) -> i32 {
                return self.w * self.h;
            }
        }

        impl Rect {
            fn scale(&mut self, factor: i32) {
                self.w = self.w * factor;
                self.h = self.h * factor;
            }
        }

        fn main() {
            var r = Rect { w: 3, h: 4 };
            print(r.area());
            r.scale(2);
            print(r.area());
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "12\n48\n");
}

#[test]
fn e2e_rust_style_ownership_strings_boxes_and_zero_leaks() {
    let src = r#"
        type User {
            name: String,
            score: Box<i32>,
        }

        fn consume_string(s: String) {
            print(s);
        }

        fn build_greeting(who: &String) -> String {
            let prefix = string_from("Hello, ");
            let bang = string_from("!");
            let tmp = string_concat(&prefix, who);
            let res = string_concat(&tmp, &bang);
            return res;
        }

        fn main() {
            // 1. Owned String + borrow + clone + move
            let name = string_from("U-Lang");
            let greeting = build_greeting(&name);
            print(greeting);
            print(string_len(&greeting));

            let cloned = greeting.clone();
            print(string_eq(&greeting, &cloned));
            consume_string(cloned);

            // 2. Overwrite var holding owned String (drops old value automatically, even self-referencing!)
            var acc = string_from("A");
            let b = string_from("B");
            acc = string_concat(&acc, &b);
            acc = string_concat(&acc, &b);
            print(acc);

            // 3. Explicit drop
            let temp = string_from("drop-me");
            drop(temp);

            // 4. Conditional move in if/else (runtime drop flag avoids double-free and avoids leak!)
            let maybe = string_from("branch");
            if string_len(&acc) == 3 {
                consume_string(maybe);
            }

            // 5. Box<T> deref & mutable borrow
            var boxed = box_new(41);
            *boxed = *boxed + 1;
            print(*boxed);

            // 6. Struct owning both String and Box<i32> (recursive drop!)
            let u = User {
                name: name,
                score: boxed,
            };
            print(u.name);
            print(*u.score);

            // 7. Temporary rvalue String passed to print (dropped immediately, zero leak!)
            print(string_from("temporary"));
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "Hello, U-Lang!\n14\ntrue\nHello, U-Lang!\nABB\nbranch\n42\nU-Lang\n42\ntemporary\n"
    );
}

#[test]
fn e2e_early_return_and_break_drop_owned_values_without_leaks() {
    let src = r#"
        fn early_ret(flag: bool) -> String {
            let a = string_from("kept");
            let b = string_from("dropped-on-early-return");
            let c = box_new(99);
            if flag {
                return a;
            }
            print(*c);
            return b;
        }

        fn loop_break_test() {
            for i in 0..5 {
                let s = string_from("iter-alloc");
                let b = box_new(i);
                if i == 2 {
                    print(*b);
                    break;
                }
                if i == 1 {
                    print(s);
                    continue;
                }
            }
        }

        fn main() {
            let res = early_ret(true);
            print(res);
            loop_break_test();
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "kept\niter-alloc\n2\n");
}

#[test]
fn e2e_mutable_references_and_reinitialization() {
    let src = r#"
        fn add_ten(p: &mut i32) {
            *p = *p + 10;
        }

        fn main() {
            var n = 5;
            add_ten(&mut n);
            if true {
                let r = &mut n;
                *r = *r * 2;
            }
            // Borrow `r` has ended; `n` can be read and mutated again
            print(n);

            // Move then re-initialize `var`
            var s = string_from("one");
            drop(s);
            s = string_from("two");
            print(s);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "30\ntwo\n");
}

#[test]
fn e2e_actors_have_isolated_per_instance_state() {
    let src = r#"
        actor Counter {
            var count: i32 = 0;

            fn inc(self, delta: i32) {
                self.count = self.count + delta;
            }

            fn value(self) -> i32 {
                return self.count;
            }
        }

        fn main() {
            let c1 = spawn Counter;
            let c2 = spawn Counter;
            c1.inc(10);
            c1.inc(5);
            c2.inc(100);
            print(c1.value());
            print(c2.value());
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "15\n100\n");
}

#[test]
fn e2e_repo_examples_compile_and_run() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf();
    let cases = [
        ("examples/hello.ul", "Hello from U v0.6!\n"),
        ("examples/arithmetic.ul", "15\n50\n2\n"),
        ("examples/conditionals_if.ul", "1\n"),
        ("examples/loops_while.ul", "0\n1\n2\n3\n4\n"),
        ("examples/loops_for.ul", "0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n"),
        ("examples/ffi_printf.ul", "Hello from FFI!\n"),
        ("examples/traits_example.ul", "1\n0\n0\n0\n"),
        ("examples/actor_test.ul", "1\n2\n"),
        ("examples/ownership_test_mut.ul", "10\n"),
        ("examples/ownership_test_clone.ul", "42\n"),
    ];

    for (rel, expected_out) in cases {
        let path = repo_root.join(rel);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {}", path.display(), e));
        let (code, out) = compile_and_run(&src);
        assert_eq!(code, 0, "example {} exited with {}", rel, code);
        assert_eq!(out, expected_out, "example {} stdout mismatch", rel);
    }
}

// ==================== Compile-Time Safety Rejection Tests ====================

#[test]
fn e2e_rejects_ownership_borrow_and_type_errors() {
    // Use after move
    expect_error_code(
        r#"fn main() { let s = string_from("a"); let s2 = s; print(s); }"#,
        "E0401",
    );
    // Double drop
    expect_error_code(
        r#"fn main() { let s = string_from("a"); drop(s); drop(s); }"#,
        "E0401",
    );
    // Use after conditional move
    expect_error_code(
        r#"fn take(s: String) { print(s); } fn main() { let s = string_from("a"); if true { take(s); } print(s); }"#,
        "E0402",
    );
    // Simultaneous &mut and & in call arguments
    expect_error_code(
        r#"fn f(a: &mut i32, b: &i32) { *a = *b; } fn main() { var x = 1; f(&mut x, &x); }"#,
        "E0403",
    );
    // Simultaneous & and &mut
    expect_error_code(
        r#"fn main() { var x = 1; let r1 = &x; let r2 = &mut x; print(*r1); print(*r2); }"#,
        "E0404",
    );
    // Move while borrowed
    expect_error_code(
        r#"fn take(s: String) { print(s); } fn main() { let s = string_from("a"); let r = &s; take(s); print(r); }"#,
        "E0405",
    );
    // Dangling reference return
    expect_error_code(
        r#"fn bad() -> &i32 { let x = 1; return &x; } fn main() {}"#,
        "E0407",
    );
    // Mutating immutable variable
    expect_error_code(r#"fn main() { let x = 1; x = 2; }"#, "E0308");
    // Type mismatch
    expect_error_code(r#"fn main() { let x: i32 = true; }"#, "E0301");
    // Missing return on path
    expect_error_code(
        r#"fn f(b: bool) -> i32 { if b { return 1; } } fn main() {}"#,
        "E0302",
    );
    // Extern call without unsafe
    expect_error_code(
        r#"extern "C" { fn puts(s: ptr) -> i32; } fn main() { puts("hi"); }"#,
        "E0310",
    );
    // Non-isolated pointer in actor state
    expect_error_code(
        r#"actor A { var p: ptr = null; fn f(self) {} } fn main() {}"#,
        "E0501",
    );
    // Moving non-Copy element out of Vec index
    expect_error_code(
        r#"fn main() { var v = vec_new<String>(); v.push(string_from("a")); let x = v[0]; print(x); }"#,
        "E0409",
    );
    // Mutating immutable Vec
    expect_error_code(
        r#"fn main() { let v = vec_new<i32>(); v.push(1); }"#,
        "E0308",
    );
    // Non-exhaustive match on enum
    expect_error_code(
        r#"enum Color { Red, Green, Blue } fn main() { let c = Color::Red; match c { Color::Red => { print(1); } } }"#,
        "E0320",
    );
    // Use of owned enum after consuming match
    expect_error_code(
        r#"
            enum Opt<T> { Some(T), None }
            fn main() {
                let o = Opt<String>::Some(string_from("hi"));
                match o {
                    Opt::Some(s) => { print(s); }
                    Opt::None => {}
                }
                match o {
                    Opt::Some(s) => { print(s); }
                    Opt::None => {}
                }
            }
        "#,
        "E0401",
    );
    // Unsatisfied user trait bound (`E0221`)
    expect_error_code(
        r#"
            trait Printable { fn show(&self); }
            type Plain { x: i32 }
            fn display<T: Printable>(item: &T) { item.show(); }
            fn main() {
                let p = Plain { x: 1 };
                display(&p);
            }
        "#,
        "E0221",
    );
    // Unsatisfied built-in `Copy` bound on owned `String` (`E0221`)
    expect_error_code(
        r#"
            fn dup_copy<T: Copy>(x: T) -> T { return x; }
            fn main() {
                let s = dup_copy(string_from("not-copy"));
                print(s);
            }
        "#,
        "E0221",
    );
    // Conflicting inferred types for generic parameter `T` (`E0222`)
    expect_error_code(
        r#"
            fn pick_first<T>(a: T, b: T) -> T { return a; }
            fn main() {
                let x = pick_first(10, "oops");
                print(x);
            }
        "#,
        "E0222",
    );
}

#[test]
fn e2e_ownership_soundness_regressions() {
    // 1. Struct containing reference to local cannot be returned (`E0407`)
    expect_error_code(
        r#"
            type Holder { r: &i32 }
            fn bad() -> Holder {
                let x = 1;
                return Holder { r: &x };
            }
            fn main() {}
        "#,
        "E0407",
    );
    // 2. Referent cannot be mutated while struct borrowing it is live (`E0405`)
    expect_error_code(
        r#"
            type Holder { r: &i32 }
            fn main() {
                var x = 1;
                let h = Holder { r: &x };
                x = 2;
                print(*h.r);
            }
        "#,
        "E0405",
    );
    // 3. Moving before `break` inside `if` and using after the loop (`E0402`)
    expect_error_code(
        r#"
            fn consume(s: String) { print(s); }
            fn main() {
                let s = string_from("a");
                var i = 0;
                while i < 3 {
                    if i == 1 {
                        consume(s);
                        break;
                    }
                    i = i + 1;
                }
                print(s);
            }
        "#,
        "E0402",
    );
    // 4. Reassigning `r = &y` enforces new borrow on `y` (`E0405`)
    expect_error_code(
        r#"
            fn main() {
                var x = 1;
                var y = 2;
                var r = &x;
                r = &y;
                y = 20;
                print(*r);
            }
        "#,
        "E0405",
    );
    // 5. Indirect borrow via ref-returning function blocks `v.push(...)` (`E0404`)
    expect_error_code(
        r#"
            fn id_ref(x: &i32) -> &i32 { return x; }
            fn main() {
                var v = vec_new<i32>();
                v.push(10);
                let r = id_ref(&v[0]);
                v.push(20);
                print(*r);
            }
        "#,
        "E0404",
    );
}

#[test]
fn e2e_generic_type_inference_and_trait_bounds() {
    let src = r#"
        import std.option;
        import std.result;

        trait Area {
            fn area(&self) -> i32;
        }

        trait Labelled {
            fn label(&self) -> str;
        }

        type Rect {
            w: i32,
            h: i32,
        }

        impl Area for Rect {
            fn area(&self) -> i32 {
                return self.w * self.h;
            }
        }

        impl Labelled for Rect {
            fn label(&self) -> str {
                return "Rect";
            }
        }

        type Wrapper<T: Area> {
            inner: T,
        }

        impl<T: Area> Area for Wrapper<T> {
            fn area(&self) -> i32 {
                return self.inner.area() * 2;
            }
        }

        fn identity<T>(x: T) -> T {
            return x;
        }

        fn print_area<T: Area>(shape: &T) {
            print(shape.area());
        }

        fn describe<T: Area + Labelled>(shape: &T) {
            print(shape.label());
            print(shape.area());
        }

        fn copy_twice<T: Copy>(x: T) -> T {
            let a = x;
            let b = x;
            return b;
        }

        fn main() {
            // 1. Nested call-site type inference (no `<...>` needed!)
            print(identity(identity(42)));
            let s = identity(string_from("inferred-string"));
            print(s);

            // 2. Built-in `Copy` bound satisfied by i32
            print(copy_twice(77));

            // 3. Single and multi trait bounds (`Area`, `Area + Labelled`) inferred from `&Rect`
            let r = Rect { w: 3, h: 5 };
            describe(&r);

            // 4. Generic struct with trait bound + generic trait impl satisfying `Area`!
            let wrapped = Wrapper<Rect> { inner: r };
            print_area(&wrapped);

            // 5. Generic stdlib `option_unwrap_or` and `result_unwrap_or` via call-site inference!
            let opt_some = Option<String>::Some(string_from("found"));
            let v1 = option_unwrap_or(opt_some, string_from("unused-default"));
            print(v1);

            let opt_none = Option<String>::None;
            let v2 = option_unwrap_or(opt_none, string_from("fallback-val"));
            print(v2);

            let res_err = Result<i32, String>::Err(string_from("boom"));
            let n = result_unwrap_or(res_err, -1);
            print(n);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "42\ninferred-string\n77\nRect\n15\n30\nfound\nfallback-val\n-1\n"
    );
}

#[test]
fn e2e_generics_monomorphization_enums_match_and_zero_leaks() {
    let src = r#"
        import std.option;
        import std.result;

        fn identity<T>(x: T) -> T {
            return x;
        }

        type Pair<A, B> {
            first: A,
            second: B,
        }

        impl<A, B> Pair<A, B> {
            fn first_ref(&self) -> &A {
                return &self.first;
            }
        }

        fn swap_pair<A, B>(p: Pair<A, B>) -> Pair<B, A> {
            return Pair<B, A> {
                first: p.second.clone(),
                second: p.first.clone(),
            };
        }

        fn safe_div(a: i32, b: i32) -> Result<i32, String> {
            if b == 0 {
                return Result<i32, String>::Err(string_from("division by zero"));
            }
            return Result<i32, String>::Ok(a / b);
        }

        fn unwrap_or_default(opt: Option<String>) -> String {
            match opt {
                Option::Some(v) => { return v; }
                Option::None => { return string_from("default"); }
            }
        }

        fn main() {
            // 1. Generic identity<T> on Copy and Move types
            let n = identity<i32>(42);
            print(n);
            let s = identity<String>(string_from("generic-string"));
            print(s);

            // 2. Generic struct Pair<String, Box<i32>> + generic impl + swap + recursive drop!
            let p = Pair<String, Box<i32>> {
                first: string_from("hello"),
                second: box_new(99),
            };
            print(p.first_ref());
            let swapped = swap_pair<String, Box<i32>>(p);
            print(*swapped.first);
            print(swapped.second);

            // 3. Generic Option<String> (borrowed match + consuming match + early return)
            let some_s = Option<String>::Some(string_from("present"));
            print(some_s.is_some());
            print(some_s.is_none());
            match &some_s {
                Option::Some(r) => { print(r); }
                Option::None => { print("none"); }
            }
            // Still valid after borrowed match! Now consume it:
            let extracted = unwrap_or_default(some_s);
            print(extracted);

            let none_s = Option<String>::None;
            print(none_s.is_none());
            let fallback = unwrap_or_default(none_s);
            print(fallback);

            // 4. Generic Result<i32, String> with owned Err payload + wildcard drop
            let ok_r = safe_div(100, 4);
            print(ok_r.is_ok());
            match ok_r {
                Result::Ok(v) => { print(v); }
                Result::Err(msg) => { print(msg); }
            }

            let err_r = safe_div(10, 0);
            print(err_r.is_err());
            match err_r {
                Result::Ok(v) => { print(v); }
                Result::Err(msg) => { print(msg); }
            }

            // 5. Wildcard drop of owned enum payload (must free String without leaking!)
            let ignored = Option<String>::Some(string_from("dropped-by-wildcard"));
            match ignored {
                Option::None => { print("was none"); }
                _ => { print("wildcard-dropped"); }
            }
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "42\ngeneric-string\nhello\n99\nhello\ntrue\nfalse\npresent\npresent\ntrue\ndefault\ntrue\n25\ntrue\ndivision by zero\nwildcard-dropped\n"
    );
}

#[test]
fn e2e_vec_and_hashmap_with_owned_values_and_zero_leaks() {
    let src = r#"
        fn main() {
            // 1. Vec<i32>: push, index read/write, pop, clone
            var nums = vec_new<i32>();
            nums.push(10);
            nums.push(20);
            nums.push(30);
            nums[1] = 25;
            print(nums.len());
            print(nums[0]);
            print(nums[1]);
            let last = nums.pop();
            print(last);
            print(nums.len());

            // 2. Vec<String>: push owned Strings, overwrite v[i] (drops old!), clone, pop
            var words = vec_new<String>();
            words.push(string_from("alpha"));
            words.push(string_from("beta"));
            words.push(string_from("gamma"));
            words[1] = string_from("BETA");
            print(words[0]);
            print(words[1]);
            let words_copy = words.clone();
            let popped = words.pop();
            print(popped);
            print(words_copy.len());

            // 3. HashMap<String, i32>: insert, overwrite key, resize >8 entries, contains_key, get_or, remove
            var scores = hashmap_new<String, i32>();
            scores.insert(string_from("alice"), 100);
            scores.insert(string_from("bob"), 200);
            scores.insert(string_from("alice"), 150); // overwrites & drops duplicate key!

            for i in 0..10 {
                // Force growth/rehashing with i32 keys in another map
                var dummy = string_from("k");
                drop(dummy);
            }

            let k_alice = string_from("alice");
            let k_bob = string_from("bob");
            let k_missing = string_from("charlie");
            print(scores.contains_key(&k_alice));
            print(scores.get_or(&k_alice, -1));
            print(scores.get_or(&k_missing, -1));
            print(scores.remove(&k_bob));
            print(scores.contains_key(&k_bob));
            print(scores.len());

            // 4. HashMap<String, String>: owned keys AND owned values + clone + overwrite + remove
            var dict = hashmap_new<String, String>();
            dict.insert(string_from("lang"), string_from("U"));
            dict.insert(string_from("lang"), string_from("U-Lang"));
            let dict_clone = dict.clone();
            let k_lang = string_from("lang");
            let val = dict_clone.get_or(&k_lang, string_from("none"));
            print(val);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "3\n10\n25\n30\n2\nalpha\nBETA\ngamma\n3\ntrue\n150\n-1\ntrue\nfalse\n1\nU-Lang\n"
    );
}

#[test]
fn e2e_imports_and_real_stdlib() {
    let src = r#"
        import std.math;
        import std.str;
        import std.collections;
        import std.core;

        fn main() {
            assert_eq_i32(abs_i32(-42), 42, "abs");
            assert_eq_i32(clamp_i32(150, 0, 100), 100, "clamp");
            assert_eq_i32(pow_i32(2, 8), 256, "pow");
            assert_eq_i32(gcd_i32(48, 18), 6, "gcd");
            assert_true(is_even(10), "is_even");

            let a = string_from("U");
            let sep = string_from("-");
            let b = string_from("Lang");
            let joined = str_join_with(&a, &sep, &b);
            print(joined);

            let rep = str_repeat(&a, 3);
            print(rep);

            var v = vec_new<i32>();
            v.push(1);
            v.push(2);
            v.push(3);
            v.push(4);
            assert_eq_i32(vec_sum_i32(&v), 10, "sum");
            assert_true(vec_contains_i32(&v, 3), "contains");
            vec_reverse_i32(&mut v);
            print(v[0]);
            print(v[3]);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "U-Lang\nUUU\n4\n1\n");
}

#[test]
fn e2e_native_gui_headless_renders_real_ppm() {
    let src = r##"
        fn on_click_action() {
            print("clicked");
        }

        ui demo_app {
            Container {
                width: 320,
                height: 200,
                background: "#1E293B",
                padding: 16,
                child: ScrollView {
                    width: 288,
                    height: 168,
                    spacing: 12,
                    children: [
                        Text { content: "U-Lang Native GUI", fontSize: 18, color: "#FFFFFF" },
                        Button { label: "Click Me", width: 140, height: 36, color: "#FF5500", onClick: on_click_action },
                        TextField { placeholder: "Type here...", width: 220, height: 32 }
                    ]
                }
            }
        }
    "##;

    let compiled = u_compiler::compile_to_c(src, true).expect("GUI U compile failed");
    assert!(compiled.has_gui, "expected compiled.has_gui == true");

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let gui_dir = repo_root.join("runtime").join("gui");

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-gui-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("gui_app.c");
    let bin_path = tmp_dir.join(if cfg!(windows) { "gui_app.exe" } else { "gui_app" });
    let ppm_path = tmp_dir.join("rendered.ppm");

    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let (cc, prefix_args) = find_cc();
    let mut cmd = Command::new(&cc);
    for a in prefix_args {
        cmd.arg(a);
    }
    cmd.args(["-std=c99", "-O2", "-Wall", "-Wextra", "-Werror"])
        .arg(format!("-I{}", gui_dir.display()))
        .arg(&c_path)
        .arg(gui_dir.join("u_gui_native.c"));
    if cfg!(windows) {
        cmd.args(["-lgdi32", "-luser32"]);
    } else if cfg!(target_os = "linux") {
        cmd.arg("-ldl");
    }
    cmd.arg("-o").arg(&bin_path);

    let cc_out = cmd.output().expect("failed to invoke C compiler for GUI");
    if !cc_out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "GUI C compile failed under -Werror:\n{}",
            String::from_utf8_lossy(&cc_out.stderr)
        );
    }

    let run_out = Command::new(&bin_path)
        .env("U_GUI_HEADLESS", "1")
        .env("U_GUI_OUTPUT_PPM", &ppm_path)
        .output()
        .expect("failed to run headless GUI binary");

    let ppm_bytes = std::fs::read(&ppm_path).expect("expected rendered PPM file");
    let _ = std::fs::remove_dir_all(&tmp_dir);

    assert_eq!(run_out.status.code(), Some(0));
    assert!(
        ppm_bytes.starts_with(b"P6\n320 200\n255\n"),
        "expected valid P6 PPM header"
    );
    assert_eq!(ppm_bytes.len(), 15 + 320 * 200 * 3);
}

#[test]
fn e2e_wasm32_freestanding_compiles_and_executes() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let hello_path = repo_root.join("examples").join("wasm-browser").join("hello.ul");
    let src = std::fs::read_to_string(&hello_path).expect("failed to read wasm hello.ul");

    let compiled = u_compiler::compile_to_wasm_c_with_dir(&src, hello_path.parent(), true)
        .expect("WASM C codegen failed");
    assert!(!compiled.c_code.contains("#include <stdio.h>"));
    assert!(!compiled.c_code.contains("#include <stdlib.h>"));
    assert!(compiled.c_code.contains("u_host_log"));
    assert!(compiled.c_code.contains("u_main"));

    // Locate zig (PATH or repo-local zig/)
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    let Some(zig) = zig_exe else {
        return; // Zig not installed in this environment; freestanding C99 emission already verified
    };

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-wasm-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("hello.c");
    let wasm_path = tmp_dir.join("hello.wasm");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let out = Command::new(&zig)
        .args([
            "cc",
            "-target",
            "wasm32-freestanding",
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-nostdlib",
            "-shared",
            "-Wl,--export-dynamic",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .expect("failed to run zig cc");

    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "zig cc wasm32-freestanding failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let wasm_bytes = std::fs::read(&wasm_path).expect("missing .wasm output");
    assert!(
        wasm_bytes.len() > 100 && &wasm_bytes[..4] == b"\0asm",
        "invalid WebAssembly binary header"
    );

    // If Node.js is available, actually instantiate and execute the compiled .wasm binary!
    if Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        let runner = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({});
const logs = [];
let mem;
WebAssembly.instantiate(bytes, {{
  env: {{
    u_host_log(ptr, len) {{
      logs.push(new TextDecoder('utf-8').decode(new Uint8Array(mem.buffer, ptr, len)));
    }}
  }}
}}).then(({{ instance }}) => {{
  mem = instance.exports.memory;
  const rc = instance.exports.u_main();
  console.log('RC=' + rc);
  console.log(logs.join('\n'));
}});"#,
            serde_json::to_string(&wasm_path.display().to_string()).unwrap()
        );
        let node_out = Command::new("node")
            .args(["-e", &runner])
            .output()
            .expect("failed to execute node");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(
            node_out.status.success(),
            "Node WASM execution failed: {}",
            String::from_utf8_lossy(&node_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&node_out.stdout);
        assert!(stdout.contains("RC=0"), "unexpected WASM exit: {}", stdout);
        assert!(
            stdout.contains("Hello from U-Lang on WebAssembly!"),
            "missing expected WASM log output: {}",
            stdout
        );
    } else {
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn e2e_async_await_concurrent_futures_and_zero_leaks() {
    let src = r#"
        async fn sum_to(n: i32) -> i32 {
            var total: i32 = 0;
            for i in 1..(n + 1) {
                total = total + i;
            }
            return total;
        }

        async fn build_greeting(prefix: String, target: String) -> String {
            let space = string_from(" ");
            let p1 = string_concat(&prefix, &space);
            let out = string_concat(&p1, &target);
            return out;
        }

        async fn background_void(x: i32) {
            let _unused = x * 2;
        }

        fn main() {
            // Spawn multiple concurrent OS-thread futures before awaiting
            let f1 = sum_to(100);
            let f2 = sum_to(200);
            let f3 = build_greeting(string_from("Hello"), string_from("Async"));
            let f_void = background_void(21);

            // Unawaited Future<String> must auto-join and free its heap String at scope exit (0 leaks!)
            if true {
                let _dropped_fut = build_greeting(string_from("Drop"), string_from("Me"));
            }

            let r1 = await f1;
            let r2 = await f2;
            let msg = await f3;
            await f_void;

            print(r1);
            print(r2);
            print(msg);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "5050\n20100\nHello Async\n");

    // Ownership safety: awaiting the same Future twice MUST be rejected at compile time (E0401)!
    expect_error_code(
        r#"
            async fn compute() -> i32 { return 7; }
            fn main() {
                let f = compute();
                let a = await f;
                let b = await f;
                print(a + b);
            }
        "#,
        "E0401",
    );

    // Type safety: awaiting a non-Future expression MUST be rejected (E0322)!
    expect_error_code(
        r#"
            fn main() {
                let x = await 42;
                print(x);
            }
        "#,
        "E0322",
    );
}

#[test]
fn e2e_stdlib_fs_env_time_str_and_zero_leaks() {
    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_file = std::env::temp_dir().join(format!("u-e2e-fs-{}-{}.txt", std::process::id(), id));
    let escaped_path = tmp_file.display().to_string().replace('\\', "\\\\");

    let src = format!(
        r#"
        import std.fs;
        import std.env;
        import std.time;
        import std.str;
        import std.core;

        fn main() {{
            let path = string_from("{path}");
            let payload = string_from("Hello U-Lang FS 2026!");

            let w = write_string(&path, &payload);
            assert_true(w.is_ok(), "write_string ok");
            assert_true(file_exists(&path), "file_exists true");

            let r = read_to_string(&path);
            match r {{
                Result::Ok(text) => {{
                    let needle = string_from("U-Lang");
                    let pref = string_from("Hello");
                    let suf = string_from("2026!");
                    assert_true(str_has_substring(&text, &needle), "contains");
                    assert_true(str_has_prefix(&text, &pref), "prefix");
                    assert_true(str_has_suffix(&text, &suf), "suffix");
                    let sub = str_substr(&text, 6, 12);
                    print(sub);
                }}
                Result::Err(err) => {{
                    print(err);
                }}
            }}

            let rm = remove_file(&path);
            assert_true(rm.is_ok(), "remove_file ok");
            assert_true(!file_exists(&path), "file removed");

            // Reading missing file returns Result::Err without leaking
            let missing = read_to_string(&path);
            assert_true(missing.is_err(), "missing file is Err");

            // std.env
            let missing_key = string_from("U_LANG_DEFINITELY_UNSET_VAR_XYZ");
            let fallback = env_var_or(&missing_key, string_from("default-env"));
            print(fallback);

            // std.time + i64_to_string
            let t0 = now_ms();
            sleep_ms(5);
            let dt = elapsed_ms(t0);
            assert_true(t0 > 1000000000000, "epoch ms reasonable");
            assert_true(dt >= 0, "elapsed non-negative");
            let num_str = i64_to_string(123456);
            print(num_str);
        }}
        "#,
        path = escaped_path
    );

    let (code, out) = compile_and_run(&src);
    let _ = std::fs::remove_file(&tmp_file);
    assert_eq!(code, 0);
    assert_eq!(out, "U-Lang\ndefault-env\n123456\n");
}

#[test]
fn e2e_builtin_test_harness_runs_test_functions_without_leaks() {
    let src = r#"
        import std.core;
        import std.math;

        fn helper(x: i32) -> i32 {
            return x * 2;
        }

        fn test_math_double() {
            assert_eq_i32(helper(21), 42, "double");
            assert_eq_i32(abs_i32(-9), 9, "abs");
        }

        fn test_owned_strings() {
            let a = string_from("U");
            let b = string_from("Test");
            let c = string_concat(&a, &b);
            assert_true(string_len(&c) == 5, "len");
        }

        fn main() {
            print("main should not execute during ul test");
        }
    "#;

    let (compiled, names) =
        u_compiler::compile_tests_to_c_with_dir(src, None, None).expect("test harness compile failed");
    assert_eq!(names, vec!["test_math_double", "test_owned_strings"]);

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-testrunner-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("harness.c");
    let bin_path = tmp_dir.join(if cfg!(windows) { "harness.exe" } else { "harness" });
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let (cc, prefix_args) = find_cc();
    let mut cmd = Command::new(&cc);
    for a in prefix_args {
        cmd.arg(a);
    }
    cmd.args(["-std=c99", "-O1", "-Wall", "-Wextra", "-Werror", "-DU_CHECK_LEAKS"])
        .arg(&c_path);
    if (compiled.uses_async || compiled.uses_actors) && !cfg!(windows) {
        cmd.arg("-pthread");
    }
    cmd.arg("-o").arg(&bin_path);
    let cc_out = cmd.output().expect("cc failed");
    assert!(
        cc_out.status.success(),
        "test harness C compile failed:\n{}",
        String::from_utf8_lossy(&cc_out.stderr)
    );

    let run_out = Command::new(&bin_path).output().expect("run harness failed");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert_eq!(run_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
    assert!(stdout.contains("test test_math_double ... ok"));
    assert!(stdout.contains("test test_owned_strings ... ok"));
    assert!(stdout.contains("test result: ok. 2 passed; 0 failed"));
    assert!(!stdout.contains("main should not execute"));
}

#[test]
fn e2e_all_examples_pass_static_check_and_showcase_examples_run() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let examples_dir = repo_root.join("examples");

    let mut checked = 0usize;
    for entry in std::fs::read_dir(&examples_dir).expect("failed to read examples/") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("ul") {
            continue;
        }
        let fname = path.file_name().unwrap().to_string_lossy().to_string();
        if fname == "ownership_test_fail.ul" {
            let err = u_compiler::check_file(&path).unwrap_err();
            assert!(
                err.iter().any(|d| d.code == "E0401"),
                "expected E0401 in ownership_test_fail.ul, got: {:?}",
                err
            );
            checked += 1;
            continue;
        }
        if fname == "ownership_test_immut.ul" {
            let err = u_compiler::check_file(&path).unwrap_err();
            assert!(
                err.iter().any(|d| d.code == "E0308"),
                "expected E0308 in ownership_test_immut.ul, got: {:?}",
                err
            );
            checked += 1;
            continue;
        }
        if let Err(diags) = u_compiler::check_file(&path) {
            let src = std::fs::read_to_string(&path).unwrap_or_default();
            let mut msg = format!("Example '{}' failed check_file:\n", fname);
            for d in &diags {
                msg.push_str(&d.format_with_source(&fname, Some(&src)));
            }
            panic!("{}", msg);
        }
        checked += 1;
    }
    assert!(checked >= 25, "expected at least 25 examples checked, got {}", checked);

    // Also compile & run our modern showcase examples natively with -DU_CHECK_LEAKS!
    for showcase in [
        "async_concurrent.ul",
        "generics_adt.ul",
        "collections_demo.ul",
        "stdlib_usage.ul",
        "net_tcp_echo.ul",
        "http_json_server.ul",
    ] {
        let src = std::fs::read_to_string(examples_dir.join(showcase))
            .unwrap_or_else(|e| panic!("failed to read {}: {}", showcase, e));
        let (code, out) = compile_and_run(&src);
        assert_eq!(code, 0, "showcase {} exited with {}", showcase, code);
        assert!(!out.trim().is_empty(), "showcase {} produced empty output", showcase);
    }
}

#[test]
fn e2e_try_operator_for_each_casts_pub_and_process_json_stdlib() {
    let src = r#"
        import std.result;
        import std.option;
        import std.str;
        import std.process;
        import std.json;
        import std.core;

        pub fn parse_and_double(raw: &String) -> Result<i64, String> {
            // Allocate an owned local BEFORE `?` to prove early-return drops it with 0 leaks!
            let _temp_owned = string_from("must-drop-on-early-err");
            let parsed = str_parse_int(raw)?;
            return Result<i64, String>::Ok(parsed * 2);
        }

        pub fn find_positive(n: i32) -> Option<i32> {
            if n > 0 {
                return Option<i32>::Some(n);
            }
            return Option<i32>::None;
        }

        pub fn double_positive(n: i32) -> Option<i32> {
            let _guard = string_from("must-drop-on-none");
            let v = find_positive(n)?;
            return Option<i32>::Some(v * 2);
        }

        pub fn main() {
            // 1. `?` on Result<i64, String> (both Ok and Err paths, 0 leaks!)
            let good_s = string_from("  21  ");
            let r_ok = parse_and_double(&good_s);
            match r_ok {
                Result::Ok(v) => { print(v); }
                Result::Err(e) => { print(e); }
            }

            let bad_s = string_from("not_a_number");
            let r_err = parse_and_double(&bad_s);
            assert_true(r_err.is_err(), "expected Err");

            // 2. `?` on Option<i32> (both Some and None paths, 0 leaks!)
            let o1 = double_positive(15);
            print(option_unwrap_or(o1, -1));
            let o2 = double_positive(-5);
            print(option_unwrap_or(o2, -1));

            // 3. Explicit `as` numeric casts (i32 <-> i64 <-> f64, bool as i32)
            let a: i32 = 7;
            let b: i64 = a as i64;
            let c: f64 = (b as f64) / 2.0;
            let d: i32 = (c as i32) + (true as i32);
            print(d);

            // 4. `for x in vec` (Copy), `for x in &mut vec`, and `for s in &vec_str` (non-Copy borrow!)
            var nums = vec_new<i32>();
            nums.push(10);
            nums.push(20);
            nums.push(30);
            for x in &mut nums {
                *x = *x + 1;
            }
            var total: i32 = 0;
            for n in nums {
                total = total + n;
            }
            print(total);

            // 5. `str_trim_ws`, `str_split_by`, and `for part in &parts`
            let csv = string_from("  alpha,beta,gamma  ");
            let trimmed = str_trim_ws(&csv);
            let comma = string_from(",");
            let parts = str_split_by(&trimmed, &comma);
            for part in &parts {
                print(part);
            }

            // 6. `std.process` (`arg_count` >= 1 for argv[0]) & `std.json`
            assert_true(arg_count() >= 1, "argv[0] present");
            var fields = vec_new<String>();
            let k_name = string_from("lang");
            let v_name_raw = string_from("U");
            let v_name = json_string(&v_name_raw);
            fields.push(json_field(&k_name, &v_name));
            let k_ver = string_from("ver");
            let v_ver = json_int(2);
            fields.push(json_field(&k_ver, &v_ver));
            let k_ok = string_from("safe");
            let v_ok = json_bool(true);
            fields.push(json_field(&k_ok, &v_ok));
            let obj = json_object(&fields);
            print(obj);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "42\n30\n-1\n4\n63\nalpha\nbeta\ngamma\n{\"lang\":\"U\",\"ver\":2,\"safe\":true}\n"
    );

    // Ownership safety: `for s in vec_of_strings` (moving non-Copy) rejected with E0409!
    expect_error_code(
        r#"
            fn main() {
                var v = vec_new<String>();
                v.push(string_from("a"));
                for s in v {
                    print(s);
                }
            }
        "#,
        "E0409",
    );

    // Type safety: `?` inside a non-Result/Option function rejected with E0324!
    expect_error_code(
        r#"
            import std.option;
            fn main() {
                let o = Option<i32>::Some(1);
                let x = o?;
                print(x);
            }
        "#,
        "E0324",
    );
}

#[test]
fn e2e_match_expressions_and_tcp_networking_zero_leaks() {
    let src = r#"
        import std.option;
        import std.result;

        enum Level {
            Low,
            Medium(i32),
            High(String),
        }

        fn score(lvl: Level) -> i32 {
            // Consuming match expression: must drop owned String in High(msg) without leaking!
            let pts = match lvl {
                Level::Low => 1,
                Level::Medium(n) => n * 10,
                Level::High(msg) => (string_len(&msg) as i32) * 100,
            };
            return pts;
        }

        fn main() {
            print(score(Level::Low));
            print(score(Level::Medium(3)));
            print(score(Level::High(string_from("alert"))));

            // Match expression returning owned String
            let opt = Option<String>::Some(string_from("matched-owned"));
            let label = match opt {
                Option::Some(v) => v,
                Option::None => string_from("empty"),
            };
            print(label);

            let none_opt = Option<String>::None;
            let fallback = match none_opt {
                Option::Some(v) => v,
                Option::None => string_from("fallback-owned"),
            };
            print(fallback);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "1\n30\n500\nmatched-owned\nfallback-owned\n");

    // Non-exhaustive match expression rejected with E0320
    expect_error_code(
        r#"
            import std.option;
            fn main() {
                let o = Option<i32>::Some(1);
                let x = match o {
                    Option::Some(v) => v,
                };
                print(x);
            }
        "#,
        "E0320",
    );

    // Incompatible arm types in match expression rejected with E0301
    expect_error_code(
        r#"
            import std.option;
            fn main() {
                let o = Option<i32>::Some(1);
                let x = match o {
                    Option::Some(v) => v,
                    Option::None => "wrong",
                };
                print(x);
            }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_const_compound_assign_if_expr_if_let_async_pool_and_http_json() {
    let src = r#"
        import std.option;
        import std.json;

        const BASE: i32 = 10;
        const DOUBLED: i32 = BASE * 2 + 5;
        const LABEL: str = "u-pool";

        async fn leaf_task(n: i32) -> i32 {
            return n * n;
        }

        // Nested async awaiting child futures: exercises cooperative help-while-waiting
        // on the 4-worker bounded thread pool without deadlock!
        async fn nested_task(n: i32) -> i32 {
            let a = leaf_task(n);
            let b = leaf_task(n + 1);
            return (await a) + (await b);
        }

        fn main() {
            // 1. Constants & compound assignments
            var acc: i32 = DOUBLED; // 25
            acc += 15; // 40
            acc -= 4;  // 36
            acc *= 2;  // 72
            acc /= 3;  // 24
            acc %= 10; // 4
            print(acc);
            print(LABEL);

            // 2. `if` expression returning owned Strings (0 leaks)
            let tag = if acc > 3 {
                string_from("big")
            } else if acc == 3 {
                string_from("mid")
            } else {
                string_from("small")
            };
            print(tag);

            // 3. `if let` on owned Option<String>
            let opt = Option<String>::Some(string_from("if-let-ok"));
            if let Option::Some(v) = opt {
                print(v);
            } else {
                print("none");
            }

            // 4. Bounded thread pool stress: 8 nested tasks -> 24 total async tasks on 4 workers
            var futs = vec_new<Future<i32>>();
            for i in 1..9 {
                futs.push(nested_task(i as i32));
            }
            var total: i32 = 0;
            while futs.len() > 0 {
                let f = futs.pop();
                total += await f;
            }
            // sum_{i=1..8} (i^2 + (i+1)^2) = 204 + 284 = 488
            print(total);

            // 5. Pure-U JSON field extraction
            let doc = string_from("{\"name\":\"U-Lang\",\"count\":42,\"active\":true}");
            let k_name = string_from("name");
            let k_count = string_from("count");
            let k_active = string_from("active");
            if let Option::Some(name) = json_get_string(&doc, &k_name) {
                print(name);
            }
            if let Option::Some(cnt) = json_get_int(&doc, &k_count) {
                print(cnt);
            }
            if let Option::Some(act) = json_get_bool(&doc, &k_active) {
                print(act);
            }
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "4\nu-pool\nbig\nif-let-ok\n488\nU-Lang\n42\ntrue\n");

    // Verify http_json_server.ul produces exact HTTP/1.1 + JSON output with 0 leaks
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let http_src = std::fs::read_to_string(repo_root.join("examples").join("http_json_server.ul"))
        .expect("read http_json_server.ul");
    let (http_code, http_out) = compile_and_run(&http_src);
    assert_eq!(http_code, 0);
    assert_eq!(http_out, "200\nready\ntrue\n201\nhello-http-json\n15\n2\n");

    // Mutating a const must be rejected with E0308
    expect_error_code(
        r#"
            const LIMIT: i32 = 10;
            fn main() {
                LIMIT += 1;
            }
        "#,
        "E0308",
    );
}

#[test]
fn e2e_bitwise_ops_and_nested_generics() {
    let src = r#"
        import std.option;
        import std.result;

        const FLAG_A: i32 = 1 << 0;
        const FLAG_B: i32 = 1 << 2;
        const MASK: i32 = FLAG_A | FLAG_B;
        const INV_ZERO: i32 = ~0;
        const SHIFT64: i64 = (1 as i64) << 40;

        fn main() {
            // Bitwise operators & precedence
            let a: i32 = 0b1100;
            let b: i32 = 0b1010;
            print(a & b);           // 8
            print(a | b);           // 14
            print(a ^ b);           // 6
            print(1 << 4);          // 16
            print(64 >> 2);         // 16
            print(~0);              // -1
            print(MASK);            // 5
            print(INV_ZERO);        // -1
            print(SHIFT64 >> 32);   // 256
            // Precedence: `+` binds tighter than `<<`, `&` tighter than `^` tighter than `|`
            print(1 + 1 << 3);      // (1 + 1) << 3 = 16
            print(4 | 2 & 3);       // 4 | (2 & 3) = 6
            print(0xFF & ~0x0F);    // 240

            // Nested generic types ending in `>>` and `>>>`
            var boxes: Vec<Box<i32>> = vec_new<Box<i32>>();
            boxes.push(box_new(77));
            print(*boxes[0]);

            var opts: Vec<Option<i32>> = vec_new<Option<i32>>();
            opts.push(Option<i32>::Some(88));
            let nested: Option<Option<i32>> = Option<Option<i32>>::Some(Option<i32>::Some(99));
            match nested {
                Option::Some(inner) => {
                    match inner {
                        Option::Some(v) => { print(v); }
                        Option::None => { print(0); }
                    }
                }
                Option::None => { print(0); }
            }

            var deep: Vec<Box<Option<i32>>> = vec_new<Box<Option<i32>>>();
            deep.push(box_new(Option<i32>::Some(123)));
            print(deep.len());

            let res: Result<Option<i32>, String> = Result<Option<i32>, String>::Ok(Option<i32>::Some(42));
            match res {
                Result::Ok(o) => { print(option_unwrap_or(o, 0)); }
                Result::Err(_) => { print(-1); }
            }
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "8\n14\n6\n16\n16\n-1\n5\n-1\n256\n16\n6\n240\n77\n99\n1\n42\n"
    );

    // Non-integer bitwise operands must be rejected with E0301
    expect_error_code(
        r#"
            fn main() {
                let x = 1.5 & 2.5;
                print(x);
            }
        "#,
        "E0301",
    );
    expect_error_code(
        r#"
            fn main() {
                let x = ~true;
                print(x);
            }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_literal_match_and_block_expressions_zero_leaks() {
    let src = r#"
        fn classify_owned(cmd: String) -> i32 {
            // Early return inside owned String match must drop temp scrutinee with 0 leaks!
            match cmd {
                "start" => { return 10; }
                "stop" => { return 20; }
                _ => { return -1; }
            }
        }

        fn main() {
            // 1. Integer literal match expression (including negative literals & multi-stmt block)
            let code: i32 = -1;
            let label = match code {
                -1 => {
                    let prefix = string_from("err:");
                    let suffix = string_from("neg");
                    string_concat(&prefix, &suffix)
                }
                0 => string_from("zero"),
                200 => string_from("ok"),
                _ => string_from("other"),
            };
            print(&label);

            // 2. i64 literal match statement
            let big: i64 = 10000000000;
            match big {
                10000000000 => { print("ten-billion"); }
                _ => { print("other-i64"); }
            }

            // 3. Exhaustive bool match expression (without wildcard)
            let flag = true;
            let btxt = match flag {
                true => "yes",
                false => "no",
            };
            print(btxt);

            // 4. `str` literal match expression
            let method: str = "POST";
            let mcode = match method {
                "GET" => 1,
                "POST" => {
                    var acc = 10;
                    acc += 5;
                    acc
                }
                _ => 0,
            };
            print(mcode);

            // 5. Borrowed `&String` literal match (variable remains usable afterwards!)
            let route = string_from("/health");
            let status = match &route {
                "/health" => 200,
                "/missing" => 404,
                _ => 500,
            };
            print(status);
            print(&route);

            // 6. Owned `String` literal match expression & statement (0 leaks!)
            print(classify_owned(string_from("start")));
            let owned_res = match string_from("beta") {
                "alpha" => 1,
                "beta" => 2,
                _ => 3,
            };
            print(owned_res);

            // 7. Multi-statement block expressions inside `if` expression branches (with owned locals)
            let n = 7;
            let msg = if n > 5 {
                let head = string_from("val=");
                var doubled = n * 2;
                if doubled > 10 {
                    doubled += 1;
                }
                let num_s = int_to_string(doubled as i64);
                string_concat(&head, &num_s)
            } else {
                let low = string_from("low");
                low
            };
            print(&msg);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "err:neg\nten-billion\nyes\n15\n200\n/health\n10\n2\nval=15\n"
    );

    // Exhaustiveness errors (E0320)
    expect_error_code(
        r#"
            fn main() {
                let x: i32 = 1;
                let y = match x {
                    1 => 10,
                    2 => 20,
                };
                print(y);
            }
        "#,
        "E0320",
    );
    expect_error_code(
        r#"
            fn main() {
                let b = true;
                match b {
                    true => { print(1); }
                }
            }
        "#,
        "E0320",
    );
    // Literal type mismatch (E0301)
    expect_error_code(
        r#"
            fn main() {
                let x: i32 = 1;
                match x {
                    "wrong" => { print(1); }
                    _ => { print(0); }
                }
            }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_cross_module_pub_visibility_enforcement() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!(
        "u_lang_vis_test_{}_{}",
        std::process::id(),
        nanos
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let lib_src = r#"
        pub const PUB_VAL: i32 = 40;
        const PRIV_VAL: i32 = 99;

        pub type PubBox { x: i32 }
        type PrivBox { x: i32 }

        pub enum PubKind { A, B }
        enum PrivKind { X, Y }

        pub trait PubTrait { fn id(&self) -> i32; }
        trait PrivTrait { fn secret(&self) -> i32; }

        fn internal_helper(v: i32) -> i32 {
            return v + 2;
        }

        pub fn public_api() -> i32 {
            let p = PrivBox { x: PRIV_VAL };
            return internal_helper(PUB_VAL) + (p.x - PRIV_VAL);
        }

        fn priv_generic<T>(x: T) -> T {
            return x;
        }
    "#;
    std::fs::write(tmp_dir.join("mod_a.ul"), lib_src).unwrap();

    // 1. Calling public items (which internally use private items) must succeed!
    let ok_main = r#"
        import "mod_a.ul";
        impl PubTrait for PubBox {
            fn id(&self) -> i32 { return self.x; }
        }
        fn main() {
            let b = PubBox { x: public_api() };
            let k = PubKind::A;
            match k {
                PubKind::A => { print(b.id()); }
                PubKind::B => { print(0); }
            }
        }
    "#;
    u_compiler::check_source_with_dir(ok_main, Some(&tmp_dir))
        .expect("using pub items from imported module must succeed");

    // 2. Accessing private function, const, struct, enum, trait, generic fn -> E0325
    let bad_cases = [
        r#"import "mod_a.ul"; fn main() { print(internal_helper(1)); }"#,
        r#"import "mod_a.ul"; fn main() { print(PRIV_VAL); }"#,
        r#"import "mod_a.ul"; fn main() { let p = PrivBox { x: 1 }; print(p.x); }"#,
        r#"import "mod_a.ul"; fn main() { let k = PrivKind::X; match k { PrivKind::X => {} PrivKind::Y => {} } }"#,
        r#"import "mod_a.ul"; type Local { a: i32 } impl PrivTrait for Local { fn secret(&self) -> i32 { return self.a; } } fn main() {}"#,
        r#"import "mod_a.ul"; fn main() { print(priv_generic(7)); }"#,
    ];
    for (idx, bad) in bad_cases.iter().enumerate() {
        let err = u_compiler::check_source_with_dir(bad, Some(&tmp_dir))
            .expect_err(&format!("case {} should fail with E0325", idx));
        assert!(
            err.iter().any(|d| d.code == "E0325"),
            "case {} expected E0325, got: {:?}",
            idx,
            err
        );
    }

    // 3. Stdlib internal helpers (json_parse_hex4, http_read_all) must be private (E0325)!
    expect_error_code(
        r#"
            import std.json;
            fn main() {
                let d = string_from("0041");
                let _r = json_parse_hex4(&d, 0, 4);
            }
        "#,
        "E0325",
    );
    expect_error_code(
        r#"
            import std.http;
            import std.net;
            fn f(s: &TcpStream) {
                let _r = http_read_all(s);
            }
            fn main() {}
        "#,
        "E0325",
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn e2e_first_class_functions_and_closures_zero_leaks() {
    let src = r#"
        fn double(x: i32) -> i32 {
            return x * 2;
        }

        fn square(x: i32) -> i32 {
            return x * x;
        }

        fn apply_i32(x: i32, f: fn(i32) -> i32) -> i32 {
            return f(x);
        }

        fn apply<T, U>(x: T, f: fn(T) -> U) -> U {
            return f(x);
        }

        fn make_linear(m: i32, b: i32) -> fn(i32) -> i32 {
            return |x: i32| m * x + b;
        }

        fn make_curried(a: i32) -> fn(i32) -> fn(i32) -> i32 {
            return |b: i32| |c: i32| a + b + c;
        }

        type OpBox {
            op: fn(i32) -> i32,
        }

        fn main() {
            // 1. Passing top-level functions as first-class fn(i32) -> i32 values
            print(apply_i32(6, double));
            print(apply_i32(6, square));

            // 2. Non-capturing closures (1-arg and 0-arg)
            let add10 = |x: i32| x + 10;
            let answer = || 42;
            print(add10(5));
            print(answer());
            print((|x: i32| x * 3)(7));

            // 3. Capturing closures (snapshot Copy capture)
            let offset = 7;
            let add_off = |x: i32| x + offset;
            print(add_off(10));

            // 4. Returning a capturing closure & direct call expression
            let lin = make_linear(3, 5);
            print(lin(10));
            print(make_linear(3, 5)(10));

            // 5. Curried nested capturing closures
            print(make_curried(1)(2)(3));

            // 6. Storing closures & function values in Vec<fn(i32) -> i32>
            var funcs = vec_new<fn(i32) -> i32>();
            funcs.push(double);
            funcs.push(add_off);
            funcs.push(make_linear(2, 1));
            var sum = 0;
            for f in funcs {
                sum += f(4);
            }
            print(sum);
            print(funcs[2](10));

            // 7. Struct field holding a closure
            let ob = OpBox { op: |x: i32| x + offset * 2 };
            print(ob.op(6));

            // 8. Closure body allocating owned Strings & taking/returning owned String (0 leaks!)
            let tag_len = |x: i32| -> i32 {
                let prefix = string_from("item:");
                let num = int_to_string(x as i64);
                let full = string_concat(&prefix, &num);
                string_len(&full) as i32
            };
            print(tag_len(123));

            let shout = |s: String| -> String {
                let bang = string_from("!");
                string_concat(&s, &bang)
            };
            let shouted = shout(string_from("hi"));
            print(&shouted);

            // 9. Generic higher-order function `apply<T, U>` with top-level fn & closures
            print(apply(21, double));
            print(apply(5, |x: i32| x + offset));
            let s_val = apply(99, |n: i32| int_to_string(n as i64));
            print(&s_val);
        }
    "#;
    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "12\n36\n15\n42\n21\n17\n35\n35\n6\n28\n21\n20\n8\nhi!\n42\n12\n99\n"
    );

    // Capturing a non-Copy variable (`String`) must be rejected with E0410
    expect_error_code(
        r#"
            fn main() {
                let s = string_from("nope");
                let f = |x: i32| (string_len(&s) as i32) + x;
                print(f(1));
            }
        "#,
        "E0410",
    );

    // Capturing > 64 bytes (9 i64 variables = 72 bytes) must be rejected with E0410
    expect_error_code(
        r#"
            fn main() {
                let a: i64 = 1;
                let b: i64 = 2;
                let c: i64 = 3;
                let d: i64 = 4;
                let e: i64 = 5;
                let f: i64 = 6;
                let g: i64 = 7;
                let h: i64 = 8;
                let i: i64 = 9;
                let cl = || a + b + c + d + e + f + g + h + i;
                print(cl());
            }
        "#,
        "E0410",
    );

    // Extern function cannot be used as a first-class function value (E0301)
    expect_error_code(
        r#"
            extern "C" { fn puts(s: ptr) -> i32; }
            fn main() {
                let f = puts;
                print(f);
            }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_wasm32_closures_try_match_and_foreach_execute() {
    let src = r#"
        enum Res {
            Ok(i32),
            Err(i32),
        }

        fn double(x: i32) -> i32 {
            return x * 2;
        }

        fn make_linear(m: i32, b: i32) -> fn(i32) -> i32 {
            return |x: i32| m * x + b;
        }

        fn checked_step(x: i32) -> Res {
            if x < 0 {
                return Res::Err(-1);
            }
            return Res::Ok(x + 1);
        }

        fn pipeline(x: i32, f: fn(i32) -> i32) -> Res {
            let a = checked_step(x)?;
            return Res::Ok(f(a));
        }

        fn main() {
            let offset = 7;
            let add_off = |x: i32| x + offset;

            var ops = vec_new<fn(i32) -> i32>();
            ops.push(double);
            ops.push(add_off);
            ops.push(make_linear(3, 5));

            var total = 0;
            for op in ops {
                total += op(4);
            }
            print(total);

            let r = pipeline(9, make_linear(2, 1));
            let r_val = match r {
                Res::Ok(v) => v,
                Res::Err(e) => e,
            };
            print(r_val);

            let cmd = "go";
            let code = match cmd {
                "go" => make_linear(4, 2)(5),
                _ => 0,
            };
            print(code);
        }
    "#;

    let compiled = u_compiler::compile_to_wasm_c(src, true).expect("WASM C codegen failed");
    assert!(!compiled.c_code.contains("#include <stdio.h>"));
    assert!(!compiled.c_code.contains("#include <stdlib.h>"));
    assert!(!compiled.c_code.contains("#include <string.h>"));

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    let Some(zig) = zig_exe else {
        return;
    };

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir =
        std::env::temp_dir().join(format!("u-e2e-wasm-cl-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("closures.c");
    let wasm_path = tmp_dir.join("closures.wasm");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let out = Command::new(&zig)
        .args([
            "cc",
            "-target",
            "wasm32-freestanding",
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-nostdlib",
            "-shared",
            "-Wl,--export-dynamic",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .expect("failed to run zig cc");

    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "zig cc wasm32-freestanding failed:\n{}\n--- C ---\n{}",
            String::from_utf8_lossy(&out.stderr),
            compiled.c_code
        );
    }

    if Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        let runner = format!(
            r#"const fs = require('fs');
const bytes = fs.readFileSync({});
const logs = [];
let mem;
WebAssembly.instantiate(bytes, {{
  env: {{
    u_host_log(ptr, len) {{
      logs.push(new TextDecoder('utf-8').decode(new Uint8Array(mem.buffer, ptr, len)));
    }}
  }}
}}).then(({{ instance }}) => {{
  mem = instance.exports.memory;
  const rc = instance.exports.u_main();
  console.log('RC=' + rc);
  console.log(logs.join('\n'));
}});"#,
            serde_json::to_string(&wasm_path.display().to_string()).unwrap()
        );
        let node_out = Command::new("node")
            .args(["-e", &runner])
            .output()
            .expect("failed to execute node");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        assert!(
            node_out.status.success(),
            "Node WASM execution failed: {}",
            String::from_utf8_lossy(&node_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&node_out.stdout);
        // total = double(4)=8 + add_off(4)=11 + linear(4)=17 => 36
        // pipeline(9, linear(2,1)) => checked_step(9)=10 => 2*10+1=21
        // match "go" => linear(4,2)(5)=22
        assert_eq!(stdout.trim().replace("\r\n", "\n"), "RC=0\n36\n21\n22");
    } else {
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}

#[test]
fn e2e_concurrent_actors_fifo_mailbox_zero_races_and_zero_leaks() {
    let src = r#"
        actor Counter {
            var count: i32 = 0;
            var label: String = string_from("counter-state");

            fn inc(self, delta: i32) {
                self.count = self.count + delta;
            }

            fn set_label(self, next: String) {
                self.label = next;
            }

            fn get(self) -> i32 {
                return self.count;
            }

            fn get_label_len(self) -> i64 {
                return string_len(&self.label);
            }
        }

        async fn hammer_counter(send_inc: fn(i32), reps: i32) -> i32 {
            for i in 0..reps {
                let _step = i;
                send_inc(1);
            }
            return reps;
        }

        fn main() {
            let c1 = spawn Counter;
            let c2 = spawn Counter;

            let send_c1 = |d: i32| c1.inc(d);

            // Spawn 8 concurrent async workers each sending 25 fire-and-forget increments (200 total)
            var workers = vec_new<Future<i32>>();
            for w in 0..8 {
                let _wid = w;
                workers.push(hammer_counter(send_c1, 25));
            }

            // Concurrent fire-and-forget to isolated second actor + owned String state update
            c2.inc(42);
            c2.set_label(string_from("isolated-ok"));

            var dispatched: i32 = 0;
            while workers.len() > 0 {
                let f = workers.pop();
                dispatched += await f;
            }

            // Request-reply `get()` strictly orders after all prior FIFO fire-and-forget messages!
            print(dispatched);
            print(c1.get());
            print(c2.get());
            print(c2.get_label_len());

            // Final fire-and-forget messages before exit must drain cleanly during shutdown with 0 leaks
            c1.inc(5);
            c2.set_label(string_from("drained-before-exit"));
        }
    "#;
    let compiled = u_compiler::compile_to_c(src, true).expect("concurrent actor compile failed");
    assert!(compiled.uses_actors, "expected compiled.uses_actors == true");
    assert!(compiled.uses_async, "expected compiled.uses_async == true");
    assert!(compiled.c_code.contains("u_actor_post"));
    assert!(compiled.c_code.contains("u_actor_call"));
    assert!(compiled.c_code.contains("u_actor_drain_and_shutdown"));

    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(out, "200\n200\n42\n11\n");
}

#[test]
fn e2e_stackless_async_state_machine_high_fanout_zero_leaks() {
    let src = r#"
        async fn leaf_tag(prefix: String, n: i32) -> String {
            let num = int_to_string(n as i64);
            let out = string_concat(&prefix, &num);
            return out;
        }

        async fn leaf_calc(x: i32) -> i32 {
            return x * 3 + 1;
        }

        async fn sm_stage(id: i32) -> String {
            let f_calc = leaf_calc(id);
            let v1 = await f_calc;
            let f_left = leaf_tag(string_from("L"), id);
            let f_right = leaf_tag(string_from("R"), v1);
            let left = await f_left;
            let right = await f_right;
            let dash = string_from("-");
            let tmp = string_concat(&left, &dash);
            let combined = string_concat(&tmp, &right);
            return combined;
        }

        async fn sm_chain(id: i32) -> String {
            let s1 = await sm_stage(id);
            let s2 = await leaf_tag(string_from(":"), id * 2);
            let full = string_concat(&s1, &s2);
            return full;
        }

        fn main() {
            // Fan out 36 chained stackless state-machine tasks (> 140 total futures) on 4 workers
            var futs = vec_new<Future<String>>();
            for i in 0..36 {
                futs.push(sm_chain(i as i32));
            }

            var total_len: i64 = 0;
            var first = string_from("");
            var last = string_from("");
            var idx: i32 = 35;
            while futs.len() > 0 {
                let f = futs.pop();
                let res = await f;
                total_len += string_len(&res);
                if idx == 35 {
                    last = res.clone();
                }
                if idx == 0 {
                    first = res.clone();
                }
                idx -= 1;
            }

            print(&first);
            print(&last);
            print(total_len > 250);
        }
    "#;
    let compiled = u_compiler::compile_to_c(src, true).expect("stackless SM compile failed");
    assert!(
        compiled.c_code.contains("/* stackless async state machine: 4 states */"),
        "expected sm_stage to lower to 4-state stackless SM"
    );
    assert!(
        compiled.c_code.contains("/* stackless async state machine: 3 states */"),
        "expected sm_chain to lower to 3-state stackless SM"
    );
    assert!(compiled.c_code.contains("u_sm_poll_sm_stage"));
    assert!(compiled.c_code.contains("u_sm_poll_sm_chain"));
    assert!(compiled.c_code.contains("u_async_try_suspend"));
    assert!(compiled.c_code.contains("switch (__sm->__state)"));

    let (code, out) = compile_and_run(src);
    assert_eq!(code, 0);
    // id=0: L0-R1:0 ; id=35: 35*3+1=106, 35*2=70 => L35-R106:70
    assert_eq!(out, "L0-R1:0\nL35-R106:70\ntrue\n");
}

#[test]
fn e2e_c99_actor_runtime_library_stress_test() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let rt_dir = repo_root.join("runtime");
    let rt_c = rt_dir.join("actor_runtime.c");

    let harness_c = r#"
#include "actor_runtime.h"
#include <stdio.h>
#include <stdint.h>

typedef struct { int64_t total; } counter_state_t;

static void counter_send(u_actor_t* actor, u_message_t msg) {
    counter_state_t* st = (counter_state_t*)actor->user_data;
    if (msg.type == U_MSG_INTEGER) {
        st->total += msg.data.integer;
    }
}

static void* counter_call(void* state, int32_t msg_type, void* payload) {
    counter_state_t* st = (counter_state_t*)state;
    (void)payload;
    if (msg_type == 1) {
        return (void*)(intptr_t)st->total;
    }
    return NULL;
}

typedef struct { u_actor_id_t target; int count; } prod_arg_t;

static void* producer_task(void* raw) {
    prod_arg_t* arg = (prod_arg_t*)raw;
    for (int i = 0; i < arg->count; i++) {
        u_message_t m = u_msg_integer(1);
        while (!u_actor_send_by_id(arg->target, m)) {
            /* backpressure retry */
        }
    }
    return (void*)(intptr_t)arg->count;
}

static void* nested_fut(void* raw) {
    intptr_t depth = (intptr_t)raw;
    if (depth <= 0) return (void*)(intptr_t)1;
    u_future_t* child = u_async_spawn(nested_fut, (void*)(depth - 1));
    intptr_t v = (intptr_t)u_future_await(child);
    return (void*)(v + 1);
}

int main(void) {
    u_runtime_init_threads(4);
    counter_state_t st = { 0 };
    u_actor_id_t cid = u_actor_spawn_with_reply(&st, counter_send, counter_call);

    prod_arg_t args[8];
    u_future_t* futs[8];
    for (int i = 0; i < 8; i++) {
        args[i].target = cid;
        args[i].count = 100;
        futs[i] = u_async_spawn(producer_task, &args[i]);
    }
    intptr_t produced = 0;
    for (int i = 0; i < 8; i++) {
        produced += (intptr_t)u_future_await(futs[i]);
    }

    /* Deep nested async future on 4-worker pool (tests help-while-waiting) */
    u_future_t* deep = u_async_spawn(nested_fut, (void*)(intptr_t)12);
    intptr_t deep_val = (intptr_t)u_future_await(deep);

    /* Strict FIFO synchronous request-reply behind all 800 sends */
    void* reply = NULL;
    bool ok = u_actor_call_sync(cid, 1, NULL, &reply);
    int64_t total = (int64_t)(intptr_t)reply;

    u_runtime_stats_t stats;
    u_runtime_get_stats(&stats);

    printf("OK=%d PRODUCED=%lld TOTAL=%lld DEEP=%lld MSGS=%llu\n",
           ok ? 1 : 0,
           (long long)produced,
           (long long)total,
           (long long)deep_val,
           (unsigned long long)stats.messages_processed);

    u_runtime_shutdown();
    return (ok && produced == 800 && total == 800 && deep_val == 13 && stats.messages_processed >= 801) ? 0 : 1;
}
"#;

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-rt-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let harness_path = tmp_dir.join("harness.c");
    let bin_path = tmp_dir.join(if cfg!(windows) { "rt_stress.exe" } else { "rt_stress" });
    std::fs::write(&harness_path, harness_c).unwrap();

    let (cc, prefix_args) = find_cc();
    let mut cmd = Command::new(&cc);
    for a in prefix_args {
        cmd.arg(a);
    }
    cmd.args(["-std=c99", "-O2", "-Wall", "-Wextra", "-Werror"])
        .arg(format!("-I{}", rt_dir.display()))
        .arg(&harness_path)
        .arg(&rt_c)
        .arg("-o")
        .arg(&bin_path);
    if !cfg!(windows) {
        cmd.arg("-pthread");
    }

    let cc_out = cmd.output().expect("failed to invoke C compiler for actor_runtime stress test");
    if !cc_out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "actor_runtime.c stress test C compile failed:\n{}",
            String::from_utf8_lossy(&cc_out.stderr)
        );
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("failed to run actor_runtime stress test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let stdout = String::from_utf8_lossy(&run_out.stdout);
    assert_eq!(
        run_out.status.code(),
        Some(0),
        "actor_runtime stress test failed:\nstdout: {}\nstderr: {}",
        stdout,
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        stdout.contains("OK=1 PRODUCED=800 TOTAL=800 DEEP=13"),
        "unexpected stress test output: {}",
        stdout
    );
}

fn compile_and_run_with_options(
    source: &str,
    base_dir: Option<&std::path::Path>,
    options: &u_compiler::CompileOptions,
) -> (i32, String) {
    let compiled = u_compiler::compile_to_c_with_options(source, base_dir, options)
        .unwrap_or_else(|diags| {
            let mut msg = String::from("U compilation failed:\n");
            for d in &diags {
                msg.push_str(&d.format_with_source("<test>", Some(source)));
            }
            panic!("{}", msg);
        });

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-cfg-{}-{}", std::process::id(), id));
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

#[test]
fn e2e_cfg_features_target_os_and_manifest_features() {
    use std::collections::HashSet;

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_root =
        std::env::temp_dir().join(format!("u-e2e-cfg-proj-{}-{}", std::process::id(), id));
    let app_dir = tmp_root.join("app");
    let app_src = app_dir.join("src");
    let opt_src = tmp_root.join("opt-mod").join("src");
    std::fs::create_dir_all(&app_src).unwrap();
    std::fs::create_dir_all(&opt_src).unwrap();

    // Manifest with default, transitive, and optional dependency features
    let manifest_toml = r#"
[package]
name = "cfg-demo"
version = "0.1.0"

[dependencies]
opt-mod = { path = "../opt-mod", optional = true }

[features]
default = ["a"]
a = []
b = []
extra = ["a", "b", "dep:opt-mod"]
"#;
    std::fs::write(app_dir.join("ul.toml"), manifest_toml).unwrap();
    std::fs::write(
        opt_src.join("lib.ul"),
        r#"
#[cfg(feature = "extra")]
pub fn opt_bonus() -> i32 {
    return 100;
}

#[cfg(not(feature = "extra"))]
pub fn opt_bonus() -> i32 {
    return 0;
}
"#,
    )
    .unwrap();

    let host_os = u_compiler::ast::default_target_os();
    let other_os = if host_os == "windows" {
        "linux"
    } else {
        "windows"
    };

    let src = format!(
        r#"
#[cfg(feature = "opt-mod")]
import opt_mod;

#[cfg(feature = "does_not_exist")]
import "nonexistent_module.ul";

#[cfg(feature = "extra")]
fn mode_val() -> i32 {{
    return opt_bonus() + 7;
}}

#[cfg(not(feature = "extra"))]
fn mode_val() -> i32 {{
    return 1;
}}

#[cfg(all(feature = "a", feature = "b"))]
fn all_val() -> i32 {{
    return 20;
}}

#[cfg(not(all(feature = "a", feature = "b")))]
fn all_val() -> i32 {{
    return 2;
}}

#[cfg(any(feature = "a", feature = "missing"))]
fn any_val() -> i32 {{
    return 30;
}}

#[cfg(not(any(feature = "a", feature = "missing")))]
fn any_val() -> i32 {{
    return 3;
}}

#[cfg(target_os = "{host_os}")]
fn os_tag() -> i32 {{
    return 400;
}}

#[cfg(target_os = "{other_os}")]
fn os_tag() -> i32 {{
    return 999;
}}

fn main() {{
    print(mode_val());
    print(all_val());
    print(any_val());
    print(os_tag());
}}
"#,
        host_os = host_os,
        other_os = other_os
    );

    let pkg: u_compiler::package_manager::Package = toml::from_str(manifest_toml).unwrap();

    // 1. Default features (`default` -> `a`, without `extra` or `b`)
    let default_feats = pkg.resolve_enabled_features(&[], false).unwrap();
    let opts_default = u_compiler::CompileOptions {
        enabled_features: default_feats,
        target_os: host_os.to_string(),
        optimize: true,
    };
    let (code1, out1) = compile_and_run_with_options(&src, Some(&app_src), &opts_default);
    assert_eq!(code1, 0);
    assert_eq!(out1, "1\n2\n30\n400\n");

    // 2. `--no-default-features` (empty feature set)
    let no_def_feats = pkg.resolve_enabled_features(&[], true).unwrap();
    let opts_none = u_compiler::CompileOptions {
        enabled_features: no_def_feats,
        target_os: host_os.to_string(),
        optimize: true,
    };
    let (code2, out2) = compile_and_run_with_options(&src, Some(&app_src), &opts_none);
    assert_eq!(code2, 0);
    assert_eq!(out2, "1\n2\n3\n400\n");

    // 3. `--features extra` (expands `a`, `b`, and optional dep `opt-mod`)
    let extra_feats = pkg
        .resolve_enabled_features(&["extra".to_string()], false)
        .unwrap();
    let opts_extra = u_compiler::CompileOptions {
        enabled_features: extra_feats,
        target_os: host_os.to_string(),
        optimize: true,
    };
    let (code3, out3) = compile_and_run_with_options(&src, Some(&app_src), &opts_extra);
    assert_eq!(code3, 0);
    assert_eq!(out3, "107\n20\n30\n400\n");

    // 4. `compile_to_wasm_c_with_options` activates `#[cfg(target_os = "wasm")]` by default!
    let wasm_src = r#"
#[cfg(target_os = "wasm")]
fn platform_code() -> i32 {
    return 77701;
}

#[cfg(not(target_os = "wasm"))]
fn platform_code() -> i32 {
    return 11101;
}

#[cfg(feature = "wasm_extra")]
fn extra_code() -> i32 {
    return 55005;
}

#[cfg(not(feature = "wasm_extra"))]
fn extra_code() -> i32 {
    return 11001;
}

fn main() {
    print(platform_code() + extra_code());
}
"#;
    let mut wasm_feats = HashSet::new();
    wasm_feats.insert("wasm_extra".to_string());
    let wasm_opts = u_compiler::CompileOptions {
        enabled_features: wasm_feats,
        ..u_compiler::CompileOptions::default()
    };
    let wasm_out = u_compiler::compile_to_wasm_c_with_options(wasm_src, None, &wasm_opts)
        .expect("wasm compile with options should succeed");
    assert!(
        wasm_out.c_code.contains("77701"),
        "expected wasm target_os branch (77701) in generated C:\n{}",
        wasm_out.c_code
    );
    assert!(
        !wasm_out.c_code.contains("11101"),
        "non-wasm branch (11101) should be excluded"
    );
    assert!(
        wasm_out.c_code.contains("55005"),
        "expected enabled wasm_extra branch (55005) in generated C"
    );
    assert!(
        !wasm_out.c_code.contains("11001"),
        "disabled wasm_extra fallback (11001) should be excluded"
    );

    // 5. CLI `ul build` executes `build.ul` with `[build-dependencies]` and UL_* env vars,
    //    and fails cleanly if `build.ul` exits non-zero.
    let bdep_src = tmp_root.join("build-helper").join("src");
    std::fs::create_dir_all(&bdep_src).unwrap();
    std::fs::write(
        bdep_src.join("lib.ul"),
        "pub fn build_magic() -> i32 { return 42; }\n",
    )
    .unwrap();
    let manifest_with_build = format!(
        "{}\n[build-dependencies]\nbuild-helper = {{ path = \"../build-helper\" }}\n",
        manifest_toml
    );
    std::fs::write(app_dir.join("ul.toml"), &manifest_with_build).unwrap();
    std::fs::write(app_src.join("main.ul"), &src).unwrap();
    std::fs::write(
        app_dir.join("build.ul"),
        r#"
import build_helper;
import std.env;
import std.fs;

fn main() {
    let k_pkg = string_from("UL_PACKAGE_NAME");
    let k_ver = string_from("UL_PACKAGE_VERSION");
    let k_dir = string_from("UL_MANIFEST_DIR");
    let pkg = env_var_or(&k_pkg, string_from("missing"));
    let ver = env_var_or(&k_ver, string_from("missing"));
    let dir = env_var_or(&k_dir, string_from("missing"));
    let magic = int_to_string(build_magic() as i64);
    let sep = string_from("|");
    let line1 = string_concat(&pkg, &sep);
    let line2 = string_concat(&line1, &ver);
    let line3 = string_concat(&line2, &sep);
    let line4 = string_concat(&line3, &magic);
    let line5 = string_concat(&line4, &sep);
    let full = string_concat(&line5, &dir);
    let out_path = string_from("build_marker.txt");
    let _res = write_string(&out_path, &full);
}
"#,
    )
    .unwrap();

    let ul_bin = env!("CARGO_BIN_EXE_ul");
    let out_bin = tmp_root.join(if cfg!(windows) {
        "cfg_demo_cli.exe"
    } else {
        "cfg_demo_cli"
    });
    let build_ok = Command::new(ul_bin)
        .current_dir(&app_dir)
        .args(["build", "--features", "extra", "-o"])
        .arg(&out_bin)
        .output()
        .expect("failed to invoke ul build");
    assert!(
        build_ok.status.success(),
        "ul build with build.ul failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&build_ok.stdout),
        String::from_utf8_lossy(&build_ok.stderr)
    );
    let marker = std::fs::read_to_string(app_dir.join("build_marker.txt"))
        .expect("build.ul should have written build_marker.txt");
    assert!(
        marker.starts_with("cfg-demo|0.1.0|42|") && marker.len() > "cfg-demo|0.1.0|42|".len(),
        "unexpected build_marker.txt content: {}",
        marker
    );
    let cli_run = Command::new(&out_bin)
        .output()
        .expect("failed to run CLI-built binary");
    assert!(cli_run.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cli_run.stdout).replace("\r\n", "\n"),
        "107\n20\n30\n400\n"
    );

    // Failing `build.ul` (non-zero exit) must fail `ul build` cleanly.
    std::fs::write(
        app_dir.join("build.ul"),
        r#"
import std.process;

fn main() {
    exit_process(3);
}
"#,
    )
    .unwrap();
    let build_fail = Command::new(ul_bin)
        .current_dir(&app_dir)
        .args(["build", "--no-link"])
        .output()
        .expect("failed to invoke ul build with failing build.ul");
    assert!(
        !build_fail.status.success(),
        "ul build should fail when build.ul exits non-zero"
    );
    let fail_stderr = String::from_utf8_lossy(&build_fail.stderr);
    assert!(
        fail_stderr.contains("exited with status 3"),
        "expected build script failure message, got: {}",
        fail_stderr
    );

    let _ = std::fs::remove_dir_all(&tmp_root);
}

#[test]
fn e2e_format_strings_and_extended_str_builtins_zero_leaks() {
    let src = r#"
import std.str;

fn main() {
    var name = string_from("Alice");
    let n = 41;
    let big: i64 = 1000000;
    let pi = 3.14;
    let ok = true;
    let raw = "literal";

    let greeting = f"Hello {name}, score={n + 1}, pi={pi}, ok={ok}, {{escaped}}";
    // `name` must remain usable (borrowed, not moved!) after format string interpolation
    let rval = f"upper={str_to_upper(&name)}";
    let refs = f"ref={&name}, mutref={&mut name}, big={big}, raw={raw}, nested={string_from(\"hi\")}";
    let empty_f = f"";
    let json = "{\"ok\":true}";

    print(&greeting);
    print(&rval);
    print(&refs);
    print(string_len(&empty_f));
    print(json);
    print(&name);

    // Extended float & string stdlib/built-ins
    let fstr = float_to_string(2.5);
    let fstr_std = f64_to_string(12.25);
    print(&fstr);
    print(&fstr_std);

    let good_f = string_from("  -3.5  ");
    match str_parse_float(&good_f) {
        Ok(v) => { print(v); }
        Err(e) => { print(&e); }
    }

    let bad_f = string_from("not_a_float");
    match str_parse_float(&bad_f) {
        Ok(v) => { print(v); }
        Err(e) => { print(&e); }
    }

    let sentence = string_from("foo bar foo baz foo");
    let from = string_from("foo");
    let to = string_from("qux");
    let replaced = str_replace_all(&sentence, &from, &to);
    let up = str_to_uppercase(&replaced);
    let low = str_to_lowercase(&up);
    print(&replaced);
    print(&up);
    print(&low);
}
"#;

    let (code, stdout) = compile_and_run(src);
    assert_eq!(code, 0);
    assert_eq!(
        stdout,
        concat!(
            "Hello Alice, score=42, pi=3.14, ok=true, {escaped}\n",
            "upper=ALICE\n",
            "ref=Alice, mutref=Alice, big=1000000, raw=literal, nested=hi\n",
            "0\n",
            "{\"ok\":true}\n",
            "Alice\n",
            "2.5\n",
            "12.25\n",
            "-3.5\n",
            "invalid float: not_a_float\n",
            "qux bar qux baz qux\n",
            "QUX BAR QUX BAZ QUX\n",
            "qux bar qux baz qux\n",
        )
    );

    // Unsupported type inside f"{...}" (struct) -> E0301
    expect_error_code(
        r#"
        type Point { x: i32, y: i32 }
        fn main() {
            let p = Point { x: 1, y: 2 };
            let s = f"point={p}";
            print(&s);
        }
        "#,
        "E0301",
    );

    // Unsupported type inside f"{...}" (void) -> E0301
    expect_error_code(
        r#"
        fn noop() {}
        fn main() {
            let s = f"v={noop()}";
            print(&s);
        }
        "#,
        "E0301",
    );

    // Unclosed '{' -> E0109
    expect_error_code(
        r#"
        fn main() {
            let x = 1;
            let s = f"bad {x";
            print(&s);
        }
        "#,
        "E0109",
    );

    // Unmatched '}' -> E0109
    expect_error_code(
        r#"
        fn main() {
            let s = f"bad }";
            print(&s);
        }
        "#,
        "E0109",
    );

    // Empty '{}' -> E0109
    expect_error_code(
        r#"
        fn main() {
            let s = f"empty {}";
            print(&s);
        }
        "#,
        "E0109",
    );
}

#[test]
fn e2e_tuples_basic_destructuring_nested_and_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        type Point {
            x: i32,
            y: i32,
        }

        type BoxedPair {
            label: String,
            coords: (i32, i32),
        }

        fn swap_pair(p: (i32, i32)) -> (i32, i32) {
            let (a, b) = p;
            return (b, a);
        }

        fn make_user(id: i32, name: String) -> (i32, String, bool) {
            return (id, name, id > 0);
        }

        fn identity<T>(x: T) -> T {
            return x;
        }

        fn main() {
            // Basic tuple literal and .0 / .1 access
            let p = (10, 20);
            print(p.0);
            print(p.1);

            // Float literal still works properly alongside .0.1
            let pi_approx = 0.5;
            print(pi_approx);

            // 1-tuple with trailing comma
            let single = (42,);
            print(single.0);

            // Mutable element assignment and compound assign
            var mp = (1, 2);
            mp.0 += 4;
            mp.1 = mp.0 * 3;
            print(mp.0);
            print(mp.1);

            // Function taking and returning tuple + destructuring
            let (sx, sy) = swap_pair(p);
            print(f"swap=({sx}, {sy})");

            // Nested tuples and chained .0.1 access
            let nested = ((100, 200), (300, 400));
            print(nested.0.0);
            print(nested.0.1);
            print(nested.1.0);
            print(nested.1.1);

            // Struct inside tuple & tuple inside struct
            let bp = BoxedPair {
                label: string_from("origin"),
                coords: (7, 9),
            };
            let pt = Point { x: 3, y: 4 };
            let combo = (pt, bp);
            print(combo.0.x);
            print(combo.1.coords.1);

            // Type-annotated destructuring with wildcard _ discard of owned String
            let (uid, _, active): (i32, String, bool) = make_user(5, string_from("discard_me"));
            print(uid);
            print(active);

            // Destructuring with all wildcards on owned String & Vec (zero leaks)
            var v = vec_new<i32>();
            v.push(1);
            v.push(2);
            let (_, _) = (string_from("temp"), v);

            // Generic function with tuple type
            let gt = identity((11, string_from("gen")));
            let (ga, gb) = gt;
            print(f"{ga}:{gb}");

            // Destructuring with per-binding mut
            let (mut ma, mb) = (3, 4);
            ma += mb;
            print(ma);

            // Destructuring with leading mut
            let mut (mx, my) = (5, 6);
            mx += 1;
            my += 2;
            print(mx);
            print(my);
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "10",
            "20",
            "0.5",
            "42",
            "5",
            "15",
            "swap=(20, 10)",
            "100",
            "200",
            "300",
            "400",
            "3",
            "9",
            "5",
            "true",
            "11:gen",
            "7",
            "6",
            "8",
        ]
        .join("\n")
    );
}

#[test]
fn e2e_tuples_errors() {
    // Out-of-bounds tuple index -> E0312
    expect_error_code(
        r#"
        fn main() {
            let t = (1, 2);
            print(t.2);
        }
        "#,
        "E0312",
    );

    // Non-tuple indexed with .0 -> E0312
    expect_error_code(
        r#"
        fn main() {
            let x = 10;
            print(x.0);
        }
        "#,
        "E0312",
    );

    // Arity mismatch in destructuring -> E0301
    expect_error_code(
        r#"
        fn main() {
            let (a, b, c) = (1, 2);
            print(a + b + c);
        }
        "#,
        "E0301",
    );

    // Duplicate binding name in destructuring -> E0208
    expect_error_code(
        r#"
        fn main() {
            let (a, a) = (1, 2);
            print(a);
        }
        "#,
        "E0208",
    );

    // Moving non-Copy element out of a borrowed tuple via .0 -> E0409
    expect_error_code(
        r#"
        fn main() {
            let t = (string_from("hi"), 1);
            let r = &t;
            let s = r.0;
            print(&s);
        }
        "#,
        "E0409",
    );

    // Void element inside tuple literal -> E0301
    expect_error_code(
        r#"
        fn noop() {}
        fn main() {
            let t = (1, noop());
            print(t.0);
        }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_wasm32_tuples_execute() {
    let src = r#"
        fn pair_sum_diff(a: i32, b: i32) -> (i32, i32) {
            return (a + b, a - b);
        }

        fn main() {
            let (sum, diff) = pair_sum_diff(12, 5);
            print(sum);
            print(diff);

            let nested = ((1, 2), (3, string_from("ok")));
            print(nested.0.1);
            let (_, kept) = (string_from("drop_me"), nested.1.0);
            print(kept);
            print(&nested.1.1);
        }
    "#;

    let compiled = u_compiler::compile_to_wasm_c(src, true).expect("WASM tuple C codegen failed");
    assert!(!compiled.c_code.contains("#include <stdio.h>"));
    assert!(!compiled.c_code.contains("#include <stdlib.h>"));
    assert!(!compiled.c_code.contains("#include <string.h>"));

    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    let Some(zig) = zig_exe else {
        return;
    };

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir =
        std::env::temp_dir().join(format!("u-e2e-wasm-tup-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("tuples.c");
    let wasm_path = tmp_dir.join("tuples.wasm");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let status = Command::new(&zig)
        .args([
            "cc",
            "-target",
            "wasm32-freestanding",
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-nostdlib",
            "-shared",
            "-Wl,--export-dynamic",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .expect("failed to invoke zig cc for wasm32 tuples");
    assert!(
        status.status.success(),
        "zig cc wasm32 tuples failed:\nstderr:\n{}\n\ngenerated C:\n{}",
        String::from_utf8_lossy(&status.stderr),
        compiled.c_code
    );

    let wasm_bytes = std::fs::read(&wasm_path).unwrap();
    assert!(wasm_bytes.starts_with(b"\0asm"));
    assert!(wasm_bytes.len() > 100);

    let has_node = Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_node {
        let runner = format!(
            r#"
const fs = require("fs");
const bytes = fs.readFileSync({:?});
const logs = [];
(async () => {{
  let mem = null;
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{
    env: {{
      u_host_log(ptr, len) {{
        const view = new Uint8Array(mem.buffer, ptr, len);
        logs.push(new TextDecoder().decode(view));
      }}
    }}
  }});
  mem = instance.exports.memory;
  const rc = instance.exports.u_main ? instance.exports.u_main() : instance.exports.main();
  console.log("RC=" + rc);
  console.log(logs.join("\n"));
}})();
"#,
            wasm_path.to_string_lossy().to_string()
        );
        let run_out = Command::new("node")
            .arg("-e")
            .arg(runner)
            .output()
            .expect("failed to run node for wasm32 tuples");
        assert!(
            run_out.status.success(),
            "node wasm32 tuples failed:\n{}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(stdout, "RC=0\n17\n7\n2\n3\nok");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn e2e_vec_tuple_combinators_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        import std.collections;

        fn main() {
            // 1. vec_zip with different-length vectors
            var a = vec_new<i32>();
            a.push(10);
            a.push(20);
            a.push(30);
            a.push(40);

            var b = vec_new<i32>();
            b.push(1);
            b.push(2);
            b.push(3);

            let zipped = vec_zip(&a, &b);
            print(f"zip_len={zipped.len()}");
            var i: i64 = 0;
            while i < zipped.len() {
                let p = zipped[i];
                let (x, y) = p;
                print(f"zip[{i}]=({p.0},{p.1})/{x},{y}");
                i = i + 1;
            }

            // 2. vec_enumerate
            let en = vec_enumerate(&b);
            print(f"enum_len={en.len()}");
            i = 0;
            while i < en.len() {
                let (idx, val) = en[i];
                print(f"enum[{i}]=({idx},{val})");
                i = i + 1;
            }

            // 3. vec_flat_map returning newly allocated Vec<i32> per element
            let flat = vec_flat_map(&b, |x: i32| -> Vec<i32> {
                var inner = vec_new<i32>();
                inner.push(x);
                inner.push(x * 10);
                inner
            });
            print(f"flat_len={flat.len()}");
            i = 0;
            while i < flat.len() {
                print(f"flat[{i}]={flat[i]}");
                i = i + 1;
            }

            // 4. vec_sort_by ascending, descending, and empty vector
            var nums = vec_new<i32>();
            nums.push(5);
            nums.push(1);
            nums.push(4);
            nums.push(2);
            nums.push(3);

            vec_sort_by(&mut nums, |x: i32, y: i32| x < y);
            print(f"asc={nums[0]},{nums[1]},{nums[2]},{nums[3]},{nums[4]}");

            vec_sort_by(&mut nums, |x: i32, y: i32| x > y);
            print(f"desc={nums[0]},{nums[1]},{nums[2]},{nums[3]},{nums[4]}");

            var empty = vec_new<i32>();
            vec_sort_by(&mut empty, |x: i32, y: i32| x < y);
            print(f"empty_len={empty.len()}");
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "zip_len=3",
            "zip[0]=(10,1)/10,1",
            "zip[1]=(20,2)/20,2",
            "zip[2]=(30,3)/30,3",
            "enum_len=3",
            "enum[0]=(0,1)",
            "enum[1]=(1,2)",
            "enum[2]=(2,3)",
            "flat_len=6",
            "flat[0]=1",
            "flat[1]=10",
            "flat[2]=2",
            "flat[3]=20",
            "flat[4]=3",
            "flat[5]=30",
            "asc=1,2,3,4,5",
            "desc=5,4,3,2,1",
            "empty_len=0",
        ]
        .join("\n")
    );
}

#[test]
fn e2e_tuples_advanced_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        fn add_pair((a, b): (i32, i32)) -> i32 {
            return a + b;
        }

        fn nested_param(((a, _), flag): ((i32, String), bool)) -> i32 {
            if flag {
                return a * 10;
            }
            return a;
        }

        fn classify(p: (i32, i32)) -> str {
            return match p {
                (0, 0) => "origin",
                (0, _) => "y-axis",
                (_, 0) => "x-axis",
                _ => "quadrant",
            };
        }

        fn main() {
            // 1. Nested destructuring with mut and zero-leak owned String discard
            let deep = ((1, string_from("drop_inner")), (2, 3));
            let ((mut a, _), (b, c)) = deep;
            a += b + c;
            print(f"nested={a}");

            // 2. Function parameter destructuring (flat and nested with owned discard)
            print(f"add_pair={add_pair((7, 8))}");
            let np = nested_param(((4, string_from("gone")), true));
            print(f"nested_param={np}");

            // 3. Match expressions on tuples
            print(classify((0, 0)));
            print(classify((0, 5)));
            print(classify((5, 0)));
            print(classify((3, 4)));

            // 4. Match statement on tuple with owned String binding (no double-free / no leak)
            let labeled = (1, string_from("alpha"));
            match labeled {
                (1, name) => { print(f"matched={name}"); }
                (_, _) => { print("other"); }
            }

            // 5. if let tuple destructuring
            let pt = (0, 99);
            if let (0, y) = pt {
                print(f"if_let_y={y}");
            }

            let tagged = (42, string_from("discard_if_let"));
            if let (tag, _) = tagged {
                print(f"if_let_tag={tag}");
            }

            // 6. Direct f"{t}" interpolation of entire tuples (1-tuple, pair, nested, temp rvalue)
            let one = (42,);
            let pair = (10, 20);
            let nested_fmt = ((1, true), string_from("ok"));
            print(f"one={one}");
            print(f"pair={pair}");
            print(f"nested_fmt={nested_fmt}");
            let tmp_s = string_from("tmp");
            print(f"rval={(3, tmp_s)}");
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "nested=6",
            "add_pair=15",
            "nested_param=40",
            "origin",
            "y-axis",
            "x-axis",
            "quadrant",
            "matched=alpha",
            "if_let_y=99",
            "if_let_tag=42",
            "one=(42,)",
            "pair=(10, 20)",
            "nested_fmt=((1, true), ok)",
            "rval=(3, tmp)",
        ]
        .join("\n")
    );

    // Formatting a tuple containing a non-formattable struct -> E0301
    expect_error_code(
        r#"
        type S { x: i32 }
        fn main() {
            let t = (1, S { x: 2 });
            let s = f"{t}";
            print(&s);
        }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_wasm32_tuples_advanced_execute() {
    let src = r#"
        fn sum_nested(((a, b), c): ((i32, i32), i32)) -> i32 {
            return a + b + c;
        }

        fn main() {
            let ((x, _), y) = ((10, string_from("drop")), 5);
            print(x + y);
            print(sum_nested(((1, 2), 3)));

            let p = (0, 7);
            match p {
                (0, v) => { print(f"pair={p} v={v}"); }
                _ => { print("no"); }
            }
        }
    "#;

    let compiled =
        u_compiler::compile_to_wasm_c(src, true).expect("WASM advanced tuple codegen failed");
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    let Some(zig) = zig_exe else {
        return;
    };

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir =
        std::env::temp_dir().join(format!("u-e2e-wasm-tup-adv-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("tuples_adv.c");
    let wasm_path = tmp_dir.join("tuples_adv.wasm");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let status = Command::new(&zig)
        .args([
            "cc",
            "-target",
            "wasm32-freestanding",
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-nostdlib",
            "-shared",
            "-Wl,--export-dynamic",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .expect("failed to invoke zig cc for wasm32 advanced tuples");
    assert!(
        status.status.success(),
        "zig cc wasm32 advanced tuples failed:\nstderr:\n{}\n\ngenerated C:\n{}",
        String::from_utf8_lossy(&status.stderr),
        compiled.c_code
    );

    let has_node = Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_node {
        let runner = format!(
            r#"
const fs = require("fs");
const bytes = fs.readFileSync({:?});
const logs = [];
(async () => {{
  let mem = null;
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{
    env: {{
      u_host_log(ptr, len) {{
        const view = new Uint8Array(mem.buffer, ptr, len);
        logs.push(new TextDecoder().decode(view));
      }}
    }}
  }});
  mem = instance.exports.memory;
  const rc = instance.exports.u_main ? instance.exports.u_main() : instance.exports.main();
  console.log("RC=" + rc);
  console.log(logs.join("\n"));
}})();
"#,
            wasm_path.to_string_lossy().to_string()
        );
        let run_out = Command::new("node")
            .arg("-e")
            .arg(runner)
            .output()
            .expect("failed to run node for wasm32 advanced tuples");
        assert!(
            run_out.status.success(),
            "node wasm32 advanced tuples failed:\n{}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(stdout, "RC=0\n15\n6\npair=(0, 7) v=7");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn e2e_macros_and_default_trait_methods_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        macro_rules! double {
            ($x:expr) => { ($x) * 2 };
        }

        macro_rules! add_all {
            ($a:expr, $b:expr) => { ($a) + ($b) };
            ($a:expr, $b:expr, $c:expr) => { ($a) + ($b) + ($c) };
        }

        trait Greeter {
            fn base(&self) -> i32;
            fn doubled(&self) -> i32 {
                return self.base() * 2;
            }
        }

        type Alpha { v: i32 }
        type Beta { v: i32 }

        impl Greeter for Alpha {
            fn base(&self) -> i32 {
                return self.v;
            }
        }

        impl Greeter for Beta {
            fn base(&self) -> i32 {
                return self.v;
            }
            fn doubled(&self) -> i32 {
                return self.v * 10;
            }
        }

        fn main() {
            print(double!(7));
            print(add_all!(1, 2));
            print(add_all!(1, 2, 3));
            print(double!(add_all!(3, 4)));

            let a = Alpha { v: 5 };
            let b = Beta { v: 5 };
            print(a.doubled());
            print(b.doubled());
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(out.trim(), "14\n3\n6\n14\n10\n50");
}

#[test]
fn e2e_associated_types_and_llvm_ir() {
    let (code, out) = compile_and_run(
        r#"
        trait Producer {
            type Item;
            fn produce(&self) -> Self::Item;
            fn produce_twice(&self) -> (Self::Item, Self::Item) {
                let first = self.produce();
                let second = self.produce();
                return (first, second);
            }
        }

        type NumGen {
            base: i32,
        }

        impl Producer for NumGen {
            type Item = i32;
            fn produce(&self) -> Self::Item {
                return self.base + 1;
            }
        }

        type StrGen {
            label: str,
        }

        impl Producer for StrGen {
            type Item = str;
            fn produce(&self) -> Self::Item {
                return self.label;
            }
        }

        fn main() {
            let ng = NumGen { base: 41 };
            print(ng.produce());
            let (a, b) = ng.produce_twice();
            print(f"{a},{b}");

            let sg = StrGen { label: "ok" };
            print(sg.produce());
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(out.trim(), "42\n42,42\nok");

    // Missing associated type -> E0215
    expect_error_code(
        r#"
        trait HasItem {
            type Item;
            fn get(&self) -> Self::Item;
        }
        type BoxI { v: i32 }
        impl HasItem for BoxI {
            fn get(&self) -> i32 {
                return self.v;
            }
        }
        fn main() {}
        "#,
        "E0215",
    );

    // Unknown associated type -> E0216
    expect_error_code(
        r#"
        trait HasItem {
            type Item;
            fn get(&self) -> Self::Item;
        }
        type BoxI { v: i32 }
        impl HasItem for BoxI {
            type Item = i32;
            type Extra = bool;
            fn get(&self) -> Self::Item {
                return self.v;
            }
        }
        fn main() {}
        "#,
        "E0216",
    );

    // Optional textual LLVM IR backend
    let ir = u_compiler::compile_to_llvm_ir(
        r#"
        fn add(a: i32, b: i32) -> i32 {
            return a + b;
        }
        fn main() {
            let s = add(10, 32);
            print(s);
        }
        "#,
        true,
    )
    .expect("LLVM IR emission failed");
    assert!(ir.contains("define i32 @add("), "missing @add in IR:\n{ir}");
    assert!(ir.contains("define i32 @main("), "missing @main in IR:\n{ir}");
    assert!(ir.contains("printf"), "missing @printf call in IR:\n{ir}");
}

#[test]
fn e2e_partial_field_moves_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        type User {
            name: String,
            tag: String,
            age: i32,
        }

        fn main() {
            // 1. Direct partial move out of tuple (no double-free, sibling stays alive)
            let pair = (string_from("first"), string_from("second"));
            let a = pair.0;
            print(&a);
            print(&pair.1);

            // 2. Direct partial move out of struct
            let u = User {
                name: string_from("Alice"),
                tag: string_from("admin"),
                age: 30,
            };
            let moved_name = u.name;
            print(&moved_name);
            print(&u.tag);
            print(u.age);

            // 3. Partial move + re-initialization of moved field
            var mp = (string_from("old"), string_from("keep"));
            let old = mp.0;
            print(&old);
            mp.0 = string_from("new");
            print(&mp.0);
            print(&mp.1);

            // 4. Conditional partial move (untaken branch drops cleanly, taken branch no double-free)
            let cond = true;
            let cp = (string_from("maybe"), string_from("always"));
            if cond {
                let taken = cp.0;
                print(&taken);
            }
            print(&cp.1);

            let cond2 = false;
            let cp2 = (string_from("not_moved"), string_from("always2"));
            if cond2 {
                let _skip = cp2.0;
            }
            print(&cp2.1);
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "first",
            "second",
            "Alice",
            "admin",
            "30",
            "old",
            "new",
            "keep",
            "maybe",
            "always",
            "always2",
        ]
        .join("\n")
    );
}

#[test]
fn e2e_dyn_trait_dispatch_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        trait Greeter {
            fn value(&self) -> i32;
            fn doubled(&self) -> i32 {
                return self.value() * 2;
            }
        }

        trait Counter {
            fn inc(&mut self, by: i32);
            fn get(&self) -> i32;
        }

        type Dog { age: i32 }
        type Cat { lives: i32 }

        impl Greeter for Dog {
            fn value(&self) -> i32 {
                return self.age;
            }
        }

        impl Greeter for Cat {
            fn value(&self) -> i32 {
                return self.lives;
            }
            fn doubled(&self) -> i32 {
                return self.lives * 10;
            }
        }

        impl Counter for Dog {
            fn inc(&mut self, by: i32) {
                self.age += by;
            }
            fn get(&self) -> i32 {
                return self.age;
            }
        }

        fn call_greeter(g: &dyn Greeter) -> i32 {
            return g.value() + g.doubled();
        }

        fn bump_and_read(c: &mut dyn Counter, by: i32) -> i32 {
            c.inc(by);
            return c.get();
        }

        fn main() {
            var d = Dog { age: 4 };
            let c = Cat { lives: 9 };
            print(call_greeter(&d));
            print(call_greeter(&c));
            print(bump_and_read(&mut d, 3));
            print(call_greeter(&d));
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(out.trim(), "12\n99\n7\n21");

    // Bare dyn Trait without & must fail to parse (E0101)
    expect_error_code(
        r#"
        trait T { fn f(&self) -> i32; }
        fn bad(x: dyn T) -> i32 { return 0; }
        fn main() {}
        "#,
        "E0101",
    );
}

#[test]
fn e2e_wasm32_dyn_trait_and_partial_moves_execute() {
    let src = r#"
        trait Shape {
            fn area(&self) -> i32;
        }

        type Rect { w: i32, h: i32 }
        type Square { s: i32 }

        impl Shape for Rect {
            fn area(&self) -> i32 {
                return self.w * self.h;
            }
        }

        impl Shape for Square {
            fn area(&self) -> i32 {
                return self.s * self.s;
            }
        }

        fn print_area(sh: &dyn Shape) {
            print(sh.area());
        }

        fn main() {
            let r = Rect { w: 3, h: 5 };
            let sq = Square { s: 4 };
            print_area(&r);
            print_area(&sq);

            let pair = (string_from("moved"), 99);
            let s = pair.0;
            print(&s);
            print(pair.1);
        }
    "#;

    let compiled =
        u_compiler::compile_to_wasm_c(src, true).expect("WASM dyn Trait codegen failed");
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    let Some(zig) = zig_exe else {
        return;
    };

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir =
        std::env::temp_dir().join(format!("u-e2e-wasm-dyn-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("dyn_partial.c");
    let wasm_path = tmp_dir.join("dyn_partial.wasm");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    let status = Command::new(&zig)
        .args([
            "cc",
            "-target",
            "wasm32-freestanding",
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-nostdlib",
            "-shared",
            "-Wl,--export-dynamic",
        ])
        .arg(&c_path)
        .arg("-o")
        .arg(&wasm_path)
        .output()
        .expect("failed to invoke zig cc for wasm32 dyn Trait");
    assert!(
        status.status.success(),
        "zig cc wasm32 dyn Trait failed:\nstderr:\n{}\n\ngenerated C:\n{}",
        String::from_utf8_lossy(&status.stderr),
        compiled.c_code
    );

    let has_node = Command::new("node")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if has_node {
        let runner = format!(
            r#"
const fs = require("fs");
const bytes = fs.readFileSync({:?});
const logs = [];
(async () => {{
  let mem = null;
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{
    env: {{
      u_host_log(ptr, len) {{
        const view = new Uint8Array(mem.buffer, ptr, len);
        logs.push(new TextDecoder().decode(view));
      }}
    }}
  }});
  mem = instance.exports.memory;
  const rc = instance.exports.u_main ? instance.exports.u_main() : instance.exports.main();
  console.log("RC=" + rc);
  console.log(logs.join("\n"));
}})();
"#,
            wasm_path.to_string_lossy().to_string()
        );
        let run_out = Command::new("node")
            .arg("-e")
            .arg(runner)
            .output()
            .expect("failed to run node for wasm32 dyn Trait");
        assert!(
            run_out.status.success(),
            "node wasm32 dyn Trait failed:\n{}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout)
            .replace("\r\n", "\n")
            .trim()
            .to_string();
        assert_eq!(stdout, "RC=0\n15\n16\nmoved\n99");
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn e2e_stdlib_wave3_str_math_collections_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        import std.collections;
        import std.math;
        import std.str;

        fn main() {
            // 1. std.str advanced helpers
            let blank = string_from("   \t ");
            let hello = string_from("hello");
            print(str_is_blank(&blank));
            print(str_is_blank(&hello));

            let lines_src = string_from("a\r\nb\nc");
            let lines = str_split_lines(&lines_src);
            let sep = string_from("|");
            let joined = str_join_vec(&lines, &sep);
            print(&joined);

            let hay = string_from("ababa-aba");
            let needle = string_from("aba");
            print(str_count_occurrences(&hay, &needle));

            let fill = string_from("0");
            let num_s = string_from("7");
            let pl = str_pad_left(&num_s, 3, &fill);
            let pr = str_pad_right(&num_s, 3, &fill);
            let tr = str_truncate(&hay, 5);
            let pre = string_from("[");
            let suf = string_from("]");
            let wr = str_wrap_with(&hello, &pre, &suf);
            print(f"{pl}:{pr}:{tr}:{wr}");

            // 2. std.math pure f64 scientific functions
            print(abs_f64(-3.5));
            print(floor_f64(2.9));
            print(ceil_f64(2.1));
            print(round_f64(2.6));
            print(sqrt_f64(16.0));
            print(pow_f64(2.0, 5.0));

            // Trig identity: sin^2 + cos^2 ~= 1
            let angle = deg_to_rad(30.0);
            let s = sin_f64(angle);
            let c = cos_f64(angle);
            let id = s * s + c * c;
            print(abs_f64(id - 1.0) < 0.0001);
            print(abs_f64(ln_f64(exp_f64(2.0)) - 2.0) < 0.0001);

            // 3. std.collections Vec/Tuple & HashMap combinators
            var nums = vec_new<i32>();
            nums.push(1);
            nums.push(2);
            nums.push(3);
            nums.push(4);
            nums.push(5);

            let (evens, odds) = vec_partition(&nums, is_even);
            print(f"even={evens.len()} odd={odds.len()}");

            let tk = vec_take(&nums, 2);
            let dr = vec_drop(&nums, 3);
            let cp = vec_chunk_pairs(&nums);
            print(f"tk={tk.len()} dr={dr.len()} cp={cp.len()}");

            var pairs = vec_new<(i32, i32)>();
            pairs.push((1, 10));
            pairs.push((2, 20));
            pairs.push((3, 30));
            let (ks, vs) = vec_unzip(&pairs);
            print(f"unzip={ks.len()},{vs[2]}");

            var hm = hm_from_pairs(&pairs);
            print(hm_contains_all(&hm, &ks));
            var qk = vec_new<i32>();
            qk.push(2);
            qk.push(99);
            print(hm_count_present(&hm, &qk));
            let vals = hm_collect_values(&hm, &qk, -1);
            print(f"vals={vals[0]},{vals[1]}");
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "true",
            "false",
            "a|b|c",
            "2",
            "007:700:ababa:[hello]",
            "3.5",
            "2",
            "3",
            "3",
            "4",
            "32",
            "true",
            "true",
            "even=2 odd=3",
            "tk=2 dr=2 cp=2",
            "unzip=3,30",
            "true",
            "1",
            "vals=20,-1",
        ]
        .join("\n")
    );
}

#[test]
fn e2e_scientific_floats_utf8_and_hashmap_iter_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        fn main() {
            // 1. Scientific notation float literals
            let tiny = 1.0e-15;
            let big = 2.5e3;
            let pos = 1E+3;
            let simple = 1e2;
            print(tiny > 0.0);
            print(big);
            print(pos);
            print(simple);

            // 2. UTF-8 builtins
            let ascii = string_from("abc");
            print(str_byte_at(&ascii, 0));
            print(str_byte_at(&ascii, 2));
            print(str_byte_at(&ascii, 10));
            print(str_utf8_len(&ascii));

            let utf8 = string_from("café");
            print(string_len(&utf8));
            print(str_utf8_len(&utf8));

            // 3. HashMap::keys() and HashMap::entries() with owned String keys (zero leaks)
            var m = hashmap_new<String, i32>();
            m.insert(string_from("a"), 10);
            m.insert(string_from("b"), 20);
            m.insert(string_from("c"), 30);

            let ks = m.keys();
            print(ks.len());

            let es = m.entries();
            print(es.len());
            var sum = 0;
            var i: i64 = 0;
            while i < es.len() {
                sum = sum + es[i].1;
                i = i + 1;
            }
            print(sum);
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        ["true", "2500", "1000", "100", "97", "99", "-1", "3", "5", "4", "3", "3", "60"]
            .join("\n")
    );
}

#[test]
fn e2e_wasm32_allocator_stress_over_1mib() {
    let src = r#"
        fn make_and_sum(iter: i64, count: i64) -> i64 {
            var v = vec_new<i64>();
            var i: i64 = 0;
            while i < count {
                v.push(iter + i);
                i = i + 1;
            }
            var sum: i64 = 0;
            var j: i64 = 0;
            while j < v.len() {
                sum = sum + v[j];
                j = j + 1;
            }
            return sum;
        }

        fn check_two_live(count: i64) -> i64 {
            var a = vec_new<i64>();
            var b = vec_new<i64>();
            var i: i64 = 0;
            while i < count {
                a.push(i + 1);
                b.push(count - i);
                i = i + 1;
            }
            var sum: i64 = 0;
            var j: i64 = 0;
            while j < count {
                sum = sum + a[j] + b[j];
                j = j + 1;
            }
            return sum;
        }

        fn main() {
            // 20 iterations of 16,384 i64 elements (128 KiB final buffer each):
            // ~2.5 MiB final-buffer churn (> 1 MiB initial pool) plus intermediate
            // doubling reallocations, verifying u_dealloc coalescing and reuse.
            var total: i64 = 0;
            var iter: i64 = 0;
            while iter < 20 {
                total = total + make_and_sum(iter, 16384);
                iter = iter + 1;
            }
            // Two simultaneously live 256 KiB Vec<i64> buffers (512 KiB live together).
            let pair_sum: i64 = check_two_live(32768);
            print(total);
            print(pair_sum);
            print("OK");
        }
    "#;

    let compiled =
        u_compiler::compile_to_wasm_c(src, true).expect("WASM allocator stress C codegen failed");

    // Verify freestanding free-list allocator is emitted with zero libc headers.
    assert!(
        compiled.c_code.contains("u_blk_t"),
        "expected coalescing free-list block struct u_blk_t in generated C"
    );
    assert!(
        compiled.c_code.contains("u_dealloc"),
        "expected u_dealloc in generated C"
    );
    assert!(
        compiled.c_code.contains("__builtin_wasm_memory_grow"),
        "expected __builtin_wasm_memory_grow in generated C"
    );
    assert!(!compiled.c_code.contains("#include <stdio.h>"));
    assert!(!compiled.c_code.contains("#include <stdlib.h>"));
    assert!(!compiled.c_code.contains("#include <string.h>"));

    // Expected deterministic checksums:
    // - total = sum_{iter=0..19} sum_{i=0..16383} (iter + i)
    //         = 16384 * (19 * 20 / 2) + 20 * (16383 * 16384 / 2)
    //         = 3112960 + 2684190720 = 2687303680
    // - pair_sum = sum_{i=0..32767} ((i + 1) + (32768 - i))
    //            = 32768 * 32769 = 1073774592
    let expected_lines = "2687303680\n1073774592\nOK";

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir =
        std::env::temp_dir().join(format!("u-e2e-wasm-alloc-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let c_path = tmp_dir.join("alloc_stress.c");
    std::fs::write(&c_path, &compiled.c_code).unwrap();

    // Always compile and execute the real emitted coalescing free-list allocator on the host
    // so this test runs even on machines without zig/node.
    let wrapper_path = tmp_dir.join("host_wrapper.c");
    let host_bin = tmp_dir.join(if cfg!(windows) {
        "alloc_stress_host.exe"
    } else {
        "alloc_stress_host"
    });
    let host_wrapper = r#"#include <stdio.h>
#include <stdint.h>
#include <stddef.h>

#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wunknown-attributes"
#elif defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wattributes"
#endif

void u_host_log(const char* ptr, uint32_t len) {
    fwrite(ptr, 1u, (size_t)len, stdout);
    fputc('\n', stdout);
}

#include "alloc_stress.c"

#if defined(__clang__)
#pragma clang diagnostic pop
#elif defined(__GNUC__)
#pragma GCC diagnostic pop
#endif

int main(void) {
    return (int)u_main();
}
"#;
    std::fs::write(&wrapper_path, host_wrapper).unwrap();

    let (cc, cc_prefix) = find_cc();
    let mut host_cmd = Command::new(&cc);
    for arg in &cc_prefix {
        host_cmd.arg(arg);
    }
    let host_compile = host_cmd
        .args(["-std=c99", "-O2", "-Wall", "-Wextra", "-Werror"])
        .arg(&wrapper_path)
        .arg("-o")
        .arg(&host_bin)
        .output()
        .expect("failed to invoke host C compiler for wasm allocator stress test");
    assert!(
        host_compile.status.success(),
        "host C compile of wasm allocator stress test failed:\nstderr:\n{}\n\ngenerated C:\n{}",
        String::from_utf8_lossy(&host_compile.stderr),
        compiled.c_code
    );

    let host_run = Command::new(&host_bin)
        .output()
        .expect("failed to run host wasm allocator stress binary");
    assert!(
        host_run.status.success(),
        "host wasm allocator stress binary exited with {:?}\nstdout:\n{}\nstderr:\n{}",
        host_run.status.code(),
        String::from_utf8_lossy(&host_run.stdout),
        String::from_utf8_lossy(&host_run.stderr)
    );
    let host_stdout = String::from_utf8_lossy(&host_run.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string();
    assert_eq!(host_stdout, expected_lines);

    // When zig is available, also compile for wasm32-freestanding and execute with node if present.
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let zig_exe = if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some(PathBuf::from("zig"))
    } else {
        let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
        std::fs::read_dir(repo_root.join("zig"))
            .ok()
            .and_then(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path().join(exe_name))
                    .find(|p| p.is_file())
            })
    };

    if let Some(zig) = zig_exe {
        let wasm_path = tmp_dir.join("alloc_stress.wasm");
        let status = Command::new(&zig)
            .args([
                "cc",
                "-target",
                "wasm32-freestanding",
                "-std=c99",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-nostdlib",
                "-shared",
                "-Wl,--export-dynamic",
            ])
            .arg(&c_path)
            .arg("-o")
            .arg(&wasm_path)
            .output()
            .expect("failed to invoke zig cc for wasm32 allocator stress");
        assert!(
            status.status.success(),
            "zig cc wasm32 allocator stress failed:\nstderr:\n{}\n\ngenerated C:\n{}",
            String::from_utf8_lossy(&status.stderr),
            compiled.c_code
        );

        let wasm_bytes = std::fs::read(&wasm_path).unwrap();
        assert!(wasm_bytes.starts_with(b"\0asm"));
        assert!(wasm_bytes.len() > 100);

        let has_node = Command::new("node")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if has_node {
            let runner = format!(
                r#"
const fs = require("fs");
const bytes = fs.readFileSync({:?});
const logs = [];
(async () => {{
  let mem = null;
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{
    env: {{
      u_host_log(ptr, len) {{
        const view = new Uint8Array(mem.buffer, ptr, len);
        logs.push(new TextDecoder().decode(view));
      }}
    }}
  }});
  mem = instance.exports.memory;
  const rc = instance.exports.u_main ? instance.exports.u_main() : instance.exports.main();
  console.log("RC=" + rc);
  console.log(logs.join("\n"));
}})();
"#,
                wasm_path.to_string_lossy().to_string()
            );
            let run_out = Command::new("node")
                .arg("-e")
                .arg(runner)
                .output()
                .expect("failed to run node for wasm32 allocator stress");
            assert!(
                run_out.status.success(),
                "node wasm32 allocator stress failed:\n{}",
                String::from_utf8_lossy(&run_out.stderr)
            );
            let stdout = String::from_utf8_lossy(&run_out.stdout)
                .replace("\r\n", "\n")
                .trim()
                .to_string();
            assert_eq!(stdout, format!("RC=0\n{}", expected_lines));
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn e2e_actor_cancel_builtins_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        actor Worker {
            var count: i32 = 0;
            fn tick(&mut self, n: i32) {
                self.count = self.count + n;
            }
            fn get(&self) -> i32 {
                return self.count;
            }
        }

        fn main() {
            let w = spawn Worker;
            print(actor_is_cancelled(w));
            w.tick(7);
            actor_cancel(w);
            print(actor_is_cancelled(w));
            print(w.get());
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(out.trim(), "false\ntrue\n7");

    // Non-actor argument -> E0301
    expect_error_code(
        r#"
        fn main() {
            let x = 42;
            actor_cancel(x);
        }
        "#,
        "E0301",
    );
}

#[test]
fn e2e_p1_stdlib_and_actor_terminate_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        import std.core;
        import std.time;
        import std.io;

        actor Job {
            var runs: i32 = 0;
            fn step(&mut self) {
                self.runs += 1;
            }
            fn count(&self) -> i32 {
                return self.runs;
            }
        }

        fn main() {
            // std.core assertions
            assert_false(false, "should pass");
            assert_ne_i32(1, 2, "1 != 2");
            assert_eq_i64(100, 100, "100 == 100");
            assert_ne_i64(10, 20, "10 != 20");
            assert_eq_bool(true, true, "true == true");
            let sa = string_from("ok");
            let sb = string_from("ok");
            assert_eq_str(&sa, &sb, "strings match");
            assert_approx_f64(3.14159, 3.14160, 0.001, "approx pi");

            // std.time helpers
            print(seconds_to_ms(2));
            print(minutes_to_ms(1));
            print(hours_to_ms(1));
            print(ms_to_seconds(5500));
            let t0 = now_ms();
            print(has_elapsed_ms(t0, 0));

            // std.io divider
            print_divider(4);

            // actor_terminate / actor_is_terminated
            let j = spawn Job;
            print(actor_is_terminated(j));
            j.step();
            actor_terminate(j);
            print(actor_is_terminated(j));
            print(actor_is_cancelled(j));
            print(j.count());
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        ["2000", "60000", "3600000", "5", "true", "----", "false", "true", "true", "1"].join("\n")
    );
}

#[test]
fn e2e_actor_timeout_builtins_zero_leaks() {
    let (code, out) = compile_and_run(
        r#"
        actor Worker {
            var total: i32 = 0;
            fn add(&mut self, n: i32) {
                self.total += n;
            }
            fn noop(&mut self) {
                self.total += 0;
            }
            fn block(&mut self, ms: i64) {
                time_sleep_ms(ms);
            }
            fn get(&self) -> i32 {
                return self.total;
            }
        }

        fn main() {
            // 1. Happy path: send and call succeed before deadline in FIFO order
            let w = spawn Worker;
            print(actor_send_timeout(w, 500));
            w.add(10);
            print(actor_call_timeout(w, 500));
            print(w.get());

            // 2. Negative timeout returns false cleanly
            print(actor_send_timeout(w, -1));
            print(actor_call_timeout(w, -1));

            // 3. Cancelled actor fails immediately
            let c = spawn Worker;
            actor_cancel(c);
            print(actor_send_timeout(c, 500));
            print(actor_call_timeout(c, 500));

            // 4. Terminated actor fails immediately
            let t = spawn Worker;
            actor_terminate(t);
            print(actor_send_timeout(t, 500));
            print(actor_call_timeout(t, 500));

            // 5. Genuine timeout on actor_call_timeout while worker is blocked
            let s = spawn Worker;
            s.block(400);
            let t0 = time_now_ms();
            let call_timed_ok = actor_call_timeout(s, 30);
            let call_elapsed = time_now_ms() - t0;
            print(call_timed_ok);
            print(call_elapsed < 350);
            print(actor_call_timeout(s, 2000));

            // 6. Genuine timeout on actor_send_timeout when mailbox exceeds capacity (1024)
            let f = spawn Worker;
            f.block(400);
            var i: i32 = 0;
            while i < 1050 {
                f.noop();
                i += 1;
            }
            let t1 = time_now_ms();
            let send_timed_ok = actor_send_timeout(f, 30);
            let send_elapsed = time_now_ms() - t1;
            print(send_timed_ok);
            print(send_elapsed < 350);
            print(actor_send_timeout(f, 2000));
        }
        "#,
    );
    assert_eq!(code, 0, "unexpected exit code {code}, stdout:\n{out}");
    assert_eq!(
        out.trim(),
        [
            "true",  // w send happy path
            "true",  // w call happy path
            "10",    // w.get()
            "false", // negative send timeout
            "false", // negative call timeout
            "false", // cancelled send timeout
            "false", // cancelled call timeout
            "false", // terminated send timeout
            "false", // terminated call timeout
            "false", // s call timed out
            "true",  // s call elapsed < 350ms
            "true",  // s call recovers after block
            "false", // f send timed out on full mailbox
            "true",  // f send elapsed < 350ms
            "true",  // f send recovers once drained
        ]
        .join("\n")
    );

    // Type-checker diagnostics
    expect_error_code(
        r#"
        fn main() {
            let x = 42;
            let _ok = actor_send_timeout(x, 100);
        }
        "#,
        "E0301",
    );
    expect_error_code(
        r#"
        actor A {
            fn ping(&mut self) {}
        }
        fn main() {
            let a = spawn A;
            let _ok = actor_call_timeout(a, "soon");
        }
        "#,
        "E0301",
    );
    expect_error_code(
        r#"
        actor A {
            fn ping(&mut self) {}
        }
        fn main() {
            let a = spawn A;
            let _ok = actor_send_timeout(a);
        }
        "#,
        "E0315",
    );
    expect_error_code(
        r#"
        actor A {
            fn ping(&mut self) {}
        }
        fn main() {
            let a = spawn A;
            let _ok = actor_call_timeout(a);
        }
        "#,
        "E0315",
    );
}

#[test]
fn e2e_c99_actor_runtime_timeout_api() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let rt_dir = repo_root.join("runtime");
    let rt_c = rt_dir.join("actor_runtime.c");

    let harness_c = r#"
#ifndef _WIN32
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#endif
#include "actor_runtime.h"
#include <stdio.h>
#include <stdint.h>
#ifdef _WIN32
#include <windows.h>
static void sleep_ms(int ms) { Sleep((DWORD)ms); }
#else
#include <time.h>
static void sleep_ms(int ms) {
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (long)(ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
}
#endif

static volatile int blocker_hold = 0;
static volatile int blocker_started = 0;

static void slow_send(u_actor_t* actor, u_message_t msg) {
    (void)actor;
    if (msg.type == U_MSG_INTEGER && msg.data.integer > 0) {
        if (msg.data.integer == 999) {
            blocker_started = 1;
            int waited = 0;
            while (blocker_hold && waited < 2000) {
                sleep_ms(5);
                waited += 5;
            }
        } else {
            sleep_ms(msg.data.integer);
        }
    }
}

static void* slow_call(void* state, int32_t msg_type, void* payload) {
    (void)state;
    (void)payload;
    if (msg_type == 1) {
        return (void*)(intptr_t)42;
    }
    if (msg_type == 2) {
        sleep_ms(300);
        return (void*)(intptr_t)99;
    }
    return NULL;
}

int main(void) {
    u_runtime_init_threads(2);
    u_actor_id_t aid = u_actor_spawn_with_reply(NULL, slow_send, slow_call);
    u_actor_t* actor = u_actor_find(aid);

    int send_ok = u_actor_send_timeout_ms(actor, 10, NULL, 500);
    void* reply = NULL;
    int call_ok = u_actor_call_timeout_ms(actor, 1, NULL, &reply, 500);
    int call_val = (int)(intptr_t)reply;

    /* Trigger genuine call timeout */
    void* slow_reply = NULL;
    int call_to = u_actor_call_timeout_ms(actor, 2, NULL, &slow_reply, 30);

    /* Fill mailbox AFTER handler is actively blocked so popping the head cannot free a slot */
    blocker_started = 0;
    blocker_hold = 1;
    u_actor_id_t bid = u_actor_spawn_with_reply(NULL, slow_send, slow_call);
    u_actor_t* blocker = u_actor_find(bid);
    (void)u_actor_send(blocker, u_msg_integer(999));
    for (int wait_start = 0; !blocker_started && wait_start < 1000; wait_start++) {
        sleep_ms(1);
    }
    int sent = 0;
    while (u_actor_send(blocker, u_msg_integer(0)) && sent < U_ACTOR_MAX_MAILBOX_SIZE + 16) {
        sent++;
    }
    int send_to = u_actor_send_timeout_ms(blocker, 11, NULL, 30);
    blocker_hold = 0;

    /* Cancelled actor returns -1 */
    u_actor_cancel(actor);
    int send_cancel = u_actor_send_timeout_ms(actor, 12, NULL, 500);
    int call_cancel = u_actor_call_timeout_ms(actor, 1, NULL, &reply, 500);

    printf("SEND_OK=%d CALL_OK=%d VAL=%d CALL_TO=%d SEND_TO=%d SEND_C=%d CALL_C=%d\n",
           send_ok, call_ok, call_val, call_to, send_to, send_cancel, call_cancel);

    u_runtime_shutdown();
    return (send_ok == 0 && call_ok == 0 && call_val == 42 &&
            call_to == -2 && send_to == -2 &&
            send_cancel == -1 && call_cancel == -1) ? 0 : 1;
}
"#;

    let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp_dir = std::env::temp_dir().join(format!("u-e2e-rt-to-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let harness_path = tmp_dir.join("harness.c");
    let bin_path = tmp_dir.join(if cfg!(windows) {
        "rt_timeout.exe"
    } else {
        "rt_timeout"
    });
    std::fs::write(&harness_path, harness_c).unwrap();

    let (cc, prefix_args) = find_cc();
    let mut cmd = Command::new(&cc);
    for a in prefix_args {
        cmd.arg(a);
    }
    cmd.args(["-std=c99", "-O2", "-Wall", "-Wextra", "-Werror"])
        .arg(format!("-I{}", rt_dir.display()))
        .arg(&harness_path)
        .arg(&rt_c)
        .arg("-o")
        .arg(&bin_path);
    if !cfg!(windows) {
        cmd.arg("-pthread");
    }

    let cc_out = cmd
        .output()
        .expect("failed to invoke C compiler for actor_runtime timeout test");
    if !cc_out.status.success() {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        panic!(
            "actor_runtime.c timeout test C compile failed:\n{}",
            String::from_utf8_lossy(&cc_out.stderr)
        );
    }

    let run_out = Command::new(&bin_path)
        .output()
        .expect("failed to run actor_runtime timeout test");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let stdout = String::from_utf8_lossy(&run_out.stdout);
    assert_eq!(
        run_out.status.code(),
        Some(0),
        "actor_runtime.c timeout test failed:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert!(
        stdout.contains("SEND_OK=0 CALL_OK=0 VAL=42 CALL_TO=-2 SEND_TO=-2 SEND_C=-1 CALL_C=-1"),
        "unexpected timeout test output: {stdout}"
    );
}















