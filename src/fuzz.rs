//! Fuzzing (roadmap S3).
//!
//! **Program mode** generates random *well-typed, terminating* Trine programs and runs each one through
//! every execution path. All of them must agree exactly (output, and the error message if one fails):
//! - the tree-walking interpreter (the reference);
//! - the IR VM under naive, Perceus, Perceus+borrow, Perceus+reuse, and Perceus+reuse with bounds
//!   checks erased by the verifier.
//! It also checks a metamorphic property of the content-addressed store: renaming every variable and
//! function leaves every hash unchanged. Any panic, disagreement, "ownership bug" or "verifier bug" is
//! a failure and is saved for reproduction.
//!
//! **Syntax mode** mutates generated programs at the character level and runs lexer, parser, checker,
//! and (if it still type-checks) every static pass: lowering, Perceus, bounds verification, hashing.
//! Mutated programs are never executed (a mutation can make a loop infinite). Errors are fine; panics
//! and hangs are not.

use crate::{ast, hash, interp, ir, irvm, lexer, parser, perceus, types};
use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

// ---------------- RNG ----------------

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + self.below((hi - lo + 1) as u64) as i64
    }
}

// ---------------- generator ----------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    Int,
    Bool,
    List,
    Adt,
    Fun, // Int -> Int lambda
    Opt, // Option[Int]
    Res, // Result[Int, Int]
    Gen, // G[List[Int]]: a user-defined generic type at a non-scalar instance
    Rec, // R: a record type with fields shared by two variants
    Map, // Map[Int, Int]
    Set, // Set[Int]
    Tup, // (Int, List[Int])
}

#[derive(Clone)]
struct Var {
    name: String,
    ty: Ty,
    mutable: bool,
}

struct FnSig {
    name: String,
    params: Vec<Ty>,
    ret: Ty,
    cost: u64,
}

struct Gen {
    rng: Rng,
    out: String,
    scopes: Vec<Vec<Var>>,
    fns: Vec<FnSig>,
    next_var: u32,
    loop_mult: u64, // product of loop trip counts around the current point
    loops: u32,     // loops around the current point (in this function): `break` / `continue` allowed
    cost: u64,      // estimated calls executed by the function being generated
    in_main: bool,
    ret: Option<Ty>, // return type of the function being generated (None in main)
}

const COST_LIMIT: u64 = 3_000;

/// Traits in every generated program: impls for a scalar, a data type, lists, Option and a user
/// generic (the last three require `a: Size`), used directly and through constrained generics.
/// Sign guards and edge arithmetic for the overflow prover: prelude functions `eg{guard}{expr}`.
const EDGE_GUARDS: &[&str] = &["v >= 0", "v <= 0", "v < 0", "v >= 2", "v <= -1", "v < 100 and v > -100", "v < 3037000499 and v > -3037000499 and w < 4 and w > -4"];
const EDGE_EXPRS: &[&str] = &["v - w", "v + w", "w - v", "v - 9223372036854775807", "v + 9223372036854775807", "v - 1", "v + 1", "v * 3", "v * w", "v * 4611686018427387904"];

const TRAIT_PRELUDE: &str = "trait Size:
  fn size(self) -> Int

impl Size for Int:
  fn size(self) -> Int: self % 5

impl Size for T:
  fn size(self) -> Int:
    match self:
      A(x) => x % 3
      B(x, y) => 2
      C => 1

impl Size for List[a] where a: Size:
  fn size(self) -> Int:
    var n = 0
    for x in self:
      n = n + size(x)
    n

impl Size for Option[a] where a: Size:
  fn size(self) -> Int:
    match self:
      Some(x) => 1 + size(x)
      None => 0

impl Size for G[a] where a: Size:
  fn size(self) -> Int:
    match self:
      G0 => 0
      G1(x, y) => size(x) + size(y)

fn total2(x, y):
  size(x) + size(y)

fn gmax(a, b):
  if a < b: b else: a

fn twice(x):
  x + x

fn il(x: List[Int]) -> List[Int]: x

fn io(x: Option[Int]) -> Option[Int]: x

fn ig(x: G[List[Int]]) -> G[List[Int]]: x

fn ro(x: Result[Int, Int]) -> Result[Int, Int]: x

";

impl Gen {
    fn fresh(&mut self) -> String {
        self.next_var += 1;
        format!("v{}", self.next_var)
    }
    fn line(&mut self, depth: usize, s: &str) {
        let _ = writeln!(self.out, "{}{}", "  ".repeat(depth), s);
    }
    fn vars(&self, ty: Ty) -> Vec<Var> {
        self.scopes.iter().flatten().filter(|v| v.ty == ty).cloned().collect()
    }
    fn assignable(&self, ty: Ty) -> Vec<Var> {
        self.scopes.iter().flatten().filter(|v| v.ty == ty && v.mutable).cloned().collect()
    }
    fn bind(&mut self, name: &str, ty: Ty, mutable: bool) {
        self.scopes.last_mut().unwrap().push(Var { name: name.into(), ty, mutable });
    }

    /// Keys from a small range, so maps and sets see repeats, replacements and removals.
    fn small_key(&mut self) -> String {
        self.rng.range(0, 6).to_string()
    }

    fn lit_int(&mut self) -> String {
        match self.rng.below(20) {
            0 => "9000000000000000000".into(), // overflow bait
            1 => "-3".into(),
            _ => self.rng.range(0, 12).to_string(),
        }
    }

