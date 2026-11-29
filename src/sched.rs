//! Bet 3: schedules. Performance decisions live in a separate file and can never change results.
//!
//! ```text
//! # matmul.sched
//! matmul:
//!   layout b: transposed     # rows (default) | flat | transposed
//!   order i j t              # any permutation of the loop variables
//!   tile i 32, j 64          # block the output
//!   vectorize j 4            # SIMD across j (must be the innermost loop)
//! ```
//!
//! A schedule applies to the first `grid(n, m, fn(i, j) => ...)` in the named function. Why results
//! can't change:
//! 1. **Only pure, total kernels are accepted.** The body may use Float literals, captured Float
//!    values, loop variables as indices into captured lists (`a[i][t]`, `v[j]`), and `+ - * /` and
//!    unary `-` on Floats. No calls, no printing, no Int arithmetic (which could overflow), nothing
//!    that can fail once the indices are in range. Anything else: the schedule is rejected, with the
//!    reason, and the reference code is used.
//! 2. **Only independent work is reordered.** Grid elements are independent by construction. Each
//!    element's reduction `sum(k, init, fn(t) => ...)` always runs `acc = acc + f(t)` for
//!    t = 0, 1, ... in order, from the same `init`, whatever the loop order, tiling or vector width.
//!    Float contraction (FMA) is disabled, so every element is computed with exactly the same
//!    sequence of IEEE operations as the interpreter.
//! 3. **Guarded specialization.** Before the fast path runs, the shapes of all inputs are checked at
//!    run time (every accessed row exists and is long enough). If they aren't, the reference
//!    evaluation runs instead, so even out-of-bounds errors are identical.

use crate::ast::*;
use crate::types::{addr, Repr, TypeInfo};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Rows,
    Flat,
    Transposed,
}

#[derive(Clone, Debug, Default)]
pub struct FnSched {
    pub layout: BTreeMap<String, Layout>,
    pub order: Option<Vec<String>>,
    pub tile: Vec<(String, i64)>,
    pub vectorize: Option<(String, i64)>,
}

#[derive(Clone, Debug, Default)]
pub struct Schedule {
    pub fns: BTreeMap<String, FnSched>,
}

pub fn parse(src: &str) -> Result<Schedule, String> {
    let mut s = Schedule::default();
    let mut cur: Option<String> = None;
    for (n, raw) in src.lines().enumerate() {
        let line = raw.split('#').next().unwrap().trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let err = |m: &str| Err(format!("schedule line {}: {}", n + 1, m));
        if !raw.starts_with(' ') && !raw.starts_with('\t') {
            let name = line.trim().trim_end_matches(':').trim();
            if !line.trim().ends_with(':') || name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return err("expected `function_name:`");
            }
            s.fns.entry(name.to_string()).or_default();
            cur = Some(name.to_string());
            continue;
        }
        let f = match &cur {
            Some(c) => s.fns.get_mut(c).unwrap(),
            None => return err("directive before any `function_name:`"),
        };
        let mut words = line.trim().splitn(2, ' ');
        let dir = words.next().unwrap();
        let rest = words.next().unwrap_or("").trim();
        match dir {
            "layout" => {
                let (v, l) = match rest.split_once(':') {
                    Some(p) => p,
                    None => return err("expected `layout name: rows|flat|transposed`"),
                };
                let l = match l.trim() {
                    "rows" => Layout::Rows,
                    "flat" => Layout::Flat,
                    "transposed" => Layout::Transposed,
                    other => return err(&format!("unknown layout `{}` (rows, flat, transposed)", other)),
                };
                f.layout.insert(v.trim().to_string(), l);
            }
            "order" => f.order = Some(rest.split_whitespace().map(|w| w.to_string()).collect()),
            "tile" => {
                for part in rest.split(',') {
                    let ws: Vec<&str> = part.split_whitespace().collect();
                    match ws.as_slice() {
                        [v, k] => match k.parse::<i64>() {
                            Ok(k) if k >= 1 && k <= 4096 => f.tile.push((v.to_string(), k)),
                            _ => return err("tile sizes must be integers in 1..4096"),
                        },
                        _ => return err("expected `tile var size[, var size]`"),
                    }
                }
            }
            "vectorize" => {
                let ws: Vec<&str> = rest.split_whitespace().collect();
                match ws.as_slice() {
                    [v, k] => match k.parse::<i64>() {
                        Ok(k) if [2, 4, 8].contains(&k) => f.vectorize = Some((v.to_string(), k)),
                        _ => return err("vector width must be 2, 4 or 8"),
                    },
                    _ => return err("expected `vectorize var width`"),
                }
            }
            other => return err(&format!("unknown directive `{}` (layout, order, tile, vectorize)", other)),
        }
    }
    Ok(s)
}

