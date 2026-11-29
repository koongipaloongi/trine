fn count_primes(n: usize) -> u64 {
    let mut is = vec![true; n + 1];
    let mut count = 0;
    let mut i = 2;
    while i <= n {
        if is[i] {
            count += 1;
            let mut j = i * i;
            while j <= n { is[j] = false; j += i; }
        }
        i += 1;
    }
    count
}
fn main() { println!("{}", count_primes(20_000_000)); }
