//! Records (roadmap #16): constructors with named fields.
//!
//! ```text
//! type Point = Point(x: Float, y: Float)
//! let p = Point(x: 1.0, y: 2.0)        # named arguments, any order
//! p.x                                  # field access
//! p.with(y: 5.0)                       # copy with fields replaced (in place when p is unique)
//! match s: Circle(r: radius) => ...    # named patterns; unnamed fields are `_`
//! ```
//!
//! Two passes keep the rest of the compiler unchanged:
//! 1. `resolve_names` (at parse time, syntactic): named arguments and named patterns become
//!    positional, using the constructor declarations.
//! 2. `desugar` (after type checking): `p.x` and `p.with(..)` become `match` expressions, using the
//!    record type the checker resolved for each. Every engine therefore runs plain matches, and
//!    drop-reuse turns `p = p.with(..)` into an in-place update when `p` is unique. In
//!    `r.with(f: e)`, `e` is evaluated before `r` (as in Rust's `S { f: e, ..r }`).

use crate::ast::*;
use crate::error::Error;
use crate::types::TypeInfo;
use std::collections::HashMap;

type Fields = HashMap<String, Vec<String>>; // constructor -> field names (empty if unnamed)

fn walk_block(b: &mut Block, f: &mut dyn FnMut(&mut Expr) -> Result<(), Error>, p: &mut dyn FnMut(&mut Pattern) -> Result<(), Error>) -> Result<(), Error> {
    for s in b.iter_mut() {
        match s {
            Stmt::Let { value, .. } => walk(value, f, p)?,
            Stmt::Assign { index, value, .. } => {
                if let Some(i) = index {
                    walk(i, f, p)?;
                }
                walk(value, f, p)?;
            }
            Stmt::While { cond, body, .. } => {
                walk(cond, f, p)?;
                walk_block(body, f, p)?;
            }
            Stmt::For { iter, body, .. } => {
                walk(iter, f, p)?;
                walk_block(body, f, p)?;
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    walk(v, f, p)?;
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => walk(e, f, p)?,
        }
    }
    Ok(())
}

/// Post-order: children first, then `f` on the expression itself.
fn walk(e: &mut Expr, f: &mut dyn FnMut(&mut Expr) -> Result<(), Error>, p: &mut dyn FnMut(&mut Pattern) -> Result<(), Error>) -> Result<(), Error> {
    match &mut e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Var(_) => {}
        ExprKind::List(xs) => {
            for x in xs {
                walk(x, f, p)?;
            }
        }
        ExprKind::Map(ps) => {
            for (k, v) in ps {
                walk(k, f, p)?;
                walk(v, f, p)?;
            }
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            walk(a, f, p)?;
            walk(b, f, p)?;
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => walk(a, f, p)?,
        ExprKind::Call(c, args) => {
            walk(c, f, p)?;
            for a in args {
                walk(a, f, p)?;
            }
        }
        ExprKind::CallNamed(c, args) => {
            walk(c, f, p)?;
            for (_, a) in args {
                walk(a, f, p)?;
            }
        }
        ExprKind::With(r, ups) => {
            walk(r, f, p)?;
            for (_, u) in ups {
                walk(u, f, p)?;
            }
        }
        ExprKind::If(branches, el) => {
            for (c, b) in branches {
                walk(c, f, p)?;
                walk_block(b, f, p)?;
            }
            if let Some(b) = el {
                walk_block(b, f, p)?;
            }
        }
        ExprKind::Match(s, arms) => {
            walk(s, f, p)?;
            for a in arms {
                walk_pat(&mut a.pattern, p)?;
                walk_block(&mut a.body, f, p)?;
            }
        }
        ExprKind::Lambda(_, body) => walk(body, f, p)?,
    }
    f(e)
}

fn walk_pat(pat: &mut Pattern, p: &mut dyn FnMut(&mut Pattern) -> Result<(), Error>) -> Result<(), Error> {
    match pat {
        Pattern::Ctor(_, subs, _) => {
            for s in subs {
                walk_pat(s, p)?;
            }
        }
        Pattern::CtorNamed(_, subs, _) => {
            for (_, s) in subs {
                walk_pat(s, p)?;
            }
        }
        _ => {}
    }
    p(pat)
}

fn for_each_body(prog: &mut Program, f: &mut dyn FnMut(&mut Expr) -> Result<(), Error>, p: &mut dyn FnMut(&mut Pattern) -> Result<(), Error>) -> Result<(), Error> {
    for it in prog.items.iter_mut() {
        if let Item::Fn(fd) = it {
            walk_block(&mut fd.body, f, p)?;
        }
    }
    Ok(())
}

fn fields_of(prog: &Program) -> Fields {
    let mut m = Fields::new();
    for it in &prog.items {
        if let Item::Type(td) = it {
            for v in &td.variants {
                m.insert(v.name.clone(), v.names.clone());
            }
        }
    }
    m
}

/// Named arguments and named patterns become positional (parse time).
pub fn resolve_names(prog: &mut Program) -> Result<(), Error> {
    let fields = fields_of(prog);
    let fields2 = fields.clone();
    let mut on_expr = |e: &mut Expr| -> Result<(), Error> {
        let ExprKind::CallNamed(callee, args) = &mut e.kind else { return Ok(()) };
        let ctor = match &callee.kind {
            ExprKind::Var(n) if fields.contains_key(n) => n.clone(),
            _ => return Err(Error::new(e.span, "named arguments (`name: value`) are only for constructors with named fields")),
        };
        let names = &fields[&ctor];
        if names.is_empty() {
            return Err(Error::new(e.span, format!("`{}` has no field names; pass its fields by position", ctor)));
        }
        let mut slots: Vec<Option<Expr>> = vec![None; names.len()];
        for (i, (name, a)) in std::mem::take(args).into_iter().enumerate() {
            let k = match &name {
                None if i < names.len() => i,
                None => return Err(Error::new(a.span, format!("`{}` takes {} field(s)", ctor, names.len()))),
                Some(n) => match names.iter().position(|x| x == n) {
                    Some(k) => k,
                    None => return Err(Error::new(a.span, format!("`{}` has no field `{}` (fields: {})", ctor, n, names.join(", ")))),
                },
            };
            if slots[k].is_some() {
                return Err(Error::new(a.span, format!("field `{}` of `{}` is given twice", names[k], ctor)));
            }
            slots[k] = Some(a);
        }
        let missing: Vec<&str> = names.iter().zip(&slots).filter(|(_, s)| s.is_none()).map(|(n, _)| n.as_str()).collect();
        if !missing.is_empty() {
            return Err(Error::new(e.span, format!("missing field(s) {} in `{}(...)`", missing.iter().map(|m| format!("`{}`", m)).collect::<Vec<_>>().join(", "), ctor)));
        }
        let callee = std::mem::replace(callee, Box::new(Expr { kind: ExprKind::Unit, span: e.span }));
        e.kind = ExprKind::Call(callee, slots.into_iter().map(Option::unwrap).collect());
        Ok(())
    };
    let mut on_pat = |p: &mut Pattern| -> Result<(), Error> {
        let Pattern::CtorNamed(ctor, subs, sp) = p else { return Ok(()) };
        let Some(names) = fields2.get(ctor.as_str()) else { return Ok(()) }; // unknown: the checker reports it
        if names.is_empty() {
            return Err(Error::new(*sp, format!("`{}` has no field names; match its fields by position", ctor)));
        }
        let mut pats = vec![Pattern::Wildcard; names.len()];
        for (n, sub) in std::mem::take(subs) {
            match names.iter().position(|x| *x == n) {
                Some(k) => pats[k] = sub,
                None => return Err(Error::new(*sp, format!("`{}` has no field `{}` (fields: {})", ctor, n, names.join(", ")))),
            }
        }
        *p = Pattern::Ctor(ctor.clone(), pats, *sp);
        Ok(())
    };
    for_each_body(prog, &mut on_expr, &mut on_pat)
}

/// `p.x` and `p.with(..)` become matches over the record type the checker resolved.
pub fn desugar(prog: &Program, ti: &TypeInfo) -> Program {
    if !ti.needs_lowering() {
        return prog.clone();
    }
    let mut d = De { ti, variants: HashMap::new(), fields: fields_of(prog), fresh: 0, subs: vec![], exit: vec![] };
    for it in &prog.items {
        if let Item::Type(td) = it {
            d.variants.insert(td.name.clone(), td.variants.iter().map(|v| v.name.clone()).collect());
        }
    }
    let mut out = prog.clone();
    for (it, orig) in out.items.iter_mut().zip(&prog.items) {
        if let (Item::Fn(f), Item::Fn(o)) = (it, orig) {
            if o.contracts.is_empty() {
                f.body = d.block(&o.body);
            } else {
                f.body = d.with_contracts(&o.body, o, &mut o.params.iter().map(|p| p.name.clone()).collect());
                f.contracts.clear();
            }
        }
    }
    out
}

struct De<'a> {
    ti: &'a TypeInfo,
    variants: HashMap<String, Vec<String>>, // record type -> constructors
    fields: Fields,
    fresh: usize,
    /// inside `p.with(..)` taken apart first: (p, its record type, binder prefix) — `p.f` reads
    /// the binder `<prefix>_f`
    subs: Vec<(String, String, String)>,
    /// in a function with an `ensures`: what to check before leaving it (contracts.rs)
    exit: Block,
}