// ---------------- kernels ----------------

#[derive(Clone, Debug)]
pub enum KExpr {
    Lit(f64),
    Var(String),                   // a captured Float value
    M2(String, String, String),    // X[v][w]
    V1(String, String),            // X[v]
    Bin(BinOp, Box<KExpr>, Box<KExpr>),
    Neg(Box<KExpr>),
}

#[derive(Clone, Debug)]
pub enum KOperand {
    IntLit(i64),
    FloatLit(f64),
    Var(String),
}

#[derive(Clone, Debug)]
pub struct Kernel {
    pub i: String,
    pub j: String,
    pub red: Option<(String, KOperand, KOperand)>, // (t, count, init)
    pub body: KExpr,
}

impl Kernel {
    pub fn loop_vars(&self) -> Vec<String> {
        let mut v = vec![self.i.clone(), self.j.clone()];
        if let Some((t, _, _)) = &self.red {
            v.push(t.clone());
        }
        v
    }
    /// Captured names the kernel reads (matrices, vectors, scalars, count/init variables).
    pub fn captures(&self) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(e: &KExpr, out: &mut Vec<String>) {
            match e {
                KExpr::Var(x) | KExpr::M2(x, _, _) | KExpr::V1(x, _) => out.push(x.clone()),
                KExpr::Bin(_, a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                KExpr::Neg(a) => walk(a, out),
                KExpr::Lit(_) => {}
            }
        }
        walk(&self.body, &mut out);
        if let Some((_, k, init)) = &self.red {
            for o in [k, init] {
                if let KOperand::Var(x) = o {
                    out.push(x.clone());
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }
}

/// Find the first `grid(..)` call in a function body (source order).
fn first_grid(b: &Block) -> Option<&Expr> {
    fn in_expr(e: &Expr) -> Option<&Expr> {
        match &e.kind {
            ExprKind::Call(f, args) => {
                if let ExprKind::Var(n) = &f.kind {
                    if n == "grid" && args.len() == 3 {
                        return Some(e);
                    }
                }
                args.iter().find_map(in_expr).or_else(|| in_expr(f))
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => in_expr(a).or_else(|| in_expr(b)),
            ExprKind::Unary(_, a) => in_expr(a),
            ExprKind::List(xs) => xs.iter().find_map(in_expr),
            ExprKind::Map(ps) => ps.iter().find_map(|(k, v)| in_expr(k).or_else(|| in_expr(v))),
            ExprKind::If(br, els) => br.iter().find_map(|(c, b)| in_expr(c).or_else(|| first_grid(b))).or_else(|| els.as_ref().and_then(first_grid)),
            ExprKind::Match(s, arms) => in_expr(s).or_else(|| arms.iter().find_map(|a| first_grid(&a.body))),
            _ => None,
        }
    }
    b.iter().find_map(|s| match s {
        Stmt::Let { value, .. } => in_expr(value),
        Stmt::Assign { value, index, .. } => index.as_ref().and_then(in_expr).or_else(|| in_expr(value)),
        Stmt::While { cond, body, .. } => in_expr(cond).or_else(|| first_grid(body)),
        Stmt::For { iter, body, .. } => in_expr(iter).or_else(|| first_grid(body)),
        Stmt::Return { value, .. } => value.as_ref().and_then(in_expr),
        Stmt::Break { .. } | Stmt::Continue { .. } => None,
        Stmt::Expr(e) => in_expr(e),
    })
}

struct Ex<'a> {
    ti: &'a TypeInfo,
    loops: Vec<String>,
}

impl<'a> Ex<'a> {
    fn is_float(&self, e: &Expr) -> bool {
        self.ti.exprs.get(&addr(e)) == Some(&Repr::Float)
    }
    fn loop_var(&self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Var(v) if self.loops.contains(v) => Some(v.clone()),
            _ => None,
        }
    }
    fn captured(&self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Var(v) if !self.loops.contains(v) => Some(v.clone()),
            _ => None,
        }
    }
    fn expr(&self, e: &Expr) -> Result<KExpr, String> {
        if !self.is_float(e) {
            return Err(format!("line {}: kernel values must be Float (this one is generic or another type; Int arithmetic could overflow)", e.span.line));
        }
        match &e.kind {
            ExprKind::Float(f) => Ok(KExpr::Lit(*f)),
            ExprKind::Var(x) if !self.loops.contains(x) => Ok(KExpr::Var(x.clone())),
            ExprKind::Index(base, idx) => {
                let w = self.loop_var(idx).ok_or_else(|| format!("line {}: indices must be loop variables", idx.span.line))?;
                match &base.kind {
                    ExprKind::Index(inner, idx2) => {
                        let v = self.loop_var(idx2).ok_or_else(|| format!("line {}: indices must be loop variables", idx2.span.line))?;
                        let x = self.captured(inner).ok_or_else(|| format!("line {}: can only index a captured list", inner.span.line))?;
                        Ok(KExpr::M2(x, v, w))
                    }
                    _ => {
                        let x = self.captured(base).ok_or_else(|| format!("line {}: can only index a captured list", base.span.line))?;
                        Ok(KExpr::V1(x, w))
                    }
                }
            }
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div), a, b) => Ok(KExpr::Bin(*op, Box::new(self.expr(a)?), Box::new(self.expr(b)?))),
            ExprKind::Unary(UnOp::Neg, a) => Ok(KExpr::Neg(Box::new(self.expr(a)?))),
            ExprKind::Call(..) => Err(format!("line {}: calls can't be scheduled (they might print or fail)", e.span.line)),
            _ => Err(format!("line {}: this expression can't be scheduled", e.span.line)),
        }
    }
    fn operand(&self, e: &Expr, want_float: bool) -> Result<KOperand, String> {
        match &e.kind {
            ExprKind::Int(i) if !want_float => Ok(KOperand::IntLit(*i)),
            ExprKind::Float(f) if want_float => Ok(KOperand::FloatLit(*f)),
            ExprKind::Var(x) if !self.loops.contains(x) => {
                let r = self.ti.exprs.get(&addr(e)).copied();
                if r == Some(if want_float { Repr::Float } else { Repr::Int }) {
                    Ok(KOperand::Var(x.clone()))
                } else {
                    Err(format!("line {}: `{}` must be {}", e.span.line, x, if want_float { "a Float" } else { "an Int" }))
                }
            }
            _ => Err(format!("line {}: the sum's {} must be a literal or a variable", e.span.line, if want_float { "start" } else { "count" })),
        }
    }
}

