//! `async fn` and `await` (20d).
//!
//! ```text
//! async fn fetch(n: Net, url: Str) -> Result[Str, Str]:
//!   ...                                   # an ordinary body: blocking I/O is fine
//!
//! fn main(sys):
//!   let n = net(sys)
//!   let tasks = [fetch(n, u) for u in urls]   # each call starts a task: Task[Result[Str, Str]]
//!   for t in tasks:
//!     print(await t)                          # its result, in program order
//! ```
//!
//! Calling an async function starts it as a scoped task (28b) and gives a `Task[T]`; `await t`
//! is `wait(t)`. So async functions aren't coloured: their bodies are ordinary code, they call
//! and are called by ordinary functions, and the only difference is at the call. The rewrite:
//! `fetch(a, b)` becomes `{ let #x0 = a; let #x1 = b; spawn(fn() => fetch(#x0, #x1)) }`, so the
//! arguments are evaluated where the call is, in order, and the task's captures are exactly the
//! arguments: the isolation rules for tasks (types.rs, `spawn_caps`) then apply to them.

use crate::ast::*;
use crate::error::Error;
use std::collections::HashSet;

/// The statement the parser puts first in an `async fn`'s body
pub const MARK: &str = "#async";

fn is_mark(s: &Stmt) -> bool {
    matches!(s, Stmt::Expr(Expr { kind: ExprKind::Call(f, a), .. }) if a.is_empty() && matches!(&f.kind, ExprKind::Var(n) if n == MARK))
}

pub fn desugar(prog: &mut Program) -> Result<(), Error> {
    let mut asyncs = HashSet::new();
    for it in &mut prog.items {
        if let Item::Fn(f) = it {
            if f.body.first().map_or(false, is_mark) {
                f.body.remove(0);
                if f.name == "main" {
                    return Err(Error::new(f.span, "`main` can't be async: it is where the program's tasks are waited for"));
                }
                if f.yields.is_some() {
                    return Err(Error::new(f.span, format!("`{}` can't be both async and a generator", f.name)));
                }
                asyncs.insert(f.name.clone());
            }
        }
    }
    if asyncs.is_empty() {
        return Ok(());
    }
    let mut n = 0usize;
    let mut err: Option<Error> = None;
    for it in &mut prog.items {
        let Item::Fn(f) = it else { continue };
        // calls start tasks
        crate::consts::walk_block(&mut f.body, &mut |e| {
            let ExprKind::Call(callee, args) = &mut e.kind else { return };
            let ExprKind::Var(name) = &callee.kind else { return };
            if !asyncs.contains(name) {
                return;
            }
            let sp = e.span;
            let name = name.clone();
            let var = |v: &str| Expr { kind: ExprKind::Var(v.to_string()), span: sp };
            let mut block = Vec::new();
            let mut tmps = Vec::new();
            for a in std::mem::take(args) {
                let t = format!("#x{}", n);
                n += 1;
                block.push(Stmt::Let { name: t.clone(), mutable: false, ty: None, value: a, span: sp });
                tmps.push(var(&t));
            }
            let inner = Expr { kind: ExprKind::Call(Box::new(var(&format!("#asyncfn:{}", name))), tmps), span: sp };
            let lam = Expr { kind: ExprKind::Lambda(vec![], Box::new(inner)), span: sp };
            block.push(Stmt::Expr(Expr { kind: ExprKind::Call(Box::new(var("spawn")), vec![lam]), span: sp }));
            let unit = Expr { kind: ExprKind::Unit, span: sp };
            e.kind = ExprKind::Match(Box::new(unit), vec![Arm { pattern: Pattern::Wildcard, body: block, span: sp }]);
        });
        // anything else naming an async function uses it as a value
        crate::consts::walk_block(&mut f.body, &mut |e| {
            if let ExprKind::Var(v) = &e.kind {
                if asyncs.contains(v) && err.is_none() {
                    err = Some(Error::new(e.span, format!("`{}` is an async function: call it (`{}(...)` starts it and gives a Task; `await` the task for its result). It can't be used as a value", v, v)));
                }
            }
        });
        crate::consts::walk_block(&mut f.body, &mut |e| {
            if let ExprKind::Var(v) = &mut e.kind {
                if let Some(real) = v.strip_prefix("#asyncfn:") {
                    *v = real.to_string();
                }
            }
        });
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
