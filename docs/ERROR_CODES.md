# U-Lang Diagnostic Error & Warning Codes

This reference catalogs every error (`E0xxx`) and warning (`W0xxx`) code emitted by `compiler/src/`. For instant offline lookup in your terminal, run:

```bash
ul explain <CODE>
```

---

## Lexing & Module Loading (`E0001`–`E0012`)

| Code | Source | Meaning |
|---|---|---|
| `E0001` | `lexer.rs` | Unexpected character or missing digit in floating-point exponent. |
| `E0002` | `lexer.rs` | Unterminated block comment (`/* ...`). |
| `E0003` | `lexer.rs` | Unterminated string literal. |
| `E0004` | `lexer.rs` | Invalid escape sequence in string literal. |
| `E0005` | `lexer.rs` | Invalid or out-of-range integer literal (`0x`, `0b`, decimal). |
| `E0010` | `module_loader.rs` | Failed to open or read source file. |
| `E0011` | `module_loader.rs` | Imported module or `std.*` module not found or unreadable. |
| `E0012` | `module_loader.rs` | Circular module import detected. |

## Parsing & Macros (`E0101`–`E0152`)

| Code | Source | Meaning |
|---|---|---|
| `E0101` | `parser.rs` | Unexpected token (syntax mismatch). |
| `E0102` | `parser.rs` | Expected top-level declaration. |
| `E0103` | `parser.rs` | Invalid declaration/modifier syntax. |
| `E0104` | `parser.rs` | Misplaced or malformed `self` parameter (allowed only in `impl`, `trait`, or `actor` methods). |
| `E0105` | `parser.rs` | Empty type name. |
| `E0106` | `parser.rs` | Unexpected widget value inside a `ui` block. |
| `E0107` | `parser.rs` | Invalid expression (including empty tuple `()` value or missing block tail expression). |
| `E0108` | `parser.rs` | Malformed top-level attribute / `#[cfg(...)]` directive. |
| `E0109` | `parser.rs` | Invalid f-string interpolation (`f"..."` unclosed `{`, empty `{}`, or invalid inner expression). |
| `E0150` | `macro_expander.rs` | Macro recursion limit exceeded while expanding `macro_rules!`. |
| `E0151` | `macro_expander.rs` | No matching arm in `macro_rules!` invocation. |
| `E0152` | `macro_expander.rs` | Malformed `macro_rules!` definition or unclosed delimiter in macro invocation. |

## Declarations, Traits & Generics (`E0201`–`E0222`)

| Code | Source | Meaning |
|---|---|---|
| `E0201` | `type_checker.rs` | Duplicate `struct`/`type` or `enum` declaration. |
| `E0202` | `type_checker.rs` | Duplicate field in `struct`/`type` or duplicate variant in `enum`. |
| `E0203` | `type_checker.rs` | Duplicate `trait` declaration. |
| `E0204` | `type_checker.rs` | Duplicate method in `trait`. |
| `E0205` | `type_checker.rs` | Duplicate `actor` declaration. |
| `E0206` | `type_checker.rs` | Duplicate method in `actor`. |
| `E0207` | `type_checker.rs` | Duplicate function, `extern` function, or `const` declaration. |
| `E0208` | `type_checker.rs` | Duplicate parameter name (function/closure) or duplicate binding in tuple pattern. |
| `E0209` | `type_checker.rs` | `impl` target type is not defined. |
| `E0210` | `type_checker.rs` | Duplicate method definition for a type. |
| `E0211` | `type_checker.rs`, `monomorphize.rs` | Trait is not defined (in `impl Trait for T` or generic bound). |
| `E0212` | `type_checker.rs` | `impl` of trait is missing a required method. |
| `E0213` | `type_checker.rs` | Trait method implementation has mismatched parameter types. |
| `E0214` | `type_checker.rs` | Trait method implementation has mismatched return type. |
| `E0215` | `type_checker.rs`, `monomorphize.rs` | Unknown type, generic type, or trait name. |
| `E0216` | `type_checker.rs` | Duplicate state variable in `actor` or invalid type declaration detail. |
| `E0220` | `monomorphize.rs` | Wrong number of type arguments for generic struct, enum, or function. |
| `E0221` | `monomorphize.rs` | Type does not satisfy required trait bound (`Copy`, `Clone`, or user trait). |
| `E0222` | `monomorphize.rs` | Conflicting or uninferable type argument in generic call. |