/// Extract and validate the kernel of the first `grid` in function `f`.
pub fn extract(f: &FnDef, ti: &TypeInfo) -> Result<Kernel, String> {
    let call = first_grid(&f.body).ok_or("no `grid(n, m, fn(i, j) => ...)` call in this function")?;
    let args = match &call.kind {
        ExprKind::Call(_, a) => a,
        _ => unreachable!(),
    };
    let (params, body) = match &args[2].kind {
        ExprKind::Lambda(p, b) if p.len() == 2 => (p, b),
        _ => return Err("the grid's element must be written as `fn(i, j) => ...`".into()),
    };
    let (i, j) = (params[0].name.clone(), params[1].name.clone());
    // optional reduction: sum(k, init, fn(t) => E)
    if let ExprKind::Call(fv, sargs) = &body.kind {
        if let ExprKind::Var(n) = &fv.kind {
            if n == "sum" && sargs.len() == 3 {
                if let ExprKind::Lambda(tp, tb) = &sargs[2].kind {
                    if tp.len() == 1 {
                        let t = tp[0].name.clone();
                        let ex = Ex { ti, loops: vec![i.clone(), j.clone(), t.clone()] };
                        let count = ex.operand(&sargs[0], false)?;
                        let init = ex.operand(&sargs[1], true)?;
                        let e = ex.expr(tb)?;
                        return Ok(Kernel { i, j, red: Some((t, count, init)), body: e });
                    }
                }
                return Err("the sum's term must be written as `fn(t) => ...`".into());
            }
        }
    }
    let ex = Ex { ti, loops: vec![i.clone(), j.clone()] };
    let e = ex.expr(body)?;
    Ok(Kernel { i, j, red: None, body: e })
}

