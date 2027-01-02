// mandelbrot.zig — Mandelbrot escape count (800 x 800, max_iter = 200)
const std = @import("std");

pub fn main() !void {
    const size: i32 = 800;
    const max_iter: i32 = 200;
    const inv_h: f64 = 2.4 / 800.0;
    const inv_w: f64 = 3.0 / 800.0;
    var checksum: i64 = 0;

    var py: i32 = 0;
    while (py < size) : (py += 1) {
        const ci: f64 = @as(f64, @floatFromInt(py)) * inv_h - 1.2;
        var px: i32 = 0;
        while (px < size) : (px += 1) {
            const cr: f64 = @as(f64, @floatFromInt(px)) * inv_w - 2.0;
            var zr: f64 = 0.0;
            var zi: f64 = 0.0;
            var iter: i32 = 0;
            while (iter < max_iter) : (iter += 1) {
                const zr2: f64 = zr * zr;
                const zi2: f64 = zi * zi;
                if (zr2 + zi2 > 4.0) {
                    break;
                }
                const tmp: f64 = 2.0 * zr * zi;
                zi = tmp + ci;
                zr = zr2 - zi2 + cr;
            }
            checksum += @as(i64, iter);
        }
    }

    const stdout = std.io.getStdOut().writer();
    try stdout.print("{d}\n", .{checksum});
}
