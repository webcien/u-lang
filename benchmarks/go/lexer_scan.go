// lexer_scan.go — Compiler-style ASCII byte tokenizer
package main

import "fmt"

func isSpace(b int32) bool {
	return b == 32 || b == 9 || b == 10 || b == 13
}

func isAlpha(b int32) bool {
	return (b >= 65 && b <= 90) || (b >= 97 && b <= 122) || b == 95
}

func isDigit(b int32) bool {
	return b >= 48 && b <= 57
}

func isTwoCharOp(b1, b2 int32) bool {
	return (b1 == 45 && b2 == 62) ||
		(b1 == 62 && b2 == 61) ||
		(b1 == 60 && b2 == 61) ||
		(b1 == 61 && b2 == 61) ||
		(b1 == 33 && b2 == 61)
}

func main() {
	const snippet = "fn add(a: i32, b: i32) -> i32 { var sum = a + b * 42; if sum >= 100 { return sum - 7; } return sum; }\n"
	const repeats = 512
	const rounds = 200
	n := len(snippet) * repeats

	buf := make([]byte, 0, n)
	for r := 0; r < repeats; r++ {
		buf = append(buf, snippet...)
	}

	var identCount, numCount, punctCount int64
	var hash int64 = 21661

	for r := 0; r < rounds; r++ {
		i := 0
		for i < n {
			b := int32(buf[i])
			if isSpace(b) {
				i++
			} else if isAlpha(b) {
				first := int64(b)
				start := i
				i++
				for i < n {
					c := int32(buf[i])
					if isAlpha(c) || isDigit(c) {
						i++
					} else {
						break
					}
				}
				tlen := int64(i - start)
				identCount++
				hash = (hash*131 + 1 + tlen + first) & 1073741823
			} else if isDigit(b) {
				val := int64(b - 48)
				i++
				for i < n {
					c := int32(buf[i])
					if isDigit(c) {
						val = (val*10 + int64(c-48)) & 65535
						i++
					} else {
						break
					}
				}
				numCount++
				hash = (hash*131 + 2 + val) & 1073741823
			} else if i+1 < n {
				b2 := int32(buf[i+1])
				if isTwoCharOp(b, b2) {
					punctCount++
					hash = (hash*131 + 3 + int64(b) + int64(b2)) & 1073741823
					i += 2
				} else {
					punctCount++
					hash = (hash*131 + 4 + int64(b)) & 1073741823
					i++
				}
			} else {
				punctCount++
				hash = (hash*131 + 4 + int64(b)) & 1073741823
				i++
			}
		}
	}

	checksum := hash + identCount + numCount*3 + punctCount*7
	fmt.Println(checksum)
}