/// Check the directives against the kernel's loop variables.
pub fn validate(k: &Kernel, s: &FnSched) -> Result<(), String> {
    let vars = k.loop_vars();
    if let Some(o) = &s.order {
        let mut a = o.clone();
        a.sort();
        let mut b = vars.clone();
        b.sort();
        if a != b {
            return Err(format!("`order` must list exactly the loop variables {}", vars.join(", ")));
        }
    }
    for (v, _) in &s.tile {
        if v != &k.i && v != &k.j {
            return Err(format!("can only tile the grid's own loops ({}, {}), not `{}`", k.i, k.j, v));
        }
    }
    if let Some((v, _)) = &s.vectorize {
        if v != &k.j && v != &k.i {
            return Err(format!("can only vectorize a grid loop ({} or {})", k.i, k.j));
        }
        let order = s.order.clone().unwrap_or_else(|| vars.clone());
        if order.last() != Some(v) {
            return Err(format!("`vectorize {}` needs `{}` to be the innermost loop in `order`", v, v));
        }
    }
    let caps = k.captures();
    for name in s.layout.keys() {
        if !caps.contains(name) {
            return Err(format!("`layout {}`: the kernel doesn't read `{}`", name, name));
        }
    }
    Ok(())
}

/// A human-readable summary of what a schedule does.
pub fn describe(s: &FnSched) -> String {
    let mut parts = Vec::new();
    for (v, l) in &s.layout {
        parts.push(format!("layout {}: {}", v, match l { Layout::Rows => "rows", Layout::Flat => "flat", Layout::Transposed => "transposed" }));
    }
    if let Some(o) = &s.order {
        parts.push(format!("order {}", o.join(" ")));
    }
    if !s.tile.is_empty() {
        parts.push(format!("tile {}", s.tile.iter().map(|(v, k)| format!("{} {}", v, k)).collect::<Vec<_>>().join(", ")));
    }
    if let Some((v, w)) = &s.vectorize {
        parts.push(format!("vectorize {} {}", v, w));
    }
    if parts.is_empty() { "reference loop order".into() } else { parts.join("; ") }
}

// ---------------- code generation ----------------

fn c_float(f: f64) -> String {
    let mut t = format!("{:?}", f);
    if !t.contains('.') && !t.contains('e') && !t.contains("inf") && !t.contains("NaN") {
        t.push_str(".0");
    }
    if t == "inf" { "INFINITY".into() } else if t == "-inf" { "(-INFINITY)".into() } else if t == "NaN" { "NAN".into() } else { t }
}

struct Access {
    rows_var: String, // first index variable (or the only one, for vectors)
    cols_var: Option<String>,
}

