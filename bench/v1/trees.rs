enum Tree { Leaf, Node(Box<Tree>, Box<Tree>) }
use Tree::*;
fn make(d: u32) -> Tree { if d == 0 { Node(Box::new(Leaf), Box::new(Leaf)) } else { Node(Box::new(make(d - 1)), Box::new(make(d - 1))) } }
fn check(t: &Tree) -> i64 { match t { Leaf => 0, Node(l, r) => 1 + check(l) + check(r) } }
fn main() {
    let max_depth = 16;
    println!("stretch {}", check(&make(max_depth + 1)));
    let long_lived = make(max_depth);
    let mut d = 4;
    while d <= max_depth {
        let iters = 1i64 << (max_depth - d + 4);
        let mut total = 0;
        for _ in 0..iters { total += check(&make(d)); }
        println!("{} trees of depth {} check {}", iters, d, total);
        d += 2;
    }
    println!("long lived {}", check(&long_lived));
}
