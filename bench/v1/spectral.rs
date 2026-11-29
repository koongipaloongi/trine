fn a(i: i64, j: i64) -> f64 { 1.0 / ((i + j) * (i + j + 1) / 2 + i + 1) as f64 }
fn mul_av(v: &[f64], n: usize) -> Vec<f64> { (0..n).map(|i| { let mut s = 0.0; for j in 0..n { s = s + a(i as i64, j as i64) * v[j]; } s }).collect() }
fn mul_atv(v: &[f64], n: usize) -> Vec<f64> { (0..n).map(|i| { let mut s = 0.0; for j in 0..n { s = s + a(j as i64, i as i64) * v[j]; } s }).collect() }
fn main() {
    let n = 1000;
    let mut u = vec![1.0; n];
    let mut v = vec![];
    for _ in 0..10 { v = mul_atv(&mul_av(&u, n), n); u = mul_atv(&mul_av(&v, n), n); }
    let (mut vbv, mut vv) = (0.0, 0.0);
    for i in 0..n { vbv = vbv + u[i] * v[i]; vv = vv + v[i] * v[i]; }
    println!("{}", ((vbv / vv).sqrt() * 1e9) as i64);
}