/// Emit the C for a scheduled grid. `cap` maps captured names to C expressions (boxed `V` for
/// lists, `double`/`int64_t` for scalars); `n`, `m` are the grid extents (C int64 expressions);
/// `fallback` is the reference call to use if the shape guard fails.
pub fn emit(k: &Kernel, s: &FnSched, cap: &HashMap<String, (String, Repr)>, n: &str, m: &str, fallback: &str, dst: &str) -> String {
    let mut c = String::new();
    let (i, j) = (k.i.as_str(), k.j.as_str());
    let ext = |v: &str| -> String {
        if v == i { "N_".into() } else if v == j { "M_".into() } else { "K_".into() }
    };
    // collect accesses per captured list
    let mut acc: BTreeMap<String, Vec<Access>> = BTreeMap::new();
    fn walk(e: &KExpr, acc: &mut BTreeMap<String, Vec<Access>>) {
        match e {
            KExpr::M2(x, v, w) => acc.entry(x.clone()).or_default().push(Access { rows_var: v.clone(), cols_var: Some(w.clone()) }),
            KExpr::V1(x, v) => acc.entry(x.clone()).or_default().push(Access { rows_var: v.clone(), cols_var: None }),
            KExpr::Bin(_, a, b) => {
                walk(a, acc);
                walk(b, acc);
            }
            KExpr::Neg(a) => walk(a, acc),
            _ => {}
        }
    }
    walk(&k.body, &mut acc);

    c.push_str("{ /* scheduled grid */\n");
    c.push_str(&format!("  int64_t N_ = {}, M_ = {}, K_ = 0;\n", n, m));
    if let Some((_, count, _)) = &k.red {
        let e = match count {
            KOperand::IntLit(v) => format!("INT64_C({})", v),
            KOperand::Var(x) => cap[x].0.clone(),
            _ => unreachable!(),
        };
        c.push_str(&format!("  K_ = {};\n", e));
    }
    c.push_str("  int ok_ = N_ >= 0 && M_ >= 0 && K_ >= 0;\n");
    // shape guards: every accessed row must exist and be long enough
    for (x, uses) in &acc {
        let v = &cap[x].0;
        let rows: Vec<String> = uses.iter().map(|a| ext(&a.rows_var)).collect();
        let rows_e = rows.iter().fold("0".to_string(), |a, b| format!("MAX_({}, {})", a, b));
        if uses.iter().all(|a| a.cols_var.is_some()) {
            let cols_e = uses.iter().map(|a| ext(a.cols_var.as_ref().unwrap())).fold("0".to_string(), |a, b| format!("MAX_({}, {})", a, b));
            c.push_str(&format!("  int64_t R_{x} = {rows_e}, C_{x} = {cols_e};\n  ok_ = ok_ && kguard_matrix({v}, R_{x}, C_{x});\n"));
        } else if uses.iter().all(|a| a.cols_var.is_none()) {
            c.push_str(&format!("  int64_t R_{x} = {rows_e};\n  ok_ = ok_ && kguard_vector({v}, R_{x});\n"));
        } else {
            c.push_str("  ok_ = 0; /* a list used both as matrix and vector */\n");
        }
    }
    c.push_str("  if (ok_) {\n");
    // layouts
    for (x, uses) in &acc {
        let v = &cap[x].0;
        if uses[0].cols_var.is_none() {
            c.push_str(&format!("    const double *X_{x} = R_{x} ? LF(AS_LIST({v})) : NULL;\n"));
            continue;
        }
        match s.layout.get(x).copied().unwrap_or(Layout::Rows) {
            Layout::Rows => c.push_str(&format!("    const double **X_{x} = kl_rows({v}, R_{x});\n")),
            Layout::Flat => c.push_str(&format!("    double *X_{x} = kl_flat({v}, R_{x}, C_{x});\n")),
            Layout::Transposed => c.push_str(&format!("    double *X_{x} = kl_transposed({v}, R_{x}, C_{x});\n")),
        }
    }
    // scalars
    for name in k.captures() {
        if acc.contains_key(&name) {
            continue;
        }
        let (e, r) = &cap[&name];
        let is_count = matches!(&k.red, Some((_, KOperand::Var(x), _)) if x == &name);
        if !is_count {
            let d = match r {
                Repr::Float => e.clone(),
                Repr::Any => format!("({}).u.f", e),
                _ => format!("(double)({})", e),
            };
            c.push_str(&format!("    const double S_{} = {};\n", name, d));
        }
    }
    let init = match &k.red {
        Some((_, _, KOperand::FloatLit(f))) => c_float(*f),
        Some((_, _, KOperand::Var(x))) => format!("S_{}", x),
        _ => "0.0".into(),
    };
    // output rows: Float storage, written in place
    c.push_str("    List *out_ = list_new(N_);\n    double **O_ = malloc(sizeof(double *) * (N_ ? N_ : 1));\n");
    c.push_str("    for (int64_t r_ = 0; r_ < N_; r_++) { List *row_ = list_new(M_); if (M_) { row_->st = ST_FLOAT; list_grow(row_, M_); row_->len = M_; } O_[r_] = M_ ? LF(row_) : NULL; list_push_raw(out_, mk_obj(row_)); }\n");

    // element access in C
    let layout_of = |x: &str| s.layout.get(x).copied().unwrap_or(Layout::Rows);
    let scalar = |e: &KExpr| -> String { scalar_expr(e, &acc, &layout_of) };
    let order: Vec<String> = s.order.clone().unwrap_or_else(|| k.loop_vars());
    let tile: HashMap<String, i64> = s.tile.iter().cloned().collect();
    let vec = s.vectorize.clone();
    let red = k.red.as_ref().map(|(t, _, _)| t.clone());
    let t_innermost = red.as_ref().map_or(true, |t| order.last() == Some(t));

    // tile loops (outermost, in i-then-j order)
    let mut depth = 2;
    let ind = |d: usize| "  ".repeat(d);
    let bounds = |v: &str| -> (String, String) {
        let e = ext(v);
        if tile.contains_key(v) { (format!("{v}0_"), format!("MIN_({v}0_ + {}, {})", tile[v], e)) } else { ("0".into(), e) }
    };
    for v in [i, j] {
        if let Some(t) = tile.get(v) {
            c.push_str(&format!("{}for (int64_t {v}0_ = 0; {v}0_ < {}; {v}0_ += {t}) {{\n", ind(depth), ext(v)));
            depth += 1;
        }
    }
    if !t_innermost {
        // accumulate in the output: initialise this tile to `init`
        let (ilo, ihi) = bounds(i);
        let (jlo, jhi) = bounds(j);
        c.push_str(&format!("{}for (int64_t {i} = {ilo}; {i} < {ihi}; {i}++) for (int64_t {j} = {jlo}; {j} < {jhi}; {j}++) O_[{i}][{j}] = {init};\n", ind(depth)));
    }
    // the loop nest, in schedule order. When the reduction is innermost, the element body runs it
    // (one accumulator per element), so the nest itself only loops over the grid. (Found by fuzzing:
    // opening it here as well computed every element K times, and never wrote any when K = 0.)
    let order: Vec<String> = if t_innermost && red.is_some() { order.iter().filter(|v| Some(*v) != red.as_ref()).cloned().collect() } else { order };
    let open = order.len();
    for (n_, v) in order.iter().enumerate() {
        let innermost = n_ == open - 1;
        let (lo, hi) = if Some(v) == red.as_ref() { ("0".to_string(), "K_".to_string()) } else { bounds(v) };
        if innermost && vec.as_ref().map(|(vv, _)| vv == v).unwrap_or(false) {
            let w = vec.as_ref().unwrap().1;
            c.push_str(&format!("{}int64_t {v} = {lo};\n", ind(depth)));
            c.push_str(&format!("{}for (; {v} + {w} <= {hi}; {v} += {w}) {{\n", ind(depth)));
            c.push_str(&vector_body(k, v, w as usize, t_innermost, &init, &acc, &layout_of, depth + 1));
            c.push_str(&format!("{}}}\n", ind(depth)));
            c.push_str(&format!("{}for (; {v} < {hi}; {v}++) {{\n", ind(depth)));
            c.push_str(&scalar_body(k, t_innermost, &init, &scalar, depth + 1));
            c.push_str(&format!("{}}}\n", ind(depth)));
        } else {
            c.push_str(&format!("{}for (int64_t {v} = {lo}; {v} < {hi}; {v}++) {{\n", ind(depth)));
            depth += 1;
            if innermost {
                c.push_str(&scalar_body(k, t_innermost, &init, &scalar, depth));
            }
        }
    }
    // close loops
    let opened_vec = vec.as_ref().map(|(vv, _)| order.last() == Some(vv)).unwrap_or(false);
    let closes = order.len() - if opened_vec { 1 } else { 0 } + tile.len();
    for _ in 0..closes {
        depth -= 1;
        c.push_str(&format!("{}}}\n", ind(depth)));
    }
    // free layout copies
    for (x, uses) in &acc {
        if uses[0].cols_var.is_some() {
            c.push_str(&format!("    free((void *)X_{x});\n"));
        }
    }
    c.push_str(&format!("    free(O_);\n    {} = mk_obj(out_);\n  }} else {{\n    {} = {}; /* shapes don't fit: reference evaluation */\n  }}\n}}\n", dst, dst, fallback));
    c
}

