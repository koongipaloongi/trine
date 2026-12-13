//! Last uses, for the tree-walking interpreter (#8).
//!
//! The interpreter reads a variable by sharing its value (an `Rc` clone), so a list read from a
//! variable is held twice and the first update copies it, even when the variable is never read
//! again: `var ys = xs; ys[i] = v`, `st = bump(st, i)`, `match st: St(xs, n) => ...`. Native code
//! and the VM avoid that with ownership analysis (perceus.rs). This is the interpreter's
//! miniature of it: a read that is a local variable's *last use* (nothing reads the variable
//! afterwards on any path) moves the value out instead of sharing it, so it stays unique.
//!
//! Variables are resolved lexically first, mirroring the interpreter's scopes (a block, a
//! function's parameters, a `for` variable, a `match` arm's bindings and a lambda's parameters
//! each open one), so that shadowing can't make a live variable look dead. Then liveness runs
//! backwards over each function body, with loops iterated to a fixed point. Lambdas capture
//! every free variable they use at the point they are created; reads inside a lambda's body are
//! never moved (a closure can run many times).

use crate::ast::*;
use std::collections::{HashMap, HashSet};

type Id = u32;

/// statements visited per function before the analysis gives up
const BUDGET: usize = 2_000_000;
type Set = HashSet<Id>;

fn addr<T>(x: &T) -> usize {
    x as *const T as usize
}

/// The addresses of the `Var` expressions in `f`'s body that are last uses of a local variable.
pub fn last_uses(f: &FnDef) -> HashSet<usize> {
    let mut r = Resolve::default();
    r.scopes.push(HashMap::new());
    for p in &f.params {
        r.declare(&p.name);
    }
    r.block(&f.body);
    let mut l = Live { r, marks: HashSet::new(), marking: false, loops: Vec::new(), work: 0 };
    l.block(&f.body, Set::new());
    l.marking = true;
    l.block(&f.body, Set::new());
    // nested loops' fixed points multiply: past the budget, move nothing (share, as before)
    if l.work > BUDGET {
        return HashSet::new();
    }
    l.marks
}

#[derive(Default)]
struct Resolve {
    scopes: Vec<HashMap<String, Id>>,
    next: Id,
    /// a `Var` expression: the variable it reads
    vars: HashMap<usize, Id>,
    /// a `let`, `for` or assignment statement: the variable it defines or writes
    defs: HashMap<usize, Id>,
    /// a `match` arm: the variables its pattern binds
    binds: HashMap<usize, Vec<Id>>,
    /// a lambda: the outer variables its body reads
    free: HashMap<usize, Vec<Id>>,
    /// lambdas being resolved, innermost last, with the first id each declared
    lambdas: Vec<(usize, Id)>,
}

