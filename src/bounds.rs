//! Bet 2: proving index operations in bounds, so their run-time checks can be erased.
//!
//! Pipeline, per program:
//! 1. **Inferred refinements** (no annotations): optimistically assume every Int-like parameter,
//!    return value and constructor field is `>= 0`; analyze; drop every assumption some producer
//!    can't justify; repeat to a fixpoint (a greatest-fixpoint, Houdini-style). What survives is
//!    sound: every producer was proven to respect it under the surviving assumptions.
//! 2. **Symbolic execution** of each function over the ownership IR, tracking linear integer
//!    values, lengths of lists/strings, and path conditions from branches (`if i >= n: break`).
//! 3. **Loop invariants** by Houdini: candidates such as `x >= entry(x)`, `x >= 0`,
//!    `len grows`, kept only if preserved by the loop body.
//! 4. **Prover**: Fourier–Motzkin elimination with integer tightening over the relevant facts
//!    (cone of influence). Sound: a derived contradiction means no integer solution exists.
//!    Incomplete: anything it can't prove keeps its check. Every proven query can be exported
//!    as SMT-LIB and re-checked by Z3 (`trine bounds --smt`).

use crate::ir::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

type Sym = u32;

// ---------------- linear expressions and formulas ----------------

/// Sparse coefficients, kept sorted by symbol (much cheaper than a tree map for small sizes).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Terms {
    v: Vec<(Sym, i128)>,
}

impl Terms {
    fn keys(&self) -> impl Iterator<Item = &Sym> {
        self.v.iter().map(|(s, _)| s)
    }
    fn values(&self) -> impl Iterator<Item = &i128> {
        self.v.iter().map(|(_, k)| k)
    }
    fn iter(&self) -> impl Iterator<Item = (&Sym, &i128)> {
        self.v.iter().map(|(s, k)| (s, k))
    }
    fn get(&self, s: &Sym) -> Option<&i128> {
        self.v.binary_search_by_key(s, |(x, _)| *x).ok().map(|i| &self.v[i].1)
    }
    fn len(&self) -> usize {
        self.v.len()
    }
    fn is_empty(&self) -> bool {
        self.v.is_empty()
    }
    fn insert(&mut self, s: Sym, k: i128) {
        match self.v.binary_search_by_key(&s, |(x, _)| *x) {
            Ok(i) => self.v[i].1 = k,
            Err(i) => self.v.insert(i, (s, k)),
        }
    }
    fn remove(&mut self, s: &Sym) {
        if let Ok(i) = self.v.binary_search_by_key(s, |(x, _)| *x) {
            self.v.remove(i);
        }
    }
}

impl std::ops::Index<&Sym> for Terms {
    type Output = i128;
    fn index(&self, s: &Sym) -> &i128 {
        self.get(s).expect("symbol present")
    }
}

impl FromIterator<(Sym, i128)> for Terms {
    fn from_iter<I: IntoIterator<Item = (Sym, i128)>>(it: I) -> Self {
        let mut v: Vec<(Sym, i128)> = it.into_iter().filter(|(_, k)| *k != 0).collect();
        v.sort_by_key(|(s, _)| *s);
        Terms { v }
    }
}

/// Σ coeff·sym + c
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lin {
    terms: Terms,
    c: i128,
}

impl Lin {
    fn konst(c: i128) -> Lin {
        Lin { terms: Terms::default(), c }
    }
    fn sym(s: Sym) -> Lin {
        Lin { terms: Terms { v: vec![(s, 1)] }, c: 0 }
    }
    fn add(&self, o: &Lin) -> Lin {
        // merge two sorted coefficient lists
        let (a, b) = (&self.terms.v, &o.terms.v);
        let mut v = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if j >= b.len() || (i < a.len() && a[i].0 < b[j].0) {
                v.push(a[i]);
                i += 1;
            } else if i >= a.len() || b[j].0 < a[i].0 {
                v.push(b[j]);
                j += 1;
            } else {
                let k = a[i].1 + b[j].1;
                if k != 0 {
                    v.push((a[i].0, k));
                }
                i += 1;
                j += 1;
            }
        }
        Lin { terms: Terms { v }, c: self.c + o.c }
    }
    fn scale(&self, k: i128) -> Lin {
        if k == 0 {
            return Lin::konst(0);
        }
        Lin { terms: self.terms.iter().map(|(s, v)| (*s, v * k)).collect(), c: self.c * k }
    }
    fn sub(&self, o: &Lin) -> Lin {
        self.add(&o.scale(-1))
    }
    fn as_const(&self) -> Option<i128> {
        if self.terms.is_empty() { Some(self.c) } else { None }
    }
    fn subst(&self, m: &HashMap<Sym, Lin>) -> Lin {
        let mut r = Lin::konst(self.c);
        for (s, k) in self.terms.iter() {
            match m.get(s) {
                Some(e) => r = r.add(&e.scale(*k)),
                None => r = r.add(&Lin::sym(*s).scale(*k)),
            }
        }
        r
    }
    fn too_big(&self) -> bool {
        self.c.abs() > 1 << 60 || self.terms.values().any(|k| k.abs() > 1 << 60)
    }
}

/// Formulas over atoms `lin >= 0`. Negation is pushed to the atoms.
#[derive(Clone, Debug, PartialEq)]
pub enum F {
    True,
    False,
    Atom(Lin),
    And(Vec<F>),
    Or(Vec<F>),
}

fn ge0(e: Lin) -> F {
    match e.as_const() {
        Some(c) if c >= 0 => F::True,
        Some(_) => F::False,
        None => F::Atom(e),
    }
}
/// a >= b
fn ge(a: &Lin, b: &Lin) -> F {
    ge0(a.sub(b))
}
/// a < b   (integers: b - a - 1 >= 0)
fn lt(a: &Lin, b: &Lin) -> F {
    ge0(b.sub(a).add(&Lin::konst(-1)))
}
fn and(fs: Vec<F>) -> F {
    let mut out = Vec::new();
    for f in fs {
        match f {
            F::True => {}
            F::False => return F::False,
            F::And(xs) => out.extend(xs),
            other => out.push(other),
        }
    }
    match out.len() {
        0 => F::True,
        1 => out.pop().unwrap(),
        _ => F::And(out),
    }
}
fn or(fs: Vec<F>) -> F {
    let mut out = Vec::new();
    for f in fs {
        match f {
            F::False => {}
            F::True => return F::True,
            F::Or(xs) => out.extend(xs),
            other => out.push(other),
        }
    }
    match out.len() {
        0 => F::False,
        1 => out.pop().unwrap(),
        _ => F::Or(out),
    }
}
fn not(f: &F) -> F {
    match f {
        F::True => F::False,
        F::False => F::True,
        F::Atom(e) => ge0(e.scale(-1).add(&Lin::konst(-1))),
        F::And(xs) => or(xs.iter().map(not).collect()),
        F::Or(xs) => and(xs.iter().map(not).collect()),
    }
}
fn subst_f(f: &F, m: &HashMap<Sym, Lin>) -> F {
    match f {
        F::Atom(e) => ge0(e.subst(m)),
        F::And(xs) => and(xs.iter().map(|x| subst_f(x, m)).collect()),
        F::Or(xs) => or(xs.iter().map(|x| subst_f(x, m)).collect()),
        other => other.clone(),
    }
}

// ---------------- the prover ----------------

thread_local! {
    /// (prove calls, micros in relevance+dnf, total dnf cases, max relevant facts) — profiling aid
    pub static PROFILE: std::cell::RefCell<(u128, u128, u128, u128)> = Default::default();
}

const DNF_CAP: usize = 64;
const FM_CAP: usize = 600;

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

/// Normalize `e >= 0` over the integers: divide by the gcd of the coefficients, flooring the constant.
fn tighten(e: &Lin) -> Lin {
    let g = e.terms.values().fold(0, |g, k| gcd(g, *k));
    if g <= 1 {
        return e.clone();
    }
    Lin { terms: e.terms.iter().map(|(s, k)| (*s, k / g)).collect(), c: e.c.div_euclid(g) }
}

thread_local! {
    pub static FM_MICROS: std::cell::Cell<u128> = std::cell::Cell::new(0);
}

/// Is the conjunction of `atoms` (each `>= 0`) unsatisfiable over the integers?
/// Equalities are substituted away first, then Fourier–Motzkin with tightening: sound, incomplete, bounded.
fn infeasible(atoms: Vec<Lin>) -> bool {
    let t = Instant::now();
    let r = infeasible_inner(atoms);
    FM_MICROS.with(|c| c.set(c.get() + t.elapsed().as_micros()));
    r
}