fn load(x: &str, a: &str, b: Option<&str>, l: Layout) -> String {
    match (b, l) {
        (None, _) => format!("X_{x}[{a}]"),
        (Some(b), Layout::Rows) => format!("X_{x}[{a}][{b}]"),
        (Some(b), Layout::Flat) => format!("X_{x}[{a} * C_{x} + {b}]"),
        (Some(b), Layout::Transposed) => format!("X_{x}[{b} * R_{x} + {a}]"),
    }
}

fn scalar_expr(e: &KExpr, acc: &BTreeMap<String, Vec<Access>>, layout_of: &dyn Fn(&str) -> Layout) -> String {
    let _ = acc;
    match e {
        KExpr::Lit(f) => c_float(*f),
        KExpr::Var(x) => format!("S_{}", x),
        KExpr::M2(x, v, w) => load(x, v, Some(w), layout_of(x)),
        KExpr::V1(x, v) => load(x, v, None, Layout::Rows),
        KExpr::Bin(op, a, b) => {
            let o = match op { BinOp::Add => "+", BinOp::Sub => "-", BinOp::Mul => "*", _ => "/" };
            format!("({} {} {})", scalar_expr(a, acc, layout_of), o, scalar_expr(b, acc, layout_of))
        }
        KExpr::Neg(a) => format!("(-{})", scalar_expr(a, acc, layout_of)),
    }
}