    fn expr(&mut self, ty: Ty, d: u32) -> String {
        let leaf = d == 0 || self.rng.chance(30);
        match ty {
            Ty::Int => {
                let vs = self.vars(Ty::Int);
                if leaf {
                    if !vs.is_empty() && self.rng.chance(60) {
                        return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                    }
                    return self.lit_int();
                }
                if self.rng.chance(3) {
                    let (x, k) = (self.expr(Ty::Int, d - 1), self.rng.below(6));
                    return format!("qwalk({x}, {k})");
                }
                if self.rng.chance(4) {
                    return format!("stext({}, {}, {})", self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1), self.lit_int());
                }
                if self.rng.chance(5) {
                    return match self.rng.below(6) {
                        0 => format!("esum(enumerate({}))", self.expr(Ty::List, d - 1)),
                        1 => format!("esum(zip({}, {}))", self.expr(Ty::List, d - 1), self.expr(Ty::List, d - 1)),
                        2 => format!("floor(float({}) / {}e{})", self.expr(Ty::Int, d - 1), self.rng.range(1, 9), self.rng.range(-1, 2)),
                        3 => format!("round(float({}) * 0.5)", self.expr(Ty::Int, d - 1)),
                        4 => format!("ceil(float({}) / -2.5)", self.expr(Ty::Int, d - 1)),
                        _ => format!("pow({} % 7, abs({}) % 5)", self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1)),
                    };
                }
                if self.rng.chance(5) {
                    // folds over lists (M1): `sum(xs)`, `min(xs)` and `max(xs)` of an empty list
                    // are errors, which every engine must report alike
                    let xs = self.expr(Ty::List, d - 1);
                    return match self.rng.below(6) {
                        0 => format!("sum({}, {})", xs, self.lit_int()),
                        1 => format!("sum(push({}, {}))", xs, self.expr(Ty::Int, d - 1)),
                        2 => format!("min(push({}, {}))", xs, self.expr(Ty::Int, d - 1)),
                        3 => format!("max({})", xs),
                        4 => format!("len(\"ab\" * len({}))", xs),
                        _ => format!("len([c for c in str({}) if c != \"-\"])", self.expr(Ty::Int, d - 1)),
                    };
                }
                if self.rng.chance(2) {
                    // M2: `??`, and the library (JSON and time, written in Trine: every engine
                    // runs the same code, which the comparison then exercises)
                    let e = self.expr(Ty::Int, d - 1);
                    return match self.rng.below(5) {
                        0 => format!("(parse_int(str({}) + \"0\") ?? 7)", e),
                        1 => format!("(find(str({}), \"1\") ?? -1)", e),
                        2 => {
                            let xs = self.expr(Ty::List, d - 1);
                            format!("len(str(parse_json(to_json(JArr([JNum(float(x) / 4.0) for x in {}])))))", xs)
                        }
                        3 => format!("len(format_time(float({}) * 997.25, \"%F %T %j %a %b %f\"))", e),
                        _ => format!("(json_int(json_get(json_at(JArr([JObj({{\"k\": JNum(float({}))}})]), 0) ?? JNull, \"k\") ?? JNull) ?? 0)", e),
                    };
                }
                if self.rng.chance(4) {
                    // the order is the whole result: a weighted sum sees any difference
                    return format!("osum(sort_by({}, skey))", self.expr(Ty::List, d - 1));
                }
                if self.rng.chance(5) {
                    return match self.rng.below(4) {
                        0 => format!("tfst({})", self.expr(Ty::Tup, d - 1)),
                        1 => format!("tlen({})", self.expr(Ty::Tup, d - 1)),
                        2 => format!("tsum(tzip({}, {}))", self.expr(Ty::List, d - 1), self.lit_int()),
                        _ => format!("tsum(tgen({}))", self.expr(Ty::Int, d - 1)),
                    };
                }
                if self.rng.chance(4) {
                    // text basics (#46) on generated numbers
                    let x = self.expr(Ty::Int, d - 1);
                    let k = self.rng.below(6);
                    return match self.rng.below(10) {
                        // (parenthesised: an expression starting with `{` right after `{` reads as `{{`)
                        7 => format!("len(f\"{{({x})}}:{{({x}) % 7}} {{{{b}}}}\")"),
                        8 => format!("len(f\"v={{float({x}) / 3.0:.{k}}}\")"),
                        9 => format!("ord(chr(abs({x} % 1000) + 32))"),
                        0 => format!("unwrap_or(parse_int(str({x})), 1)"),
                        1 => format!("unwrap_or(parse_int(str({x}) + \"x\"), 2)"),
                        2 => format!("len(trim(\"  \" + str({x}) + \" \"))"),
                        3 => format!("(if starts_with(str({x}), \"-\") or ends_with(str({x}), \"7\"): 1 else: 0)"),
                        4 => format!("len(format_float(float({x}) / 3.0, {k}))"),
                        5 if self.rng.chance(50) => format!("qwalk({x}, {k})"),
                        5 => format!("ospec(str({x}), {k})"),
                        _ => format!("int(unwrap_or(parse_float(str({x}) + \".5\"), 0.25))"),
                    };
                }
                if self.rng.chance(4) {
                    let (a, b, c) = (self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1));
                    return format!("psum(pstep(pstep([P({a}, {b}, \"q\"), P({c}, 5, \"\"), P(1, {a}, \"zz\")], {c}), 2))");
                }
                if self.rng.chance(6) {
                    // sign-guarded arithmetic near the edges: the verifier removes some of these
                    // overflow checks, and must never remove one that can fail
                    const EDGE: &[&str] = &["0", "1", "-1", "2", "-3", "9000000000000000000", "(0 - 9000000000000000000)", "(0 - 9223372036854775807)"];
                    let arg = |g: &mut Self| if g.rng.chance(50) { EDGE[g.rng.below(EDGE.len() as u64) as usize].to_string() } else { g.expr(Ty::Int, d - 1) };
                    let x = arg(self);
                    let y = arg(self);
                    return format!("eg{}{}({}, {})", self.rng.below(EDGE_GUARDS.len() as u64), self.rng.below(EDGE_EXPRS.len() as u64), x, y);
                }
                match self.rng.below(16) {
                    0 | 1 => {
                        let op = ["+", "-", "*"][self.rng.below(3) as usize];
                        format!("({} {} {})", self.expr(Ty::Int, d - 1), op, self.expr(Ty::Int, d - 1))
                    }
                    2 => {
                        let op = ["/", "%"][self.rng.below(2) as usize];
                        format!("({} {} {})", self.expr(Ty::Int, d - 1), op, self.expr(Ty::Int, d - 1))
                    }
                    3 => format!("len({})", self.expr(Ty::List, d - 1)),
                    4 => {
                        // guarded index (the verifier should prove it)
                        let ls = self.vars(Ty::List);
                        if ls.is_empty() {
                            return self.lit_int();
                        }
                        let l = ls[self.rng.below(ls.len() as u64) as usize].name.clone();
                        let i = if !vs.is_empty() && self.rng.chance(60) { vs[self.rng.below(vs.len() as u64) as usize].name.clone() } else { self.rng.range(-1, 4).to_string() };
                        format!("(if {i} >= 0 and {i} < len({l}): {l}[{i}] else: 0)")
                    }
                    5 => {
                        // unguarded index: may be out of bounds (must keep its check)
                        let ls = self.vars(Ty::List);
                        if ls.is_empty() {
                            return self.lit_int();
                        }
                        let l = ls[self.rng.below(ls.len() as u64) as usize].name.clone();
                        format!("{}[{}]", l, self.rng.range(0, 3))
                    }
                    6 => self.call(Ty::Int, d).unwrap_or_else(|| self.lit_int()),
                    7 => {
                        let f = ["abs", "min", "max"][self.rng.below(3) as usize];
                        if f == "abs" {
                            format!("abs({})", self.expr(Ty::Int, d - 1))
                        } else {
                            format!("{}({}, {})", f, self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1))
                        }
                    }
                    8 => format!("(if {}: {} else: {})", self.expr(Ty::Bool, d - 1), self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1)),
                    9 => {
                        let fs = self.vars(Ty::Fun);
                        if fs.is_empty() {
                            return self.lit_int();
                        }
                        let f = fs[self.rng.below(fs.len() as u64) as usize].name.clone();
                        format!("{}({})", f, self.expr(Ty::Int, d - 1))
                    }
                    10 => format!("(0 - {})", self.expr(Ty::Int, d - 1)),
                    11 => match self.rng.below(3) {
                        0 => format!("unwrap_or({}, {})", self.expr(Ty::Opt, d - 1), self.expr(Ty::Int, d - 1)),
                        1 => format!("ok_or({}, {})", self.expr(Ty::Res, d - 1), self.expr(Ty::Int, d - 1)),
                        _ => format!("gsize({})", self.expr(Ty::Gen, d - 1)),
                    },
                    14 => match self.rng.below(6) {
                        // maps and sets: sizes, order-sensitive sums (insertion order), lookups
                        0 => format!("len({})", self.expr(Ty::Map, d - 1)),
                        1 => format!("msum({})", self.expr(Ty::Map, d - 1)),
                        2 => format!("unwrap_or(get({}, {}), {})", self.expr(Ty::Map, d - 1), self.small_key(), self.expr(Ty::Int, d - 1)),
                        3 => format!("len({})", self.expr(Ty::Set, d - 1)),
                        4 => format!("ssum({})", self.expr(Ty::Set, d - 1)),
                        _ => format!("{}[{}]", self.expr(Ty::Map, d - 1), self.small_key()),
                    },
                    13 => match self.rng.below(5) {
                        // records: field reads, named patterns, element updates in place
                        0 | 1 => format!("{}.k", self.expr(Ty::Rec, d - 1)),
                        2 => format!("len({}.xs)", self.expr(Ty::Rec, d - 1)),
                        3 => format!("rm({})", self.expr(Ty::Rec, d - 1)),
                        _ => {
                            let n = self.rng.range(1, 4);
                            let rs: Vec<String> = (0..n).map(|_| self.expr(Ty::Rec, d - 1)).collect();
                            format!("rsum(bump_all([{}], {}))", rs.join(", "), self.expr(Ty::Int, d - 1))
                        }
                    },
                    12 => {
                        // traits: dispatch on a random type, through generic helpers too
                        let sized = [Ty::Int, Ty::List, Ty::Adt, Ty::Opt, Ty::Gen];
                        let t1 = sized[self.rng.below(5) as usize];
                        let t2 = sized[self.rng.below(5) as usize];
                        // `size(None)` or `size([])` is rightly ambiguous: pin element types with typed identities
                        let arg = |g: &mut Gen, t: Ty| {
                            let e = g.expr(t, d - 1);
                            match t {
                                Ty::List => format!("il({})", e),
                                Ty::Opt => format!("io({})", e),
                                Ty::Gen => format!("ig({})", e),
                                _ => e,
                            }
                        };
                        match self.rng.below(5) {
                            0 | 1 => {
                                let x = arg(self, t1);
                                format!("size({})", x)
                            }
                            2 => {
                                let (x, y) = (arg(self, t1), arg(self, t2));
                                format!("total2({}, {})", x, y)
                            }
                            3 => format!("gmax({}, {})", self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1)),
                            _ => format!("twice({})", self.expr(Ty::Int, d - 1)),
                        }
                    }
                    _ => self.lit_int(),
                }
            }
            Ty::Bool => {
                if leaf {
                    return ["true", "false"][self.rng.below(2) as usize].into();
                }
                match self.rng.below(5) {
                    0 | 1 => {
                        let op = ["<", "<=", ">", ">=", "==", "!="][self.rng.below(6) as usize];
                        format!("({} {} {})", self.expr(Ty::Int, d - 1), op, self.expr(Ty::Int, d - 1))
                    }
                    2 => format!("(not {})", self.expr(Ty::Bool, d - 1)),
                    3 => {
                        let op = ["and", "or"][self.rng.below(2) as usize];
                        format!("({} {} {})", self.expr(Ty::Bool, d - 1), op, self.expr(Ty::Bool, d - 1))
                    }
                    4 if self.rng.chance(50) => match self.rng.below(4) {
                        0 => format!("({} in {})", self.small_key(), self.expr(Ty::Map, d - 1)),
                        1 => format!("({} in {})", self.small_key(), self.expr(Ty::Set, d - 1)),
                        2 if self.rng.chance(30) => format!("({} == {})", self.expr(Ty::Tup, d - 1), self.expr(Ty::Tup, d - 1)),
                        2 if self.rng.chance(40) => format!("(skey({}) < skey({}))", self.expr(Ty::Int, d - 1), self.expr(Ty::Int, d - 1)),
                        2 => format!("({} == {})", self.expr(Ty::Map, d - 1), self.expr(Ty::Map, d - 1)),
                        _ => format!("({} == {})", self.expr(Ty::Set, d - 1), self.expr(Ty::Set, d - 1)),
                    },
                    _ => format!("(len({}) == 0)", self.expr(Ty::List, d - 1)),
                }
            }
            Ty::Map | Ty::Set => {
                let vs = self.vars(ty);
                if leaf && !vs.is_empty() && self.rng.chance(50) {
                    return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                }
                let sub = d.saturating_sub(1);
                if leaf {
                    return if ty == Ty::Map { format!("{{{}: {}}}", self.small_key(), self.lit_int()) } else { format!("set([{}])", self.small_key()) };
                }
                if ty == Ty::Map {
                    match self.rng.below(6) {
                        0 => {
                            let n = self.rng.range(0, 4);
                            let ps: Vec<String> = (0..n).map(|_| format!("{}: {}", self.small_key(), self.expr(Ty::Int, sub))).collect();
                            format!("{{{}}}", ps.join(", "))
                        }
                        1 => format!("mput({}, {}, {})", self.expr(Ty::Map, sub), self.small_key(), self.expr(Ty::Int, sub)),
                        2 => format!("remove({}, {})", self.expr(Ty::Map, sub), self.small_key()),
                        3 => format!("mbuild({}, {})", self.expr(Ty::List, sub), self.expr(Ty::Int, sub)),
                        4 => format!("(if {}: {} else: {})", self.expr(Ty::Bool, sub), self.expr(Ty::Map, sub), self.expr(Ty::Map, sub)),
                        _ => self.expr(Ty::Map, 0),
                    }
                } else {
                    match self.rng.below(6) {
                        0 => format!("set({})", self.expr(Ty::List, sub)),
                        1 => format!("add({}, {})", self.expr(Ty::Set, sub), self.small_key()),
                        2 => format!("remove({}, {})", self.expr(Ty::Set, sub), self.small_key()),
                        3 => {
                            let f = ["union", "intersection", "difference"][self.rng.below(3) as usize];
                            format!("{}({}, {})", f, self.expr(Ty::Set, sub), self.expr(Ty::Set, sub))
                        }
                        4 => format!("set(keys({}))", self.expr(Ty::Map, sub)),
                        _ => self.expr(Ty::Set, 0),
                    }
                }
            }
            Ty::List => {
                let ls = self.vars(Ty::List);
                if leaf {
                    if !ls.is_empty() && self.rng.chance(60) {
                        return ls[self.rng.below(ls.len() as u64) as usize].name.clone();
                    }
                    return format!("range({})", self.rng.range(0, 4));
                }
                match self.rng.below(5) {
                    0 => {
                        let n = self.rng.below(4);
                        let items: Vec<String> = (0..n).map(|_| self.expr(Ty::Int, d - 1)).collect();
                        // an empty literal alone has an unknown element type
                        if n == 0 { "il([])".into() } else { format!("[{}]", items.join(", ")) }
                    }
                    1 => format!("push({}, {})", self.expr(Ty::List, d - 1), self.expr(Ty::Int, d - 1)),
                    2 => self.call(Ty::List, d).unwrap_or_else(|| "[1, 2]".into()),
                    3 if self.rng.chance(30) => match self.rng.below(5) {
                        0 => format!("sort({})", self.expr(Ty::List, d - 1)),
                        1 => format!("sort_by({}, skey)", self.expr(Ty::List, d - 1)),
                        2 => format!("sort_by({}, fn(x) => {} - x)", self.expr(Ty::List, d - 1), self.lit_int()),
                        3 => format!("reverse({})", self.expr(Ty::List, d - 1)),
                        _ => format!("({} + {})", self.expr(Ty::List, d - 1), self.expr(Ty::List, d - 1)),
                    },
                    3 if self.rng.chance(30) => {
                        // a slice: usually in range (lsl), sometimes raw (it may be out of range)
                        if self.rng.chance(75) {
                            format!("lsl({}, {}, {})", self.expr(Ty::List, d - 1), self.expr(Ty::Int, d - 1), self.lit_int())
                        } else {
                            format!("{}[{}:]", self.expr(Ty::List, d - 1), self.rng.range(0, 3))
                        }
                    }
                    3 if self.rng.chance(35) => match self.rng.below(4) {
                        // comprehensions (M1): the element and the condition see the loop variable
                        0 | 1 => {
                            let x = self.fresh();
                            let src = self.expr(Ty::List, d - 1);
                            self.scopes.push(vec![Var { name: x.clone(), ty: Ty::Int, mutable: false }]);
                            let e = self.expr(Ty::Int, d - 1);
                            let cond = if self.rng.chance(50) { format!(" if {}", self.expr(Ty::Bool, 1)) } else { String::new() };
                            self.scopes.pop();
                            if self.rng.chance(25) {
                                let y = self.fresh();
                                format!("[{x} + {y} for {x} in {src}{cond} for {y} in range({})]", self.rng.range(0, 3))
                            } else {
                                format!("[{e} for {x} in {src}{cond}]")
                            }
                        }
                        // repetition needs a list known to be one where `*` is checked (SPEC 3.3): an
                        // unannotated parameter isn't, so il() pins it (seed 41141: `len((v1 * 3))`)
                        2 => format!("(il({}) * {})", self.expr(Ty::List, d - 1), self.rng.range(-1, 3)),
                        _ => format!("range({}, {}, {})", self.rng.range(-3, 3), self.rng.range(-3, 6), [-2, -1, 1, 2, 3][self.rng.below(5) as usize]),
                    },
                    3 => format!("range({}, {})", self.rng.range(-1, 2), self.rng.range(0, 5)),
                    _ => format!("range({})", self.rng.range(0, 4)),
                }
            }
            Ty::Adt => {
                let vs = self.vars(Ty::Adt);
                if leaf && !vs.is_empty() && self.rng.chance(50) {
                    return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                }
                match self.rng.below(3) {
                    0 => format!("A({})", self.expr(Ty::Int, d.saturating_sub(1))),
                    1 => format!("B({}, {})", self.expr(Ty::Int, d.saturating_sub(1)), self.expr(Ty::Int, d.saturating_sub(1))),
                    _ => "C".into(),
                }
            }
            Ty::Fun => "fn(x) => x".into(),
            Ty::Tup => {
                let vs = self.vars(Ty::Tup);
                if leaf && !vs.is_empty() && self.rng.chance(50) {
                    return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                }
                let sub = d.saturating_sub(1);
                if leaf {
                    return format!("({}, il([]))", self.lit_int());
                }
                match self.rng.below(4) {
                    0 | 1 => format!("({}, {})", self.expr(Ty::Int, sub), self.expr(Ty::List, sub)),
                    2 => format!("tbump({}, {})", self.expr(Ty::Tup, sub), self.expr(Ty::Int, sub)),
                    _ => format!("(if {}: {} else: {})", self.expr(Ty::Bool, sub), self.expr(Ty::Tup, sub), self.expr(Ty::Tup, sub)),
                }
            }
            Ty::Rec => {
                let vs = self.vars(Ty::Rec);
                if leaf && !vs.is_empty() && self.rng.chance(50) {
                    return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                }
                let sub = d.saturating_sub(1);
                if leaf {
                    return format!("R1(k: {}, xs: [])", self.lit_int());
                }
                match self.rng.below(6) {
                    0 => format!("R1(k: {}, xs: {})", self.expr(Ty::Int, sub), self.expr(Ty::List, sub)),
                    1 => format!("R1(xs: {}, k: {})", self.expr(Ty::List, sub), self.expr(Ty::Int, sub)),
                    2 => format!("R2(m: {}, k: {}, xs: {})", self.expr(Ty::Int, sub), self.expr(Ty::Int, sub), self.expr(Ty::List, sub)),
                    3 => format!("{}.with(k: {})", self.expr(Ty::Rec, sub), self.expr(Ty::Int, sub)),
                    4 => format!("{}.with(xs: {}, k: {})", self.expr(Ty::Rec, sub), self.expr(Ty::List, sub), self.expr(Ty::Int, sub)),
                    _ => format!("(if {}: {} else: {})", self.expr(Ty::Bool, sub), self.expr(Ty::Rec, sub), self.expr(Ty::Rec, sub)),
                }
            }
            Ty::Opt | Ty::Res | Ty::Gen => {
                let vs = self.vars(ty);
                if leaf && !vs.is_empty() && self.rng.chance(50) {
                    return vs[self.rng.below(vs.len() as u64) as usize].name.clone();
                }
                let sub = d.saturating_sub(1);
                if !leaf && self.rng.chance(25) {
                    if let Some(c) = self.call(ty, d) {
                        return c;
                    }
                }
                if !leaf && self.rng.chance(20) {
                    return format!("(if {}: {} else: {})", self.expr(Ty::Bool, sub), self.expr(ty, sub), self.expr(ty, sub));
                }
                match (ty, self.rng.chance(60)) {
                    (Ty::Opt, true) => format!("Some({})", self.expr(Ty::Int, sub)),
                    (Ty::Opt, false) => "None".into(),
                    (Ty::Res, true) => format!("Ok({})", self.expr(Ty::Int, sub)),
                    (Ty::Res, false) => format!("Err({})", self.expr(Ty::Int, sub)),
                    (_, true) => format!("G1({}, {})", self.expr(Ty::List, sub), self.expr(Ty::List, sub)),
                    _ => "G0".into(),
                }
            }
        }
    }

    /// A call to an earlier function returning `ret`, if the cost budget allows.
    fn call(&mut self, ret: Ty, d: u32) -> Option<String> {
        let cands: Vec<usize> = (0..self.fns.len()).filter(|&i| self.fns[i].ret == ret).collect();
        if cands.is_empty() {
            return None;
        }
        let i = cands[self.rng.below(cands.len() as u64) as usize];
        let extra = self.loop_mult.saturating_mul(self.fns[i].cost + 1);
        if self.cost.saturating_add(extra) > COST_LIMIT {
            return None;
        }
        self.cost += extra;
        let params = self.fns[i].params.clone();
        let args: Vec<String> = params.iter().map(|t| self.expr(*t, d.saturating_sub(1))).collect();
        Some(format!("{}({})", self.fns[i].name, args.join(", ")))
    }

    fn block(&mut self, depth: usize, n: usize, nest: u32) {
        self.scopes.push(Vec::new());
        let before = self.out.len();
        for _ in 0..n {
            self.stmt(depth, nest);
        }
        if self.out.len() == before {
            self.line(depth, "print(0)"); // a block can't be empty
        }
        self.scopes.pop();
    }

    fn stmt(&mut self, depth: usize, nest: u32) {
        if self.loops > 0 && self.rng.chance(12) {
            // leave the loop or skip to its next round, usually on a condition
            let w = if self.rng.chance(50) { "break" } else { "continue" };
            if self.rng.chance(40) {
                let c = self.expr(Ty::Bool, 2);
                self.line(depth, &format!("if {}:", c));
                self.line(depth + 1, w);
            } else if self.rng.chance(70) {
                let c = self.expr(Ty::Bool, 2);
                self.line(depth, &format!("if {}: {}", c, w));
            } else {
                self.line(depth, w);
            }
            return;
        }
        let pick = self.rng.below(if nest >= 2 { 7 } else { 11 });
        match pick {
            0 | 1 => {
                // inside a function returning Option/Result: unwrap with `?` (may return early)
                if let Some(r @ (Ty::Opt | Ty::Res)) = self.ret {
                    if self.rng.chance(35) {
                        let v = self.fresh();
                        let e = self.expr(r, 2);
                        // `Err(1)?` alone leaves the success type open: pin it
                        let pin = if r == Ty::Opt { "io" } else { "ro" };
                        self.line(depth, &format!("let {} = {}({})?", v, pin, e));
                        self.bind(&v, Ty::Int, false);
                        return;
                    }
                }
                if self.rng.chance(12) {
                    // take a tuple apart: `let (a, xs) = ...`
                    let (a, xs) = (self.fresh(), self.fresh());
                    let mutable = self.rng.chance(40);
                    let e = self.expr(Ty::Tup, 3);
                    let (pa, px) = (if self.rng.chance(20) { "_".to_string() } else { a.clone() }, xs.clone());
                    self.line(depth, &format!("{} ({}, {}) = {}", if mutable { "var" } else { "let" }, pa, px, e));
                    if pa != "_" {
                        self.bind(&a, Ty::Int, mutable);
                    }
                    self.bind(&xs, Ty::List, mutable);
                    return;
                }
                let ty = [Ty::Int, Ty::Int, Ty::List, Ty::Bool, Ty::Adt, Ty::Opt, Ty::Res, Ty::Gen, Ty::Rec, Ty::Map, Ty::Set, Ty::Tup][self.rng.below(12) as usize];
                let v = self.fresh();
                let mutable = ty != Ty::Bool && self.rng.chance(60);
                let e = self.expr(ty, 3);
                self.line(depth, &format!("{} {} = {}", if mutable { "var" } else { "let" }, v, e));
                self.bind(&v, ty, mutable);
            }
            2 => {
                let ty = if self.rng.chance(50) { Ty::Int } else { Ty::List };
                let vs = self.assignable(ty);
                if let Some(v) = vs.get(self.rng.below(vs.len().max(1) as u64) as usize).cloned() {
                    let e = self.expr(ty, 3);
                    let ints = self.assignable(Ty::Int);
                    if ty == Ty::Int && ints.len() >= 2 && self.rng.chance(15) {
                        // `(a, b) = (b, a + b)`: the right side first, then both
                        let (a, b) = (&ints[0].name, &ints[1].name);
                        self.line(depth, &format!("({a}, {b}) = ({b}, {e})"));
                    } else if self.rng.chance(30) {
                        let op = if ty == Ty::List { "+=" } else { ["+=", "-=", "*=", "%="][self.rng.below(4) as usize] };
                        let e = if op == "%=" { format!("{}", self.rng.range(1, 9)) } else { e };
                        self.line(depth, &format!("{} {} {}", v.name, op, e));
                    } else {
                        self.line(depth, &format!("{} = {}", v.name, e));
                    }
                }
            }
            3 if self.rng.chance(20) => {
                // a list of lists updated through two indexes (a take, in place when unique)
                let g = self.fresh();
                let (a, b) = (self.expr(Ty::List, 2), self.expr(Ty::List, 2));
                self.line(depth, &format!("var {} = [{}, {}]", g, a, b));
                let (r, c) = (self.rng.range(0, 2), self.rng.range(0, 3));
                let e = self.expr(Ty::Int, 2);
                let op = if self.rng.chance(50) { "=" } else { "+=" };
                if self.rng.chance(80) {
                    self.line(depth, &format!("if len({g}[{r}]) > {c}: {g}[{r}][{c}] {op} {e}"));
                } else {
                    self.line(depth, &format!("{g}[{r}][{c}] {op} {e}"));
                }
                self.line(depth, &format!("print({})", g));
            }
            3 => {
                let vs = self.assignable(Ty::List);
                if let Some(v) = vs.get(self.rng.below(vs.len().max(1) as u64) as usize).cloned() {
                    if self.rng.chance(70) {
                        let i = self.fresh();
                        let ie = self.expr(Ty::Int, 2);
                        self.line(depth, &format!("let {} = {}", i, ie));
                        self.line(depth, &format!("if {i} >= 0 and {i} < len({}):", v.name));
                        let e = self.expr(Ty::Int, 2);
                        self.line(depth + 1, &format!("{}[{}] = {}", v.name, i, e));
                    } else {
                        let e = self.expr(Ty::Int, 2);
                        let k = self.rng.range(0, 3);
                        self.line(depth, &format!("{}[{}] = {}", v.name, k, e));
                    }
                }
            }
            4 => {
                let e = match self.rng.below(6) {
                    0 => self.expr(Ty::Int, 3),
                    1 => self.expr(Ty::List, 3),
                    // a string with non-ASCII characters, sliced
                    5 => format!("sshow({}, {})", self.expr(Ty::Int, 2), self.expr(Ty::Int, 1)),
                    2 => {
                        let t = [Ty::Opt, Ty::Res, Ty::Gen, Ty::Rec, Ty::Map, Ty::Set, Ty::Tup][self.rng.below(7) as usize];
                        self.expr(t, 2)
                    }
                    _ => self.expr(Ty::Bool, 2),
                };
                if self.rng.chance(20) {
                    let x = self.expr(Ty::Int, 2);
                    match self.rng.below(3) {
                        0 => self.line(depth, &format!("print({}, {}, \"s\")", e, x)),
                        1 => {
                            let (w, k) = (self.rng.range(0, 9), self.rng.range(0, 3));
                            let al = ["", "<", ">", "^"][self.rng.below(4) as usize];
                            self.line(depth, &format!("print(f\"[{{({x}):{al}{w}}}|{{float({x}) / 4.0:{al}{w}.{k}}}|{{str({x}):{al}{w}}}]\")"));
                        }
                        _ => {
                            let c = self.fresh();
                            self.line(depth, &format!("for {c} in str({x}) + \"é\":"));
                            self.line(depth + 1, &format!("print({c})"));
                        }
                    }
                    return;
                }
                self.line(depth, &format!("print({})", e));
            }
            5 => {
                let c = self.expr(Ty::Bool, 2);
                self.line(depth, &format!("if {}:", c));
                { let n = 1 + self.rng.below(2) as usize; self.block(depth + 1, n, nest); }
                if self.rng.chance(50) {
                    self.line(depth, "else:");
                    { let n = 1 + self.rng.below(2) as usize; self.block(depth + 1, n, nest); }
                }
            }
            6 => {
                // match statement on a data value
                let s = self.expr(Ty::Adt, 2);
                self.line(depth, &format!("match {}:", s));
                let (x, y, z) = (self.fresh(), self.fresh(), self.fresh());
                self.scopes.push(vec![Var { name: x.clone(), ty: Ty::Int, mutable: false }]);
                let e = self.expr(Ty::Int, 2);
                self.line(depth + 1, &format!("A({}) => print({})", x, e));
                self.scopes.pop();
                self.scopes.push(vec![Var { name: y.clone(), ty: Ty::Int, mutable: false }, Var { name: z.clone(), ty: Ty::Int, mutable: false }]);
                let e = self.expr(Ty::Int, 2);
                self.line(depth + 1, &format!("B({}, {}) => print({})", y, z, e));
                self.scopes.pop();
                if self.rng.chance(50) {
                    self.line(depth + 1, "C => print(\"c\")");
                } else {
                    self.line(depth + 1, "_ => print(\"other\")");
                }
            }
            7 if self.rng.chance(25) => {
                // a loop that takes each tuple apart
                let (a, xs) = (self.fresh(), self.fresh());
                let iter = if self.rng.chance(50) { format!("tzip({}, {})", self.expr(Ty::List, 2), self.lit_int()) } else { format!("tgen({})", self.expr(Ty::Int, 1)) };
                self.line(depth, &format!("for ({}, {}) in {}:", a, xs, iter));
                let saved = self.loop_mult;
                self.loop_mult = self.loop_mult.saturating_mul(8);
                if self.rng.chance(40) {
                    self.line(depth + 1, &format!("print(({}, {}))", a, xs));
                }
                self.scopes.push(vec![Var { name: a, ty: Ty::Int, mutable: false }, Var { name: xs, ty: Ty::List, mutable: false }]);
                self.loops += 1;
                { let n = 1 + self.rng.below(3) as usize; self.block(depth + 1, n, nest + 1); }
                self.loops -= 1;
                self.scopes.pop();
                self.loop_mult = saved;
            }
            7 => {
                let v = self.fresh();
                let k = self.rng.range(0, 4) as u64;
                let iter = if self.rng.chance(50) { format!("range({})", k) } else { self.expr(Ty::List, 2) };
                self.line(depth, &format!("for {} in {}:", v, iter));
                let saved = self.loop_mult;
                self.loop_mult = self.loop_mult.saturating_mul(8);
                if self.rng.chance(40) {
                    // every round shows, so a wrong `break` / `continue` changes the output
                    self.line(depth + 1, &format!("print({})", v));
                }
                self.scopes.push(vec![Var { name: v, ty: Ty::Int, mutable: false }]);
                self.loops += 1;
                { let n = 1 + self.rng.below(3) as usize; self.block(depth + 1, n, nest + 1); }
                self.loops -= 1;
                self.scopes.pop();
                self.loop_mult = saved;
            }
            8 => {
                // bounded while: the counter is incremented first (so `continue` can't skip it)
                // and never assigned in the rest of the body
                let c = self.fresh();
                let k = self.rng.range(1, 4);
                self.line(depth, &format!("var {} = 0", c));
                self.line(depth, &format!("while {} < {}:", c, k));
                self.line(depth + 1, &format!("{} = {} + 1", c, c));
                if self.rng.chance(40) {
                    self.line(depth + 1, &format!("print({})", c));
                }
                let saved = self.loop_mult;
                self.loop_mult = self.loop_mult.saturating_mul(k as u64);
                self.scopes.push(vec![Var { name: c.clone(), ty: Ty::Int, mutable: false }]);
                self.loops += 1;
                { let n = 1 + self.rng.below(3) as usize; self.block(depth + 1, n, nest + 1); }
                self.loops -= 1;
                self.scopes.pop();
                self.loop_mult = saved;
                self.bind(&c, Ty::Int, false);
            }
            9 if self.rng.chance(25) => {
                // a scoped task (28b): spawned, other statements, then waited for. Its code may
                // only capture data, so function values are hidden while it is generated.
                let t = self.fresh();
                let saved_scopes = self.scopes.clone();
                for s in self.scopes.iter_mut() {
                    s.retain(|v| v.ty != Ty::Fun);
                }
                let e = self.expr(Ty::Int, 2);
                self.scopes = saved_scopes;
                // (the task prints, so output order is checked against the interpreter's)
                self.line(depth, &format!("let {} = spawn(fn() => tprint({}))", t, e));
                let n = self.rng.below(3) as usize;
                for _ in 0..n {
                    self.stmt(depth, nest + 1);
                }
                let v = self.fresh();
                self.line(depth, &format!("let {} = wait({})", v, t));
                self.bind(&v, Ty::Int, false);
            }
            9 if self.rng.chance(25) => {
                // M4: async calls (one, or a list of them awaited in order) and par_map over a
                // closure that prints (natively: chunks on threads, output in list order)
                let c = self.expr(Ty::Int, 1);
                let l = self.expr(Ty::List, 1);
                let v = self.fresh();
                match self.rng.below(3) {
                    0 => {
                        let t = self.fresh();
                        self.line(depth, &format!("let {} = atask({})", t, c));
                        let n = self.rng.below(2) as usize;
                        for _ in 0..n {
                            self.stmt(depth, nest + 1);
                        }
                        self.line(depth, &format!("let {} = await {}", v, t));
                    }
                    1 => {
                        let ts = self.fresh();
                        self.line(depth, &format!("let {} = [atask(q + {}) for q in {}]", ts, c, l));
                        self.line(depth, &format!("let {} = sum([await t for t in {}], 0)", v, ts));
                    }
                    _ => {
                        self.line(depth, &format!("let {} = sum(par_map(fn(q) => tprint(q * 3 + {}), {}), 0)", v, c, l));
                    }
                }
                self.bind(&v, Ty::Int, false);
            }
            9 if self.rng.chance(40) => {
                // a loop over a generator (20c): inlinable, recursive, early-returning, wrapped
                let n = self.expr(Ty::Int, 1);
                let g = match self.rng.below(4) {
                    0 => format!("gupto(abs({}) % 6)", n),
                    1 => format!("gwalk({}, 0)", self.expr(Ty::List, 1)),
                    2 => format!("gstop({})", n),
                    _ => format!("gmap(gupto(abs({}) % 5), {})", n, self.lit_int()),
                };
                let v = self.fresh();
                self.line(depth, &format!("for {} in {}:", v, g));
                let saved = self.loop_mult;
                self.loop_mult = self.loop_mult.saturating_mul(8);
                if self.rng.chance(40) {
                    self.line(depth + 1, &format!("print({})", v));
                }
                self.scopes.push(vec![Var { name: v.clone(), ty: Ty::Int, mutable: false }]);
                self.loops += 1;
                {
                    let n = 1 + self.rng.below(3) as usize;
                    self.block(depth + 1, n, nest + 1);
                }
                self.loops -= 1;
                self.scopes.pop();
                self.loop_mult = saved;
            }
            9 => {
                // a closure capturing what's in scope
                let v = self.fresh();
                self.scopes.push(vec![Var { name: "x".into(), ty: Ty::Int, mutable: false }]);
                let body = self.expr(Ty::Int, 2);
                self.scopes.pop();
                self.line(depth, &format!("let {} = fn(x: Int) => {}", v, body));
                self.bind(&v, Ty::Fun, false);
            }
            _ => {
                let v = self.fresh();
                let s = self.expr(Ty::Adt, 2);
                let (x, y, z) = (self.fresh(), self.fresh(), self.fresh());
                self.line(depth, &format!("let {} = match {}:", v, s));
                self.scopes.push(vec![Var { name: x.clone(), ty: Ty::Int, mutable: false }]);
                let e1 = self.expr(Ty::Int, 2);
                self.scopes.pop();
                self.scopes.push(vec![Var { name: y.clone(), ty: Ty::Int, mutable: false }, Var { name: z.clone(), ty: Ty::Int, mutable: false }]);
                let e2 = self.expr(Ty::Int, 2);
                self.scopes.pop();
                self.line(depth + 1, &format!("A({}) => {}", x, e1));
                self.line(depth + 1, &format!("B({}, {}) => {}", y, z, e2));
                let c = self.lit_int();
                self.line(depth + 1, &format!("C => {}", c));
                self.bind(&v, Ty::Int, false);
            }
        }
    }

    /// About one function in four gets contracts, true and false ones (K1). They are drawn from a
    /// copy of the generator's randomness, so the rest of the program is the same with and without.
    fn contracts(&mut self, params: &[Ty], ret: Ty, ps: &mut [String]) -> Vec<String> {
        let mut rng = Rng::new(self.rng.0 ^ 0x5bd1_e995);
        if !rng.chance(25) {
            return vec![];
        }
        let (mut before, mut after) = (Vec::new(), Vec::new());
        match ret {
            Ty::Int => after.extend([format!("result != {}", rng.range(-3, 3)), "result == result".into()]),
            Ty::List => after.extend([format!("len(result) != {}", rng.range(0, 5)), "len(result) >= 0".into()]),
            Ty::Opt => after.extend(["result != None".to_string(), format!("result != Some({})", rng.range(-3, 3))]),
            _ => after.extend([format!("result != Err({})", rng.range(-3, 3)), "result == result".into()]),
        }
        for (t, p) in params.iter().zip(ps.iter_mut()) {
            let v = p.split(':').next().unwrap().to_string();
            match t {
                Ty::Int => {
                    before.extend([format!("{} != {}", v, rng.range(-3, 9)), format!("{} < 1000 or {} > 5", v, v)]);
                    if ret == Ty::Int {
                        after.push(format!("result != {}, f\"{{result}} from {{{}}}\"", v, v));
                    }
                }
                Ty::List => {
                    *p = format!("{}: List[Int]", v);
                    before.extend([format!("len({}) != {}", v, rng.range(0, 6)), format!("len({}) >= 0", v)]);
                    if ret == Ty::List {
                        after.extend([format!("len(result) != len({}) + 1", v), format!("result == {} or len({}) >= 0", v, v)]);
                    }
                }
                _ => before.push(format!("{} != Some({})", v, rng.range(-3, 3))),
            }
        }
        let mut out = Vec::new();
        if !before.is_empty() && rng.chance(60) {
            out.push(format!("requires {}", before[rng.below(before.len() as u64) as usize]));
        }
        for _ in 0..1 + rng.below(2) {
            out.push(format!("ensures {}", after[rng.below(after.len() as u64) as usize]));
        }
        out
    }

    fn function(&mut self, idx: usize) {
        let n = self.rng.below(3) as usize;
        let params: Vec<Ty> = (0..n).map(|_| [Ty::Int, Ty::Int, Ty::Int, Ty::List, Ty::List, Ty::Opt][self.rng.below(6) as usize]).collect();
        let ret = [Ty::Int, Ty::Int, Ty::Int, Ty::List, Ty::List, Ty::Opt, Ty::Res][self.rng.below(7) as usize];
        self.ret = Some(ret);
        let name = format!("f{}", idx);
        let mut ps = Vec::new();
        self.scopes = vec![Vec::new()];
        for t in &params {
            let v = self.fresh();
            // Option parameters are annotated: `p?` on an unannotated, merely returned parameter is
            // ambiguous (Option or Result?), which the checker rightly rejects.
            ps.push(if *t == Ty::Opt { format!("{}: Option[Int]", v) } else { v.clone() });
            self.bind(&v, *t, false);
        }
        let contracts = self.contracts(&params, ret, &mut ps);
        self.cost = 0;
        self.loop_mult = 1;
        self.line(0, &format!("fn {}({}):", name, ps.join(", ")));
        for c in contracts {
            self.line(1, &c);
        }
        let k = 1 + self.rng.below(4) as usize;
        for _ in 0..k {
            self.stmt(1, 0);
        }
        let r = self.expr(ret, 3);
        self.line(1, &r);
        self.line(0, "");
        let cost = self.cost;
        self.fns.push(FnSig { name, params, ret, cost });
    }

    fn program(seed: u64) -> String {
        let mut g = Gen { rng: Rng::new(seed), out: String::new(), scopes: vec![], fns: vec![], next_var: 0, loop_mult: 1, loops: 0, cost: 0, in_main: false, ret: None };
        g.out.push_str("type T =\n  | A(Int)\n  | B(Int, Int)\n  | C\n\n");
        g.out.push_str("type G[a] =\n  | G0\n  | G1(a, a)\n\n");
        g.out.push_str("type R =\n  | R1(k: Int, xs: List[Int])\n  | R2(k: Int, xs: List[Int], m: Int)\n\n");
        g.out.push_str("fn rm(r):\n  match r:\n    R2(m: m) => m\n    R1(k: k, xs: _) => 0 - k\n\n");
        g.out.push_str("fn bump_all(rs, d):\n  var out = rs\n  var i = 0\n  while i < len(out):\n    out[i] = out[i].with(k: out[i].k + d)\n    i = i + 1\n  out\n\n");
        // a single-variant record mixing scalar and heap fields, updated in place in a list
        g.out.push_str("type P = P(a: Int, b: Int, s: Str)\n\n");
        g.out.push_str("fn pstep(ps, d):\n  var out = ps\n  var i = 0\n  while i < len(out):\n    out[i] = out[i].with(a: out[i].a + d)\n    if out[i].b > 3:\n      out[i] = out[i].with(s: out[i].s + \"x\", b: out[i].b - 1)\n    let q = out[i]\n    out[i] = P(q.a, q.b + 1, q.s)\n    if out[i].a % 2 == 0:\n      out[i] = pswap(out[i])\n    i = i + 1\n  out\n\n");
        // drop specialization (#48): an arm that drops its scrutinee first, on a shared value
        g.out.push_str("fn otake(o):\n  match o:\n    Some(s) => s + \"!\"\n    None => \"\"\n\n");
        g.out.push_str("fn orebuild(o):\n  match o:\n    Some(s) => Some(s + \"?\")\n    None => None\n\n");
        g.out.push_str("fn olen(o):\n  match o:\n    Some(s) => len(s)\n    None => 0\n\n");
        g.out.push_str("fn ospec(t, n):\n  let o = Some(t + \"\")\n  let a = if n % 2 == 0: otake(o) else: \"\"\n  let b = orebuild(o)\n  len(a) * 10000 + olen(b) * 100 + olen(o) + len(otake(Some(t + \"\")))\n\n");
        g.out.push_str("fn pswap(p):\n  match p:\n    P(a, b, s) => P(b, a, s)\n\n");
        g.out.push_str("fn psum(ps):\n  var t = 0\n  for p in ps:\n    match p:\n      P(a, b, s) =>\n        t = t + a * 3 + b + len(s)\n  t\n\n");
        g.out.push_str("fn mput(m: Map[Int, Int], k, v):\n  var x = m\n  x[k] = v\n  x\n\n");
        g.out.push_str("fn mbuild(xs, d):\n  var m = {}\n  for x in xs:\n    if x % 6 in m:\n      m[x % 6] = m[x % 6] + d\n    else:\n      m[x % 6] = x\n  m\n\n");
        // an all-Float record (45a: a C struct natively): built, updated, stored in a list and
        // refilled in place, compared, printed, captured, matched
        g.out.push_str("type Q = Q(qa: Float, qb: Float)\n\n");
        g.out.push_str("fn qmk(n: Int) -> Q:\n  Q(float(n), float(n) * 0.5)\n\n");
        g.out.push_str("fn qadd(p: Q, q: Q) -> Q:\n  Q(p.qa + q.qa, p.qb - q.qb)\n\n");
        g.out.push_str("fn qhead(qs, k):\n  if len(qs) > 0: qs[0] else: qmk(k)\n\n");
        g.out.push_str("fn qwalk(n, k):\n  var qs = []\n  for i in range(abs(n) % 5):\n    qs = push(qs, qmk(i + k))\n  var i = 0\n  while i < len(qs):\n    qs[i] = qadd(qs[i], qmk(k)).with(qb: 1.5)\n    i = i + 1\n  var t = 0\n  for q in qs:\n    if q == qmk(k):\n      t = t + 100\n    match q:\n      Q(x, y) =>\n        t = t + int(x * 3.0 + y)\n  let h = qhead(qs, k)\n  let f = fn(x) => int(qadd(h, qmk(x)).qa)\n  let g = fn(x) => qmk(x)\n  let q3 = qid(g(k))\n  let qs2 = push(qs, q3)\n  let same = if qs2 == push(qs, qmk(k)): 1 else: 0\n  let has = if qmk(k + 1) in qs: 2 else: 0\n  t + f(2) + len(str(qmk(k))) + len(str(qs)) + qdig(str(qs)) + int(q3.qb * 4.0) + len(qs2) * 10 + same + has + qcount(qs2)\n\n");
        g.out.push_str("fn qdig(s: Str) -> Int:\n  var t = 0\n  for c in chars(s):\n    t = (t * 31 + ord(c)) % 1000003\n  t\n\n");
        g.out.push_str("fn qcount(xs):\n  var n = 0\n  for x in xs:\n    n = n + 1\n  n\n\n");
        g.out.push_str("fn tprint(x: Int) -> Int:\n  print(\"task \" + str(x))\n  x\n\n");
        g.out.push_str("async fn atask(x: Int) -> Int:\n  print(\"async \" + str(x))\n  x % 1000\n\n");
        g.out.push_str("fn qid(x):\n  x\n\n");
        g.out.push_str("fn msum(m: Map[Int, Int]):\n  var t = 0\n  var i = 1\n  for k in m:\n    t = t + (k * 3 + m[k]) * i\n    i = i + 1\n  t\n\n");
        g.out.push_str("fn ssum(s: Set[Int]):\n  var t = 0\n  var i = 1\n  for x in s:\n    t = t + x * i\n    i = i + 1\n  t\n\n");
        g.out.push_str("fn rsum(rs):\n  var t = 0\n  for r in rs:\n    t = t + r.k + len(r.xs)\n  t\n\n");
        g.out.push_str("fn unwrap_or(o, d):\n  match o:\n    Some(v) => v\n    None => d\n\n");
        g.out.push_str("fn ok_or(r, d):\n  match r:\n    Ok(v) => v\n    Err(e) => e + d\n\n");
        g.out.push_str("fn gupto(n: Int) yields Int:\n  var i = 0\n  while i < n:\n    yield i * 3 % 7\n    i = i + 1\n\n");
        g.out.push_str("fn gwalk(xs: List[Int], i: Int) yields Int:\n  if i < len(xs) and i < 8:\n    yield xs[i]\n    for y in gwalk(xs, i + 1):\n      yield y + 1\n\n");
        g.out.push_str("fn gstop(n: Int) yields Int:\n  yield n\n  if n > 2:\n    return\n  yield n * 2\n\n");
        g.out.push_str("fn gmap(g: Gen[Int], d: Int) yields Int:\n  for x in g:\n    yield x + d\n\n");
        g.out.push_str("fn gsize(g):\n  match g:\n    G0 => 0\n    G1(a, b) => len(a) + len(b)\n\n");
        // strings and slices (M1): non-ASCII text, slices in and out of range
        g.out.push_str("fn sfind(s, p):\n  match find(s, p):\n    Some(i) => i\n    None => -1\n\n");
        g.out.push_str("fn sshow(x: Int, a: Int):\n  let s = upper(replace(f\"x{x}\u{e9}{a}-\", \"1\", \"ab\")) + lower(\"Q\u{d6}z\")\n  let n = len(s)\n  let lo = abs(a) % (n + 1)\n  s[lo:] + \"|\" + s[:lo]\n\n");
        g.out.push_str("fn stext(x: Int, a: Int, b: Int):\n  let s = sshow(x, b)\n  let n = len(s)\n  let lo = abs(a) % (n + 1)\n  let hi = lo + abs(b) % (n - lo + 1)\n  len(s[lo:hi]) * 100 + sfind(s, str(abs(b) % 10)) + sfind(s[lo:], \"|\")\n\n");
        g.out.push_str("fn lsl(xs: List[Int], a: Int, b: Int):\n  let n = len(xs)\n  let lo = abs(a) % (n + 1)\n  xs[lo:lo + abs(b) % (n - lo + 1)]\n\n");
        // enumerate/zip and math (M1)
        g.out.push_str("fn esum(ps: List[(Int, Int)]) -> Int:\n  var t = 0\n  for (i, x) in ps:\n    t = t * 5 % 1000003 + i * 3 + x\n  t\n\n");
        // sorting (M1): stable, by element or by a key (a tuple key orders by several things)
        g.out.push_str("fn skey(x: Int) -> (Int, Int):\n  (abs(x) % 3, -x)\n\n");
        g.out.push_str("fn osum(xs: List[Int]) -> Int:\n  var t = 0\n  for x in xs:\n    t = t * 7 % 1000003 + x\n  t\n\n");
        // tuples (M1): taken apart by let, match, loops and generators
        g.out.push_str("fn tfst(p: (Int, List[Int])):\n  let (a, _) = p\n  a\n\n");
        g.out.push_str("fn tlen(p):\n  match p:\n    (0, xs) => len(xs) + 100\n    (_, xs) => len(xs)\n\n");
        g.out.push_str("fn tbump(p, k):\n  var (a, xs) = p\n  a = a + k\n  (a, push(xs, k))\n\n");
        g.out.push_str("fn tzip(xs: List[Int], k: Int):\n  var out = []\n  for x in xs:\n    out = push(out, (x, range(abs(x + k) % 3)))\n  out\n\n");
        g.out.push_str("fn tgen(n: Int) yields (Int, List[Int]):\n  for i in range(abs(n) % 4):\n    yield (i * 2, range(i))\n\n");
        g.out.push_str("fn tsum(ps):\n  var t = 0\n  for (a, xs) in ps:\n    t = t * 3 + a + len(xs)\n  t\n\n");
        let edge_at = g.out.len(); // edge helpers used by the program are inserted here at the end
        g.out.push_str(TRAIT_PRELUDE);
        let nf = g.rng.below(4) as usize;
        for i in 0..nf {
            g.function(i);
        }
        g.in_main = true;
        g.ret = None;
        g.scopes = vec![Vec::new()];
        g.cost = 0;
        g.loop_mult = 1;
        g.line(0, "fn main():");
        let k = 3 + g.rng.below(6) as usize;
        for _ in 0..k {
            g.stmt(1, 0);
        }
        let ints = g.vars(Ty::Int);
        for v in ints.iter().take(3) {
            g.line(1, &format!("print({})", v.name));
        }
        g.line(1, "print(\"end\")");
        let _ = g.in_main;
        let mut defs = String::new();
        for (gi, gd) in EDGE_GUARDS.iter().enumerate() {
            for (ei, e) in EDGE_EXPRS.iter().enumerate() {
                if g.out.contains(&format!("eg{}{}(", gi, ei)) {
                    defs.push_str(&format!("fn eg{}{}(v, w):\n  if {}: {} else: v\n\n", gi, ei, gd, e));
                }
            }
        }
        g.out.insert_str(edge_at, &defs);
        g.out
    }
}

