// lexer_scan.rs — Compiler-style ASCII byte tokenizer

#[inline]
fn is_space(b: i32) -> bool {
    b == 32 || b == 9 || b == 10 || b == 13
}

#[inline]
fn is_alpha(b: i32) -> bool {
    (b >= 65 && b <= 90) || (b >= 97 && b <= 122) || b == 95
}

#[inline]
fn is_digit(b: i32) -> bool {
    b >= 48 && b <= 57
}

#[inline]
fn is_two_char_op(b1: i32, b2: i32) -> bool {
    (b1 == 45 && b2 == 62)
        || (b1 == 62 && b2 == 61)
        || (b1 == 60 && b2 == 61)
        || (b1 == 61 && b2 == 61)
        || (b1 == 33 && b2 == 61)
}

fn main() {
    let snippet = b"fn add(a: i32, b: i32) -> i32 { var sum = a + b * 42; if sum >= 100 { return sum - 7; } return sum; }\n";
    let repeats: usize = 512;
    let rounds: i32 = 200;

    let mut buf = Vec::with_capacity(snippet.len() * repeats);
    for _ in 0..repeats {
        buf.extend_from_slice(snippet);
    }
    let n = buf.len();

    let mut ident_count: i64 = 0;
    let mut num_count: i64 = 0;
    let mut punct_count: i64 = 0;
    let mut hash: i64 = 21661;

    for _ in 0..rounds {
        let mut i: usize = 0;
        while i < n {
            let b = buf[i] as i32;
            if is_space(b) {
                i += 1;
            } else if is_alpha(b) {
                let first = b as i64;
                let start = i;
                i += 1;
                while i < n {
                    let c = buf[i] as i32;
                    if is_alpha(c) || is_digit(c) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let tlen = (i - start) as i64;
                ident_count += 1;
                hash = (hash * 131 + 1 + tlen + first) & 1073741823;
            } else if is_digit(b) {
                let mut val = (b - 48) as i64;
                i += 1;
                while i < n {
                    let c = buf[i] as i32;
                    if is_digit(c) {
                        val = (val * 10 + (c - 48) as i64) & 65535;
                        i += 1;
                    } else {
                        break;
                    }
                }
                num_count += 1;
                hash = (hash * 131 + 2 + val) & 1073741823;
            } else if i + 1 < n {
                let b2 = buf[i + 1] as i32;
                if is_two_char_op(b, b2) {
                    punct_count += 1;
                    hash = (hash * 131 + 3 + b as i64 + b2 as i64) & 1073741823;
                    i += 2;
                } else {
                    punct_count += 1;
                    hash = (hash * 131 + 4 + b as i64) & 1073741823;
                    i += 1;
                }
            } else {
                punct_count += 1;
                hash = (hash * 131 + 4 + b as i64) & 1073741823;
                i += 1;
            }
        }
    }

    let checksum = hash + ident_count + num_count * 3 + punct_count * 7;
    println!("{checksum}");
}
