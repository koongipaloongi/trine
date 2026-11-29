//! Shared helpers: dependency collection and strongly connected components (Tarjan).

use crate::ast::*;
use std::collections::{BTreeSet, HashSet};

/// Strongly connected components of a graph given as adjacency lists over 0..n.
/// Returned in reverse topological order: a component comes after every component it depends on.
pub fn scc(n: usize, edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct T<'a> {
        edges: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(t: &mut T, v: usize) {
        t.index[v] = Some(t.next);
        t.low[v] = t.next;
        t.next += 1;
        t.stack.push(v);
        t.on_stack[v] = true;
        for &w in &t.edges[v] {
            if t.index[w].is_none() {
                visit(t, w);
                t.low[v] = t.low[v].min(t.low[w]);
            } else if t.on_stack[w] {
                t.low[v] = t.low[v].min(t.index[w].unwrap());
            }
        }
        if t.low[v] == t.index[v].unwrap() {
            let mut comp = Vec::new();
            loop {
                let w = t.stack.pop().unwrap();
                t.on_stack[w] = false;
                comp.push(w);
                if w == v {
                    break;
                }
            }
            comp.sort();
            t.out.push(comp);
        }
    }
    let mut t = T { edges, index: vec![None; n], low: vec![0; n], on_stack: vec![false; n], stack: vec![], next: 0, out: vec![] };
    for v in 0..n {
        if t.index[v].is_none() {
            visit(&mut t, v);
        }
    }
    t.out
}

/// Names referenced by a function body that are not bound locally (approximate free variables).
pub fn free_names(f: &FnDef) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut bound: Vec<HashSet<String>> = vec![f.params.iter().map(|p| p.name.clone()).collect()];
    block_names(&f.body, &mut bound, &mut out);
    out
}

/// Names a lambda body refers to that are not its own parameters (candidates for capture).
/// Free names of an expression.
pub fn free_names_expr(e: &Expr) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    expr_names(e, &mut vec![HashSet::new()], &mut out);
    out
}

pub fn lambda_free_names(params: &[Param], body: &Expr) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut bound: Vec<HashSet<String>> = vec![params.iter().map(|p| p.name.clone()).collect()];
    expr_names(body, &mut bound, &mut out);
    out
}

fn is_bound(bound: &[HashSet<String>], n: &str) -> bool {
    bound.iter().any(|s| s.contains(n))
}

fn block_names(b: &Block, bound: &mut Vec<HashSet<String>>, out: &mut BTreeSet<String>) {
    bound.push(HashSet::new());
    for s in b {
        match s {
            Stmt::Let { name, value, .. } => {
                expr_names(value, bound, out);
                bound.last_mut().unwrap().insert(name.clone());
            }
            Stmt::Assign { index, value, .. } => {
                if let Some(i) = index {
                    expr_names(i, bound, out);
                }
                expr_names(value, bound, out);
            }
            Stmt::While { cond, body, .. } => {
                expr_names(cond, bound, out);
                block_names(body, bound, out);
            }
            Stmt::For { var, iter, body, .. } => {
                expr_names(iter, bound, out);
                bound.push([var.clone()].into_iter().collect());
                block_names(body, bound, out);
                bound.pop();
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    expr_names(v, bound, out);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => expr_names(e, bound, out),
        }
    }
    bound.pop();
}

fn pattern_binds(p: &Pattern, s: &mut HashSet<String>) {
    match p {
        Pattern::Bind(n) => {
            s.insert(n.clone());
        }
        Pattern::Ctor(_, subs, _) => subs.iter().for_each(|q| pattern_binds(q, s)),
        _ => {}
    }
}

fn expr_names(e: &Expr, bound: &mut Vec<HashSet<String>>, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::Var(n) => {
            if !is_bound(bound, n) {
                out.insert(n.clone());
            }
        }
        ExprKind::List(xs) => xs.iter().for_each(|x| expr_names(x, bound, out)),
        ExprKind::Map(ps) => ps.iter().for_each(|(k, v)| {
            expr_names(k, bound, out);
            expr_names(v, bound, out);
        }),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            expr_names(a, bound, out);
            expr_names(b, bound, out);
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => expr_names(a, bound, out),
        ExprKind::With(r, ups) => {
            expr_names(r, bound, out);
            ups.iter().for_each(|(_, u)| expr_names(u, bound, out));
        }
        ExprKind::CallNamed(f, args) => {
            expr_names(f, bound, out);
            args.iter().for_each(|(_, a)| expr_names(a, bound, out));
        }
        ExprKind::Call(f, args) => {
            expr_names(f, bound, out);
            args.iter().for_each(|x| expr_names(x, bound, out));
        }
        ExprKind::If(branches, els) => {
            for (c, b) in branches {
                expr_names(c, bound, out);
                block_names(b, bound, out);
            }
            if let Some(b) = els {
                block_names(b, bound, out);
            }
        }
        ExprKind::Match(s, arms) => {
            expr_names(s, bound, out);
            for a in arms {
                let mut binds = HashSet::new();
                pattern_binds(&a.pattern, &mut binds);
                if let Pattern::Ctor(c, _, _) = &a.pattern {
                    out.insert(c.clone());
                }
                bound.push(binds);
                block_names(&a.body, bound, out);
                bound.pop();
            }
        }
        ExprKind::Lambda(params, body) => {
            bound.push(params.iter().map(|p| p.name.clone()).collect());
            expr_names(body, bound, out);
            bound.pop();
        }
        _ => {}
    }
}

