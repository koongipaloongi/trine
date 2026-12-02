//! The isolation checker's ownership half (29): a value with state that changes as it is used
//! (a `Conn`, a `Lines`, or anything holding one) moves into the task that captures it. After
//! the `spawn` (or the `async` call) the function can't use it again, and a task started in a
//! loop can't take one from outside the loop (every iteration's task would share it). Together
//! with the rest of the rules (types.rs: a task holds data, a `Net`, or what moved into it; no
//! `Sys`, `Dir`, Python or function values) and Trine's value semantics (no shared mutable
//! memory at all), two tasks never touch the same mutable thing: data races don't compile.

use crate::ast::*;
use crate::error::Error;
use std::collections::HashMap;

#[derive(Clone, Default)]
struct State {
    /// moved names -> where the task that took it starts
    moved: HashMap<String, Span>,
    /// loop depth each name was bound at (parameters: 0)
    depth_of: HashMap<String, usize>,
    /// `let #x = e` (async-call arguments): the movable names in `e`
    temps: HashMap<String, Vec<String>>,
}

struct Walk<'a> {
    /// (the spawned lambda's span, a captured name that moves)
    moves: &'a [(Span, String)],
    movable: &'a dyn Fn(&Expr) -> bool,
    depth: usize,
}

pub fn check_moves(prog: &Program, moves: &[(Span, String)], movable: &dyn Fn(&Expr) -> bool) -> Result<(), Error> {
    for it in &prog.items {
        let Item::Fn(f) = it else { continue };
        if !moves.iter().any(|(sp, _)| contains(&f.body, *sp)) {
            continue;
        }
        let mut w = Walk { moves, movable, depth: 0 };
        let mut st = State::default();
        w.block(&f.body, &mut st)?;
    }
    Ok(())
}

fn terr(sp: Span, m: String) -> Error {
    Error::new(sp, m).kind("type error")
}

/// whether a spawned lambda with this span is in the block (cheap pre-filter)
fn contains(b: &Block, sp: Span) -> bool {
    let mut found = false;
    let mut b = b.clone();
    crate::consts::walk_block(&mut b, &mut |e| {
        if e.span == sp {
            found = true;
        }
    });
    found
}

impl<'a> Walk<'a> {
    fn block(&mut self, b: &Block, st: &mut State) -> Result<(), Error> {
        for s in b {
            match s {
                Stmt::Let { name, value, .. } => {
                    self.expr(value, st)?;
                    if name.starts_with("#x") {
                        let mut names = Vec::new();
                        self.movable_names(value, &mut names);
                        st.temps.insert(name.clone(), names);
                    }
                    st.moved.remove(name);
                    st.depth_of.insert(name.clone(), self.depth);
                }
                Stmt::Assign { target, index, value, .. } => {
                    if let Some(i) = index {
                        self.use_name(target, i.span, st)?;
                        self.expr(i, st)?;
                    }
                    self.expr(value, st)?;
                    if index.is_none() {
                        st.moved.remove(target); // a new value
                    }
                }
                Stmt::While { cond, body, .. } => {
                    self.depth += 1;
                    self.expr(cond, st)?;
                    self.block(body, st)?;
                    self.depth -= 1;
                }
                Stmt::For { var, iter, body, .. } => {
                    self.expr(iter, st)?;
                    self.depth += 1;
                    st.depth_of.insert(var.clone(), self.depth);
                    st.moved.remove(var);
                    self.block(body, st)?;
                    self.depth -= 1;
                }
                Stmt::Return { value: Some(v), .. } => self.expr(v, st)?,
                Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
                Stmt::Expr(e) => self.expr(e, st)?,
            }
        }
        Ok(())
    }

    fn use_name(&self, v: &str, sp: Span, st: &State) -> Result<(), Error> {
        if let Some(at) = st.moved.get(v) {
            return Err(terr(sp, format!("`{}` moved into the task started at line {}: a connection or line reader belongs to one task at a time (open another, or do this inside the task)", v, at.line)));
        }
        Ok(())
    }

    /// the names used in `e` whose values (at that use) are movable
    fn movable_names(&self, e: &Expr, out: &mut Vec<String>) {
        each_var(e, &mut |x| {
            if let ExprKind::Var(v) = &x.kind {
                if (self.movable)(x) && !out.contains(v) {
                    out.push(v.clone());
                }
            }
        });
    }

