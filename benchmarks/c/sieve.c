/* sieve.c — Sieve of Eratosthenes up to N = 5,000,000 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    const int64_t n = 5000000;
    uint8_t *is_prime = (uint8_t *)malloc((size_t)(n + 1));
    if (!is_prime) {
        return 1;
    }
    memset(is_prime, 1, (size_t)(n + 1));

    is_prime[0] = 0;
    is_prime[1] = 0;

    for (int64_t p = 2; p * p <= n; p++) {
        if (is_prime[p] != 0) {
            for (int64_t m = p * p; m <= n; m += p) {
                is_prime[m] = 0;
            }
        }
    }

    int64_t count = 0;
    for (int64_t j = 2; j <= n; j++) {
        if (is_prime[j] != 0) {
            count++;
        }
    }

    free(is_prime);
    printf("%lld\n", (long long)count);
    return 0;
}
