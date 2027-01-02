// mandelbrot.rs — Mandelbrot escape count (800 x 800, max_iter = 200)

fn main() {
    let size: i32 = 800;
    let max_iter: i32 = 200;
    let inv_h: f64 = 2.4 / 800.0;
    let inv_w: f64 = 3.0 / 800.0;
    let mut checksum: i64 = 0;

    for py in 0..size {
        let ci = (py as f64) * inv_h - 1.2;
        for px in 0..size {
            let cr = (px as f64) * inv_w - 2.0;
            let mut zr: f64 = 0.0;
            let mut zi: f64 = 0.0;
            let mut iter: i32 = 0;
            while iter < max_iter {
                let zr2 = zr * zr;
                let zi2 = zi * zi;
                if zr2 + zi2 > 4.0 {
                    break;
                }
                let tmp = 2.0 * zr * zi;
                zi = tmp + ci;
                zr = zr2 - zi2 + cr;
                iter += 1;
            }
            checksum += iter as i64;
        }
    }

    println!("{checksum}");
}