    fn expr(&mut self, e: &Expr, st: &mut State) -> Result<(), Error> {
        match &e.kind {
            ExprKind::Var(v) => self.use_name(v, e.span, st)?,
            ExprKind::Call(f, args) if matches!(&f.kind, ExprKind::Var(n) if n == "spawn") && args.len() == 1 && matches!(args[0].kind, ExprKind::Lambda(..)) => {
                let sp = args[0].span;
                let ExprKind::Lambda(params, body) = &args[0].kind else { unreachable!() };
                // uses inside the task are the capture itself; moved names can't be captured again
                for v in crate::graph::lambda_free_names(params, body) {
                    self.use_name(&v, sp, st)?;
                }
                for (msp, v) in self.moves.iter().filter(|(msp, _)| *msp == sp) {
                    let mut names = vec![v.clone()];
                    if let Some(t) = st.temps.get(v) {
                        names.extend(t.iter().cloned());
                    }
                    for n in names {
                        if st.depth_of.get(&n).copied().unwrap_or(0) < self.depth {
                            return Err(terr(*msp, format!("a task started in a loop can't take `{}` from outside the loop: every iteration's task would share it (open one per task, inside the loop)", n.trim_start_matches('#'))));
                        }
                        st.moved.insert(n, *msp);
                    }
                }
            }
            ExprKind::Lambda(_, body) => self.expr(body, st)?,
            ExprKind::If(branches, els) => {
                let start = st.clone();
                let mut moved = start.moved.clone();
                for (c, b) in branches {
                    self.expr(c, st)?;
                    let mut s = st.clone();
                    self.block(b, &mut s)?;
                    moved.extend(s.moved);
                }
                if let Some(b) = els {
                    let mut s = st.clone();
                    self.block(b, &mut s)?;
                    moved.extend(s.moved);
                }
                st.moved.extend(moved);
            }
            ExprKind::Match(scrut, arms) => {
                self.expr(scrut, st)?;
                let mut moved = st.moved.clone();
                for a in arms {
                    let mut s = st.clone();
                    self.block(&a.body, &mut s)?;
                    moved.extend(s.moved);
                }
                st.moved.extend(moved);
            }
            ExprKind::List(xs) => {
                for x in xs {
                    self.expr(x, st)?;
                }
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a, st)?;
                self.expr(b, st)?;
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => self.expr(a, st)?,
            ExprKind::Call(f, args) => {
                self.expr(f, st)?;
                for a in args {
                    self.expr(a, st)?;
                }
            }
            ExprKind::Map(kvs) => {
                for (k, v) in kvs {
                    self.expr(k, st)?;
                    self.expr(v, st)?;
                }
            }
            ExprKind::With(a, fs) => {
                self.expr(a, st)?;
                for (_, v) in fs {
                    self.expr(v, st)?;
                }
            }
            ExprKind::CallNamed(f, args) => {
                self.expr(f, st)?;
                for (_, a) in args {
                    self.expr(a, st)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// every expression under `e` (statements in blocks included), `e` first
fn each_var(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    visit_expr(e, f)
}

/// A read-only walk: `f` on every expression in the block, parents before children
pub fn visit_block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in b {
        match s {
            Stmt::Let { value, .. } => visit_expr(value, f),
            Stmt::Assign { index, value, .. } => {
                if let Some(i) = index {
                    visit_expr(i, f);
                }
                visit_expr(value, f);
            }
            Stmt::While { cond, body, .. } => {
                visit_expr(cond, f);
                visit_block(body, f);
            }
            Stmt::For { iter, body, .. } => {
                visit_expr(iter, f);
                visit_block(body, f);
            }
            Stmt::Return { value: Some(v), .. } => visit_expr(v, f),
            Stmt::Expr(x) => visit_expr(x, f),
            _ => {}
        }
    }
}

pub fn visit_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::List(xs) => xs.iter().for_each(|x| visit_expr(x, f)),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            visit_expr(a, f);
            visit_expr(b, f);
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) | ExprKind::Lambda(_, a) => visit_expr(a, f),
        ExprKind::Call(c, args) => {
            visit_expr(c, f);
            args.iter().for_each(|x| visit_expr(x, f));
        }
        ExprKind::Map(kvs) => kvs.iter().for_each(|(k, v)| {
            visit_expr(k, f);
            visit_expr(v, f);
        }),
        ExprKind::With(a, fs) => {
            visit_expr(a, f);
            fs.iter().for_each(|(_, v)| visit_expr(v, f));
        }
        ExprKind::CallNamed(c, args) => {
            visit_expr(c, f);
            args.iter().for_each(|(_, v)| visit_expr(v, f));
        }
        ExprKind::If(bs, els) => {
            for (c, b) in bs {
                visit_expr(c, f);
                visit_block(b, f);
            }
            if let Some(b) = els {
                visit_block(b, f);
            }
        }
        ExprKind::Match(sc, arms) => {
            visit_expr(sc, f);
            arms.iter().for_each(|a| visit_block(&a.body, f));
        }
        _ => {}
    }
}
