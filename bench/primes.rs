fn sieve(n: usize) -> Vec<usize> {
    let mut is_prime = Vec::new();
    for i in 0..=n { is_prime.push(i >= 2); }
    let mut p = 2;
    while p * p <= n {
        if is_prime[p] { let mut m = p * p; while m <= n { is_prime[m] = false; m += p; } }
        p += 1;
    }
    (0..=n).filter(|&i| is_prime[i]).collect()
}
fn main() { println!("{:?}", sieve(100)); println!("count below 10000: {}", sieve(10000).len()); }
