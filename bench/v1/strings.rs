fn parse_int(s: &str) -> i64 { let mut n = 0; for c in s.chars() { n = n * 10 + (c as i64 - '0' as i64); } n }
fn main() {
    let mut lines = Vec::new();
    for i in 0..300000i64 { lines.push(format!("item{},{},{}", i, i * 7 % 1000, i % 13)); }
    let text = lines.join("\n");
    let (mut total, mut longest) = (0i64, 0usize);
    for line in text.split('\n') {
        let f: Vec<&str> = line.split(',').collect();
        total += parse_int(f[1]) * parse_int(f[2]);
        longest = longest.max(f[0].chars().count());
    }
    println!("{}\n{}\n{}", total, longest, text.chars().count());
}