/// Find `e >= 0` and `-e + d >= 0` pairs. If d < 0 they contradict; if d == 0 they say `e == 0`:
/// solve for a variable with a ±1 coefficient and substitute it away everywhere.
fn eliminate_equalities(atoms: &mut Vec<Lin>) -> Option<bool> {
    loop {
        let mut found: Option<(usize, usize)> = None;
        'outer: for i in 0..atoms.len() {
            for j in (i + 1)..atoms.len() {
                if atoms[i].terms.len() == atoms[j].terms.len()
                    && !atoms[i].terms.is_empty()
                    && atoms[i].terms.iter().all(|(s, k)| atoms[j].terms.get(s) == Some(&-k))
                {
                    let d = atoms[i].c + atoms[j].c;
                    if d < 0 {
                        return Some(true); // e >= 0 and e <= d < 0
                    }
                    if d == 0 {
                        found = Some((i, j));
                        break 'outer;
                    }
                }
            }
        }
        let (i, j) = match found {
            Some(p) => p,
            None => return None,
        };
        let eq = atoms[i].clone(); // eq == 0
        let pivot = eq.terms.iter().find(|(_, k)| k.abs() == 1).map(|(s, k)| (*s, *k));
        let (x, k) = match pivot {
            Some(p) => p,
            None => return None, // no unit coefficient: leave it to Fourier–Motzkin
        };
        // x = -(eq - k*x)/k  = -k * (eq - k*x)   since k = ±1
        let mut rest = eq.clone();
        rest.terms.remove(&x);
        let value = rest.scale(-k);
        let mut m = HashMap::new();
        m.insert(x, value);
        let mut next = Vec::with_capacity(atoms.len());
        for (n, a) in atoms.iter().enumerate() {
            if n == i || n == j {
                continue;
            }
            next.push(a.subst(&m));
        }
        *atoms = next;
    }
}

fn infeasible_inner(mut atoms: Vec<Lin>) -> bool {
    if let Some(r) = eliminate_equalities(&mut atoms) {
        return r;
    }
    loop {
        let mut next: Vec<Lin> = Vec::new();
        for a in atoms {
            if a.too_big() {
                return false;
            }
            let a = tighten(&a);
            if a.terms.is_empty() {
                if a.c < 0 {
                    return true;
                }
                continue;
            }
            next.push(a);
        }
        next.sort();
        next.dedup();
        if next.is_empty() {
            return false;
        }
        // choose the variable whose elimination creates the fewest constraints
        let mut vars: BTreeMap<Sym, (usize, usize)> = BTreeMap::new();
        for a in &next {
            for (s, k) in a.terms.iter() {
                let e = vars.entry(*s).or_insert((0, 0));
                if *k > 0 { e.0 += 1 } else { e.1 += 1 }
            }
        }
        let (&v, _) = vars.iter().min_by_key(|(_, (p, n))| p * n).unwrap();
        let (pos, rest): (Vec<Lin>, Vec<Lin>) = next.into_iter().partition(|a| a.terms.get(&v).copied().unwrap_or(0) > 0);
        let (neg, zero): (Vec<Lin>, Vec<Lin>) = rest.into_iter().partition(|a| a.terms.get(&v).copied().unwrap_or(0) < 0);
        let mut out = zero;
        for p in &pos {
            for n in &neg {
                let kp = p.terms[&v];
                let kn = -n.terms[&v];
                out.push(p.scale(kn).add(&n.scale(kp)));
                if out.len() > FM_CAP {
                    return false; // give up: can't prove
                }
            }
        }
        atoms = out;
    }
}

/// Expand a conjunction of formulas into disjuncts of atoms. Plain atoms are collected once;
/// only disjunctive facts are case-split. Disjunctions beyond the cap are dropped, which only
/// weakens the assumptions (sound). A `False` fact yields no cases (the path is impossible).
fn dnf(facts: &[&F]) -> Vec<Vec<Lin>> {
    fn expand(f: &F) -> Vec<Vec<Lin>> {
        match f {
            F::True => vec![vec![]],
            F::False => vec![],
            F::Atom(e) => vec![vec![e.clone()]],
            F::And(xs) => {
                let mut acc = vec![vec![]];
                for x in xs {
                    let e = expand(x);
                    let mut next = Vec::new();
                    for a in &acc {
                        for b in &e {
                            let mut c = a.clone();
                            c.extend(b.iter().cloned());
                            next.push(c);
                        }
                    }
                    acc = next;
                    if acc.len() > DNF_CAP {
                        return vec![vec![]];
                    }
                }
                acc
            }
            F::Or(xs) => {
                let mut out = Vec::new();
                for x in xs {
                    out.extend(expand(x));
                }
                if out.len() > DNF_CAP { vec![vec![]] } else { out }
            }
        }
    }
    fn split(f: &F, base: &mut Vec<Lin>, disj: &mut Vec<Vec<Vec<Lin>>>) -> bool {
        match f {
            F::True => true,
            F::False => false,
            F::Atom(e) => {
                base.push(e.clone());
                true
            }
            F::And(xs) => xs.iter().all(|x| split(x, base, disj)),
            F::Or(_) => {
                disj.push(expand(f));
                true
            }
        }
    }
    let mut base = Vec::new();
    let mut disj = Vec::new();
    for f in facts {
        if !split(f, &mut base, &mut disj) {
            return vec![];
        }
    }
    let mut extras: Vec<Vec<Lin>> = vec![vec![]];
    for cases in disj {
        if cases.is_empty() {
            return vec![]; // an impossible disjunction: no case survives
        }
        if cases.len() * extras.len() > DNF_CAP {
            continue; // drop this fact (weakening)
        }
        let mut next = Vec::new();
        for a in &extras {
            for b in &cases {
                let mut c = a.clone();
                c.extend(b.iter().cloned());
                next.push(c);
            }
        }
        extras = next;
    }
    extras
        .into_iter()
        .map(|mut e| {
            let mut c = base.clone();
            c.append(&mut e);
            c
        })
        .collect()
}

fn f_syms(f: &F, out: &mut Vec<Sym>) {
    match f {
        F::Atom(e) => out.extend(e.terms.keys().copied()),
        F::And(xs) | F::Or(xs) => xs.iter().for_each(|x| f_syms(x, out)),
        _ => {}
    }
}

