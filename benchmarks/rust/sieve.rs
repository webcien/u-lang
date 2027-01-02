// sieve.rs — Sieve of Eratosthenes up to N = 5,000,000

fn main() {
    let n: usize = 5_000_000;
    let mut is_prime = vec![1u8; n + 1];
    is_prime[0] = 0;
    is_prime[1] = 0;

    let mut p: usize = 2;
    while p * p <= n {
        if is_prime[p] != 0 {
            let mut m = p * p;
            while m <= n {
                is_prime[m] = 0;
                m += p;
            }
        }
        p += 1;
    }

    let mut count: i64 = 0;
    for j in 2..=n {
        if is_prime[j] != 0 {
            count += 1;
        }
    }

    println!("{count}");
}
