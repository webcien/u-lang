// sieve.zig — Sieve of Eratosthenes up to N = 5,000,000
const std = @import("std");

pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    defer _ = gpa.deinit();
    const allocator = gpa.allocator();

    const n: usize = 5_000_000;
    const is_prime = try allocator.alloc(u8, n + 1);
    defer allocator.free(is_prime);
    @memset(is_prime, 1);

    is_prime[0] = 0;
    is_prime[1] = 0;

    var p: usize = 2;
    while (p * p <= n) : (p += 1) {
        if (is_prime[p] != 0) {
            var m: usize = p * p;
            while (m <= n) : (m += p) {
                is_prime[m] = 0;
            }
        }
    }

    var count: i64 = 0;
    var j: usize = 2;
    while (j <= n) : (j += 1) {
        if (is_prime[j] != 0) {
            count += 1;
        }
    }

    const stdout = std.io.getStdOut().writer();
    try stdout.print("{d}\n", .{count});
}