## Type Checking, Expressions & Visibility (`E0301`–`E0326`)

| Code | Source | Meaning |
|---|---|---|
| `E0301` | `type_checker.rs` | Type mismatch (general). |
| `E0302` | `type_checker.rs` | Non-void function does not return a value on all control-flow paths. |
| `E0303` | `type_checker.rs` | Cannot bind a variable/pattern to a `void` expression. |
| `E0304` | `type_checker.rs` | `if` or `while` condition must be `bool`. |
| `E0305` | `type_checker.rs` | Invalid `for ... in` iterable (expected `Vec<T>`, `&Vec<T>`, or integer range). |
| `E0306` | `type_checker.rs` | Missing or mismatched `return` value type. |
| `E0307` | `type_checker.rs` | `break` or `continue` used outside a loop. |
| `E0308` | `type_checker.rs` | Assignment to immutable variable, constant, or through `&T`. |
| `E0309` | `type_checker.rs` | Undefined variable or `self` used outside a method. |
| `E0310` | `type_checker.rs` | Call to `extern "C"` function requires an `unsafe { ... }` block. |
| `E0311` | `type_checker.rs` | Duplicate field in struct initializer. |
| `E0312` | `type_checker.rs` | Unknown field on struct/type or actor. |
| `E0313` | `type_checker.rs` | Missing required field in struct initializer. |
| `E0314` | `type_checker.rs` | Illegal direct access to private actor state field. |
| `E0315` | `type_checker.rs` | Wrong argument count (arity) for function, method, or builtin. |
| `E0316` | `type_checker.rs`, `monomorphize.rs` | Undefined function or generic function. |
| `E0317` | `type_checker.rs` | Method not found on `Vec`, `HashMap`, struct, or trait. |
| `E0318` | `type_checker.rs` | Cannot `match` enum variant pattern on a non-enum type. |
| `E0319` | `type_checker.rs` | Invalid `match` / `if let` pattern or mismatched arm type. |
| `E0320` | `type_checker.rs` | Non-exhaustive `match` (add missing variants/cases or `_` wildcard). |
| `E0321` | `type_checker.rs` | `fn main()` cannot be declared `async`. |
| `E0322` | `type_checker.rs` | `await` applied to a non-`Future<T>` expression. |
| `E0323` | `type_checker.rs` | Cannot `.clone()` a `Future<T>` (futures are move-only). |
| `E0324` | `type_checker.rs` | `?` operator applied to non-`Option`/`Result` or mismatched enclosing return type. |
| `E0325` | `type_checker.rs` | Accessing a private item from another module (mark it `pub`). |
| `E0326` | `type_checker.rs` | Trait is not object-safe for `&dyn Trait` (missing `self` receiver or uses `Self` in params/return). |

## Ownership, Borrowing & Closures (`E0401`–`E0410`)

| Code | Source | Meaning |
|---|---|---|
| `E0401` | `ownership_checker.rs` | Use of moved or partially moved value. |
| `E0402` | `ownership_checker.rs` | Use of possibly-moved or possibly partially moved value (after conditional branch/loop). |
| `E0403` | `ownership_checker.rs` | Cannot borrow, read, call, or capture value while it is mutably borrowed. |
| `E0404` | `ownership_checker.rs` | Cannot borrow as mutable (`&mut`) because value is already borrowed. |
| `E0405` | `ownership_checker.rs` | Cannot assign to, mutate, or move value while it is borrowed. |
| `E0406` | `ownership_checker.rs` | Cannot assign to or mutably borrow an immutable `let` variable (use `var`). |
| `E0407` | `ownership_checker.rs` | Borrowed value does not live long enough (e.g., returning `&local`). |
| `E0409` | `ownership_checker.rs` | Illegal move out of `Vec` iteration/index, dereference, or non-`Copy` aggregate field. |
| `E0410` | `type_checker.rs` | Closure captures a non-`Copy` variable, exceeds the 64-byte inline env, or assigns to a captured variable. |