impl Resolve {
    fn declare(&mut self, n: &str) -> Id {
        let id = self.next;
        self.next += 1;
        self.scopes.last_mut().unwrap().insert(n.to_string(), id);
        id
    }
    fn find(&self, n: &str) -> Option<Id> {
        self.scopes.iter().rev().find_map(|s| s.get(n).copied())
    }
    fn block(&mut self, b: &Block) {
        self.scopes.push(HashMap::new());
        for s in b {
            self.stmt(s);
        }
        self.scopes.pop();
    }
    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.expr(value);
                let id = self.declare(name);
                self.defs.insert(addr(s), id);
            }
            Stmt::Assign { target, index, value, .. } => {
                self.expr(value);
                if let Some(ix) = index {
                    self.expr(ix);
                }
                if let Some(id) = self.find(target) {
                    self.use_(id);
                    self.defs.insert(addr(s), id);
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { var, iter, body, .. } => {
                self.expr(iter);
                self.scopes.push(HashMap::new());
                let id = self.declare(var);
                self.defs.insert(addr(s), id);
                self.block(body);
                self.scopes.pop();
            }
            Stmt::Return { value: Some(e), .. } | Stmt::Expr(e) => self.expr(e),
            Stmt::Return { value: None, .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
        }
    }
    /// a read of `id`: inside a lambda, of a variable declared outside it, it is a capture
    fn use_(&mut self, id: Id) {
        for &(lam, first) in &self.lambdas {
            if id < first {
                let f = self.free.entry(lam).or_default();
                if !f.contains(&id) {
                    f.push(id);
                }
            }
        }
    }
    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Var(n) => {
                if let Some(id) = self.find(n) {
                    self.vars.insert(addr(e), id);
                    self.use_(id);
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit => {}
            ExprKind::List(xs) => xs.iter().for_each(|x| self.expr(x)),
            ExprKind::Map(kv) => kv.iter().for_each(|(k, v)| {
                self.expr(k);
                self.expr(v)
            }),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => self.expr(a),
            ExprKind::Call(f, args) => {
                self.expr(f);
                args.iter().for_each(|a| self.expr(a));
            }
            ExprKind::CallNamed(f, args) => {
                self.expr(f);
                args.iter().for_each(|(_, a)| self.expr(a));
            }
            ExprKind::With(a, fs) => {
                self.expr(a);
                fs.iter().for_each(|(_, v)| self.expr(v));
            }
            ExprKind::If(branches, els) => {
                for (c, b) in branches {
                    self.expr(c);
                    self.block(b);
                }
                if let Some(b) = els {
                    self.block(b);
                }
            }
            ExprKind::Match(scrut, arms) => {
                self.expr(scrut);
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    let mut names = Vec::new();
                    pattern_names(&arm.pattern, &mut names);
                    let ids = names.iter().map(|n| self.declare(n)).collect();
                    self.binds.insert(addr(arm), ids);
                    self.block(&arm.body);
                    self.scopes.pop();
                }
            }
            ExprKind::Lambda(params, body) => {
                self.lambdas.push((addr(e), self.next));
                self.free.entry(addr(e)).or_default();
                self.scopes.push(HashMap::new());
                for p in params {
                    self.declare(&p.name);
                }
                self.expr(body);
                self.scopes.pop();
                self.lambdas.pop();
            }
        }
    }
}

fn pattern_names(p: &Pattern, out: &mut Vec<String>) {
    match p {
        Pattern::Bind(n) => out.push(n.clone()),
        Pattern::Ctor(_, ps, _) => ps.iter().for_each(|q| pattern_names(q, out)),
        Pattern::CtorNamed(_, ps, _) => ps.iter().for_each(|(_, q)| pattern_names(q, out)),
        Pattern::List(..) => unreachable!("list patterns are rewritten by the parser"),
        Pattern::Wildcard | Pattern::Int(_) | Pattern::Str(_) | Pattern::Bool(_) => {}
    }
}

struct Live {
    r: Resolve,
    marks: HashSet<usize>,
    /// set on the final pass, once every loop's live set has reached its fixed point
    marking: bool,
    /// enclosing loops, innermost last: (live at the loop head, live after the loop)
    loops: Vec<(Set, Set)>,
    work: usize,
}

fn union(mut a: Set, b: &Set) -> Set {
    a.extend(b.iter().copied());
    a
}

impl Live {
    /// `out`: what is live after the block; returns what is live before it
    fn block(&mut self, b: &Block, out: Set) -> Set {
        b.iter().rev().fold(out, |l, s| self.stmt(s, l))
    }