impl De<'_> {
    /// The body of a function with contracts (K1): the checks in place of the hidden calls, and
    /// each way out through the `ensures`. `bound`: the parameters, and the names their tuples are
    /// taken apart into on the way to the contracts.
    fn with_contracts(&mut self, b: &Block, f: &FnDef, bound: &mut Vec<String>) -> Block {
        use crate::contracts::{as_marker, Checks};
        let Some(at) = b.iter().position(|s| as_marker(s).is_some()) else {
            // `let`s, then the `match` that takes the next tuple apart
            let (last, before) = b.split_last().expect("the contracts are further in");
            let mut out = self.block(&before.to_vec());
            bound.extend(before.iter().filter_map(|s| if let Stmt::Let { name, .. } = s { Some(name.clone()) } else { None }));
            let Stmt::Expr(Expr { kind: ExprKind::Match(x, arms), span }) = last else { unreachable!("the contracts are further in") };
            crate::contracts::pattern_names(&arms[0].pattern, &mut |n| bound.push(n.to_string()));
            let arm = Arm { pattern: arms[0].pattern.clone(), body: self.with_contracts(&arms[0].body, f, bound), span: arms[0].span };
            out.push(Stmt::Expr(Expr { kind: ExprKind::Match(Box::new(self.expr(x)), vec![arm]), span: *span }));
            return out;
        };
        let mut out: Block = Vec::new();
        for s in &b[..at] {
            if let Stmt::Let { name, .. } = s {
                bound.push(name.clone());
            }
            self.stmt(s, &mut out);
        }
        let rest = &b[at + f.contracts.len()..];
        let mut checks = Checks::new(&f.name, bound, rest);
        for (s, c) in b[at..].iter().zip(&f.contracts) {
            let (_, cond, message) = as_marker(s).expect("one hidden call for each contract");
            let (cond, message) = (self.expr(cond), self.expr(message));
            checks.add(c, cond, message);
        }
        let (entry, mut exit) = checks.finish();
        out.extend(entry);
        // the functions the `ensures` use: where they are checked, the body may have its own names
        let outside = crate::contracts::outside_names(&exit, bound);
        crate::hygiene::mark_free(&mut exit, &outside);
        self.exit = exit;
        if self.exit.is_empty() {
            for s in rest {
                self.stmt(s, &mut out);
            }
            return out;
        }
        let (last, before) = rest.split_last().expect("the parser wants a body after the contracts");
        for s in before {
            self.stmt(s, &mut out);
        }
        let unit = |span| Expr { kind: ExprKind::Unit, span };
        match last {
            Stmt::Expr(e) => {
                let v = self.expr(e);
                out.extend(self.leave(v));
            }
            Stmt::Return { .. } => self.stmt(last, &mut out),
            _ => {
                self.stmt(last, &mut out);
                out.extend(self.leave(unit(f.span)));
            }
        }
        self.exit = vec![];
        crate::hygiene::protect(&mut out, &outside);
        out
    }

    /// `v` checked by the `ensures`, then given as a block's value.
    fn leave(&mut self, v: Expr) -> Block {
        let span = v.span;
        let r = self.name("r");
        let var = |n: &str| Expr { kind: ExprKind::Var(n.to_string()), span };
        // `result` is `r` itself: another name for it would be another reference to count
        let check = crate::contracts::result_from(&self.exit, &r).unwrap_or_else(|| {
            let mut check = vec![Stmt::Let { name: crate::contracts::RESULT.into(), mutable: false, ty: None, value: var(&r), span }];
            check.extend(self.exit.iter().cloned());
            check
        });
        let arm = Arm { pattern: Pattern::Wildcard, body: check, span };
        vec![
            Stmt::Let { name: r.clone(), mutable: false, ty: None, value: v, span },
            Stmt::Expr(Expr { kind: ExprKind::Match(Box::new(Expr { kind: ExprKind::Unit, span }), vec![arm]), span }),
            Stmt::Expr(var(&r)),
        ]
    }

    /// `return v`, through the `ensures` if there are any
    fn leave_early(&mut self, v: Expr, span: Span) -> Block {
        let mut out = self.leave(v);
        let Some(Stmt::Expr(r)) = out.pop() else { unreachable!("the value") };
        out.push(Stmt::Return { value: Some(r), span });
        out
    }

    fn block(&mut self, b: &Block) -> Block {
        let mut out = Vec::with_capacity(b.len());
        for s in b {
            self.stmt(s, &mut out);
        }
        out
    }

    fn stmt(&mut self, s: &Stmt, out: &mut Block) {
        if let (Stmt::Return { value, span }, false) = (s, self.exit.is_empty()) {
            let v = value.as_ref().map_or(Expr { kind: ExprKind::Unit, span: *span }, |v| self.expr(v));
            out.extend(self.leave_early(v, *span));
            return;
        }
        let new = match s {
                Stmt::Let { name, mutable, ty, value, span } => Stmt::Let { name: name.clone(), mutable: *mutable, ty: ty.clone(), value: self.expr(value), span: *span },
                Stmt::Assign { target, index, value, span } => Stmt::Assign { target: target.clone(), index: index.as_ref().map(|i| self.expr(i)), value: self.expr(value), span: *span },
                Stmt::While { cond, body, span } => Stmt::While { cond: self.expr(cond), body: self.block(body), span: *span },
                Stmt::For { var, iter, body, span } => {
                    // `for k in m` over a Map iterates its keys, over a Set its elements
                    let it = self.expr(iter);
                    let it = match self.ti.iters.get(&crate::types::addr(iter)) {
                        Some(f) => Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var((*f).into()), span: iter.span }), vec![it]), span: iter.span },
                        None => it,
                    };
                    Stmt::For { var: var.clone(), iter: it, body: self.block(body), span: *span }
                }
                Stmt::Return { value, span } => Stmt::Return { value: value.as_ref().map(|v| self.expr(v)), span: *span },
                Stmt::Break { span } => Stmt::Break { span: *span },
                Stmt::Continue { span } => Stmt::Continue { span: *span },
                Stmt::Expr(e) => Stmt::Expr(self.expr(e)),
        };
        out.push(new);
    }

    fn name(&mut self, base: &str) -> String {
        self.fresh += 1;
        format!("${}{}", base, self.fresh)
    }

    fn expr(&mut self, e: &Expr) -> Expr {
        let sp = e.span;
        let b = |x: Expr| Box::new(x);
        let kind = match &e.kind {
            ExprKind::Field(..) => return self.field(e),
            ExprKind::With(..) => return self.with(e),
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Var(_) => e.kind.clone(),
            ExprKind::List(xs) => ExprKind::List(xs.iter().map(|x| self.expr(x)).collect()),
            ExprKind::Map(ps) => ExprKind::Map(ps.iter().map(|(k, v)| (self.expr(k), self.expr(v))).collect()),
            ExprKind::Binary(BinOp::Mul, x, y) if self.ti.repeats.contains_key(&crate::types::addr(e)) => return self.repeat(e, x, y),
            ExprKind::Binary(BinOp::FloorDiv, x, y) => ExprKind::Binary(BinOp::Div, b(self.expr(x)), b(self.expr(y))),
            ExprKind::Binary(op, x, y) => ExprKind::Binary(*op, b(self.expr(x)), b(self.expr(y))),
            ExprKind::Unary(op, x) => ExprKind::Unary(*op, b(self.expr(x))),
            ExprKind::Try(x) if !self.exit.is_empty() => {
                // `e?` leaves the function too: `match e: Some(v) => v; None => return None`
                let some = self.ti.tries.get(&crate::types::addr(e)).map_or("Some", |c| *c);
                let var = |n: &str| Expr { kind: ExprKind::Var(n.to_string()), span: sp };
                let x = self.expr(x);
                let (v, w) = (self.name("v"), self.name("e"));
                let (fail, value) = if some == "Ok" {
                    (Pattern::Ctor("Err".into(), vec![Pattern::Bind(w.clone())], sp), Expr { kind: ExprKind::Call(b(var("Err")), vec![var(&w)]), span: sp })
                } else {
                    (Pattern::Ctor("None".into(), vec![], sp), var("None"))
                };
                let out = self.leave_early(value, sp);
                ExprKind::Match(
                    b(x),
                    vec![
                        Arm { pattern: Pattern::Ctor(some.into(), vec![Pattern::Bind(v.clone())], sp), body: vec![Stmt::Expr(var(&v))], span: sp },
                        Arm { pattern: fail, body: out, span: sp },
                    ],
                )
            }
            ExprKind::Try(x) => ExprKind::Try(b(self.expr(x))),
            // `p[1]` of a tuple: `match p: (_, #x) => #x`
            ExprKind::Index(x, _) if self.ti.tuple_parts.contains_key(&crate::types::addr(e)) => {
                let (n, k) = self.ti.tuple_parts[&crate::types::addr(e)];
                let part = self.name("p");
                let pats = (0..n).map(|i| if i == k { Pattern::Bind(part.clone()) } else { Pattern::Wildcard }).collect();
                let body = vec![Stmt::Expr(Expr { kind: ExprKind::Var(part), span: sp })];
                ExprKind::Match(b(self.expr(x)), vec![Arm { pattern: Pattern::Ctor(format!("#T{}", n), pats, sp), body, span: sp }])
            }
            ExprKind::Index(x, y) => ExprKind::Index(b(self.expr(x)), b(self.expr(y))),
            ExprKind::Call(c, args) => ExprKind::Call(b(self.expr(c)), args.iter().map(|a| self.expr(a)).collect()),
            ExprKind::CallNamed(..) => unreachable!("named arguments are resolved at parse time"),
            ExprKind::If(brs, el) => ExprKind::If(brs.iter().map(|(c, bl)| (self.expr(c), self.block(bl))).collect(), el.as_ref().map(|bl| self.block(bl))),
            ExprKind::Match(s, arms) => ExprKind::Match(
                b(self.expr(s)),
                arms.iter().map(|a| Arm { pattern: a.pattern.clone(), body: self.block(&a.body), span: a.span }).collect(),
            ),
            ExprKind::Lambda(ps, body) => {
                // (`?` in a lambda leaves the lambda, not the function)
                let exit = std::mem::take(&mut self.exit);
                let body = self.expr(body);
                self.exit = exit;
                ExprKind::Lambda(ps.clone(), b(body))
            }
        };
        Expr { kind, span: sp }
    }

    /// `x * n` for a Str or List x, with pushes (in place in every engine): a List's elements are
    /// pushed n times; a Str's copies are pushed onto a list, then joined
    fn repeat(&mut self, e: &Expr, x: &Expr, n: &Expr) -> Expr {
        let sp = e.span;
        let is_str = self.ti.repeats[&crate::types::addr(e)];
        let ex = |k: ExprKind| Expr { kind: k, span: sp };
        let var = |s: &str| ex(ExprKind::Var(s.to_string()));
        let call = |f: &str, a: Vec<Expr>| ex(ExprKind::Call(Box::new(var(f)), a));
        self.fresh += 1;
        let id = self.fresh;
        let (r, k, o, i, y) = (format!("#rep{}r", id), format!("#rep{}k", id), format!("#rep{}o", id), format!("#rep{}i", id), format!("#rep{}y", id));
        let push = |what: Expr| Stmt::Assign { target: o.clone(), index: None, value: call("push", vec![var(&o), what]), span: sp };
        let each = if is_str { vec![push(var(&r))] } else { vec![Stmt::For { var: y.clone(), iter: var(&r), body: vec![push(var(&y))], span: sp }] };
        let result = if is_str { call("join", vec![var(&o), ex(ExprKind::Str(String::new()))]) } else { var(&o) };
        let body = vec![
            Stmt::Let { name: o.clone(), mutable: true, ty: None, value: ex(ExprKind::List(vec![])), span: sp },
            Stmt::For { var: i, iter: call("range", vec![var(&k)]), body: each, span: sp },
            Stmt::Expr(result),
        ];
        let inner = ex(ExprKind::Match(Box::new(self.expr(n)), vec![Arm { pattern: Pattern::Bind(k), body, span: sp }]));
        ex(ExprKind::Match(Box::new(self.expr(x)), vec![Arm { pattern: Pattern::Bind(r), body: vec![Stmt::Expr(inner)], span: sp }]))
    }

    fn adt(&self, e: &Expr) -> String {
        self.ti.records.get(&crate::types::addr(e)).cloned().expect("checker resolved every record access")
    }

    /// `r.f1.f2...fn`: one match with nested patterns through single-constructor records (no
    /// intermediate copies of the inner records).
    fn field(&mut self, e: &Expr) -> Expr {
        let sp = e.span;
        if let ExprKind::Field(r, f) = &e.kind {
            if let ExprKind::Var(n) = &r.kind {
                let adt = self.adt(e);
                if let Some((_, _, tag)) = self.subs.iter().rev().find(|(pv, a, _)| pv == n && *a == adt) {
                    return Expr { kind: ExprKind::Var(format!("{}_{}", tag, f)), span: sp };
                }
            }
        }
        // the chain from the outermost access inwards: [(node, field)]
        let mut chain: Vec<(&Expr, &String)> = Vec::new();
        let mut cur = e;
        while let ExprKind::Field(r, f) = &cur.kind {
            chain.push((cur, f));
            cur = r;
            // only look through records with a single constructor
            if let ExprKind::Field(r2, _) = &cur.kind {
                let adt = self.adt(cur);
                let taken_apart = matches!(&r2.kind, ExprKind::Var(n) if self.subs.iter().any(|(pv, a, _)| pv == n && *a == adt));
                if self.variants[&adt].len() != 1 || taken_apart {
                    break;
                }
            }
        }
        let base = match &chain.last().unwrap().0.kind {
            ExprKind::Field(r, _) => self.expr(r),
            _ => unreachable!(),
        };
        let bind = self.name("f");
        // innermost access (applied to `base`) is the last in `chain`
        let mut sub = Pattern::Bind(bind.clone());
        let levels: Vec<(String, String)> = chain.iter().rev().map(|(n, f)| (self.adt(n), (*f).clone())).collect();
        // build patterns from the outermost field (applied last) inwards, except the base level
        for (adt, f) in levels.iter().skip(1).rev() {
            let v = &self.variants[adt][0];
            let n = self.fields[v].len();
            let idx = self.fields[v].iter().position(|x| x == f).unwrap();
            let pats = (0..n).map(|i| if i == idx { sub.clone() } else { Pattern::Wildcard }).collect();
            sub = Pattern::Ctor(v.clone(), pats, sp);
        }
        let (adt0, f0) = &levels[0];
        let arms = self.variants[adt0]
            .clone()
            .iter()
            .map(|v| {
                let n = self.fields[v].len();
                let idx = self.fields[v].iter().position(|x| x == f0).unwrap();
                let pats = (0..n).map(|i| if i == idx { sub.clone() } else { Pattern::Wildcard }).collect();
                Arm { pattern: Pattern::Ctor(v.clone(), pats, sp), body: vec![Stmt::Expr(Expr { kind: ExprKind::Var(bind.clone()), span: sp })], span: sp }
            })
            .collect();
        Expr { kind: ExprKind::Match(Box::new(base), arms), span: sp }
    }

    fn with(&mut self, e: &Expr) -> Expr {
        let sp = e.span;
        let ExprKind::With(r, ups) = &e.kind else { unreachable!() };
        let adt = self.adt(e);
        let var = |n: &str| Expr { kind: ExprKind::Var(n.to_string()), span: sp };
        let arm = |pattern, body: Expr| Arm { pattern, body: vec![Stmt::Expr(body)], span: sp };
        let ctors = self.variants[&adt].clone();
        let tag = self.name("w");
        let fname = |f: &str| format!("{}_{}", tag, f);

        // `p.with(f: g(p.f))` with p a variable used in the new values only as `p.field`: take p
        // apart first and give the new values its fields. p is then dead, and so are the fields
        // that are replaced: a unique p is rebuilt in place, and so is a unique `p.f` updated
        // with `.with` in turn (nested in-place updates).
        if let ExprKind::Var(pv) = &r.kind {
            let mut used: Vec<String> = Vec::new();
            let mut other = false;
            for (_, u) in ups {
                scan(u, pv, &adt, self.ti, &mut used, &mut other);
            }
            if !other {
                let arms = ctors
                    .iter()
                    .map(|v| {
                        let fs = self.fields[v].clone();
                        let pats = fs
                            .iter()
                            .map(|f| if ups.iter().any(|(u, _)| u == f) && !used.contains(f) { Pattern::Wildcard } else { Pattern::Bind(fname(f)) })
                            .collect();
                        let args = fs
                            .iter()
                            .map(|f| match ups.iter().find(|(u, _)| u == f) {
                                Some((_, u)) => {
                                    self.subs.push((pv.clone(), adt.clone(), tag.clone()));
                                    let u2 = self.expr(u);
                                    self.subs.pop();
                                    u2
                                }
                                None => var(&fname(f)),
                            })
                            .collect();
                        arm(Pattern::Ctor(v.clone(), pats, sp), Expr { kind: ExprKind::Call(Box::new(var(v)), args), span: sp })
                    })
                    .collect();
                return Expr { kind: ExprKind::Match(Box::new(self.expr(r)), arms), span: sp };
            }
        }

        // General case: match u1: $u1 => ... match r: V($a0, _, ..) => V($a0, $u1, ..)
        // The new values are computed first and the record last (as Rust does for
        // `S { x: e, ..base }`), so the record is dead when it is rebuilt.
        let ub: Vec<String> = ups.iter().map(|(f, _)| format!("{}_new_{}", tag, f)).collect();
        let arms = ctors
            .iter()
            .map(|v| {
                let fs = self.fields[v].clone();
                let pats = fs.iter().map(|f| if ups.iter().any(|(u, _)| u == f) { Pattern::Wildcard } else { Pattern::Bind(fname(f)) }).collect();
                let args = fs
                    .iter()
                    .map(|f| match ups.iter().position(|(u, _)| u == f) {
                        Some(j) => var(&ub[j]),
                        None => var(&fname(f)),
                    })
                    .collect();
                arm(Pattern::Ctor(v.clone(), pats, sp), Expr { kind: ExprKind::Call(Box::new(var(v)), args), span: sp })
            })
            .collect();
        let mut body = Expr { kind: ExprKind::Match(Box::new(self.expr(r)), arms), span: sp };
        for (j, (_, u)) in ups.iter().enumerate().rev() {
            let u2 = self.expr(u);
            body = Expr { kind: ExprKind::Match(Box::new(u2), vec![arm(Pattern::Bind(ub[j].clone()), body)]), span: sp };
        }
        body
    }
}