/// The variables a `for var in g` loop body over a generator uses from outside it (20c): the
/// names it reads (`free`) and the ones it assigns (`assigned`). A `yield` in the body reads the
/// enclosing generator's `#k` and reads and writes its `#st`.
pub fn loop_body_vars(var: &str, body: &Block) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut free = BTreeSet::new();
    let mut bound = vec![[var.to_string()].into_iter().collect::<HashSet<String>>()];
    block_names(body, &mut bound, &mut free);
    let mut assigned = BTreeSet::new();
    let mut bound = vec![[var.to_string()].into_iter().collect::<HashSet<String>>()];
    block_assigns(body, &mut bound, &mut assigned);
    if free.remove("#yield") {
        free.insert("#k".into());
        free.insert("#st".into());
        assigned.insert("#st".into());
    }
    for a in &assigned {
        free.insert(a.clone());
    }
    (free, assigned)
}

fn block_assigns(b: &Block, bound: &mut Vec<HashSet<String>>, out: &mut BTreeSet<String>) {
    bound.push(HashSet::new());
    for s in b {
        match s {
            Stmt::Let { name, value, .. } => {
                expr_assigns(value, bound, out);
                bound.last_mut().unwrap().insert(name.clone());
            }
            Stmt::Assign { target, index, value, .. } => {
                if let Some(i) = index {
                    expr_assigns(i, bound, out);
                }
                expr_assigns(value, bound, out);
                if !is_bound(bound, target) {
                    out.insert(target.clone());
                }
            }
            Stmt::While { cond, body, .. } => {
                expr_assigns(cond, bound, out);
                block_assigns(body, bound, out);
            }
            Stmt::For { var, iter, body, .. } => {
                expr_assigns(iter, bound, out);
                bound.push([var.clone()].into_iter().collect());
                block_assigns(body, bound, out);
                bound.pop();
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    expr_assigns(v, bound, out);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => expr_assigns(e, bound, out),
        }
    }
    bound.pop();
}

/// assignments only happen in statements, but blocks hide inside `if` and `match` expressions
fn expr_assigns(e: &Expr, bound: &mut Vec<HashSet<String>>, out: &mut BTreeSet<String>) {
    match &e.kind {
        ExprKind::If(branches, els) => {
            for (c, b) in branches {
                expr_assigns(c, bound, out);
                block_assigns(b, bound, out);
            }
            if let Some(b) = els {
                block_assigns(b, bound, out);
            }
        }
        ExprKind::Match(s, arms) => {
            expr_assigns(s, bound, out);
            for a in arms {
                let mut binds = HashSet::new();
                pattern_binds(&a.pattern, &mut binds);
                bound.push(binds);
                block_assigns(&a.body, bound, out);
                bound.pop();
            }
        }
        ExprKind::Call(f, args) => {
            expr_assigns(f, bound, out);
            args.iter().for_each(|x| expr_assigns(x, bound, out));
        }
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            expr_assigns(a, bound, out);
            expr_assigns(b, bound, out);
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) => expr_assigns(a, bound, out),
        ExprKind::List(xs) => xs.iter().for_each(|x| expr_assigns(x, bound, out)),
        _ => {}
    }
}