## Concurrency & Actors (`E0501`–`E0503`)

| Code | Source | Meaning |
|---|---|---|
| `E0501` | `concurrency_checker.rs` | Actor state variable has non-isolated type (`&T`, `&mut T`, or `ptr`). |
| `E0502` | `concurrency_checker.rs` | Actor method cannot return a reference to internal actor state. |
| `E0503` | `concurrency_checker.rs` | Actor method cannot accept `&mut T` parameters. |

## Embedded / No-Alloc Profile (`E0701`)

| Code | Source | Meaning |
|---|---|---|
| `E0701` | `embedded.rs` | Construct forbidden under `--profile embedded-no-alloc` (heap types `String`/`Box`/`Vec`/`HashMap`, `f"..."`, `dyn Trait`, `async`/`await`/`Future`, `actor`/`spawn`, or allocating builtins `box_new`, `vec_new`, `hashmap_new`, `string_from`, `string_concat`, `int_to_string`, `float_to_string`). |

## Linter Warnings (`W0006`–`W0205`)

| Code | Source | Meaning |
|---|---|---|
| `W0006` | `linter.rs` | Empty block (`if`, `else`, `while`, `for`, or `unsafe`). |
| `W0007` | `linter.rs` | `enum` or `trait` should use `PascalCase` naming. |
| `W0101` | `linter.rs` | Line exceeds max line length (default 100 chars). |
| `W0102` | `linter.rs` | Trailing whitespace. |
| `W0201` | `linter.rs` | `type`/`struct` or `actor` should use `PascalCase` naming. |
| `W0202` | `linter.rs` | Function should use `snake_case` naming. |
| `W0203` | `linter.rs` | Function exceeds max line count (default 80 lines). |
| `W0204` | `linter.rs` | Destructured variable binding should use `snake_case` naming. |
| `W0205` | `linter.rs` | Duplicate binding name in tuple destructuring. |

---

## Common Errors: Bad vs. Fixed

### `E0401` — Use of moved value
```ul
// Bad
let s = string_from("hi");
let a = s;     // moves ownership of s into a
let b = s;     // error[E0401]: use of moved value 's'

// Fixed: borrow or clone
let s = string_from("hi");
let a = &s;
let b = s.clone();
```

### `E0406` — Mutating an immutable binding
```ul
// Bad
let count = 0;
count = count + 1;   // error[E0406]: cannot assign to immutable variable 'count'

// Fixed
var count = 0;
count = count + 1;
```

### `E0409` — Moving non-`Copy` elements out of `Vec`
```ul
// Bad
for s in names {         // error[E0409]: cannot iterate by value over Vec<String>
    print(&s);
}

// Fixed
for s in &names {
    print(s);
}
```

### `E0410` — Closure capturing a non-`Copy` value
```ul
// Bad
let prefix = string_from("hi ");
let greet = |name: str| f"{prefix}{name}";  // error[E0410]: non-Copy capture

// Fixed: pass non-Copy data as a parameter or capture Copy scalars only
fn greet(prefix: &String, name: str) -> String {
    return f"{prefix}{name}";
}
```

### `E0310` — `extern "C"` outside `unsafe`
```ul
// Bad
puts("hi");            // error[E0310]: requires an 'unsafe { ... }' block

// Fixed
unsafe {
    puts("hi");
}
```

### `E0701` — Heap allocation under `--profile embedded-no-alloc`
```ul
// Bad
let msg = f"val={x}";  // error[E0701]: format strings allocate on the heap

// Fixed
print(x);
```