// ---------------- running a case ----------------

#[derive(Debug, PartialEq)]
struct Run {
    out: String,
    err: Option<String>,
}

fn run_interp(prog: &ast::Program) -> Run {
    interp::capture_output(true);
    let r = interp::Interp::new(prog).run_main();
    let out = interp::take_output();
    interp::capture_output(false);
    Run { out, err: r.err().map(|e| e.msg) }
}

fn run_vm(ir: &ir::IrProgram, naive: bool) -> Run {
    interp::capture_output(true);
    let r = irvm::Vm::new(ir, naive).run_main();
    let out = interp::take_output();
    interp::capture_output(false);
    Run { out, err: r.err().map(|e| format!("{}{}", if e.kind != "runtime error" { format!("[{}] ", e.kind) } else { String::new() }, e.msg)) }
}

fn parse_check(src: &str) -> Result<ast::Program, String> {
    parse_check2(src).map(|(p, _)| p)
}

/// The program the engines run (records lowered) and its type-check result.
fn parse_check2(src: &str) -> Result<(ast::Program, types::Checked), String> {
    let toks = lexer::lex(src).map_err(|e| e.render("case.tr", src))?;
    let prog = parser::parse(toks, src).map_err(|e| e.render("case.tr", src))?;
    let c = types::check(&prog).map_err(|e| e.render("case.tr", src))?;
    if !c.info.needs_lowering() {
        return Ok((prog, c));
    }
    let lowered = crate::records::desugar(&prog, &c.info);
    let c2 = types::check(&lowered).map_err(|e| format!("INTERNAL record lowering produced ill-typed code: {}", e.render("case.tr", src)))?;
    Ok((lowered, c2))
}

