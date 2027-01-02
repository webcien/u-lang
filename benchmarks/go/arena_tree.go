// arena_tree.go — Index-based Arena binary tree build, recursive sum, and clear
package main

import "fmt"

type Node struct {
	left  int32
	right int32
	val   int32
}

func buildTree(nodes *[]Node, depth, seed int32) int32 {
	idx := int32(len(*nodes))
	val := (seed + depth) & 1023
	*nodes = append(*nodes, Node{left: -1, right: -1, val: val})

	if depth > 0 {
		leftSeed := (seed*2 + 1) & 65535
		rightSeed := (seed*2 + 2) & 65535
		left := buildTree(nodes, depth-1, leftSeed)
		right := buildTree(nodes, depth-1, rightSeed)
		(*nodes)[idx] = Node{left: left, right: right, val: val}
	}

	return idx
}

func sumTree(nodes []Node, idx int32) int64 {
	node := nodes[idx]
	left := node.left
	right := node.right
	total := int64(node.val)
	if left != -1 {
		total += sumTree(nodes, left)
	}
	if right != -1 {
		total += sumTree(nodes, right)
	}
	return total
}

func main() {
	const depth int32 = 16
	const rounds int32 = 20
	var nodes []Node
	var total int64

	for r := int32(0); r < rounds; r++ {
		nodes = nodes[:0]
		root := buildTree(&nodes, depth, r+1)
		total += sumTree(nodes, root)
	}

	fmt.Println(total)
}
