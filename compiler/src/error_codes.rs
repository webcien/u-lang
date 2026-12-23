//! Built-in catalog of U-Lang compiler error and warning codes for `ul explain`.

use serde::Serialize;

/// Documentation entry for a single compiler diagnostic code.
#[derive(Debug, Clone, Serialize)]
pub struct ErrorCodeInfo {
    pub code: &'static str,
    pub title: &'static str,
    pub explanation: &'static str,
    pub bad_example: &'static str,
    pub fixed_example: &'static str,
}

static ERROR_CODES: &[ErrorCodeInfo] = &[
    // --- Lexer errors (E0001-E0005) ---
    ErrorCodeInfo {
        code: "E0001",
        title: "Unexpected character",
        explanation: "The lexer encountered a character that is not part of any valid U-Lang token in this position.",
        bad_example: "fn main() {\n    let x = 1 @ 2;\n}",
        fixed_example: "fn main() {\n    let x = 1 + 2;\n}",
    },
    ErrorCodeInfo {
        code: "E0002",
        title: "Unterminated block comment",
        explanation: "A block comment started with `/*` but reached the end of the file without a matching `*/`.",
        bad_example: "/* missing closing delimiter\nfn main() {}",
        fixed_example: "/* properly closed comment */\nfn main() {}",
    },
    ErrorCodeInfo {
        code: "E0003",
        title: "Unterminated string literal",
        explanation: "A string literal was not closed with a matching quote before the end of the input (or ended right after a trailing backslash).",
        bad_example: "fn main() {\n    let s = \"hello;\n}",
        fixed_example: "fn main() {\n    let s = \"hello\";\n}",
    },
    ErrorCodeInfo {
        code: "E0004",
        title: "Invalid escape sequence",
        explanation: "A backslash escape inside a string or character literal is not a recognized escape sequence.",
        bad_example: "fn main() {\n    let s = \"bad\\qescape\";\n}",
        fixed_example: "fn main() {\n    let s = \"valid\\nescape\";\n}",
    },
    ErrorCodeInfo {
        code: "E0005",
        title: "Invalid numeric literal",
        explanation: "A numeric literal is malformed, such as a `0x` hex prefix without hexadecimal digits or an invalid base/exponent suffix.",
        bad_example: "fn main() {\n    let n = 0x;\n}",
        fixed_example: "fn main() {\n    let n = 0x1F;\n}",
    },
    // --- Module loader errors (E0010-E0012) ---
    ErrorCodeInfo {
        code: "E0010",
        title: "Failed to open source file",
        explanation: "The module loader could not open or read the specified entry `.ul` file from disk.",
        bad_example: "ul check does_not_exist.ul",
        fixed_example: "ul check src/main.ul",
    },
    ErrorCodeInfo {
        code: "E0011",
        title: "Unresolved import",
        explanation: "An `import` declaration could not be resolved to any local file, `std.*` module, or declared dependency package.",
        bad_example: "import nonexistent_mod;\nfn main() {}",
        fixed_example: "import std.math;\nfn main() {}",
    },
    ErrorCodeInfo {
        code: "E0012",
        title: "Circular import",
        explanation: "Two or more modules import each other directly or transitively, forming a dependency cycle.",
        bad_example: "// a.ul: import b;\n// b.ul: import a;",
        fixed_example: "// Move shared types into common.ul and import common from both a.ul and b.ul.",
    },
    // --- Parser errors (E0101-E0109) ---
    ErrorCodeInfo {
        code: "E0101",
        title: "Syntax error",
        explanation: "The parser encountered an unexpected token that does not match the expected U-Lang grammar rule.",
        bad_example: "fn main( {\n    return;\n}",
        fixed_example: "fn main() {\n    return;\n}",
    },
    ErrorCodeInfo {
        code: "E0102",
        title: "Expected top-level declaration",
        explanation: "Only top-level declarations (`fn`, `type`, `struct`, `enum`, `trait`, `impl`, `actor`, `const`, `import`, `extern`) are allowed at module scope.",
        bad_example: "let x = 10;\nfn main() {}",
        fixed_example: "const X: i32 = 10;\nfn main() {}",
    },
    ErrorCodeInfo {
        code: "E0103",
        title: "Invalid actor member",
        explanation: "Inside an `actor` block, only state variables (`var`/`let`) and methods (`fn`) are permitted.",
        bad_example: "actor Counter {\n    type Inner { x: i32 }\n}",
        fixed_example: "actor Counter {\n    var count: i32 = 0;\n    pub fn inc(&mut self) { self.count = self.count + 1; }\n}",
    },
    ErrorCodeInfo {
        code: "E0104",
        title: "Invalid `self` parameter location",
        explanation: "The `self` receiver parameter is only allowed in methods declared inside `impl`, `trait`, or `actor` blocks.",
        bad_example: "fn helper(&self) -> i32 {\n    return 0;\n}",
        fixed_example: "impl Item {\n    fn value(&self) -> i32 {\n        return self.x;\n    }\n}",
    },
    ErrorCodeInfo {
        code: "E0105",
        title: "Empty type name",
        explanation: "A type annotation or type path contained an empty name segment.",
        bad_example: "fn f(x: ::Foo) {}",
        fixed_example: "fn f(x: Foo) {}",
    },
    ErrorCodeInfo {
        code: "E0106",
        title: "Unexpected UI widget value",
        explanation: "A property or child expression inside a `ui { ... }` block was not a valid widget value.",
        bad_example: "ui {\n    Window(title: fn)\n}",
        fixed_example: "ui {\n    Window(title: \"Hello\")\n}",
    },
    ErrorCodeInfo {
        code: "E0107",
        title: "Empty tuple expression",
        explanation: "The empty tuple `()` is not supported as a value expression in U-Lang. Use `void` for functions that return nothing.",
        bad_example: "fn main() {\n    let x = ();\n}",
        fixed_example: "fn noop() -> void {\n    return;\n}",
    },
    ErrorCodeInfo {
        code: "E0108",
        title: "Invalid import path",
        explanation: "An `import` statement must be followed by a module path string or identifier.",
        bad_example: "import 123;",
        fixed_example: "import std.io;",
    },
    ErrorCodeInfo {
        code: "E0109",
        title: "Unclosed format string interpolation",
        explanation: "A `{` inside a format string literal did not have a matching closing `}`.",
        bad_example: "fn main() {\n    let x = 1;\n    let s = f\"value is {x\";\n}",
        fixed_example: "fn main() {\n    let x = 1;\n    let s = f\"value is {x}\";\n}",
    },
    // --- Macro errors (E0150-E0152) ---
    ErrorCodeInfo {
        code: "E0150",
        title: "Macro recursion limit exceeded",
        explanation: "A macro expanded recursively past the maximum allowed expansion depth.",
        bad_example: "macro_rules! loop_m { () => { loop_m!() }; }",
        fixed_example: "macro_rules! base_m { () => { 0 }; (x) => { 1 + base_m!() }; }",
    },
    ErrorCodeInfo {
        code: "E0151",
        title: "No matching macro arm",
        explanation: "The tokens passed to a macro invocation did not match any pattern arm defined by `macro_rules!`.",
        bad_example: "macro_rules! double { ($e:expr) => { ($e) * 2 }; }\nfn main() { let x = double!(); }",
        fixed_example: "macro_rules! double { ($e:expr) => { ($e) * 2 }; }\nfn main() { let x = double!(21); }",
    },
    ErrorCodeInfo {
        code: "E0152",
        title: "Malformed macro syntax or delimiter",
        explanation: "A macro definition or invocation contains an unclosed delimiter or invalid macro rule syntax.",
        bad_example: "fn main() {\n    let x = my_macro!(1 + 2;\n}",
        fixed_example: "fn main() {\n    let x = my_macro!(1 + 2);\n}",
    },
    // --- Declaration, trait & generic errors (E0201-E0222) ---
    ErrorCodeInfo {
        code: "E0201",
        title: "Duplicate struct/type declaration",
        explanation: "More than one `type` or `struct` declaration shares the same name in the same scope.",
        bad_example: "type Point { x: i32 }\ntype Point { y: i32 }",
        fixed_example: "type Point2D { x: i32, y: i32 }\ntype Point3D { x: i32, y: i32, z: i32 }",
    },
    ErrorCodeInfo {
        code: "E0202",
        title: "Duplicate struct field",
        explanation: "A `type` or `struct` defines two fields with the same name.",
        bad_example: "type Pair {\n    x: i32,\n    x: i32,\n}",
        fixed_example: "type Pair {\n    x: i32,\n    y: i32,\n}",
    },
    ErrorCodeInfo {
        code: "E0203",
        title: "Duplicate trait declaration",
        explanation: "More than one `trait` declaration shares the same name.",
        bad_example: "trait Show { fn show(&self) -> str; }\ntrait Show { fn fmt(&self) -> str; }",
        fixed_example: "trait Show { fn show(&self) -> str; }\ntrait DebugFmt { fn fmt(&self) -> str; }",
    },
    ErrorCodeInfo {
        code: "E0204",
        title: "Duplicate trait method",
        explanation: "A `trait` declares two methods with the same name.",
        bad_example: "trait Foo {\n    fn bar(&self);\n    fn bar(&self) -> i32;\n}",
        fixed_example: "trait Foo {\n    fn bar(&self);\n    fn baz(&self) -> i32;\n}",
    },
    ErrorCodeInfo {
        code: "E0205",
        title: "Duplicate actor declaration",
        explanation: "More than one `actor` declaration shares the same name.",
        bad_example: "actor Worker {}\nactor Worker {}",
        fixed_example: "actor WorkerA {}\nactor WorkerB {}",
    },
    ErrorCodeInfo {
        code: "E0206",
        title: "Duplicate actor method",
        explanation: "An `actor` defines two methods with the same name.",
        bad_example: "actor Counter {\n    fn get(&self) -> i32 { return 0; }\n    fn get(&self) -> i32 { return 1; }\n}",
        fixed_example: "actor Counter {\n    fn get(&self) -> i32 { return 0; }\n    fn reset(&mut self) {}\n}",
    },
    ErrorCodeInfo {
        code: "E0207",
        title: "Duplicate function declaration",
        explanation: "More than one top-level function shares the same name.",
        bad_example: "fn add(a: i32, b: i32) -> i32 { return a + b; }\nfn add(a: i64, b: i64) -> i64 { return a + b; }",
        fixed_example: "fn add_i32(a: i32, b: i32) -> i32 { return a + b; }\nfn add_i64(a: i64, b: i64) -> i64 { return a + b; }",
    },
    ErrorCodeInfo {
        code: "E0208",
        title: "Duplicate parameter name",
        explanation: "A function or closure declares multiple parameters with the same name.",
        bad_example: "fn sum(x: i32, x: i32) -> i32 {\n    return x + x;\n}",
        fixed_example: "fn sum(x: i32, y: i32) -> i32 {\n    return x + y;\n}",
    },
    ErrorCodeInfo {
        code: "E0209",
        title: "Undefined impl target type",
        explanation: "An `impl` block targets a type name that has not been declared.",
        bad_example: "impl MissingType {\n    fn ping(&self) {}\n}",
        fixed_example: "type PresentType { id: i32 }\nimpl PresentType {\n    fn ping(&self) {}\n}",
    },
    ErrorCodeInfo {
        code: "E0210",
        title: "Duplicate method on type",
        explanation: "An `impl` defines a method name that is already implemented for the target type.",
        bad_example: "impl Point {\n    fn x(&self) -> i32 { return self.x; }\n    fn x(&self) -> i32 { return self.x; }\n}",
        fixed_example: "impl Point {\n    fn get_x(&self) -> i32 { return self.x; }\n    fn get_y(&self) -> i32 { return self.y; }\n}",
    },
    ErrorCodeInfo {
        code: "E0211",
        title: "Unknown trait in generic bound",
        explanation: "A type parameter bound references a trait that is not defined or built in.",
        bad_example: "fn run<T: NoSuchTrait>(x: T) {}",
        fixed_example: "trait Runnable { fn run(&self); }\nfn run<T: Runnable>(x: T) {}",
    },
    ErrorCodeInfo {
        code: "E0212",
        title: "Missing required trait method",
        explanation: "An `impl Trait for Type` block does not implement all required methods declared by the trait.",
        bad_example: "trait Greet { fn hello(&self) -> str; }\ntype Bot {}\nimpl Greet for Bot {}",
        fixed_example: "trait Greet { fn hello(&self) -> str; }\ntype Bot {}\nimpl Greet for Bot {\n    fn hello(&self) -> str { return \"hi\"; }\n}",
    },
    ErrorCodeInfo {
        code: "E0213",
        title: "Trait method parameter mismatch",
        explanation: "A method in an `impl Trait for Type` block has parameter types that do not match the trait signature.",
        bad_example: "trait Adder { fn add(&self, x: i32) -> i32; }\nimpl Adder for Box {\n    fn add(&self, x: str) -> i32 { return 0; }\n}",
        fixed_example: "trait Adder { fn add(&self, x: i32) -> i32; }\nimpl Adder for Box {\n    fn add(&self, x: i32) -> i32 { return x; }\n}",
    },
    ErrorCodeInfo {
        code: "E0214",
        title: "Trait method return type mismatch",
        explanation: "A method in an `impl Trait for Type` block returns a different type than required by the trait signature.",
        bad_example: "trait Size { fn len(&self) -> i32; }\nimpl Size for Box {\n    fn len(&self) -> str { return \"0\"; }\n}",
        fixed_example: "trait Size { fn len(&self) -> i32; }\nimpl Size for Box {\n    fn len(&self) -> i32 { return 0; }\n}",
    },
    ErrorCodeInfo {
        code: "E0215",
        title: "Unknown generic type",
        explanation: "A generic type name referenced during monomorphization does not correspond to any declared generic struct or enum.",
        bad_example: "fn f(x: NoSuchGeneric<i32>) {}",
        fixed_example: "type Wrapper<T> { val: T }\nfn f(x: Wrapper<i32>) {}",
    },
    ErrorCodeInfo {
        code: "E0216",
        title: "Unknown associated type in trait impl",
        explanation: "An `impl Trait for Type` block defines an associated `type` that is not declared by the trait.",
        bad_example: "trait Iter { type Item; }\nimpl Iter for Rng {\n    type Extra = i32;\n}",
        fixed_example: "trait Iter { type Item; }\nimpl Iter for Rng {\n    type Item = i32;\n}",
    },
    ErrorCodeInfo {
        code: "E0220",
        title: "Wrong number of generic type arguments",
        explanation: "A generic struct, enum, or function was instantiated with fewer or more type arguments than declared.",
        bad_example: "type Pair<A, B> { first: A, second: B }\nfn f(p: Pair<i32>) {}",
        fixed_example: "type Pair<A, B> { first: A, second: B }\nfn f(p: Pair<i32, str>) {}",
    },
    ErrorCodeInfo {
        code: "E0221",
        title: "Trait bound not satisfied",
        explanation: "A concrete type supplied for a generic type parameter does not implement the required trait bound (such as `Copy` or a user trait).",
        bad_example: "fn dup<T: Copy>(x: T) -> T { return x; }\nfn main() { let s = String::from(\"a\"); dup(s); }",
        fixed_example: "fn dup<T: Copy>(x: T) -> T { return x; }\nfn main() { let n = 42; dup(n); }",
    },
    ErrorCodeInfo {
        code: "E0222",
        title: "Conflicting inferred type arguments",
        explanation: "Generic type inference deduced two incompatible concrete types for the same type parameter in a single call.",
        bad_example: "fn same<T>(a: T, b: T) -> T { return a; }\nfn main() { same(1, \"two\"); }",
        fixed_example: "fn same<T>(a: T, b: T) -> T { return a; }\nfn main() { same(1, 2); }",
    },
    // --- Type checker errors (E0301-E0326) ---
    ErrorCodeInfo {
        code: "E0301",
        title: "Type mismatch",
        explanation: "An expression has a type that is incompatible with the expected type in this context (assignment, argument, return value, or operator).",
        bad_example: "fn main() {\n    let x: i32 = \"oops\";\n}",
        fixed_example: "fn main() {\n    let x: i32 = 42;\n}",
    },
    ErrorCodeInfo {
        code: "E0302",
        title: "Missing return on some control-flow paths",
        explanation: "A function declares a non-`void` return type, but at least one execution path reaches the end of the function without returning a value.",
        bad_example: "fn sign(x: i32) -> i32 {\n    if x > 0 { return 1; }\n}",
        fixed_example: "fn sign(x: i32) -> i32 {\n    if x > 0 { return 1; }\n    return 0;\n}",
    },
    ErrorCodeInfo {
        code: "E0303",
        title: "Cannot bind variable to void expression",
        explanation: "A `let` or `var` binding attempted to store the result of an expression that evaluates to `void`.",
        bad_example: "fn log() -> void {}\nfn main() {\n    let x = log();\n}",
        fixed_example: "fn log() -> void {}\nfn main() {\n    log();\n}",
    },
    ErrorCodeInfo {
        code: "E0304",
        title: "Condition must be `bool`",
        explanation: "The condition of an `if` or `while` statement must have type `bool`; integers and other types are not implicitly converted to booleans.",
        bad_example: "fn main() {\n    let x = 1;\n    if x { print(\"yes\"); }\n}",
        fixed_example: "fn main() {\n    let x = 1;\n    if x != 0 { print(\"yes\"); }\n}",
    },
    ErrorCodeInfo {
        code: "E0305",
        title: "Invalid `for` range bounds",
        explanation: "The start and end bounds of a `for i in start..end` loop must be integer expressions.",
        bad_example: "fn main() {\n    for i in \"a\"..\"z\" {}\n}",
        fixed_example: "fn main() {\n    for i in 0..10 {}\n}",
    },
    ErrorCodeInfo {
        code: "E0306",
        title: "Missing return value",
        explanation: "A `return;` statement without an expression was used inside a function that requires a non-`void` return value.",
        bad_example: "fn answer() -> i32 {\n    return;\n}",
        fixed_example: "fn answer() -> i32 {\n    return 42;\n}",
    },
    ErrorCodeInfo {
        code: "E0307",
        title: "`break` or `continue` outside of a loop",
        explanation: "A `break` or `continue` statement can only appear inside a `while` or `for` loop body.",
        bad_example: "fn main() {\n    break;\n}",
        fixed_example: "fn main() {\n    while true {\n        break;\n    }\n}",
    },
    ErrorCodeInfo {
        code: "E0308",
        title: "Cannot assign to immutable variable",
        explanation: "Variables declared with `let` are immutable by default. Declare the variable with `var` to reassign or mutate it.",
        bad_example: "fn main() {\n    let x = 1;\n    x = 2;\n}",
        fixed_example: "fn main() {\n    var x = 1;\n    x = 2;\n}",
    },
    ErrorCodeInfo {
        code: "E0309",
        title: "Undefined variable",
        explanation: "A variable identifier was used before being declared in the current scope.",
        bad_example: "fn main() {\n    print(total);\n}",
        fixed_example: "fn main() {\n    let total = 0;\n    print(total);\n}",
    },
    ErrorCodeInfo {
        code: "E0310",
        title: "Unsafe operation outside `unsafe` block",
        explanation: "Calling an `extern` FFI function or performing an unsafe operation requires an explicit `unsafe { ... }` block.",
        bad_example: "extern \"C\" { fn puts(s: str) -> i32; }\nfn main() { puts(\"hi\"); }",
        fixed_example: "extern \"C\" { fn puts(s: str) -> i32; }\nfn main() { unsafe { puts(\"hi\"); } }",
    },
    ErrorCodeInfo {
        code: "E0311",
        title: "Duplicate field in struct initializer",
        explanation: "A struct literal specified the same field name more than once.",
        bad_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1, x: 2, y: 3 }; }",
        fixed_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1, y: 3 }; }",
    },
    ErrorCodeInfo {
        code: "E0312",
        title: "Unknown struct field",
        explanation: "A struct initializer or field access referenced a field name that does not exist on the type.",
        bad_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1, z: 2 }; }",
        fixed_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1, y: 2 }; }",
    },
    ErrorCodeInfo {
        code: "E0313",
        title: "Missing field in struct initializer",
        explanation: "A struct literal did not initialize all fields declared by the type.",
        bad_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1 }; }",
        fixed_example: "type Point { x: i32, y: i32 }\nfn main() { let p = Point { x: 1, y: 0 }; }",
    },
    ErrorCodeInfo {
        code: "E0314",
        title: "Cannot access private actor state field",
        explanation: "State variables inside an actor are isolated and cannot be accessed directly from outside the actor. Call a method on the actor instead.",
        bad_example: "actor Counter { var n: i32 = 0; }\nfn read(c: &Counter) -> i32 { return c.n; }",
        fixed_example: "actor Counter { var n: i32 = 0; pub fn get(&self) -> i32 { return self.n; } }\nfn read(c: &Counter) -> i32 { return c.get(); }",
    },
    ErrorCodeInfo {
        code: "E0315",
        title: "Wrong number of arguments or missing payload",
        explanation: "A function, method, builtin, or enum variant constructor was invoked with the wrong arity.",
        bad_example: "fn greet(name: str) { print(name); }\nfn main() { greet(); }",
        fixed_example: "fn greet(name: str) { print(name); }\nfn main() { greet(\"U\"); }",
    },
    ErrorCodeInfo {
        code: "E0316",
        title: "Undefined function",
        explanation: "A call referenced a function name that is not defined or imported in the current module.",
        bad_example: "fn main() {\n    missing_fn();\n}",
        fixed_example: "fn helper() {}\nfn main() {\n    helper();\n}",
    },
    ErrorCodeInfo {
        code: "E0317",
        title: "No such method on type",
        explanation: "The receiver type does not have a method with the requested name.",
        bad_example: "fn main() {\n    var v: Vec<i32> = Vec::new();\n    v.append(1);\n}",
        fixed_example: "fn main() {\n    var v: Vec<i32> = Vec::new();\n    v.push(1);\n}",
    },
    ErrorCodeInfo {
        code: "E0318",
        title: "Cannot match on non-enum type",
        explanation: "An enum-pattern `match` statement was used on a type that does not support pattern matching.",
        bad_example: "type Point { x: i32 }\nfn f(p: Point) { match p { _ => {} } }",
        fixed_example: "enum State { Ready, Done }\nfn f(s: State) { match s { Ready => {}, Done => {} } }",
    },
    ErrorCodeInfo {
        code: "E0319",
        title: "Invalid tuple pattern in match",
        explanation: "A tuple pattern arm was used to match a value that is not a tuple of matching arity.",
        bad_example: "fn f(x: i32) {\n    match x { (a, b) => {} }\n}",
        fixed_example: "fn f(p: (i32, i32)) {\n    match p { (a, b) => {} }\n}",
    },
    ErrorCodeInfo {
        code: "E0320",
        title: "Non-exhaustive `match` expression",
        explanation: "A `match` statement does not cover all possible variants of an enum or both `true`/`false` for `bool`. Add the missing arms or a `_` wildcard arm.",
        bad_example: "enum Color { Red, Blue }\nfn f(c: Color) {\n    match c { Color::Red => {} }\n}",
        fixed_example: "enum Color { Red, Blue }\nfn f(c: Color) {\n    match c { Color::Red => {}, Color::Blue => {} }\n}",
    },
    ErrorCodeInfo {
        code: "E0321",
        title: "`main` cannot be declared `async`",
        explanation: "The program entry point `fn main()` must be synchronous.",
        bad_example: "async fn main() {}",
        fixed_example: "fn main() {}",
    },
    ErrorCodeInfo {
        code: "E0322",
        title: "`await` requires a `Future<T>`",
        explanation: "The `await` operator can only be applied to a value of type `Future<T>` returned by an `async fn`.",
        bad_example: "async fn f() -> i32 {\n    return await 42;\n}",
        fixed_example: "async fn get_val() -> i32 { return 42; }\nasync fn f() -> i32 {\n    return await get_val();\n}",
    },
    ErrorCodeInfo {
        code: "E0323",
        title: "Cannot clone move-only handle",
        explanation: "Some types such as `Future<T>` are move-only handles and cannot be cloned.",
        bad_example: "async fn work() -> i32 { return 1; }\nasync fn f() { let a = work(); let b = a.clone(); }",
        fixed_example: "async fn work() -> i32 { return 1; }\nasync fn f() { let a = work(); let res = await a; }",
    },
    ErrorCodeInfo {
        code: "E0324",
        title: "Invalid `?` operator operand",
        explanation: "The `?` error-propagation operator can only be applied to `Result<T, E>` or `Option<T>` values.",
        bad_example: "fn f(x: i32) -> i32 {\n    return x?;\n}",
        fixed_example: "fn f(x: Option<i32>) -> Option<i32> {\n    let v = x?;\n    return Option::Some(v);\n}",
    },
    ErrorCodeInfo {
        code: "E0325",
        title: "Private item accessed across modules",
        explanation: "A function, type, struct, enum, trait, or constant defined without `pub` is private to its own module and cannot be accessed from another module.",
        bad_example: "// helper.ul: fn secret() -> i32 { return 1; }\n// main.ul: import helper; fn main() { secret(); }",
        fixed_example: "// helper.ul: pub fn secret() -> i32 { return 1; }\n// main.ul: import helper; fn main() { secret(); }",
    },
    ErrorCodeInfo {
        code: "E0326",
        title: "Trait is not object-safe",
        explanation: "A trait cannot be used as a dynamic trait object (`dyn Trait`) if any of its methods lack a `self` receiver or use incompatible signatures.",
        bad_example: "trait Factory { fn create() -> i32; }\nfn use_it(f: &dyn Factory) {}",
        fixed_example: "trait Maker { fn make(&self) -> i32; }\nfn use_it(f: &dyn Maker) {}",
    },
    // --- Ownership & borrow checker errors (E0401-E0410) ---
    ErrorCodeInfo {
        code: "E0401",
        title: "Use of moved value",
        explanation: "Ownership of a non-`Copy` value was transferred (moved) earlier, so the original variable can no longer be used.",
        bad_example: "fn take(s: String) {}\nfn main() {\n    let s = String::from(\"hi\");\n    take(s);\n    print(s);\n}",
        fixed_example: "fn borrow(s: &String) {}\nfn main() {\n    let s = String::from(\"hi\");\n    borrow(&s);\n    print(s);\n}",
    },
    ErrorCodeInfo {
        code: "E0402",
        title: "Use of possibly-moved value",
        explanation: "On at least one control-flow branch (such as inside an `if`), a non-`Copy` value was moved, so using it after the branch is unsafe.",
        bad_example: "fn take(s: String) {}\nfn f(flag: bool) {\n    let s = String::from(\"hi\");\n    if flag { take(s); }\n    print(s);\n}",
        fixed_example: "fn take(s: String) {}\nfn f(flag: bool) {\n    let s = String::from(\"hi\");\n    if flag {\n        take(s);\n        return;\n    }\n    print(s);\n}",
    },
    ErrorCodeInfo {
        code: "E0403",
        title: "Cannot borrow immutably while mutably borrowed",
        explanation: "A variable cannot have an immutable borrow (`&x`) active at the same time as a mutable borrow (`&mut x`).",
        bad_example: "fn main() {\n    var x = 1;\n    let m = &mut x;\n    let r = &x;\n}",
        fixed_example: "fn main() {\n    var x = 1;\n    let r = &x;\n    print(r);\n    let m = &mut x;\n}",
    },
    ErrorCodeInfo {
        code: "E0404",
        title: "Cannot borrow mutably while already borrowed",
        explanation: "A mutable borrow (`&mut x`) requires exclusive access; no other immutable or mutable borrows of `x` may be active simultaneously.",
        bad_example: "fn main() {\n    var x = 1;\n    let r = &x;\n    let m = &mut x;\n}",
        fixed_example: "fn main() {\n    var x = 1;\n    let r = &x;\n    print(r);\n    let m = &mut x;\n}",
    },
    ErrorCodeInfo {
        code: "E0405",
        title: "Cannot assign to borrowed variable",
        explanation: "A variable cannot be overwritten while an active reference borrows it.",
        bad_example: "fn main() {\n    var x = 1;\n    let r = &x;\n    x = 2;\n    print(r);\n}",
        fixed_example: "fn main() {\n    var x = 1;\n    let r = &x;\n    print(r);\n    x = 2;\n}",
    },
    ErrorCodeInfo {
        code: "E0406",
        title: "Cannot assign to immutable variable",
        explanation: "The ownership checker detected an assignment to a variable declared with `let`. Use `var` for mutable bindings.",
        bad_example: "fn main() {\n    let count = 0;\n    count = 1;\n}",
        fixed_example: "fn main() {\n    var count = 0;\n    count = 1;\n}",
    },
    ErrorCodeInfo {
        code: "E0407",
        title: "Borrowed value does not live long enough",
        explanation: "A reference to a shorter-lived value cannot be assigned to a variable or returned out of a scope where the referent would be dropped.",
        bad_example: "fn dangling() -> &i32 {\n    let x = 10;\n    return &x;\n}",
        fixed_example: "fn owned() -> i32 {\n    let x = 10;\n    return x;\n}",
    },
    ErrorCodeInfo {
        code: "E0409",
        title: "Cannot iterate by value over non-Copy `Vec`",
        explanation: "Iterating directly with `for x in vec` over a `Vec<T>` whose elements are non-`Copy` would move elements out of the vector. Iterate by reference with `for x in &vec`.",
        bad_example: "fn show_all(v: Vec<String>) {\n    for s in v { print(s); }\n}",
        fixed_example: "fn show_all(v: Vec<String>) {\n    for s in &v { print(s); }\n}",
    },
    ErrorCodeInfo {
        code: "E0410",
        title: "Cannot assign to captured variable inside closure",
        explanation: "Closures capture outer variables by immutable binding or value and cannot reassign them directly.",
        bad_example: "fn main() {\n    var x = 0;\n    let f = || { x = 1; };\n}",
        fixed_example: "fn main() {\n    let f = |x: i32| -> i32 { return x + 1; };\n    let y = f(0);\n}",
    },
    // --- Concurrency checker errors (E0501-E0503) ---
    ErrorCodeInfo {
        code: "E0501",
        title: "Actor state has non-isolated type",
        explanation: "Actor state variables must have isolated/sendable types so actor state cannot be aliased across threads.",
        bad_example: "actor Bad {\n    var r: &i32;\n}",
        fixed_example: "actor Good {\n    var count: i32 = 0;\n}",
    },
    ErrorCodeInfo {
        code: "E0502",
        title: "Actor method cannot return reference to state",
        explanation: "Returning a reference from an actor method would expose internal actor state without message-passing isolation. Return an owned value or `Copy` value instead.",
        bad_example: "actor Counter {\n    var count: i32 = 0;\n    pub fn get(&self) -> &i32 { return &self.count; }\n}",
        fixed_example: "actor Counter {\n    var count: i32 = 0;\n    pub fn get(&self) -> i32 { return self.count; }\n}",
    },
    ErrorCodeInfo {
        code: "E0503",
        title: "Actor method cannot accept mutable reference parameter",
        explanation: "Actor methods cannot take `&mut` parameters to prevent shared mutable state across actor boundaries. Pass values by ownership or immutable reference.",
        bad_example: "actor Worker {\n    pub fn mutate(&mut self, x: &mut i32) {}\n}",
        fixed_example: "actor Worker {\n    pub fn process(&mut self, x: i32) {}\n}",
    },
    // --- Embedded / no-alloc errors (E0701) ---
    ErrorCodeInfo {
        code: "E0701",
        title: "Forbidden allocation or runtime feature in `embedded-no-alloc`",
        explanation: "Under `--profile embedded-no-alloc`, heap allocations (`String`, `Vec`, `HashMap`), `async`, and `actor` features are disallowed.",
        bad_example: "fn main() {\n    var v: Vec<i32> = Vec::new();\n}",
        fixed_example: "fn main() -> i32 {\n    let x: i32 = 42;\n    return x;\n}",
    },
    // --- Linter warnings (W0006-W0205) ---
    ErrorCodeInfo {
        code: "W0006",
        title: "Empty control-flow block",
        explanation: "An `if`, `else`, `while`, `for`, or `unsafe` block has no statements inside it. Remove it or add the intended logic.",
        bad_example: "fn main() {\n    if true {}\n}",
        fixed_example: "fn main() {\n    if true {\n        print(\"active\");\n    }\n}",
    },
    ErrorCodeInfo {
        code: "W0007",
        title: "Enum or trait name should use PascalCase",
        explanation: "By U-Lang naming conventions, `enum` and `trait` declarations should use PascalCase (e.g., `MyTrait`, `HttpStatus`).",
        bad_example: "enum my_state { ok, err }",
        fixed_example: "enum MyState { Ok, Err }",
    },
    ErrorCodeInfo {
        code: "W0101",
        title: "Line exceeds maximum length",
        explanation: "A source line exceeds the configured maximum line length (100 characters by default). Wrap the expression or statement across multiple lines.",
        bad_example: "let msg = \"this is a very long string literal that goes well past the one hundred character limit...\";",
        fixed_example: "let msg = \"short line\";",
    },
    ErrorCodeInfo {
        code: "W0102",
        title: "Trailing whitespace",
        explanation: "A line ends with one or more trailing spaces or tabs. Run `ul fmt --write` or remove trailing whitespace.",
        bad_example: "let x = 1;   ",
        fixed_example: "let x = 1;",
    },
    ErrorCodeInfo {
        code: "W0201",
        title: "Type or actor name should use PascalCase",
        explanation: "By U-Lang naming conventions, `type`/`struct` and `actor` declarations should use PascalCase.",
        bad_example: "type user_profile { name: str }",
        fixed_example: "type UserProfile { name: str }",
    },
    ErrorCodeInfo {
        code: "W0202",
        title: "Function name should use snake_case",
        explanation: "By U-Lang naming conventions, function and method names should use snake_case.",
        bad_example: "fn ComputeSum(a: i32, b: i32) -> i32 { return a + b; }",
        fixed_example: "fn compute_sum(a: i32, b: i32) -> i32 { return a + b; }",
    },
    ErrorCodeInfo {
        code: "W0203",
        title: "Function exceeds recommended line count",
        explanation: "A function is longer than the configured maximum line count (80 lines by default). Consider splitting it into smaller helper functions.",
        bad_example: "fn very_long() {\n    // > 80 lines\n}",
        fixed_example: "fn step_one() {}\nfn step_two() {}\nfn orchestrate() { step_one(); step_two(); }",
    },
    ErrorCodeInfo {
        code: "W0204",
        title: "Variable name should use snake_case",
        explanation: "By U-Lang naming conventions, variable bindings (including tuple destructuring bindings) should use snake_case.",
        bad_example: "fn main() {\n    let (BadName, ok) = (1, 2);\n}",
        fixed_example: "fn main() {\n    let (good_name, ok) = (1, 2);\n}",
    },
    ErrorCodeInfo {
        code: "W0205",
        title: "Duplicate binding in tuple destructuring",
        explanation: "A tuple destructuring pattern binds the same variable name more than once, shadowing the earlier value.",
        bad_example: "fn main() {\n    let (dup, dup) = (1, 2);\n}",
        fixed_example: "fn main() {\n    let (first, second) = (1, 2);\n}",
    },
];