pub enum Verdict {
    Ok,
    Rejected(String), // the generator produced something the checker refused
    Fail(String),
}

/// Compile natively (debug: erased bounds checks re-verified, leaks counted) and compare.
/// Native cases build as release (-O2, erased checks really gone) instead of debug, where erased
/// checks are re-verified. Under the sanitizers, release builds turn a verifier bug into a report.
pub static NATIVE_RELEASE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn native_case(prog: &ast::Program, checked: &types::Checked, reference: &Run) -> Result<(), String> {
    let debug = !NATIVE_RELEASE.load(std::sync::atomic::Ordering::Relaxed);
    let exe = crate::cgen::build_checked(prog, checked, "case.tr", None, debug, None, None, false)?.0;
    let out = std::process::Command::new(&exe)
        .env("TRINE_LEAKCHECK", "1")
        // tasks start late, so output and error ordering mistakes can't hide behind timing
        .env("TRINE_TASK_DELAY_US", "3000")
        // Trine counts its own objects; ASan's leak report would also flag the immortal literals
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .env("UBSAN_OPTIONS", "print_stacktrace=1")
        .output()
        .map_err(|e| e.to_string())?;
    std::fs::remove_dir_all(exe.parent().unwrap()).ok();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    // sanitizer reports (`file.c:12:3: runtime error: ...` from UBSan, or ASan's banner)
    let ub = stderr.lines().find(|l| l.contains("AddressSanitizer") || l.contains("UndefinedBehaviorSanitizer") || (l.contains(".c:") && l.contains(": runtime error: ")) || (l.contains(".h:") && l.contains(": runtime error: ")));
    if let Some(l) = ub {
        return Err(format!("sanitizer: {}\n{}", l.trim(), stderr.lines().take(30).collect::<Vec<_>>().join("\n")));
    }
    let err = stderr.lines().find(|l| l.contains("runtime error: ")).map(|l| l.splitn(2, "runtime error: ").nth(1).unwrap().to_string());
    let got = Run { out: stdout, err };
    if &got != reference {
        return Err(format!("native disagrees with the interpreter\n  interpreter: {:?}\n  native: {:?}\n  stderr: {}", reference, got, stderr.trim()));
    }
    if reference.err.is_none() && !stderr.contains("trine: 0 live objects") {
        return Err(format!("native leaked memory: {}", stderr.trim()));
    }
    Ok(())
}