/// Keep only formulas connected (through shared symbols) to the goal, before expanding to DNF.
fn relevant<'f>(goal: &Lin, facts: &[&'f F]) -> Vec<&'f F> {
    let syms_of: Vec<Vec<Sym>> = facts
        .iter()
        .map(|f| {
            let mut v = Vec::new();
            f_syms(f, &mut v);
            v
        })
        .collect();
    let mut syms: HashSet<Sym> = goal.terms.keys().copied().collect();
    let mut picked = vec![false; facts.len()];
    loop {
        let mut grew = false;
        for i in 0..facts.len() {
            if !picked[i] && syms_of[i].iter().any(|s| syms.contains(s)) {
                picked[i] = true;
                syms.extend(syms_of[i].iter().copied());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    facts.iter().zip(picked).filter(|(_, p)| *p).map(|(f, _)| *f).collect()
}

/// Keep only atoms connected (through shared symbols) to the goal.
fn cone(goal: &Lin, atoms: Vec<Lin>) -> Vec<Lin> {
    let mut syms: HashSet<Sym> = goal.terms.keys().copied().collect();
    let mut picked = vec![false; atoms.len()];
    loop {
        let mut grew = false;
        for (i, a) in atoms.iter().enumerate() {
            if !picked[i] && a.terms.keys().any(|s| syms.contains(s)) {
                picked[i] = true;
                syms.extend(a.terms.keys().copied());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    atoms.into_iter().zip(picked).filter(|(_, p)| *p).map(|(a, _)| a).collect()
}

fn smt_lin(e: &Lin) -> String {
    let mut parts: Vec<String> = e.terms.iter().map(|(s, k)| format!("(* {} s{})", smt_int(*k), s)).collect();
    parts.push(smt_int(e.c));
    format!("(+ {})", parts.join(" "))
}
fn smt_int(k: i128) -> String {
    if k < 0 { format!("(- {})", -k) } else { k.to_string() }
}

// ---------------- symbolic values ----------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Int,
    Float,
    Str,
    List,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
enum SV {
    Lin(Lin),          // an Int, as a linear expression
    Bool(F),           // a Bool, as a formula
    Obj(Sym, Kind),    // anything else, by identity (its length is `len_of(sym)`)
}

#[derive(Clone)]
struct State {
    env: HashMap<Slot, SV>,
    facts: Vec<F>,
}

#[derive(Clone, Debug, Default)]
pub struct Refinements {
    pub param_nonneg: BTreeSet<(usize, usize)>,
    pub ret_nonneg: BTreeSet<usize>,
    pub field_nonneg: BTreeSet<(Rc<str>, usize)>,
    /// len(result) == param i
    pub ret_len_param: BTreeSet<(usize, usize)>,
    /// len(result) == len(param i)
    pub ret_len_of: BTreeSet<(usize, usize)>,
}

impl Refinements {
    fn is_empty(&self) -> bool {
        self.param_nonneg.is_empty() && self.ret_nonneg.is_empty() && self.field_nonneg.is_empty() && self.ret_len_param.is_empty() && self.ret_len_of.is_empty()
    }
    fn remove(&mut self, v: &Refinements) {
        self.param_nonneg.retain(|x| !v.param_nonneg.contains(x));
        self.ret_nonneg.retain(|x| !v.ret_nonneg.contains(x));
        self.field_nonneg.retain(|x| !v.field_nonneg.contains(x));
        self.ret_len_param.retain(|x| !v.ret_len_param.contains(x));
        self.ret_len_of.retain(|x| !v.ret_len_of.contains(x));
    }
    fn extend(&mut self, v: Refinements) {
        self.param_nonneg.extend(v.param_nonneg);
        self.ret_nonneg.extend(v.ret_nonneg);
        self.field_nonneg.extend(v.field_nonneg);
        self.ret_len_param.extend(v.ret_len_param);
        self.ret_len_of.extend(v.ret_len_of);
    }
}

#[derive(Clone, Debug, Default)]
pub struct FnReport {
    pub name: String,
    pub sites: usize,
    pub proven: usize,
    /// Int `+`/`-` proven free of overflow (their checks removed)
    pub arith_proven: usize,
    pub micros: u128,
    pub budget_hit: bool,
}

pub struct Report {
    pub refinements: Refinements,
    pub fns: Vec<FnReport>,
    pub iterations: usize,
    pub smt: Vec<String>,
}

struct An<'a> {
    prog: &'a IrProgram,
    refs: &'a Refinements,
    fi: usize,
    next: Sym,
    lens: HashMap<Sym, Sym>,
    global: Vec<F>,
    /// symbol -> indices of global facts mentioning it (for fast relevance filtering)
    gidx: HashMap<Sym, Vec<usize>>,
    violations: Refinements,
    marking: bool,
    dry: usize, // > 0 while inside a Houdini trial run
    /// the states at each `continue` of the loops being run, innermost last: like the end of the
    /// body, each goes back to the loop's head, so a loop invariant must hold there too
    conts: Vec<Vec<State>>,
    verdict: HashMap<usize, bool>, // op address -> proven on every visit
    smt: Option<Vec<String>>,
    params: Vec<Sym>,
    /// list objects created by range(lo, hi): element k is exactly lo + k
    ranges: HashMap<Sym, Lin>,
    /// per-function work budget: past it, nothing more is proven (checks simply stay)
    work: usize,
    pub budget_hit: bool,
}

/// Work budget per function per pass, counted in proof attempts, not milliseconds, so results are
/// deterministic and reproducible on any machine. (The largest golden function uses ~500.)
pub const WORK_BUDGET: usize = 5_000;

impl<'a> An<'a> {
    fn add_fact(&mut self, f: F) {
        if matches!(f, F::True) {
            return;
        }
        let i = self.global.len();
        let mut syms = Vec::new();
        f_syms(&f, &mut syms);
        syms.sort();
        syms.dedup();
        for s in syms {
            self.gidx.entry(s).or_default().push(i);
        }
        self.global.push(f);
    }

    /// Global facts connected to `goal` (via the symbol index) plus connected path facts.
    fn relevant_facts<'s>(&'s self, goal: &Lin, path: &'s [F]) -> Vec<&'s F> {
        let path_syms: Vec<Vec<Sym>> = path
            .iter()
            .map(|f| {
                let mut v = Vec::new();
                f_syms(f, &mut v);
                v
            })
            .collect();
        let mut seen_syms: HashSet<Sym> = HashSet::new();
        let mut queue: Vec<Sym> = goal.terms.keys().copied().collect();
        let mut gpicked: BTreeSet<usize> = BTreeSet::new();
        let mut ppicked = vec![false; path.len()];
        while let Some(sy) = queue.pop() {
            if !seen_syms.insert(sy) {
                continue;
            }
            if let Some(ix) = self.gidx.get(&sy) {
                for &i in ix {
                    if gpicked.insert(i) {
                        let mut v = Vec::new();
                        f_syms(&self.global[i], &mut v);
                        queue.extend(v);
                    }
                }
            }
            for (i, ps) in path_syms.iter().enumerate() {
                if !ppicked[i] && ps.contains(&sy) {
                    ppicked[i] = true;
                    queue.extend(ps.iter().copied());
                }
            }
        }
        let mut out: Vec<&F> = gpicked.into_iter().map(|i| &self.global[i]).collect();
        out.extend(path.iter().zip(ppicked).filter(|(_, p)| *p).map(|(f, _)| f));
        out
    }

    fn global_implies(&self, g: &Lin) -> bool {
        let first = match g.terms.keys().next() {
            Some(s) => *s,
            None => return g.c >= 0,
        };
        self.gidx.get(&first).map_or(false, |ix| ix.iter().any(|&i| matches!(&self.global[i], F::Atom(a) if a.terms == g.terms && a.c <= g.c)))
    }

    fn fresh(&mut self) -> Sym {
        self.next += 1;
        self.next
    }
    fn obj(&mut self, k: Kind) -> SV {
        SV::Obj(self.fresh(), k)
    }
    fn len_of(&mut self, s: Sym) -> Lin {
        if let Some(l) = self.lens.get(&s) {
            return Lin::sym(*l);
        }
        let l = self.fresh();
        self.lens.insert(s, l);
        self.add_fact(ge0(Lin::sym(l)));
        // a list or string can't have more than 2^44 elements (16-byte cells, 48-bit addresses):
        // lets the overflow prover bound `i * k` for indexes
        self.add_fact(ge(&Lin::konst(1 << 44), &Lin::sym(l)));
        Lin::sym(l)
    }

    fn get(&mut self, st: &mut State, slot: Slot) -> SV {
        if let Some(v) = st.env.get(&slot) {
            return v.clone();
        }
        let v = self.obj(Kind::Unknown);
        st.env.insert(slot, v.clone());
        v
    }

    fn kind(v: &SV) -> Kind {
        match v {
            SV::Lin(_) => Kind::Int,
            SV::Obj(_, k) => *k,
            SV::Bool(_) => Kind::Unknown,
        }
    }

    /// The value as a linear Int expression, when the context guarantees it is an Int.
    fn lin(v: &SV) -> Option<Lin> {
        match v {
            SV::Lin(l) => Some(l.clone()),
            SV::Obj(s, Kind::Int) | SV::Obj(s, Kind::Unknown) => Some(Lin::sym(*s)),
            _ => None,
        }
    }

    fn int_operands(&mut self, st: &mut State, a: Slot, b: Slot) -> Option<(Lin, Lin)> {
        let va = self.get(st, a);
        let vb = self.get(st, b);
        let (ka, kb) = (Self::kind(&va), Self::kind(&vb));
        if ka == Kind::Int || kb == Kind::Int {
            // the type checker guarantees both operands have the same type
            Some((Self::lin(&va)?, Self::lin(&vb)?))
        } else {
            None
        }
    }

    fn prove(&mut self, st: &State, goal: &F) -> bool {
        PROFILE.with(|p| p.borrow_mut().0 += 1);
        self.work += 1;
        if self.work > WORK_BUDGET {
            self.budget_hit = true;
            return false; // out of budget: can't prove (always safe)
        }
        match goal {
            F::True => return true,
            F::False => return false,
            F::And(xs) => return xs.iter().all(|x| self.prove(st, x)),
            F::Or(_) => return false, // not needed for bounds goals
            F::Atom(_) => {}
        }
        let g = if let F::Atom(e) = goal { e.clone() } else { unreachable!() };
        let neg = g.scale(-1).add(&Lin::konst(-1));
        // Syntactic fast path: some plain fact `g + d >= 0` with d <= 0 already implies `g >= 0`.
        let implied = |f: &F| matches!(f, F::Atom(a) if a.terms == g.terms && a.c <= g.c);
        if self.smt.is_none() && (st.facts.iter().any(implied) || self.global_implies(&g)) {
            return true;
        }
        let t0 = Instant::now();
        let facts = self.relevant_facts(&neg, &st.facts);
        // Fast path: plain (non-disjunctive) facts alone often suffice; disjunctions only add facts.
        let plain: Vec<Lin> = {
            let mut v = Vec::new();
            for f in &facts {
                match f {
                    F::Atom(e) => v.push(e.clone()),
                    F::And(xs) => xs.iter().for_each(|x| if let F::Atom(e) = x { v.push(e.clone()) }),
                    _ => {}
                }
            }
            v
        };
        let mut fast = cone(&neg, plain);
        fast.push(neg.clone());
        if self.smt.is_none() && infeasible(fast) {
            return true;
        }
        let cases = dnf(&facts);
        PROFILE.with(|p| {
            let mut p = p.borrow_mut();
            p.1 += t0.elapsed().as_micros();
            p.2 += cases.len() as u128;
            p.3 = p.3.max(facts.len() as u128);
        });
        let mut queries = Vec::new();
        for case in cases {
            let mut atoms = cone(&neg, case);
            atoms.push(neg.clone());
            if self.smt.is_some() {
                queries.push(atoms.clone());
            }
            if !infeasible(atoms) {
                return false;
            }
        }
        if self.marking && self.dry == 0 {
            if let Some(out) = self.smt.as_mut() {
                for atoms in queries {
                    let mut syms = BTreeSet::new();
                    for a in &atoms {
                        syms.extend(a.terms.keys().copied());
                    }
                    let mut q = String::from("(set-logic QF_LIA)\n");
                    for s in syms {
                        q.push_str(&format!("(declare-const s{} Int)\n", s));
                    }
                    for a in &atoms {
                        q.push_str(&format!("(assert (>= {} 0))\n", smt_lin(a)));
                    }
                    q.push_str("(check-sat)\n");
                    out.push(q);
                }
            }
        }
        true
    }

    fn nonneg(&mut self, st: &mut State, slot: Slot) -> bool {
        let v = self.get(st, slot);
        match Self::lin(&v) {
            Some(l) => self.prove(st, &ge0(l)),
            None => false,
        }
    }

    fn record(&mut self, op: &Op, ok: bool) {
        if self.marking && self.dry == 0 {
            let key = op as *const Op as usize;
            let e = self.verdict.entry(key).or_insert(true);
            *e = *e && ok;
        }
    }

    /// Can `x + y` (or `x - y`) overflow? Every Int is in [MIN, MAX], so sign facts suffice for
    /// one side each: x + y >= MIN when either operand is >= 0, x + y <= MAX when either is
    /// <= 0, or when the sum is at most some length (lengths are far below MAX). Facts stay
    /// exact because every arithmetic step either traps on overflow or was proven not to.
    fn arith_ok(&mut self, st: &State, add: bool, x: &Lin, y: &Lin) -> bool {
        if !(self.marking && self.dry == 0) {
            return false; // only the final marking pass records verdicts
        }
        let (y, r) = if add { (y.clone(), x.add(y)) } else { (y.scale(-1), x.sub(y)) };
        if let Some(c) = r.as_const() {
            return c >= i64::MIN as i128 && c <= i64::MAX as i128;
        }
        if r.too_big() || y.too_big() || x.too_big() {
            return false;
        }
        let zero = Lin::konst(0);
        // the sum is x + y' with y' = y (add) or -y (sub); -y can't overflow the bounds below
        // because |y'| <= MAX + 1 and the cases only use y's sign
        let lower = self.prove(st, &ge0(x.clone())) || self.prove(st, &ge0(y.clone())) || self.prove(st, &ge(&r, &Lin::konst(-(1 << 62))));
        if !lower {
            return false;
        }
        // for subtraction, `x - y <= MAX` needs y >= 0 (y' <= 0) or x <= -1: x = 0, y = MIN overflows
        let x_upper = if add { self.prove(st, &ge(&zero, x)) } else { self.prove(st, &ge(&Lin::konst(-1), x)) };
        if x_upper || self.prove(st, &ge(&zero, &y)) || self.prove(st, &ge(&Lin::konst(1 << 62), &r)) {
            return true;
        }
        // bounded by another Int (or a length): `i + 1` where `i < n` is at most n <= MAX
        let mut syms: Vec<Sym> = Vec::new();
        fn collect(f: &F, out: &mut Vec<Sym>) {
            match f {
                F::Atom(l) => out.extend(l.terms.keys().copied()),
                F::And(xs) | F::Or(xs) => xs.iter().for_each(|x| collect(x, out)),
                _ => {}
            }
        }
        // only facts connected to the result's symbols can bound it (two hops)
        let facts: Vec<Vec<Sym>> = st.facts.iter().chain(self.global.iter()).map(|f| {
            let mut fs = Vec::new();
            collect(f, &mut fs);
            fs
        }).collect();
        let mut reach: Vec<Sym> = r.terms.keys().copied().collect();
        for _ in 0..2 {
            for fs in &facts {
                if fs.iter().any(|z| reach.contains(z)) {
                    syms.extend(fs.iter().copied());
                }
            }
            reach.extend(syms.iter().copied());
            reach.sort_unstable();
            reach.dedup();
        }
        syms.sort_unstable();
        syms.dedup();
        syms.retain(|z| r.terms.get(z).is_none());
        syms.truncate(8);
        syms.into_iter().any(|z| self.prove(st, &ge(&Lin::sym(z), &r)))
    }

    fn mul_record(&mut self, st: &State, op: &Op, x: &Lin, y: &Lin) -> (Option<i128>, Option<i128>) {
        // every length is at most 2^44 (see len_of); restated here because a fact recorded
        // while an earlier pass created the length may not be among this pass's facts
        let mut st2 = st.clone();
        for l in self.lens.values() {
            st2.facts.push(ge(&Lin::konst(1 << 44), &Lin::sym(*l)));
        }
        let ok = self.mul_ok(&st2, x, y);
        self.record(op, ok);
        (x.as_const(), y.as_const())
    }

    /// Can `x * y` overflow? (27a) With a constant factor k: no, if |x| <= 2^60 / |k| is
    /// provable. Otherwise: no, if both factors are provably within ±2^31 (so |x*y| <= 2^62).
    fn mul_ok(&mut self, st: &State, x: &Lin, y: &Lin) -> bool {
        if !(self.marking && self.dry == 0) {
            return false;
        }
        let max = i64::MAX as i128;
        match (x.as_const(), y.as_const()) {
            (Some(a), Some(b)) => (a * b) >= i64::MIN as i128 && (a * b) <= max,
            (Some(k), None) | (None, Some(k)) => {
                let v = if x.as_const().is_some() { y } else { x };
                if k == 0 {
                    return true;
                }
                if v.too_big() {
                    return false;
                }
                // 2^60 rather than MAX: the prover keeps its constants below 2^60
                let lim = (1i128 << 60) / k.abs();
                self.prove(st, &ge(&Lin::konst(lim), v)) && self.prove(st, &ge(v, &Lin::konst(-lim)))
            }
            (None, None) => {
                if x.too_big() || y.too_big() {
                    return false;
                }
                let b = Lin::konst(1 << 31);
                let nb = Lin::konst(-(1 << 31));
                self.prove(st, &ge(&b, x)) && self.prove(st, &ge(x, &nb)) && self.prove(st, &ge(&b, y)) && self.prove(st, &ge(y, &nb))
            }
        }
    }

    fn check_index(&mut self, st: &mut State, base: Slot, idx: Slot) -> bool {
        let b = self.get(st, base);
        let i = self.get(st, idx);
        let (bs, il) = match (&b, Self::lin(&i)) {
            (SV::Obj(s, _), Some(il)) => (*s, il),
            _ => return false,
        };
        let len = self.len_of(bs);
        let lo = ge0(il.clone());
        let hi = lt(&il, &len);
        self.prove(st, &lo) && self.prove(st, &hi)
    }

    // ---------- joins ----------

    fn join(&mut self, a: Option<State>, b: Option<State>, cond: Option<&F>) -> Option<State> {
        match (a, b) {
            (None, x) | (x, None) => x,
            (Some(a), Some(b)) => Some(self.join2(a, b, cond)),
        }
    }

    fn join_all(&mut self, states: Vec<State>) -> Option<State> {
        let mut acc: Option<State> = None;
        for s in states {
            acc = self.join(acc, Some(s), None);
        }
        acc
    }

    fn join2(&mut self, a: State, b: State, cond: Option<&F>) -> State {
        let facts: Vec<F> = a.facts.iter().filter(|f| b.facts.contains(f)).cloned().collect();
        let mut keys: BTreeSet<Slot> = a.env.keys().copied().collect();
        keys.extend(b.env.keys().copied());
        let mut env = HashMap::new();
        for k in keys {
            let (va, vb) = match (a.env.get(&k), b.env.get(&k)) {
                (Some(x), Some(y)) => (x.clone(), y.clone()),
                _ => continue, // defined on one side only: not usable after the join
            };
            if va == vb {
                env.insert(k, va);
                continue;
            }
            let joined = match (&va, &vb) {
                (SV::Bool(fa), SV::Bool(fb)) => match cond {
                    Some(c) => SV::Bool(or(vec![and(vec![c.clone(), fa.clone()]), and(vec![not(c), fb.clone()])])),
                    None => self.obj(Kind::Unknown),
                },
                _ if Self::kind(&va) == Kind::Int || Self::kind(&vb) == Kind::Int => {
                    let x = self.fresh();
                    match (Self::lin(&va), Self::lin(&vb)) {
                        (Some(la), Some(lb)) => {
                            // x is one of the two branch values (keeps relations like best_i < i)
                            let xl = Lin::sym(x);
                            let eq = |v: &Lin| and(vec![ge(&xl, v), ge(v, &xl)]);
                            self.add_fact(or(vec![eq(&la), eq(&lb)]));
                            if let (Some(ca), Some(cb)) = (la.as_const(), lb.as_const()) {
                                self.add_fact(ge0(Lin::sym(x).sub(&Lin::konst(ca.min(cb)))));
                                self.add_fact(ge0(Lin::konst(ca.max(cb)).sub(&Lin::sym(x))));
                            } else if self.prove(&a, &ge0(la.clone())) && self.prove(&b, &ge0(lb.clone())) {
                                self.add_fact(ge0(Lin::sym(x)));
                            }
                        }
                        _ => {}
                    }
                    SV::Obj(x, Kind::Int)
                }
                _ => {
                    let k = if Self::kind(&va) == Self::kind(&vb) { Self::kind(&va) } else { Kind::Unknown };
                    self.obj(k)
                }
            };
            env.insert(k, joined);
        }
        State { env, facts }
    }

    // ---------- execution ----------

    fn exec(&mut self, ops: &[Op], mut st: State, breaks: &mut Vec<State>) -> Option<State> {
        for op in ops {
            match op {
                Op::Lit { dst, lit } => {
                    let v = match lit {
                        Lit::Int(i) => SV::Lin(Lin::konst(*i as i128)),
                        Lit::Bool(b) => SV::Bool(if *b { F::True } else { F::False }),
                        Lit::Str(s) => {
                            let o = self.fresh();
                            let l = self.len_of(o);
                            let n = s.chars().count() as i128;
                            self.add_fact(ge0(l.sub(&Lin::konst(n))));
                            self.add_fact(ge0(Lin::konst(n).sub(&l)));
                            SV::Obj(o, Kind::Str)
                        }
                        Lit::Float(_) => self.obj(Kind::Float),
                        _ => self.obj(Kind::Unknown),
                    };
                    st.env.insert(*dst, v);
                }
                Op::Mov { dst, src } => {
                    let v = self.get(&mut st, src.slot);
                    st.env.insert(*dst, v);
                }
                Op::Bin { dst, op: bop, a, b, .. } => {
                    use crate::ast::BinOp::*;
                    let op_ref = op;
                    let op = bop;
                    let v = match op {
                        Add | Sub | Mul | Mod | Div => match self.int_operands(&mut st, a.slot, b.slot) {
                            Some((x, y)) => match op {
                                Add | Sub => {
                                    let ok = self.arith_ok(&st, *op == Add, &x, &y);
                                    self.record(op_ref, ok);
                                    SV::Lin(if *op == Add { x.add(&y) } else { x.sub(&y) })
                                }
                                Mul => match self.mul_record(&st, op_ref, &x, &y) {
                                    (Some(k), _) => SV::Lin(y.scale(k)),
                                    (_, Some(k)) => SV::Lin(x.scale(k)),
                                    _ => {
                                        // nonlinear: keep the sign facts that matter for bounds
                                        let r = self.fresh();
                                        let rl = Lin::sym(r);
                                        let one = Lin::konst(1);
                                        let (xp, yp) = (self.prove(&st, &ge(&x, &one)), self.prove(&st, &ge(&y, &one)));
                                        let (xn, yn) = (self.prove(&st, &ge0(x.clone())), self.prove(&st, &ge0(y.clone())));
                                        if xp && yn {
                                            self.add_fact(ge(&rl, &y)); // x >= 1, y >= 0  =>  x*y >= y
                                        }
                                        if yp && xn {
                                            self.add_fact(ge(&rl, &x));
                                        }
                                        if xn && yn {
                                            self.add_fact(ge0(rl.clone()));
                                        }
                                        SV::Obj(r, Kind::Int)
                                    }
                                },
                                Mod => {
                                    // floor remainder, the sign of the divisor: 0 <= r < k for k > 0,
                                    // k < r <= 0 for k < 0
                                    let r = self.fresh();
                                    if let Some(k) = y.as_const().filter(|k| *k != 0) {
                                        if k > 0 {
                                            self.add_fact(ge0(Lin::sym(r)));
                                            self.add_fact(lt(&Lin::sym(r), &Lin::konst(k)));
                                        } else {
                                            self.add_fact(ge0(Lin::sym(r).scale(-1)));
                                            self.add_fact(lt(&Lin::konst(k), &Lin::sym(r)));
                                        }
                                    }
                                    SV::Obj(r, Kind::Int)
                                }
                                _ => self.obj(Kind::Int),
                            },
                            None => {
                                let va = self.get(&mut st, a.slot);
                                let vb = self.get(&mut st, b.slot);
                                let (ka, kb) = (Self::kind(&va), Self::kind(&vb));
                                if ka == Kind::Str || kb == Kind::Str {
                                    self.obj(Kind::Str)
                                } else if ka == Kind::Float || kb == Kind::Float {
                                    self.obj(Kind::Float)
                                } else {
                                    self.obj(Kind::Unknown)
                                }
                            }
                        },
                        Lt | Le | Gt | Ge | Eq | Ne => match self.int_operands(&mut st, a.slot, b.slot) {
                            Some((x, y)) => SV::Bool(match op {
                                Lt => lt(&x, &y),
                                Le => ge(&y, &x),
                                Gt => lt(&y, &x),
                                Ge => ge(&x, &y),
                                Eq => and(vec![ge(&x, &y), ge(&y, &x)]),
                                _ => or(vec![lt(&x, &y), lt(&y, &x)]),
                            }),
                            None => {
                                // an opaque boolean b, encoded as the atom `s >= 0` over a fresh symbol
                                // (so `not b` is `s < 0`): branches on it keep their other facts
                                let b = self.fresh();
                                let a = F::Atom(Lin::sym(b));
                                SV::Bool(if matches!(op, Ne) { not(&a) } else { a })
                            }
                        },
                        And | Or | In | FloorDiv => self.obj(Kind::Unknown), // lowered to branches / a builtin; not produced
                    };
                    st.env.insert(*dst, v);
                }
                Op::Un { dst, op, a, .. } => {
                    let va = self.get(&mut st, a.slot);
                    let v = match (op, &va) {
                        (crate::ast::UnOp::Not, SV::Bool(f)) => SV::Bool(not(f)),
                        (crate::ast::UnOp::Neg, SV::Lin(l)) => SV::Lin(l.scale(-1)),
                        (crate::ast::UnOp::Neg, SV::Obj(_, Kind::Float)) => self.obj(Kind::Float),
                        _ => self.obj(Kind::Unknown),
                    };
                    st.env.insert(*dst, v);
                }
                Op::List { dst, items } => {
                    let o = self.fresh();
                    let l = self.len_of(o);
                    let n = items.len() as i128;
                    self.add_fact(ge0(l.sub(&Lin::konst(n))));
                    self.add_fact(ge0(Lin::konst(n).sub(&l)));
                    st.env.insert(*dst, SV::Obj(o, Kind::List));
                }
                Op::Push { dst, list, .. } => {
                    let old = self.get(&mut st, list.slot);
                    let o = self.fresh();
                    if let SV::Obj(os, _) = old {
                        let lo = self.len_of(os);
                        let ln = self.len_of(o);
                        let want = lo.add(&Lin::konst(1));
                        self.add_fact(ge(&ln, &want));
                        self.add_fact(ge(&want, &ln));
                    }
                    st.env.insert(*dst, SV::Obj(o, Kind::List));
                }
                Op::Builtin { dst, name, args, .. } => {
                    let v = match (*name, args.as_slice()) {
                        ("len", [x]) => match self.get(&mut st, x.slot) {
                            SV::Obj(s, _) => SV::Lin(self.len_of(s)),
                            _ => self.obj(Kind::Int),
                        },
                        ("range", [n]) => {
                            let o = self.fresh();
                            let l = self.len_of(o);
                            let nv = self.get(&mut st, n.slot);
                            if let Some(nl) = Self::lin(&nv) {
                                // len(range(n)) = max(n, 0); when n >= 0 is known, simply n (no case split)
                                let zero = Lin::konst(0);
                                if self.prove(&st, &ge0(nl.clone())) {
                                    self.add_fact(ge(&l, &nl));
                                    self.add_fact(ge(&nl, &l));
                                } else {
                                    self.add_fact(or(vec![
                                        and(vec![lt(&nl, &zero), ge(&l, &zero), ge(&zero, &l)]),
                                        and(vec![ge0(nl.clone()), ge(&l, &nl), ge(&nl, &l)]),
                                    ]));
                                }
                            }
                            self.ranges.insert(o, Lin::konst(0));
                            SV::Obj(o, Kind::List)
                        }
                        ("chars", [x]) => {
                            let o = self.fresh();
                            if let SV::Obj(s, _) = self.get(&mut st, x.slot) {
                                let ls = self.len_of(s);
                                let lo = self.len_of(o);
                                self.add_fact(ge(&lo, &ls));
                                self.add_fact(ge(&ls, &lo));
                            }
                            SV::Obj(o, Kind::List)
                        }
                        ("split", _) => {
                            let o = self.fresh();
                            let l = self.len_of(o);
                            self.add_fact(ge0(l.sub(&Lin::konst(1)))); // split never returns []
                            SV::Obj(o, Kind::List)
                        }
                        ("abs", [x]) => {
                            let xv = self.get(&mut st, x.slot);
                            if Self::kind(&xv) == Kind::Int {
                                let r = self.fresh();
                                self.add_fact(ge0(Lin::sym(r)));
                                SV::Obj(r, Kind::Int)
                            } else {
                                self.obj(Kind::Unknown)
                            }
                        }
                        ("min", [x, y]) | ("max", [x, y]) => match self.int_operands(&mut st, x.slot, y.slot) {
                            Some((a, b)) => {
                                let r = self.fresh();
                                let rl = Lin::sym(r);
                                let eq = |p: &Lin| and(vec![ge(&rl, p), ge(p, &rl)]);
                                self.add_fact(or(vec![eq(&a), eq(&b)]));
                                if *name == "min" {
                                    self.add_fact(ge(&a, &rl));
                                    self.add_fact(ge(&b, &rl));
                                } else {
                                    self.add_fact(ge(&rl, &a));
                                    self.add_fact(ge(&rl, &b));
                                }
                                SV::Obj(r, Kind::Int)
                            }
                            None => self.obj(Kind::Unknown),
                        },
                        ("str", _) | ("join", _) => self.obj(Kind::Str),
                        ("int", _) => self.obj(Kind::Int),
                        ("sqrt", _) | ("float", _) => self.obj(Kind::Float),
                        ("range", [a, b]) => {
                            // range(a, b): length max(b - a, 0), element k = a + k
                            let o = self.fresh();
                            let l = self.len_of(o);
                            let (va, vb) = (self.get(&mut st, a.slot), self.get(&mut st, b.slot));
                            if let (Some(al), Some(bl)) = (Self::lin(&va), Self::lin(&vb)) {
                                let d = bl.sub(&al);
                                let zero = Lin::konst(0);
                                if self.prove(&st, &ge0(d.clone())) {
                                    self.add_fact(ge(&l, &d));
                                    self.add_fact(ge(&d, &l));
                                } else {
                                    self.add_fact(or(vec![
                                        and(vec![lt(&d, &zero), ge(&l, &zero), ge(&zero, &l)]),
                                        and(vec![ge0(d.clone()), ge(&l, &d), ge(&d, &l)]),
                                    ]));
                                }
                                self.ranges.insert(o, al);
                            }
                            SV::Obj(o, Kind::List)
                        }
                        ("range", _) => self.obj(Kind::List),
                        _ => self.obj(Kind::Unknown),
                    };
                    st.env.insert(*dst, v);
                }
                Op::Index { dst, base, idx, .. } => {
                    let ok = self.check_index(&mut st, base.slot, idx.slot);
                    self.record(op, ok);
                    let b = self.get(&mut st, base.slot);
                    let i = self.get(&mut st, idx.slot);
                    let v = match (&b, Self::lin(&i)) {
                        // an element of range(lo, ..) at index k is lo + k
                        (SV::Obj(bs, _), Some(il)) if self.ranges.contains_key(bs) => SV::Lin(self.ranges[bs].add(&il)),
                        _ => self.obj(Kind::Unknown),
                    };
                    st.env.insert(*dst, v);
                }
                Op::SetIndex { list, idx, .. } => {
                    let ok = self.check_index(&mut st, *list, idx.slot);
                    self.record(op, ok);
                    // length (and identity, for length purposes) unchanged
                }
                Op::Ctor { dst, name, fields, .. } => {
                    for (i, f) in fields.iter().enumerate() {
                        let key = (name.clone(), i);
                        if self.refs.field_nonneg.contains(&key) && !self.nonneg(&mut st, f.slot) {
                            if self.dry == 0 { self.violations.field_nonneg.insert(key); }
                        }
                    }
                    let v = self.obj(Kind::Unknown);
                    st.env.insert(*dst, v);
                }
                Op::Call { dst, func, args, .. } => {
                    for (i, a) in args.iter().enumerate() {
                        let key = (*func, i);
                        if self.refs.param_nonneg.contains(&key) && !self.nonneg(&mut st, a.slot) {
                            if self.dry == 0 { self.violations.param_nonneg.insert(key); }
                        }
                    }
                    let r = self.fresh();
                    if self.refs.ret_nonneg.contains(func) {
                        self.add_fact(ge0(Lin::sym(r)));
                    }
                    for (i, a) in args.iter().enumerate() {
                        if self.refs.ret_len_param.contains(&(*func, i)) {
                            let av = self.get(&mut st, a.slot);
                            if let Some(al) = Self::lin(&av) {
                                let lr = self.len_of(r);
                                self.add_fact(ge(&lr, &al));
                                self.add_fact(ge(&al, &lr));
                            }
                        }
                        if self.refs.ret_len_of.contains(&(*func, i)) {
                            if let SV::Obj(asym, _) = self.get(&mut st, a.slot) {
                                let lr = self.len_of(r);
                                let la = self.len_of(asym);
                                self.add_fact(ge(&lr, &la));
                                self.add_fact(ge(&la, &lr));
                            }
                        }
                    }
                    st.env.insert(*dst, SV::Obj(r, Kind::Unknown));
                }
                Op::CallVal { dst, .. } | Op::Closure { dst, .. } | Op::FnVal { dst, .. } | Op::CtorFn { dst, .. } | Op::BuiltinVal { dst, .. } => {
                    let v = self.obj(Kind::Unknown);
                    st.env.insert(*dst, v);
                }
                Op::Drop { .. } | Op::DropReuse { .. } => {}
                Op::Ret { val } => {
                    if self.refs.ret_nonneg.contains(&self.fi) && !self.nonneg(&mut st, val.slot) {
                        if self.dry == 0 { self.violations.ret_nonneg.insert(self.fi); }
                    }
                    let rv = self.get(&mut st, val.slot);
                    let fi = self.fi;
                    for i in 0..self.params.len() {
                        let p = self.params[i];
                        for (set, of_len) in [(true, false), (false, true)] {
                            let key = (fi, i);
                            let wanted = if set { self.refs.ret_len_param.contains(&key) } else { self.refs.ret_len_of.contains(&key) };
                            if !wanted {
                                continue;
                            }
                            let ok = match &rv {
                                SV::Obj(r, _) => {
                                    let lr = self.len_of(*r);
                                    let target = if of_len { self.len_of(p) } else { Lin::sym(p) };
                                    self.prove(&st, &and(vec![ge(&lr, &target), ge(&target, &lr)]))
                                }
                                _ => false,
                            };
                            if !ok {
                                if self.dry == 0 {
                                    if set {
                                        self.violations.ret_len_param.insert(key);
                                    } else {
                                        self.violations.ret_len_of.insert(key);
                                    }
                                }
                            }
                        }
                    }
                    return None;
                }
                Op::Break => {
                    breaks.push(st);
                    return None;
                }
                Op::Continue => {
                    if let Some(c) = self.conts.last_mut() {
                        c.push(st);
                    }
                    return None;
                }
                Op::If { cond, then, els } => {
                    let c = match self.get(&mut st, cond.slot) {
                        SV::Bool(f) => f,
                        _ => F::True, // unknown condition: no information
                    };
                    let mut ts = st.clone();
                    ts.facts.push(c.clone());
                    let mut es = st.clone();
                    es.facts.push(not(&c));
                    let t = self.exec(then, ts, breaks);
                    let e = self.exec(els, es, breaks);
                    st = self.join(t, e, Some(&c))?;
                }
                Op::Match { scrut: _, arms, .. } => {
                    let mut outs = Vec::new();
                    for (p, body) in arms {
                        let mut s = st.clone();
                        self.bind_pat(p, &mut s);
                        if let Some(o) = self.exec(body, s, breaks) {
                            outs.push(o);
                        }
                    }
                    st = self.join_all(outs)?;
                }
                Op::Loop { body } => {
                    st = self.exec_loop(body, st)?;
                }
            }
        }
        Some(st)
    }

    fn bind_pat(&mut self, p: &Pat, st: &mut State) {
        match p {
            Pat::Bind(s) | Pat::BindBor(s) => {
                let v = self.obj(Kind::Unknown);
                st.env.insert(*s, v);
            }
            Pat::Ctor(name, subs) => {
                for (i, sp) in subs.iter().enumerate() {
                    self.bind_pat(sp, st);
                    if let Pat::Bind(s) | Pat::BindBor(s) = sp {
                        if self.refs.field_nonneg.contains(&(name.clone(), i)) {
                            if let Some(SV::Obj(sym, _)) = st.env.get(s) {
                                self.add_fact(ge0(Lin::sym(*sym)));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn exec_loop(&mut self, body: &[Op], st: State) -> Option<State> {
        // slots whose value changes in the loop (SetIndex keeps a list's length, so it doesn't count)
        let mut changed = BTreeSet::new();
        collect_changed(body, &mut changed);
        let mut head = st.clone();
        let mut cands: Vec<F> = Vec::new();
        let mut havoc: Vec<(Slot, Sym)> = Vec::new();
        // quantities that change in the loop: (value at the loop head, value on entry)
        let mut qs: Vec<(Lin, Lin)> = Vec::new();
        for &x in &changed {
            let entry = match st.env.get(&x) {
                Some(v) => v.clone(),
                None => continue,
            };
            let k = Self::kind(&entry);
            let s = self.fresh();
            head.env.insert(x, SV::Obj(s, k));
            havoc.push((x, s));
            // only named variables carry values between iterations (temporaries are redefined first)
            if !self.prog.fns[self.fi].is_var.get(x as usize).copied().unwrap_or(false) {
                continue;
            }
            match (&entry, Self::lin(&entry)) {
                (SV::Obj(old, Kind::List | Kind::Str), _) => {
                    let lo = self.len_of(*old);
                    let ln = self.len_of(s);
                    qs.push((ln, lo));
                }
                (_, Some(e)) if k == Kind::Int || k == Kind::Unknown => {
                    if self.prove(&st, &ge0(e.clone())) {
                        cands.push(ge0(Lin::sym(s)));
                    }
                    qs.push((Lin::sym(s), e));
                }
                _ => {}
            }
        }
        for (c, e) in &qs {
            cands.push(ge(c, e)); // never decreases
            cands.push(ge(e, c)); // never increases
        }
        // Inside an enclosing loop's trial run, keep inner loops cheap: per-variable invariants only.
        let cheap = self.dry > 0;
        if cheap {
            cands.retain(|c| !matches!(c, F::True));
            return self.houdini(body, head, havoc, cands);
        }
        // relational: two quantities move together (or one stays ahead)
        for a in 0..qs.len() {
            for b in (a + 1)..qs.len() {
                let dc = qs[a].0.sub(&qs[b].0);
                let de = qs[a].1.sub(&qs[b].1);
                cands.push(ge(&dc, &de));
                cands.push(ge(&de, &dc));
            }
        }
        // bounded by something the loop doesn't change (e.g. i <= len(list))
        let mut ys: Vec<Lin> = Vec::new();
        // only quantities that matter for bounds: lengths of indexed lists, operands of comparisons
        let mut used = BTreeSet::new();
        collect_bound_relevant(body, &mut used);
        for slot in used {
            if changed.contains(&slot) || ys.len() >= 12 {
                continue;
            }
            match st.env.get(&slot).cloned() {
                Some(SV::Obj(o, Kind::List | Kind::Str)) => ys.push(self.len_of(o)),
                Some(v) if matches!(Self::kind(&v), Kind::Int) && matches!(v, SV::Lin(_) | SV::Obj(..)) => ys.push(Self::lin(&v).unwrap()),
                Some(SV::Obj(o, Kind::Unknown)) => {
                    if let Some(l) = self.lens.get(&o).copied() {
                        ys.push(Lin::sym(l));
                    }
                    ys.push(Lin::sym(o));
                }
                _ => {}
            }
        }
        for (c, e) in &qs {
            for y in &ys {
                if self.prove(&st, &ge(y, e)) {
                    cands.push(ge(y, c));
                }
            }
        }
        cands.retain(|c| !matches!(c, F::True));
        self.houdini(body, head, havoc, cands)
    }

    fn houdini(&mut self, body: &[Op], head: State, havoc: Vec<(Slot, Sym)>, mut cands: Vec<F>) -> Option<State> {
        // Houdini: drop candidates the body does not preserve
        self.dry += 1;
        loop {
            let mut s0 = head.clone();
            s0.facts.extend(cands.iter().cloned());
            let mut brk = Vec::new();
            self.conts.push(Vec::new());
            let end = self.exec(body, s0, &mut brk);
            // the back edges: the end of the body and every `continue`
            let mut backs: Vec<State> = self.conts.pop().unwrap_or_default();
            backs.extend(end);
            let end = self.join_all(backs);
            let before = cands.len();
            if let Some(mut end) = end {
                let mut m = HashMap::new();
                for (x, s) in &havoc {
                    let v = self.get(&mut end, *x);
                    match v {
                        SV::Obj(t, Kind::List) => {
                            let lt_ = self.len_of(t);
                            let ls = self.len_of(*s);
                            if let Some(&lsym) = ls.terms.keys().next() {
                                m.insert(lsym, lt_);
                            }
                            m.insert(*s, Lin::sym(t));
                        }
                        other => {
                            if let Some(l) = Self::lin(&other) {
                                m.insert(*s, l);
                            }
                        }
                    }
                }
                let keep: Vec<F> = cands
                    .iter()
                    .filter(|c| {
                        let ok = all_syms_mapped(c, &havoc, &m, &self.lens);
                        ok && {
                            let g = subst_f(c, &m);
                            self.prove(&end, &g)
                        }
                    })
                    .cloned()
                    .collect();
                cands = keep;
            }
            if cands.len() == before {
                break;
            }
        }
        self.dry -= 1;
        // final pass with the invariants assumed
        let mut s0 = head;
        s0.facts.extend(cands);
        let mut brk = Vec::new();
        self.conts.push(Vec::new());
        let _ = self.exec(body, s0, &mut brk);
        self.conts.pop();
        self.join_all(brk)
    }
}

/// A candidate can only be checked if every loop-changed symbol in it has a mapped end value.
fn all_syms_mapped(c: &F, havoc: &[(Slot, Sym)], m: &HashMap<Sym, Lin>, lens: &HashMap<Sym, Sym>) -> bool {
    let mut syms = Vec::new();
    fn walk(f: &F, out: &mut Vec<Sym>) {
        match f {
            F::Atom(e) => out.extend(e.terms.keys().copied()),
            F::And(xs) | F::Or(xs) => xs.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    walk(c, &mut syms);
    let changed: HashSet<Sym> = havoc.iter().flat_map(|(_, s)| [Some(*s), lens.get(s).copied()]).flatten().collect();
    syms.iter().all(|s| !changed.contains(s) || m.contains_key(s))
}

fn collect_bound_relevant(ops: &[Op], out: &mut BTreeSet<Slot>) {
    use crate::ast::BinOp::*;
    for op in ops {
        match op {
            Op::Index { base, idx, .. } => {
                out.insert(base.slot);
                out.insert(idx.slot);
            }
            Op::SetIndex { list, idx, .. } => {
                out.insert(*list);
                out.insert(idx.slot);
            }
            Op::Bin { op: Lt | Le | Gt | Ge, a, b, .. } => {
                out.insert(a.slot);
                out.insert(b.slot);
            }
            Op::Builtin { name: "len", args, .. } => args.iter().for_each(|a| {
                out.insert(a.slot);
            }),
            Op::If { then, els, .. } => {
                collect_bound_relevant(then, out);
                collect_bound_relevant(els, out);
            }
            Op::Loop { body } => collect_bound_relevant(body, out),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| collect_bound_relevant(b, out)),
            _ => {}
        }
    }
}

#[allow(dead_code)]
fn collect_uses(ops: &[Op], out: &mut BTreeSet<Slot>) {
    for op in ops {
        let mut o = op.clone();
        for a in crate::perceus::args_mut(&mut o) {
            out.insert(a.slot);
        }
        match op {
            Op::SetIndex { list, .. } => {
                out.insert(*list);
            }
            Op::If { then, els, .. } => {
                collect_uses(then, out);
                collect_uses(els, out);
            }
            Op::Loop { body } => collect_uses(body, out),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| collect_uses(b, out)),
            _ => {}
        }
    }
}

fn collect_changed(ops: &[Op], out: &mut BTreeSet<Slot>) {
    for op in ops {
        match op {
            Op::If { then, els, .. } => {
                collect_changed(then, out);
                collect_changed(els, out);
            }
            Op::Loop { body } => collect_changed(body, out),
            Op::Match { arms, .. } => {
                for (p, b) in arms {
                    pat_slots(p, out);
                    collect_changed(b, out);
                }
            }
            Op::SetIndex { .. } | Op::Drop { .. } | Op::DropReuse { .. } => {}
            Op::Lit { dst, .. }
            | Op::Mov { dst, .. }
            | Op::Bin { dst, .. }
            | Op::Un { dst, .. }
            | Op::List { dst, .. }
            | Op::Ctor { dst, .. }
            | Op::Call { dst, .. }
            | Op::CallVal { dst, .. }
            | Op::Builtin { dst, .. }
            | Op::Push { dst, .. }
            | Op::Index { dst, .. }
            | Op::Closure { dst, .. }
            | Op::FnVal { dst, .. }
            | Op::CtorFn { dst, .. }
            | Op::BuiltinVal { dst, .. } => {
                out.insert(*dst);
            }
            _ => {}
        }
    }
}

fn pat_slots(p: &Pat, out: &mut BTreeSet<Slot>) {
    match p {
        Pat::Bind(s) | Pat::BindBor(s) => {
            out.insert(*s);
        }
        Pat::Ctor(_, subs) => subs.iter().for_each(|q| pat_slots(q, out)),
        _ => {}
    }
}

/// Parameters used as lists, strings, data or functions: `>= 0` facts about them are vacuous.
pub fn non_int_params(prog: &IrProgram) -> HashSet<(usize, usize)> {
    fn walk(ops: &[Op], n: usize, fi: usize, out: &mut HashSet<(usize, usize)>) {
        for op in ops {
            let mut mark = |s: Slot| {
                if (s as usize) < n {
                    out.insert((fi, s as usize));
                }
            };
            match op {
                Op::Index { base, .. } => mark(base.slot),
                Op::Builtin { name: "len" | "chars" | "split" | "join", args, .. } => args.iter().for_each(|a| mark(a.slot)),
                Op::Push { list, .. } => mark(list.slot),
                Op::CallVal { f, .. } => mark(f.slot),
                Op::Match { scrut, arms, .. } => {
                    mark(scrut.slot);
                    arms.iter().for_each(|(_, b)| walk(b, n, fi, out));
                }
                Op::If { then, els, .. } => {
                    walk(then, n, fi, out);
                    walk(els, n, fi, out);
                }
                Op::Loop { body } => walk(body, n, fi, out),
                _ => {}
            }
        }
    }
    let mut out = HashSet::new();
    for (fi, f) in prog.fns.iter().enumerate() {
        walk(&f.body, f.n_params, fi, &mut out);
    }
    out
}

fn escaping(ops: &[Op], fns: &mut HashSet<usize>, ctors: &mut HashSet<Rc<str>>) {
    for op in ops {
        match op {
            Op::FnVal { func, .. } => {
                fns.insert(*func);
            }
            Op::CtorFn { name, .. } => {
                ctors.insert(name.clone());
            }
            Op::If { then, els, .. } => {
                escaping(then, fns, ctors);
                escaping(els, fns, ctors);
            }
            Op::Loop { body } => escaping(body, fns, ctors),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| escaping(b, fns, ctors)),
            _ => {}
        }
    }
}

fn all_ctors(ops: &[Op], out: &mut BTreeSet<(Rc<str>, usize)>) {
    for op in ops {
        match op {
            Op::Ctor { name, fields, .. } => {
                for i in 0..fields.len() {
                    out.insert((name.clone(), i));
                }
            }
            Op::If { then, els, .. } => {
                all_ctors(then, out);
                all_ctors(els, out);
            }
            Op::Loop { body } => all_ctors(body, out),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| all_ctors(b, out)),
            _ => {}
        }
    }
}

fn count_sites(ops: &[Op]) -> usize {
    ops.iter()
        .map(|op| match op {
            Op::Index { .. } | Op::SetIndex { .. } => 1,
            Op::If { then, els, .. } => count_sites(then) + count_sites(els),
            Op::Loop { body } => count_sites(body),
            Op::Match { arms, .. } => arms.iter().map(|(_, b)| count_sites(b)).sum(),
            _ => 0,
        })
        .sum()
}

fn analyze_fn(prog: &IrProgram, refs: &Refinements, fi: usize, marking: bool, smt: bool) -> (Refinements, HashMap<usize, bool>, Vec<String>, bool) {
    let f = &prog.fns[fi];
    let mut an = An {
        prog,
        refs,
        fi,
        next: 0,
        lens: HashMap::new(),
        global: Vec::new(),
        gidx: HashMap::new(),
        violations: Refinements::default(),
        marking,
        dry: 0,
        conts: vec![],
        verdict: HashMap::new(),
        smt: if smt { Some(Vec::new()) } else { None },
        params: Vec::new(),
        ranges: HashMap::new(),
        work: 0,
        budget_hit: false,
    };
    let mut st = State { env: HashMap::new(), facts: Vec::new() };
    for i in 0..f.n_params {
        let s = an.fresh();
        if refs.param_nonneg.contains(&(fi, i)) {
            an.add_fact(ge0(Lin::sym(s)));
        }
        st.env.insert(i as Slot, SV::Obj(s, Kind::Unknown));
        an.params.push(s);
    }
    let _ = an.prog;
    let mut brk = Vec::new();
    let _ = an.exec(&f.body, st, &mut brk);
    let smt_out = an.smt.take().unwrap_or_default();
    (an.violations, an.verdict, smt_out, an.budget_hit)
}

fn set_checked(ops: &mut [Op], verdict: &HashMap<usize, bool>) {
    for op in ops.iter_mut() {
        let key = op as *const Op as usize;
        match op {
            Op::Index { checked, .. } | Op::SetIndex { checked, .. } | Op::Bin { checked, .. } => {
                if verdict.get(&key) == Some(&true) {
                    *checked = false;
                }
            }
            Op::If { then, els, .. } => {
                set_checked(then, verdict);
                set_checked(els, verdict);
            }
            Op::Loop { body } => set_checked(body, verdict),
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| set_checked(b, verdict)),
            _ => {}
        }
    }
}

/// Infer refinements, prove index operations in bounds, and clear their `checked` flags.
pub fn verify(prog: &mut IrProgram, smt: bool) -> Report {
    // candidate refinements: everything, minus functions/constructors that escape as values
    let n_globals = prog.index.len();
    let mut esc_fns = HashSet::new();
    let mut esc_ctors = HashSet::new();
    let mut ctor_fields = BTreeSet::new();
    for f in &prog.fns {
        escaping(&f.body, &mut esc_fns, &mut esc_ctors);
        all_ctors(&f.body, &mut ctor_fields);
    }
    let mut refs = Refinements::default();
    let not_int = non_int_params(prog);
    for fi in 0..n_globals {
        if esc_fns.contains(&fi) || prog.fns[fi].name == "main" {
            continue;
        }
        for i in 0..prog.fns[fi].n_params {
            if not_int.contains(&(fi, i)) {
                refs.ret_len_of.insert((fi, i)); // a list/string param: its length may match the result's
            } else {
                refs.param_nonneg.insert((fi, i));
                refs.ret_len_param.insert((fi, i));
            }
        }
        refs.ret_nonneg.insert(fi);
    }
    refs.field_nonneg = ctor_fields.into_iter().filter(|(c, _)| !esc_ctors.contains(c)).collect();

    // greatest fixpoint: remove every refinement some producer can't justify
    let mut iterations = 0;
    loop {
        iterations += 1;
        let mut viol = Refinements::default();
        for fi in 0..prog.fns.len() {
            let t = Instant::now();
            let p0 = PROFILE.with(|p| p.borrow().clone());
            let (v, _, _, hit) = analyze_fn(prog, &refs, fi, false, false);
            if std::env::var("TRINE_PROFILE").is_ok() {
                let p1 = PROFILE.with(|p| p.borrow().clone());
                eprintln!("fixpoint iter {} {}: {:.1}ms, {} proves, {} dnf cases, max facts {}{}", iterations, prog.fns[fi].name, t.elapsed().as_secs_f64() * 1000.0, p1.0 - p0.0, p1.2 - p0.2, p1.3, if hit { " BUDGET HIT" } else { "" });
            }
            viol.extend(v);
        }
        if viol.is_empty() {
            break;
        }
        refs.remove(&viol);
        if iterations > 50 {
            refs = Refinements::default(); // safety valve: assume nothing
            break;
        }
    }

    // final pass: prove and mark
    let mut fns = Vec::new();
    let mut all_smt = Vec::new();
    for fi in 0..prog.fns.len() {
        let t = Instant::now();
        let (_, verdict, smt_q, budget_hit) = analyze_fn(prog, &refs, fi, true, smt);
        let micros = t.elapsed().as_micros();
        let sites = count_sites(&prog.fns[fi].body);
        let f = &mut prog.fns[fi];
        set_checked(&mut f.body, &verdict);
        let proven = sites - count_checked(&f.body);
        let arith_proven = count_arith_proven(&f.body);
        fns.push(FnReport { name: f.name.clone(), sites, proven, arith_proven, micros, budget_hit });
        all_smt.extend(smt_q);
    }
    Report { refinements: refs, fns, iterations, smt: all_smt }
}

fn count_arith_proven(ops: &[Op]) -> usize {
    ops.iter()
        .map(|op| match op {
            Op::Bin { checked, .. } => !*checked as usize,
            Op::If { then, els, .. } => count_arith_proven(then) + count_arith_proven(els),
            Op::Loop { body } => count_arith_proven(body),
            Op::Match { arms, .. } => arms.iter().map(|(_, b)| count_arith_proven(b)).sum(),
            _ => 0,
        })
        .sum()
}

fn count_checked(ops: &[Op]) -> usize {
    ops.iter()
        .map(|op| match op {
            Op::Index { checked, .. } | Op::SetIndex { checked, .. } => *checked as usize,
            Op::If { then, els, .. } => count_checked(then) + count_checked(els),
            Op::Loop { body } => count_checked(body),
            Op::Match { arms, .. } => arms.iter().map(|(_, b)| count_checked(b)).sum(),
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fm_proves_simple_bounds() {
        // 0 <= i, i < n  |-  i <= n - 1   (negated: i - n >= 0) is infeasible
        let i = Lin::sym(1);
        let n = Lin::sym(2);
        let atoms = vec![i.clone(), n.sub(&i).add(&Lin::konst(-1)), i.sub(&n)];
        assert!(infeasible(atoms));
        // 0 <= i  alone does not give i < n
        assert!(!infeasible(vec![i.clone(), i.sub(&n)]));
    }
    #[test]
    fn integer_tightening_is_used() {
        // 2x >= 1 and 2x <= 1 has a rational solution (x = 1/2) but no integer one
        let x = Lin::sym(1);
        assert!(infeasible(vec![x.scale(2).add(&Lin::konst(-1)), x.scale(-2).add(&Lin::konst(1))]));
    }
}
