// arena_tree.zig — Index-based Arena binary tree build, recursive sum, and clear
const std = @import("std");

const Node = struct {
    left: i32,
    right: i32,
    val: i32,
};

fn buildTree(nodes: *std.ArrayList(Node), depth: i32, seed: i32) !i32 {
    const idx: i32 = @as(i32, @intCast(nodes.items.len));
    const val: i32 = (seed + depth) & 1023;
    try nodes.append(Node{ .left = -1, .right = -1, .val = val });

    if (depth > 0) {
        const left_seed: i32 = (seed * 2 + 1) & 65535;
        const right_seed: i32 = (seed * 2 + 2) & 65535;
        const left: i32 = try buildTree(nodes, depth - 1, left_seed);
        const right: i32 = try buildTree(nodes, depth - 1, right_seed);
        nodes.items[@as(usize, @intCast(idx))] = Node{ .left = left, .right = right, .val = val };
    }

    return idx;
}

fn sumTree(nodes: []const Node, idx: i32) i64 {
    const node = nodes[@as(usize, @intCast(idx))];
    const left = node.left;
    const right = node.right;
    var total: i64 = @as(i64, node.val);
    if (left != -1) {
        total += sumTree(nodes, left);
    }
    if (right != -1) {
        total += sumTree(nodes, right);
    }
    return total;
}

pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    defer _ = gpa.deinit();
    const allocator = gpa.allocator();

    const depth: i32 = 16;
    const rounds: i32 = 20;
    var nodes = std.ArrayList(Node).init(allocator);
    defer nodes.deinit();

    var total: i64 = 0;
    var r: i32 = 0;
    while (r < rounds) : (r += 1) {
        nodes.clearRetainingCapacity();
        const root = try buildTree(&nodes, depth, r + 1);
        total += sumTree(nodes.items, root);
    }

    const stdout = std.io.getStdOut().writer();
    try stdout.print("{d}\n", .{total});
}