pub fn program_case_native(src: &str) -> Verdict {
    let (prog, checked) = match parse_check2(src) {
        Ok(p) => p,
        Err(e) => return Verdict::Rejected(e),
    };
    let reference = run_interp(&prog);
    match native_case(&prog, &checked, &reference) {
        Ok(()) => Verdict::Ok,
        Err(e) => Verdict::Fail(e),
    }
}

pub fn program_case(src: &str) -> Verdict {
    let (prog, checked) = match parse_check2(src) {
        Ok(p) => p,
        Err(e) => return Verdict::Rejected(e),
    };
    let reference = run_interp(&prog);
    let lowered = ir::lower_checked(&prog, &checked);
    // the naive run skips specialization, so generated trait dispatchers run in the IR engines too
    let plain = ir::lower_unspecialized_checked(&prog, &checked);
    let strategies = [
        ("naive", perceus::Strategy::Naive, false),
        ("perceus", perceus::Strategy::Perceus { borrow: false, reuse: false }, false),
        ("perceus+borrow", perceus::Strategy::Perceus { borrow: true, reuse: false }, false),
        ("perceus+reuse", perceus::Strategy::Perceus { borrow: true, reuse: true }, false),
        ("perceus+reuse+prove", perceus::Strategy::Perceus { borrow: true, reuse: true }, true),
    ];
    for (name, strat, prove) in strategies {
        let mut p = perceus::prepare(if name == "naive" { &plain } else { &lowered }, strat);
        if prove {
            crate::bounds::verify(&mut p, false);
        }
        let got = run_vm(&p, strat == perceus::Strategy::Naive);
        if got != reference {
            return Verdict::Fail(format!("{} disagrees with the interpreter\n  interpreter: {:?}\n  {}: {:?}", name, reference, name, got));
        }
    }
    // metamorphic: renaming variables and functions keeps every hash
    // (of the source, as `trine hash` does: a lowered contract's error message shows names)
    let source = |src: &str| lexer::lex(src).ok().and_then(|t| parser::parse(t, src).ok());
    if let (Some(p1), Some(p2)) = (source(src), source(&rename_idents(src))) {
        let (h1, h2) = (hash::hash_program(&p1), hash::hash_program(&p2));
        let a: Vec<&String> = h1.iter().map(|d| &d.hash).collect();
        let b: Vec<&String> = h2.iter().map(|d| &d.hash).collect();
        if a != b {
            return Verdict::Fail("renaming variables/functions changed a content hash".into());
        }
    }
    Verdict::Ok
}

