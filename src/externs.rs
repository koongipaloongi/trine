//! C functions that take pointers (36b) and `unsafe:` blocks (36c).
//!
//! An extern function whose signature has a `Str`, a `List[Int]` (bytes), a `var` parameter or a
//! string result hands C a pointer into Trine's memory (or reads one from C), and C can write
//! anywhere through it. Such a call is allowed only inside an `unsafe:` block, so the places where
//! Trine's guarantees rest on C code are marked, easy to find (`trine caps` lists the functions
//! that contain one) and few.
//!
//! A `var` parameter (`dest: var List[Int]`, `n: var Int`) is written by the C function. The call
//! must name a variable there, and it reads like an assignment to it:
//!
//! ```text
//! unsafe:
//!   let rc = compress(out, out_len, data, len(data))   # out, out_len: `var`s, updated
//! ```
//!
//! The extern function itself gives back `(result, new value of each var)`; this pass rewrites
//! each call to assign the new values (`match compress(...): (#r, #v0, #v1) => out = #v0 ...`).

use crate::ast::*;
use crate::error::Error;
use std::collections::HashMap;

/// The statement the parser puts first in an `unsafe:` block
pub const UNSAFE: &str = "#unsafe";

struct Ext {
    pointers: bool,
    /// positions of the `var` parameters
    vars: Vec<usize>,
}

fn is_mark(s: &Stmt) -> bool {
    matches!(s, Stmt::Expr(Expr { kind: ExprKind::Call(f, a), .. }) if a.is_empty() && matches!(&f.kind, ExprKind::Var(n) if n == UNSAFE))
}

/// The functions with an `unsafe:` block (for `trine caps`), from the last program loaded
static UNSAFE_FNS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn unsafe_functions() -> Vec<String> {
    UNSAFE_FNS.lock().unwrap().clone()
}

pub fn desugar(prog: &mut Program) -> Result<(), Error> {
    UNSAFE_FNS.lock().unwrap().clear();
    let mut exts: HashMap<String, Ext> = HashMap::new();
    for it in &prog.items {
        let Item::Fn(f) = it else { continue };
        if !matches!(f.origin, FnOrigin::Extern { .. }) {
            continue;
        }
        let sig = match f.body.first() {
            Some(Stmt::Expr(Expr { kind: ExprKind::Call(_, a), .. })) => match a.first().map(|x| &x.kind) {
                Some(ExprKind::Str(s)) => s.clone(),
                _ => continue,
            },
            _ => continue,
        };
        let Some(s) = crate::ffi::parse_sig(&sig) else { continue };
        let vars = s.params.iter().enumerate().filter(|(_, l)| matches!(l, b'Y' | b'P')).map(|(i, _)| i).collect();
        exts.insert(f.name.clone(), Ext { pointers: crate::ffi::takes_pointers(s.params, s.ret), vars });
    }
    let mut n = 0usize;
    for it in &mut prog.items {
        let Item::Fn(f) = it else { continue };
        if matches!(f.origin, FnOrigin::Extern { .. }) {
            continue;
        }
        let mut w = Walk { exts: &exts, unsafe_depth: 0, n: &mut n, saw_unsafe: false };
        w.block(&mut f.body)?;
        if w.saw_unsafe {
            UNSAFE_FNS.lock().unwrap().push(f.name.clone());
        }
    }
    Ok(())
}

struct Walk<'a> {
    exts: &'a HashMap<String, Ext>,
    unsafe_depth: usize,
    n: &'a mut usize,
    saw_unsafe: bool,
}

