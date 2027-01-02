// sieve.go — Sieve of Eratosthenes up to N = 5,000,000
package main

import "fmt"

func main() {
	const n = 5000000
	isPrime := make([]byte, n+1)
	for i := range isPrime {
		isPrime[i] = 1
	}
	isPrime[0] = 0
	isPrime[1] = 0

	for p := 2; p*p <= n; p++ {
		if isPrime[p] != 0 {
			for m := p * p; m <= n; m += p {
				isPrime[m] = 0
			}
		}
	}

	var count int64
	for j := 2; j <= n; j++ {
		if isPrime[j] != 0 {
			count++
		}
	}

	fmt.Println(count)
}