/// Uses of variable `pv` inside `e`: fields read as `pv.f` (of record type `adt`) go to `used`;
/// any other use (or a rebinding of the name) sets `other`.
fn scan(e: &Expr, pv: &str, adt: &str, ti: &TypeInfo, used: &mut Vec<String>, other: &mut bool) {
    match &e.kind {
        ExprKind::Field(r, f) if matches!(&r.kind, ExprKind::Var(n) if n == pv) && ti.records.get(&crate::types::addr(e)).map_or(false, |a| a == adt) => {
            if !used.contains(f) {
                used.push(f.clone());
            }
        }
        ExprKind::Var(n) if n == pv => *other = true,
        // shadowing or anything with blocks: keep it simple and use the general form
        ExprKind::Lambda(..) | ExprKind::Match(..) | ExprKind::If(..) => {
            let mut names = Vec::new();
            names_in(e, &mut names);
            if names.iter().any(|n| n == pv) {
                *other = true;
            }
        }
        ExprKind::List(xs) => xs.iter().for_each(|x| scan(x, pv, adt, ti, used, other)),
        ExprKind::Map(ps) => ps.iter().for_each(|(k, v)| {
            scan(k, pv, adt, ti, used, other);
            scan(v, pv, adt, ti, used, other);
        }),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            scan(a, pv, adt, ti, used, other);
            scan(b, pv, adt, ti, used, other);
        }
        ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => scan(a, pv, adt, ti, used, other),
        ExprKind::Call(c, args) => {
            scan(c, pv, adt, ti, used, other);
            args.iter().for_each(|a| scan(a, pv, adt, ti, used, other));
        }
        ExprKind::With(r, ups) => {
            scan(r, pv, adt, ti, used, other);
            ups.iter().for_each(|(_, u)| scan(u, pv, adt, ti, used, other));
        }
        _ => {}
    }
}

fn names_in(e: &Expr, out: &mut Vec<String>) {
    out.extend(crate::graph::free_names_expr(e));
}