fn scalar_body(k: &Kernel, t_innermost: bool, init: &str, scalar: &dyn Fn(&KExpr) -> String, d: usize) -> String {
    let ind = "  ".repeat(d);
    let (i, j) = (&k.i, &k.j);
    match &k.red {
        None => format!("{ind}O_[{i}][{j}] = {};\n", scalar(&k.body)),
        Some((t, _, _)) if t_innermost => format!("{ind}double acc_ = {init};\n{ind}for (int64_t {t} = 0; {t} < K_; {t}++) acc_ = acc_ + {};\n{ind}O_[{i}][{j}] = acc_;\n", scalar(&k.body)),
        Some(_) => format!("{ind}O_[{i}][{j}] = O_[{i}][{j}] + {};\n", scalar(&k.body)),
    }
}

/// A vectorized body over `w` consecutive values of loop variable `v` (lanes are independent
/// elements; each lane performs exactly the scalar sequence of operations).
fn vector_body(k: &Kernel, v: &str, w: usize, t_innermost: bool, init: &str, acc: &BTreeMap<String, Vec<Access>>, layout_of: &dyn Fn(&str) -> Layout, d: usize) -> String {
    let ind = "  ".repeat(d);
    let vt = format!("vd{}_", w);
    // vector expression: lanes l = 0..w with v -> v + l
    fn vexpr(e: &KExpr, v: &str, w: usize, vt: &str, acc: &BTreeMap<String, Vec<Access>>, layout_of: &dyn Fn(&str) -> Layout) -> String {
        let depends = |e: &KExpr| -> bool {
            fn dep(e: &KExpr, v: &str) -> bool {
                match e {
                    KExpr::M2(_, a, b) => a == v || b == v,
                    KExpr::V1(_, a) => a == v,
                    KExpr::Bin(_, a, b) => dep(a, v) || dep(b, v),
                    KExpr::Neg(a) => dep(a, v),
                    _ => false,
                }
            }
            dep(e, v)
        };
        if !depends(e) {
            let s = scalar_expr(e, acc, layout_of);
            return format!("(({vt}){{{}}})", vec![s; w].join(", "));
        }
        match e {
            KExpr::M2(x, a, b) => {
                let l = layout_of(x);
                let contiguous = (b == v && l != Layout::Transposed) || (a == v && l == Layout::Transposed);
                if contiguous {
                    let first = load(x, a, Some(b), l);
                    format!("vload{w}_(&{first})")
                } else {
                    let lanes: Vec<String> = (0..w)
                        .map(|q| {
                            let aa = if a == v { format!("({a} + {q})") } else { a.clone() };
                            let bb = if b == v { format!("({b} + {q})") } else { b.clone() };
                            load(x, &aa, Some(&bb), l)
                        })
                        .collect();
                    format!("(({vt}){{{}}})", lanes.join(", "))
                }
            }
            KExpr::V1(x, a) => {
                let _ = a;
                format!("vload{w}_(&X_{x}[{v}])")
            }
            KExpr::Bin(op, a, b) => {
                let o = match op { BinOp::Add => "+", BinOp::Sub => "-", BinOp::Mul => "*", _ => "/" };
                format!("({} {} {})", vexpr(a, v, w, vt, acc, layout_of), o, vexpr(b, v, w, vt, acc, layout_of))
            }
            KExpr::Neg(a) => format!("(-{})", vexpr(a, v, w, vt, acc, layout_of)),
            _ => unreachable!(),
        }
    }
    let body = vexpr(&k.body, v, w, &vt, acc, layout_of);
    let (i, j) = (&k.i, &k.j);
    let target = |idx_i: &str, idx_j: &str| format!("O_[{idx_i}][{idx_j}]");
    // output lanes: contiguous when vectorizing j; strided (store per lane) when vectorizing i
    let store = |val: &str| -> String {
        if v == j {
            format!("vstore{w}_(&{}, {val});", target(i, j))
        } else {
            let lanes: Vec<String> = (0..w).map(|q| format!("{} = s_[{q}];", target(&format!("({i} + {q})"), j))).collect();
            format!("{{ {vt} s_ = {val}; {} }}", lanes.join(" "))
        }
    };
    let loadout = || -> String {
        if v == j {
            format!("vload{w}_(&{})", target(i, j))
        } else {
            let lanes: Vec<String> = (0..w).map(|q| target(&format!("({i} + {q})"), j)).collect();
            format!("(({vt}){{{}}})", lanes.join(", "))
        }
    };
    match &k.red {
        None => format!("{ind}{}\n", store(&body)),
        Some((t, _, _)) if t_innermost => format!(
            "{ind}{vt} acc_ = (({vt}){{{}}});\n{ind}for (int64_t {t} = 0; {t} < K_; {t}++) acc_ = acc_ + {body};\n{ind}{}\n",
            vec![init.to_string(); w].join(", "),
            store("acc_")
        ),
        Some(_) => format!("{ind}{}\n", store(&format!("({} + {body})", loadout()))),
    }
}