    fn stmt(&mut self, s: &Stmt, mut l: Set) -> Set {
        self.work += 1;
        if self.work > BUDGET {
            return l;
        }
        match s {
            Stmt::Let { value, .. } => {
                if let Some(id) = self.r.defs.get(&addr(s)) {
                    l.remove(id);
                }
                self.expr(value, l)
            }
            // the interpreter evaluates the value, then the index, then writes
            Stmt::Assign { index: None, value, .. } => {
                if let Some(id) = self.r.defs.get(&addr(s)) {
                    l.remove(id);
                }
                self.expr(value, l)
            }
            Stmt::Assign { index: Some(ix), value, .. } => {
                if let Some(id) = self.r.defs.get(&addr(s)) {
                    l.insert(*id); // `x[i] = v` updates x: x is read
                }
                let l = self.expr(ix, l);
                self.expr(value, l)
            }
            Stmt::While { cond, body, .. } => {
                let exit = l;
                let head = self.fixpoint(&exit, |me, h| {
                    me.loops.push((h.clone(), exit.clone()));
                    let b = me.block(body, h.clone());
                    me.loops.pop();
                    me.expr(cond, union(b, &exit))
                });
                head
            }
            Stmt::For { iter, body, .. } => {
                let exit = l;
                let var = self.r.defs.get(&addr(s)).copied();
                let head = self.fixpoint(&exit, |me, h| {
                    me.loops.push((h.clone(), exit.clone()));
                    let mut b = me.block(body, h.clone());
                    me.loops.pop();
                    if let Some(v) = var {
                        b.remove(&v);
                    }
                    union(b, &exit)
                });
                self.expr(iter, head)
            }
            Stmt::Return { value, .. } => match value {
                Some(e) => self.expr(e, Set::new()),
                None => Set::new(),
            },
            Stmt::Break { .. } => self.loops.last().map(|(_, exit)| exit.clone()).unwrap_or_default(),
            Stmt::Continue { .. } => self.loops.last().map(|(head, _)| head.clone()).unwrap_or_default(),
            Stmt::Expr(e) => self.expr(e, l),
        }
    }

    /// the live set at a loop's head: grown until it stops changing, without marking; then one
    /// more pass (marking, on the final pass) with the settled set
    fn fixpoint(&mut self, start: &Set, step: impl Fn(&mut Self, &Set) -> Set) -> Set {
        let marking = std::mem::replace(&mut self.marking, false);
        let mut h = start.clone();
        loop {
            let next = union(step(self, &h), &h);
            if next == h {
                break;
            }
            h = next;
        }
        self.marking = marking;
        if marking {
            step(self, &h);
        }
        h
    }

    fn expr(&mut self, e: &Expr, mut l: Set) -> Set {
        match &e.kind {
            ExprKind::Var(_) => {
                if let Some(&id) = self.r.vars.get(&addr(e)) {
                    if self.marking && !l.contains(&id) {
                        self.marks.insert(addr(e));
                    }
                    l.insert(id);
                }
                l
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit => l,
            ExprKind::List(xs) => xs.iter().rev().fold(l, |l, x| self.expr(x, l)),
            ExprKind::Map(kv) => kv.iter().rev().fold(l, |l, (k, v)| {
                let l = self.expr(v, l);
                self.expr(k, l)
            }),
            // `and`/`or`: the right side may not run
            ExprKind::Binary(BinOp::And | BinOp::Or, a, b) => {
                let rb = self.expr(b, l.clone());
                self.expr(a, union(rb, &l))
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                let l = self.expr(b, l);
                self.expr(a, l)
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) => self.expr(a, l),
            ExprKind::Call(f, args) => {
                let l = args.iter().rev().fold(l, |l, a| self.expr(a, l));
                self.expr(f, l)
            }
            ExprKind::If(branches, els) => {
                let mut next = match els {
                    Some(b) => self.block(b, l.clone()),
                    None => l.clone(),
                };
                for (c, b) in branches.iter().rev() {
                    let taken = self.block(b, l.clone());
                    next = self.expr(c, union(taken, &next));
                }
                next
            }
            ExprKind::Match(scrut, arms) => {
                let mut acc = if arms.is_empty() { l.clone() } else { Set::new() };
                for arm in arms {
                    let mut a = self.block(&arm.body, l.clone());
                    for id in self.r.binds.get(&addr(arm)).into_iter().flatten() {
                        a.remove(id);
                    }
                    acc = union(acc, &a);
                }
                self.expr(scrut, acc)
            }
            ExprKind::Lambda(..) => {
                // captures what its body reads; nothing inside it is moved
                for id in self.r.free.get(&addr(e)).into_iter().flatten() {
                    l.insert(*id);
                }
                l
            }
            // lowered before the interpreter runs; kept conservative (everything read stays live)
            ExprKind::Field(..) | ExprKind::With(..) | ExprKind::CallNamed(..) => {
                for (&a, &id) in &self.r.vars {
                    let _ = a;
                    l.insert(id);
                }
                l
            }
        }
    }
}
