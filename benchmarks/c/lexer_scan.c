/* lexer_scan.c — Compiler-style ASCII byte tokenizer */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int is_space(int b) {
    return b == 32 || b == 9 || b == 10 || b == 13;
}

static int is_alpha(int b) {
    return (b >= 65 && b <= 90) || (b >= 97 && b <= 122) || b == 95;
}

static int is_digit(int b) {
    return b >= 48 && b <= 57;
}

static int is_two_char_op(int b1, int b2) {
    return (b1 == 45 && b2 == 62) ||
           (b1 == 62 && b2 == 61) ||
           (b1 == 60 && b2 == 61) ||
           (b1 == 61 && b2 == 61) ||
           (b1 == 33 && b2 == 61);
}

int main(void) {
    const char *snippet =
        "fn add(a: i32, b: i32) -> i32 { var sum = a + b * 42; if sum >= 100 { return sum - 7; } return sum; }\n";
    const size_t slen = strlen(snippet);
    const size_t repeats = 512;
    const int32_t rounds = 200;
    const size_t n = slen * repeats;

    uint8_t *buf = (uint8_t *)malloc(n);
    if (!buf) {
        return 1;
    }
    for (size_t r = 0; r < repeats; r++) {
        memcpy(buf + r * slen, snippet, slen);
    }

    int64_t ident_count = 0;
    int64_t num_count = 0;
    int64_t punct_count = 0;
    int64_t hash = 21661;

    for (int32_t r = 0; r < rounds; r++) {
        size_t i = 0;
        while (i < n) {
            int b = (int)buf[i];
            if (is_space(b)) {
                i++;
            } else if (is_alpha(b)) {
                int64_t first = (int64_t)b;
                size_t start = i;
                i++;
                while (i < n) {
                    int c = (int)buf[i];
                    if (is_alpha(c) || is_digit(c)) {
                        i++;
                    } else {
                        break;
                    }
                }
                int64_t tlen = (int64_t)(i - start);
                ident_count++;
                hash = (hash * 131 + 1 + tlen + first) & 1073741823;
            } else if (is_digit(b)) {
                int64_t val = (int64_t)(b - 48);
                i++;
                while (i < n) {
                    int c = (int)buf[i];
                    if (is_digit(c)) {
                        val = (val * 10 + (int64_t)(c - 48)) & 65535;
                        i++;
                    } else {
                        break;
                    }
                }
                num_count++;
                hash = (hash * 131 + 2 + val) & 1073741823;
            } else if (i + 1 < n && is_two_char_op(b, (int)buf[i + 1])) {
                int b2 = (int)buf[i + 1];
                punct_count++;
                hash = (hash * 131 + 3 + (int64_t)b + (int64_t)b2) & 1073741823;
                i += 2;
            } else {
                punct_count++;
                hash = (hash * 131 + 4 + (int64_t)b) & 1073741823;
                i++;
            }
        }
    }

    free(buf);
    int64_t checksum = hash + ident_count + num_count * 3 + punct_count * 7;
    printf("%lld\n", (long long)checksum);
    return 0;
}