/// Rename generated variables `vN` -> `wN` and functions `fN` -> `gN` (whole identifiers only).
fn rename_idents(src: &str) -> String {
    let cs: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_alphabetic() || cs[i] == '_' {
            let st = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            let w: String = cs[st..i].iter().collect();
            // (by characters: string literals hold non-ASCII text too)
            let rest: String = w.chars().skip(1).collect();
            let digits = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit());
            match w.chars().next() {
                Some('v') if digits => out.push_str(&format!("w{}", rest)),
                Some('f') if digits => out.push_str(&format!("g{}", rest)),
                _ => out.push_str(&w),
            }
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut s: Vec<char> = src.chars().collect();
    const PIECES: &[&str] = &["(", ")", "[", "]", ":", "\n", " ", "  ", "x", "1", "\"", "#", ",", "=", "=>", "-", "if ", "fn ", "match ", "while ", "|", "\t", "0", "9999999999999999999999", ".", "\\"];
    for _ in 0..1 + rng.below(4) {
        if s.is_empty() {
            break;
        }
        let i = rng.below(s.len() as u64) as usize;
        match rng.below(4) {
            0 => {
                s.remove(i);
            }
            1 => {
                let p = PIECES[rng.below(PIECES.len() as u64) as usize];
                for (k, c) in p.chars().enumerate() {
                    s.insert(i + k, c);
                }
            }
            2 => {
                let j = rng.below(s.len() as u64) as usize;
                s.swap(i, j);
            }
            _ => {
                // duplicate a run of characters
                let j = (i + 1 + rng.below(20) as usize).min(s.len());
                let piece: Vec<char> = s[i..j].to_vec();
                for (k, c) in piece.into_iter().enumerate() {
                    s.insert(j + k, c);
                }
            }
        }
    }
    s.into_iter().collect()
}

