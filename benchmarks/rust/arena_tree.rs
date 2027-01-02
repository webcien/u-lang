// arena_tree.rs — Index-based Arena binary tree build, recursive sum, and clear

#[derive(Clone, Copy)]
struct Node {
    left: i32,
    right: i32,
    val: i32,
}

fn build_tree(nodes: &mut Vec<Node>, depth: i32, seed: i32) -> i32 {
    let idx = nodes.len() as i32;
    let val = (seed + depth) & 1023;
    nodes.push(Node {
        left: -1,
        right: -1,
        val,
    });

    if depth > 0 {
        let left_seed = (seed * 2 + 1) & 65535;
        let right_seed = (seed * 2 + 2) & 65535;
        let left = build_tree(nodes, depth - 1, left_seed);
        let right = build_tree(nodes, depth - 1, right_seed);
        nodes[idx as usize] = Node { left, right, val };
    }

    idx
}

fn sum_tree(nodes: &[Node], idx: i32) -> i64 {
    let node = &nodes[idx as usize];
    let left = node.left;
    let right = node.right;
    let mut total = node.val as i64;
    if left != -1 {
        total += sum_tree(nodes, left);
    }
    if right != -1 {
        total += sum_tree(nodes, right);
    }
    total
}

fn main() {
    let depth: i32 = 16;
    let rounds: i32 = 20;
    let mut nodes: Vec<Node> = Vec::new();
    let mut total: i64 = 0;

    for r in 0..rounds {
        nodes.clear();
        let root = build_tree(&mut nodes, depth, r + 1);
        total += sum_tree(&nodes, root);
    }

    println!("{total}");
}
