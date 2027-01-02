// lexer_scan.zig — Compiler-style ASCII byte tokenizer
const std = @import("std");

inline fn isSpace(b: i32) bool {
    return b == 32 or b == 9 or b == 10 or b == 13;
}

inline fn isAlpha(b: i32) bool {
    return (b >= 65 and b <= 90) or (b >= 97 and b <= 122) or b == 95;
}

inline fn isDigit(b: i32) bool {
    return b >= 48 and b <= 57;
}

inline fn isTwoCharOp(b1: i32, b2: i32) bool {
    return (b1 == 45 and b2 == 62) or
        (b1 == 62 and b2 == 61) or
        (b1 == 60 and b2 == 61) or
        (b1 == 61 and b2 == 61) or
        (b1 == 33 and b2 == 61);
}

pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    defer _ = gpa.deinit();
    const allocator = gpa.allocator();

    const snippet = "fn add(a: i32, b: i32) -> i32 { var sum = a + b * 42; if sum >= 100 { return sum - 7; } return sum; }\n";
    const repeats: usize = 512;
    const rounds: i32 = 200;
    const n: usize = snippet.len * repeats;

    const buf = try allocator.alloc(u8, n);
    defer allocator.free(buf);
    var rep: usize = 0;
    while (rep < repeats) : (rep += 1) {
        @memcpy(buf[rep * snippet.len .. (rep + 1) * snippet.len], snippet);
    }

    var ident_count: i64 = 0;
    var num_count: i64 = 0;
    var punct_count: i64 = 0;
    var hash: i64 = 21661;

    var r: i32 = 0;
    while (r < rounds) : (r += 1) {
        var i: usize = 0;
        while (i < n) {
            const b: i32 = @as(i32, buf[i]);
            if (isSpace(b)) {
                i += 1;
            } else if (isAlpha(b)) {
                const first: i64 = @as(i64, b);
                const start = i;
                i += 1;
                while (i < n) {
                    const c: i32 = @as(i32, buf[i]);
                    if (isAlpha(c) or isDigit(c)) {
                        i += 1;
                    } else {
                        break;
                    }
                }
                const tlen: i64 = @as(i64, @intCast(i - start));
                ident_count += 1;
                hash = (hash * 131 + 1 + tlen + first) & 1073741823;
            } else if (isDigit(b)) {
                var val: i64 = @as(i64, b - 48);
                i += 1;
                while (i < n) {
                    const c: i32 = @as(i32, buf[i]);
                    if (isDigit(c)) {
                        val = (val * 10 + @as(i64, c - 48)) & 65535;
                        i += 1;
                    } else {
                        break;
                    }
                }
                num_count += 1;
                hash = (hash * 131 + 2 + val) & 1073741823;
            } else if (i + 1 < n) {
                const b2: i32 = @as(i32, buf[i + 1]);
                if (isTwoCharOp(b, b2)) {
                    punct_count += 1;
                    hash = (hash * 131 + 3 + @as(i64, b) + @as(i64, b2)) & 1073741823;
                    i += 2;
                } else {
                    punct_count += 1;
                    hash = (hash * 131 + 4 + @as(i64, b)) & 1073741823;
                    i += 1;
                }
            } else {
                punct_count += 1;
                hash = (hash * 131 + 4 + @as(i64, b)) & 1073741823;
                i += 1;
            }
        }
    }

    const checksum: i64 = hash + ident_count + num_count * 3 + punct_count * 7;
    const stdout = std.io.getStdOut().writer();
    try stdout.print("{d}\n", .{checksum});
}