/// Look up documentation for a diagnostic code (case-insensitive, surrounding whitespace ignored).
pub fn explain_code(code: &str) -> Option<&'static ErrorCodeInfo> {
    let normalized = code.trim().to_ascii_uppercase();
    ERROR_CODES.iter().find(|entry| entry.code == normalized)
}

/// Return the full catalog of documented diagnostic codes.
pub fn all_codes() -> &'static [ErrorCodeInfo] {
    ERROR_CODES
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_codes_are_unique_and_non_empty() {
        let mut seen = HashSet::new();
        for info in all_codes() {
            assert!(
                seen.insert(info.code),
                "duplicate error code entry: {}",
                info.code
            );
            assert!(
                (info.code.starts_with('E') || info.code.starts_with('W'))
                    && info.code.len() == 5,
                "invalid code format: {}",
                info.code
            );
            assert!(!info.title.trim().is_empty(), "empty title for {}", info.code);
            assert!(
                !info.explanation.trim().is_empty(),
                "empty explanation for {}",
                info.code
            );
            assert!(
                !info.bad_example.trim().is_empty(),
                "empty bad_example for {}",
                info.code
            );
            assert!(
                !info.fixed_example.trim().is_empty(),
                "empty fixed_example for {}",
                info.code
            );
        }
        assert!(seen.len() >= 70, "expected full compiler diagnostic catalog");
    }

    #[test]
    fn test_case_insensitive_lookup() {
        let upper = explain_code("E0301").expect("E0301 should exist");
        let lower = explain_code("e0301").expect("e0301 should exist");
        let spaced = explain_code("  e0301  ").expect("trimmed e0301 should exist");
        assert_eq!(upper.code, lower.code);
        assert_eq!(upper.code, spaced.code);
        assert_eq!(explain_code("w0202").unwrap().code, "W0202");
        assert!(explain_code("E9999").is_none());
        assert!(explain_code("").is_none());
    }
}
