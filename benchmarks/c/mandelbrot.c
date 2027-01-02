/* mandelbrot.c — Mandelbrot escape count (800 x 800, max_iter = 200) */
#include <stdint.h>
#include <stdio.h>

int main(void) {
    const int32_t size = 800;
    const int32_t max_iter = 200;
    const double inv_h = 2.4 / 800.0;
    const double inv_w = 3.0 / 800.0;
    int64_t checksum = 0;

    for (int32_t py = 0; py < size; py++) {
        double ci = (double)py * inv_h - 1.2;
        for (int32_t px = 0; px < size; px++) {
            double cr = (double)px * inv_w - 2.0;
            double zr = 0.0;
            double zi = 0.0;
            int32_t iter = 0;
            while (iter < max_iter) {
                double zr2 = zr * zr;
                double zi2 = zi * zi;
                if (zr2 + zi2 > 4.0) {
                    break;
                }
                double tmp = 2.0 * zr * zi;
                zi = tmp + ci;
                zr = zr2 - zi2 + cr;
                iter++;
            }
            checksum += (int64_t)iter;
        }
    }

    printf("%lld\n", (long long)checksum);
    return 0;
}