impl Walk<'_> {
    fn block(&mut self, b: &mut Block) -> Result<(), Error> {
        for s in b.iter_mut() {
            match s {
                Stmt::Let { value, .. } => self.expr(value)?,
                Stmt::Assign { index, value, .. } => {
                    if let Some(i) = index {
                        self.expr(i)?;
                    }
                    self.expr(value)?;
                }
                Stmt::While { cond, body, .. } => {
                    self.expr(cond)?;
                    self.block(body)?;
                }
                Stmt::For { iter, body, .. } => {
                    self.expr(iter)?;
                    self.block(body)?;
                }
                Stmt::Return { value: Some(v), .. } => self.expr(v)?,
                Stmt::Expr(e) => self.expr(e)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn expr(&mut self, e: &mut Expr) -> Result<(), Error> {
        let sp = e.span;
        match &mut e.kind {
            ExprKind::Match(sc, arms) => {
                self.expr(sc)?;
                for a in arms.iter_mut() {
                    // an `unsafe:` block: its marker goes, its calls may take pointers
                    let is_unsafe = a.body.first().map_or(false, is_mark);
                    if is_unsafe {
                        a.body.remove(0);
                        self.unsafe_depth += 1;
                        self.saw_unsafe = true;
                    }
                    let r = self.block(&mut a.body);
                    if is_unsafe {
                        self.unsafe_depth -= 1;
                    }
                    r?;
                }
            }
            ExprKind::Var(v) => {
                if let Some(x) = self.exts.get(v.as_str()) {
                    if x.pointers {
                        return Err(Error::new(sp, format!("`{}` passes pointers to C: call it (inside an `unsafe:` block) rather than using it as a value", v)).kind("type error"));
                    }
                }
            }
            ExprKind::Call(callee, args) => {
                for a in args.iter_mut() {
                    self.expr(a)?;
                }
                let ExprKind::Var(name) = &callee.kind else {
                    self.expr(callee)?;
                    return Ok(());
                };
                let Some(x) = self.exts.get(name.as_str()) else { return Ok(()) };
                if x.pointers && self.unsafe_depth == 0 {
                    return Err(Error::new(sp, format!("`{}` hands C pointers into Trine's memory (strings, byte lists or `var` parameters), and C can write anywhere through them: call it inside an `unsafe:` block", name)).kind("type error"));
                }
                if x.vars.is_empty() {
                    return Ok(());
                }
                // `f(a, out, n)` with var parameters out, n: the call, then the new values
                let mut targets = Vec::new();
                for &i in &x.vars {
                    match args.get(i).map(|a| &a.kind) {
                        Some(ExprKind::Var(v)) => targets.push(v.clone()),
                        _ => {
                            let at = args.get(i).map_or(sp, |a| a.span);
                            return Err(Error::new(at, format!("argument {} of `{}` is a `var` parameter (C writes it): pass a `var` variable", i + 1, name)).kind("type error"));
                        }
                    }
                }
                let k = *self.n;
                *self.n += 1;
                let r = format!("#xr{}", k);
                let vs: Vec<String> = (0..targets.len()).map(|j| format!("#xv{}_{}", k, j)).collect();
                let mut pats = vec![Pattern::Bind(r.clone())];
                pats.extend(vs.iter().map(|v| Pattern::Bind(v.clone())));
                let tuple = crate::parser::tuple_name(pats.len());
                let mut body: Vec<Stmt> = targets.iter().zip(&vs).map(|(t, v)| Stmt::Assign { target: t.clone(), index: None, value: Expr { kind: ExprKind::Var(v.clone()), span: sp }, span: sp }).collect();
                body.push(Stmt::Expr(Expr { kind: ExprKind::Var(r), span: sp }));
                let call = Expr { kind: std::mem::replace(&mut e.kind, ExprKind::Unit), span: sp };
                e.kind = ExprKind::Match(Box::new(call), vec![Arm { pattern: Pattern::Ctor(tuple, pats, sp), body, span: sp }]);
            }
            ExprKind::List(xs) => {
                for x in xs.iter_mut() {
                    self.expr(x)?;
                }
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) | ExprKind::Lambda(_, a) => self.expr(a)?,
            ExprKind::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.expr(k)?;
                    self.expr(v)?;
                }
            }
            ExprKind::With(a, fs) => {
                self.expr(a)?;
                for (_, v) in fs.iter_mut() {
                    self.expr(v)?;
                }
            }
            ExprKind::CallNamed(c, args) => {
                self.expr(c)?;
                for (_, v) in args.iter_mut() {
                    self.expr(v)?;
                }
            }
            ExprKind::If(bs, els) => {
                for (c, b) in bs.iter_mut() {
                    self.expr(c)?;
                    self.block(b)?;
                }
                if let Some(b) = els {
                    self.block(b)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
