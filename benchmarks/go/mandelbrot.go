// mandelbrot.go — Mandelbrot escape count (800 x 800, max_iter = 200)
package main

import "fmt"

func main() {
	const size = 800
	const maxIter = 200
	const invH = 2.4 / 800.0
	const invW = 3.0 / 800.0
	var checksum int64

	for py := 0; py < size; py++ {
		ci := float64(py)*invH - 1.2
		for px := 0; px < size; px++ {
			cr := float64(px)*invW - 2.0
			zr := 0.0
			zi := 0.0
			iter := 0
			for iter < maxIter {
				zr2 := zr * zr
				zi2 := zi * zi
				if zr2+zi2 > 4.0 {
					break
				}
				tmp := 2.0 * zr * zi
				zi = tmp + ci
				zr = zr2 - zi2 + cr
				iter++
			}
			checksum += int64(iter)
		}
	}

	fmt.Println(checksum)
}
