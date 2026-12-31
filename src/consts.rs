//! `const NAME = expr` (roadmap #22a): values computed once, at compile time.
//!
//! The parser keeps each constant as a zero-argument function. Here every use of a constant
//! becomes a call, the program is type-checked, each constant is evaluated by the interpreter,
//! and the calls are replaced by the resulting value written as a literal (lists, maps, sets and
//! constructors included). So `const SQUARES = [i * i for ...]`-style tables cost nothing at run
//! time, in every engine. A constant can use functions and other constants, but not the outside
//! world (there is no `sys` at compile time) and must be data (not a function).

use crate::ast::*;
use crate::error::Error;
use std::collections::{HashMap, HashSet};

/// Every expression inside `e` and itself, innermost first.
pub fn walk(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match &mut e.kind {
        ExprKind::List(xs) => xs.iter_mut().for_each(|x| walk(x, f)),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            walk(a, f);
            walk(b, f);
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => walk(a, f),
        ExprKind::Call(g, args) => {
            walk(g, f);
            args.iter_mut().for_each(|x| walk(x, f));
        }
        ExprKind::CallNamed(g, args) => {
            walk(g, f);
            args.iter_mut().for_each(|(_, x)| walk(x, f));
        }
        ExprKind::With(a, fs) => {
            walk(a, f);
            fs.iter_mut().for_each(|(_, x)| walk(x, f));
        }
        ExprKind::If(arms, els) => {
            for (c, b) in arms {
                walk(c, f);
                block(b, f);
            }
            if let Some(b) = els {
                block(b, f);
            }
        }
        ExprKind::Match(x, arms) => {
            walk(x, f);
            arms.iter_mut().for_each(|a| block(&mut a.body, f));
        }
        ExprKind::Lambda(_, b) => walk(b, f),
        ExprKind::Map(kvs) => kvs.iter_mut().for_each(|(k, v)| {
            walk(k, f);
            walk(v, f);
        }),
        _ => {}
    }
    f(e);
}

/// Every expression in a block, innermost first (as `walk` does).
pub fn walk_block(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    block(b, f)
}

fn block(b: &mut Block, f: &mut dyn FnMut(&mut Expr)) {
    for s in b {
        match s {
            Stmt::Let { value, .. } => walk(value, f),
            Stmt::Assign { index, value, .. } => {
                if let Some(i) = index {
                    walk(i, f);
                }
                walk(value, f);
            }
            Stmt::While { cond, body, .. } => {
                walk(cond, f);
                block(body, f);
            }
            Stmt::For { iter, body, .. } => {
                walk(iter, f);
                block(body, f);
            }
            Stmt::Return { value: Some(v), .. } => walk(v, f),
            Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => walk(e, f),
        }
    }
}

fn each_fn(prog: &mut Program, f: &mut dyn FnMut(&mut Expr)) {
    for it in &mut prog.items {
        if let Item::Fn(d) = it {
            block(&mut d.body, f);
        }
    }
}

/// Uses of constants become calls (before checking), so the checker types them like functions.
pub fn calls(prog: &mut Program, consts: &HashSet<String>) {
    each_fn(prog, &mut |e| {
        if let ExprKind::Var(n) = &e.kind {
            if consts.contains(n) {
                let v = e.clone();
                e.kind = ExprKind::Call(Box::new(v), vec![]);
            }
        }
    });
}

fn literal(v: &crate::interp::Value, sp: Span) -> Result<Expr, String> {
    use crate::interp::Value;
    let mk = |kind| Expr { kind, span: sp };
    Ok(match v {
        Value::Int(i) => mk(ExprKind::Int(*i)),
        Value::Float(x) => mk(ExprKind::Float(*x)),
        Value::Bool(b) => mk(ExprKind::Bool(*b)),
        Value::Str(s) => mk(ExprKind::Str(s.to_string())),
        Value::Unit => mk(ExprKind::Unit),
        Value::List(xs) => mk(ExprKind::List(xs.iter().map(|x| literal(x, sp)).collect::<Result<_, _>>()?)),
        Value::Map(t) => mk(ExprKind::Map(t.iter().map(|(k, x)| Ok((literal(k, sp)?, literal(x, sp)?))).collect::<Result<_, String>>()?)),
        Value::Set(t) => {
            let elems = t.iter().map(|(k, _)| literal(k, sp)).collect::<Result<Vec<_>, _>>()?;
            mk(ExprKind::Call(Box::new(mk(ExprKind::Var("set".into()))), vec![mk(ExprKind::List(elems))]))
        }
        Value::Ctor(n, xs) if xs.is_empty() => mk(ExprKind::Var(n.to_string())),
        Value::Ctor(n, xs) => mk(ExprKind::Call(Box::new(mk(ExprKind::Var(n.to_string()))), xs.iter().map(|x| literal(x, sp)).collect::<Result<_, _>>()?)),
        _ => return Err("a constant must be data (numbers, strings, lists, maps, sets, records), not a function or a capability".into()),
    })
}

/// Evaluate the constants of a completed program and put their values in place. The errors: every
/// type error, or the one constant that couldn't be computed.
pub fn fold(prog: &mut Program, consts: &HashSet<String>) -> Result<(), Vec<Error>> {
    if consts.is_empty() {
        return Ok(());
    }
    let checked = crate::types::check(prog).map_err(|e| crate::every::all(prog, e))?;
    let mut values: HashMap<String, Expr> = HashMap::new();
    // (the interpreter runs everything as written but contracts)
    let snapshot = if checked.info.contracts { crate::records::desugar(prog, &checked.info) } else { prog.clone() };
    let mut it = crate::interp::Interp::new(&snapshot);
    for item in &snapshot.items {
        let Item::Fn(f) = item else { continue };
        if !consts.contains(&f.name) {
            continue;
        }
        let call = Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var(f.name.clone()), span: f.span }), vec![]), span: f.span };
        crate::interp::capture_output(true);
        crate::interp::const_budget(true);
        let r = it.eval_expr(&call);
        crate::interp::const_budget(false);
        let printed = crate::interp::take_output();
        crate::interp::capture_output(false);
        let v = r.map_err(|e| Error::new(e.span, format!("while computing `{}` at compile time: {}", f.name, e.msg))).map_err(|e| vec![e])?;
        if !printed.is_empty() {
            return Err(vec![Error::new(f.span, format!("`{}` prints while it's computed: constants are computed at compile time, so they can't print", f.name))]);
        }
        values.insert(f.name.clone(), literal(&v, f.span).map_err(|m| Error::new(f.span, format!("`{}`: {}", f.name, m))).map_err(|e| vec![e])?);
    }
    each_fn(prog, &mut |e| {
        if let ExprKind::Call(g, args) = &e.kind {
            if let (ExprKind::Var(n), true) = (&g.kind, args.is_empty()) {
                if let Some(v) = values.get(n) {
                    let sp = e.span;
                    *e = v.clone();
                    e.span = sp;
                }
            }
        }
    });
    prog.items.retain(|i| !matches!(i, Item::Fn(f) if consts.contains(&f.name)));
    Ok(())
}
