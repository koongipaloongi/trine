fn rand_matrix(n: usize, m: usize, seed: i64) -> Vec<Vec<f64>> {
    let mut s = seed;
    (0..n).map(|_| (0..m).map(|_| { s = (s * 1103515245 + 12345) % 2147483648; (s % 2000 - 1000) as f64 / 7.0 }).collect()).collect()
}
fn main() {
    let n = 512;
    let (a, b) = (rand_matrix(n, n, 1), rand_matrix(n, n, 2));
    let mut c = vec![vec![0.0; n]; n];
    for i in 0..n { for j in 0..n { let mut s = 0.0; for t in 0..n { s = s + a[i][t] * b[t][j]; } c[i][j] = s; } }
    let mut total = 0.0;
    for row in &c { for x in row { total = total + x; } }
    println!("{}\n{}\n{}", total as i64, (c[0][0] * 1000.0) as i64, (c[n - 1][n - 1] * 1000.0) as i64);
}