pub fn syntax_case(src: &str) -> Verdict {
    match parse_check(src) {
        Err(_) => Verdict::Ok, // a clean error is the expected outcome
        Ok(prog) => {
            // still well-typed: every static pass must terminate without panicking
            let lowered = ir::lower(&prog);
            let mut p = perceus::prepare(&lowered, perceus::Strategy::Perceus { borrow: true, reuse: true });
            crate::bounds::verify(&mut p, false);
            let _ = perceus::prepare(&lowered, perceus::Strategy::Naive);
            let _ = hash::hash_program(&prog);
            let _ = ir::print_program(&p);
            Verdict::Ok
        }
    }
}

// ---------------- driver ----------------

thread_local! {
    static LAST_PANIC: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
}

pub struct Summary {
    pub cases: u64,
    pub rejected: u64,
    pub failures: Vec<(u64, String, String)>, // seed, reason, source
    pub slowest: Duration,
}

pub fn run(cases: u64, seed: u64, threads: u64, syntax: bool) -> Summary {
    run_mode(cases, seed, threads, if syntax { Mode::Syntax } else { Mode::Program })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Program,
    Syntax,
    Native,
}

pub fn run_mode(cases: u64, seed: u64, threads: u64, mode: Mode) -> Summary {
    let syntax = mode == Mode::Syntax;
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("{}", info);
        LAST_PANIC.with(|p| *p.borrow_mut() = msg);
    }));
    let per = cases / threads.max(1);
    let handles: Vec<_> = (0..threads.max(1))
        .map(|t| {
            std::thread::Builder::new()
                .stack_size(256 * 1024 * 1024)
                .spawn(move || {
                    let mut s = Summary { cases: 0, rejected: 0, failures: vec![], slowest: Duration::ZERO };
                    let mut rng = Rng::new(seed ^ (t + 1).wrapping_mul(0xA24BAED4963EE407));
                    for k in 0..per {
                        let case_seed = seed.wrapping_add(t * per + k);
                        let base = Gen::program(case_seed);
                        let src = if syntax { mutate(&base, &mut rng) } else { base };
                        let start = Instant::now();
                        let verdict = catch_unwind(AssertUnwindSafe(|| match mode {
                            Mode::Syntax => syntax_case(&src),
                            Mode::Program => program_case(&src),
                            Mode::Native => program_case_native(&src),
                        }));
                        let took = start.elapsed();
                        s.slowest = s.slowest.max(took);
                        s.cases += 1;
                        let failure = match verdict {
                            Ok(Verdict::Ok) => None,
                            Ok(Verdict::Rejected(e)) => {
                                s.rejected += 1;
                                if s.rejected <= 3 { Some(format!("generator produced a rejected program: {}", e)) } else { None }
                            }
                            Ok(Verdict::Fail(why)) => Some(why),
                            Err(_) => Some(format!("PANIC: {}", LAST_PANIC.with(|p| p.borrow().clone()))),
                        };
                        // a case that runs this long is taken for a hang. Native cases compile C first,
                        // and under the sanitizers both compiling and running are several times
                        // slower (a 15 s case here took 30 s on a slower CI machine)
                        let sanitized = crate::cgen::SANITIZE.load(std::sync::atomic::Ordering::Relaxed);
                        let limit = match mode {
                            Mode::Native if sanitized => 120,
                            Mode::Native => 30,
                            _ => 5,
                        };
                        let failure = failure.or_else(|| if took > Duration::from_secs(limit) { Some(format!("HANG: case took {:?}", took)) } else { None });
                        if let Some(why) = failure {
                            if s.failures.len() < 20 {
                                s.failures.push((case_seed, why, src));
                            }
                        }
                        interp::reset_stats();
                    }
                    s
                })
                .unwrap()
        })
        .collect();
    let mut total = Summary { cases: 0, rejected: 0, failures: vec![], slowest: Duration::ZERO };
    for h in handles {
        let s = h.join().unwrap();
        total.cases += s.cases;
        total.rejected += s.rejected;
        total.failures.extend(s.failures);
        total.slowest = total.slowest.max(s.slowest);
    }
    let _ = std::panic::take_hook();
    total
}

/// The program generator, exposed for reproducing a case by seed.
pub fn generate(seed: u64) -> String {
    Gen::program(seed)
}
