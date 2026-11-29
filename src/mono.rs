//! Specialization of trait-constrained generic functions (roadmap #19).
//!
//! A call such as `dot(xs, ys, 0.0)` to `dot : (List[a], List[a], a) -> a where a: Num` at fully
//! known types gets its own copy, `dot<List[Float], List[Float], Float>`: an ordinary function
//! whose parameters carry those types as annotations. Type checking then gives its body concrete
//! types, so arithmetic is unboxed and trait calls inside it are dispatched statically.
//!
//! This is a source-to-source transformation on the checked program, repeated until no new copies
//! appear (copies call other generic functions at known types too), with a bound on rounds and
//! copies so polymorphic recursion can't blow up. The interpreter runs the original program, so
//! the differential fuzzer checks that specialization never changes behaviour.

use crate::ast::*;
use crate::types;
use std::collections::{HashMap, HashSet};

const MAX_ROUNDS: usize = 6;
const MAX_COPIES: usize = 200;

pub fn specialize(prog: &Program) -> Program {
    specialize_checked(prog).0
}


/// The specialized program and its type-check result (None if the input doesn't check).
pub fn specialize_checked(prog: &Program) -> (Program, Option<types::Checked>) {
    match types::check(prog) {
        Err(_) => (prog.clone(), None),
        Ok(c) => match specialize_from(prog, &c) {
            Some((p, c2)) => (p, Some(c2)),
            // re-check the copy: type information is keyed by node addresses
            None => {
                let p = prog.clone();
                let c2 = types::check(&p).ok();
                (p, c2)
            }
        },
    }
}

/// Specialize a program that `checked` already describes. `None`: nothing to specialize (use the
/// program and `checked` as they are) — so the common case costs no extra type check.
pub fn specialize_from(prog: &Program, checked: &types::Checked) -> Option<(Program, types::Checked)> {
    if std::env::var_os("TRINE_NO_SPECIALIZE").is_some() || checked.info.inst.is_empty() {
        return None; // (the variable is a measurement knob: generic code then goes through dispatch)
    }
    let mut state: Option<(Program, types::Checked)> = None;
    let mut copies = 0;
    for _ in 0..MAX_ROUNDS {
        let (p, c) = match &state {
            Some((p, c)) => (p, c),
            None => (prog, checked),
        };
        if c.info.inst.is_empty() {
            break;
        }
        let mut existing: HashSet<String> = p.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f.name.clone()) } else { None }).collect();
        let mut renames: HashMap<usize, String> = HashMap::new();
        let mut new_fns = Vec::new();
        let mut insts: Vec<_> = c.info.inst.iter().collect();
        insts.sort_by_key(|(a, _)| **a);
        for (a, (target, params, ret)) in insts {
            let name = format!("{}<{}>", target, params.iter().chain(std::iter::once(ret)).map(show).collect::<Vec<_>>().join(", "));
            if !existing.contains(&name) {
                if copies >= MAX_COPIES {
                    continue;
                }
                let Some(orig) = p.items.iter().find_map(|i| match i {
                    Item::Fn(f) if &f.name == target => Some(f),
                    _ => None,
                }) else {
                    continue;
                };
                let mut f = orig.clone();
                f.name = name.clone();
                for (prm, t) in f.params.iter_mut().zip(params) {
                    prm.ty = Some(t.clone());
                }
                f.ret = Some(ret.clone());
                f.where_.clear();
                f.origin = FnOrigin::User;
                new_fns.push(Item::Fn(f));
                existing.insert(name.clone());
                copies += 1;
            }
            renames.insert(*a, name);
        }
        let mut q = Program { items: p.items.iter().map(|i| item(i, &renames)).collect() };
        q.items.extend(new_fns);
        match types::check(&q) {
            Ok(cq) => state = Some((q, cq)),
            Err(_) => break, // never expected; the unspecialized program is always correct
        }
    }
    state
}

fn show(t: &TypeExpr) -> String {
    match t {
        TypeExpr::Named(n, a) if a.is_empty() => n.clone(),
        TypeExpr::Named(n, a) => format!("{}[{}]", n, a.iter().map(show).collect::<Vec<_>>().join(", ")),
        TypeExpr::Func(a, r) => format!("({}) -> {}", a.iter().map(show).collect::<Vec<_>>().join(", "), show(r)),
    }
}

type R<'a> = &'a HashMap<usize, String>;

fn item(i: &Item, r: R) -> Item {
    match i {
        Item::Fn(f) => Item::Fn(FnDef { body: block(&f.body, r), ..f.clone() }),
        other => other.clone(),
    }
}

fn block(b: &Block, r: R) -> Block {
    b.iter().map(|s| stmt(s, r)).collect()
}

fn stmt(s: &Stmt, r: R) -> Stmt {
    match s {
        Stmt::Let { name, mutable, ty, value, span } => Stmt::Let { name: name.clone(), mutable: *mutable, ty: ty.clone(), value: expr(value, r), span: *span },
        Stmt::Assign { target, index, value, span } => Stmt::Assign { target: target.clone(), index: index.as_ref().map(|e| expr(e, r)), value: expr(value, r), span: *span },
        Stmt::While { cond, body, span } => Stmt::While { cond: expr(cond, r), body: block(body, r), span: *span },
        Stmt::For { var, iter, body, span } => Stmt::For { var: var.clone(), iter: expr(iter, r), body: block(body, r), span: *span },
        Stmt::Return { value, span } => Stmt::Return { value: value.as_ref().map(|e| expr(e, r)), span: *span },
        Stmt::Break { span } => Stmt::Break { span: *span },
        Stmt::Continue { span } => Stmt::Continue { span: *span },
        Stmt::Expr(e) => Stmt::Expr(expr(e, r)),
    }
}

fn expr(e: &Expr, r: R) -> Expr {
    let b = |x: &Expr| Box::new(expr(x, r));
    let kind = match &e.kind {
        ExprKind::Var(n) => ExprKind::Var(r.get(&types::addr(e)).cloned().unwrap_or_else(|| n.clone())),
        ExprKind::List(xs) => ExprKind::List(xs.iter().map(|x| expr(x, r)).collect()),
        ExprKind::Map(ps) => ExprKind::Map(ps.iter().map(|(k, v)| (expr(k, r), expr(v, r))).collect()),
        ExprKind::Binary(op, x, y) => ExprKind::Binary(*op, b(x), b(y)),
        ExprKind::Unary(op, x) => ExprKind::Unary(*op, b(x)),
        ExprKind::Call(f, args) => ExprKind::Call(b(f), args.iter().map(|x| expr(x, r)).collect()),
        ExprKind::Index(x, i) => ExprKind::Index(b(x), b(i)),
        ExprKind::If(brs, els) => ExprKind::If(brs.iter().map(|(c, bl)| (expr(c, r), block(bl, r))).collect(), els.as_ref().map(|bl| block(bl, r))),
        ExprKind::Match(s, arms) => ExprKind::Match(b(s), arms.iter().map(|a| Arm { pattern: a.pattern.clone(), body: block(&a.body, r), span: a.span }).collect()),
        ExprKind::Lambda(ps, body) => ExprKind::Lambda(ps.clone(), b(body)),
        ExprKind::Try(x) => ExprKind::Try(b(x)),
        other => other.clone(),
    };
    Expr { kind, span: e.span }
}
