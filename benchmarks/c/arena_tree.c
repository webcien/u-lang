/* arena_tree.c — Index-based Arena binary tree build, recursive sum, and clear */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct {
    int32_t left;
    int32_t right;
    int32_t val;
} Node;

typedef struct {
    Node *data;
    size_t len;
    size_t cap;
} NodeVec;

static void vec_push(NodeVec *v, Node node) {
    if (v->len == v->cap) {
        size_t new_cap = (v->cap == 0) ? 16 : v->cap * 2;
        Node *next = (Node *)realloc(v->data, new_cap * sizeof(Node));
        if (!next) {
            exit(1);
        }
        v->data = next;
        v->cap = new_cap;
    }
    v->data[v->len++] = node;
}

static int32_t build_tree(NodeVec *nodes, int32_t depth, int32_t seed) {
    int32_t idx = (int32_t)nodes->len;
    int32_t val = (seed + depth) & 1023;
    Node n = { -1, -1, val };
    vec_push(nodes, n);

    if (depth > 0) {
        int32_t left_seed = (seed * 2 + 1) & 65535;
        int32_t right_seed = (seed * 2 + 2) & 65535;
        int32_t left = build_tree(nodes, depth - 1, left_seed);
        int32_t right = build_tree(nodes, depth - 1, right_seed);
        nodes->data[idx].left = left;
        nodes->data[idx].right = right;
        nodes->data[idx].val = val;
    }

    return idx;
}

static int64_t sum_tree(const NodeVec *nodes, int32_t idx) {
    const Node *node = &nodes->data[idx];
    int32_t left = node->left;
    int32_t right = node->right;
    int64_t total = (int64_t)node->val;
    if (left != -1) {
        total += sum_tree(nodes, left);
    }
    if (right != -1) {
        total += sum_tree(nodes, right);
    }
    return total;
}

int main(void) {
    const int32_t depth = 16;
    const int32_t rounds = 20;
    NodeVec nodes = { NULL, 0, 0 };
    int64_t total = 0;

    for (int32_t r = 0; r < rounds; r++) {
        nodes.len = 0;
        int32_t root = build_tree(&nodes, depth, r + 1);
        total += sum_tree(&nodes, root);
    }

    free(nodes.data);
    printf("%lld\n", (long long)total);
    return 0;
}
