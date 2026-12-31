//! `trine lint` (roadmap #34): warnings about code that is legal but probably not what was
//! meant. Each warning has a code and, where mechanical, a fix (see fixes.rs), so `--json` and
//! `trine fix` handle them like errors.
//!
//! - `var-never-reassigned`: a `var` nobody assigns to (fix: `let`, certain)
//! - `unused-variable`: a `let`/`var` never read (fix: rename to `_name`, likely)
//! - `unused-function`: a function nothing calls (no fix: delete it or call it)
//! - `unused-result`: `sort(xs)` on a line of its own, or a comparison there: nothing happens
//!   (fix: `xs = sort(xs)`, likely). Also shown by `trine check` and `trine run`
//! - `contract-copies`: an `ensures` that keeps a list alive which the body updates (no fix: a
//!   cheaper condition, such as one about its length)

use crate::ast::{BinOp, Block, Expr, ExprKind, FnDef, Item, Pattern, Program, Span, Stmt};
use crate::error::Error;
use std::collections::{HashMap, HashSet};

struct Decl {
    name: String,
    mutable: bool,
    span: Span,
    reads: usize,
    writes: usize,
}

struct W<'a> {
    decls: Vec<Decl>,
    /// name -> Some(decl index) for a let/var; None for other bindings (parameters, patterns)
    scopes: Vec<HashMap<String, Option<usize>>>,
    /// functions the program defines: a `sort` of its own may do anything
    own: &'a HashSet<&'a str>,
    /// is the value of the expression visited next used?
    wanted: bool,
    out: Vec<Error>,
}

/// Built-in functions that only compute a changed copy of their first argument
const CHANGED: &[&str] = &["push", "add", "remove", "truncate", "sort", "sort_by", "reverse", "replace", "trim", "lower", "upper", "union", "intersection", "difference"];
/// ... and others that only compute a value
const COMPUTED: &[&str] = &["len", "str", "sum", "min", "max", "abs", "sqrt", "float", "int", "floor", "ceil", "round", "join", "split", "keys", "values", "get", "range", "set", "starts_with", "ends_with", "find", "to_json", "parse_json", "parse_int", "parse_float"];

impl W<'_> {
    fn find(&self, name: &str) -> Option<usize> {
        for s in self.scopes.iter().rev() {
            if let Some(d) = s.get(name) {
                return *d;
            }
        }
        None
    }
    fn bind_other(&mut self, name: &str) {
        self.scopes.last_mut().unwrap().insert(name.to_string(), None);
    }
    fn pattern(&mut self, p: &Pattern) {
        match p {
            Pattern::Bind(n) => self.bind_other(n),
            Pattern::Ctor(_, subs, _) => subs.iter().for_each(|q| self.pattern(q)),
            Pattern::CtorNamed(_, subs, _) => subs.iter().for_each(|(_, q)| self.pattern(q)),
            _ => {}
        }
    }
    /// `wanted`: the block's last expression is a value someone uses
    fn block(&mut self, b: &Block, wanted: bool) {
        self.scopes.push(HashMap::new());
        for (i, s) in b.iter().enumerate() {
            self.wanted = wanted && i + 1 == b.len() || !matches!(s, Stmt::Expr(_));
            self.stmt(s);
        }
        self.scopes.pop();
    }
    /// An expression whose value nobody uses: a mistake if computing it was all it did
    fn thrown_away(&mut self, e: &Expr) {
        let warn = |m: String| Error::new(e.span, m).kind("warning");
        match &e.kind {
            ExprKind::Call(f, args) => {
                let ExprKind::Var(name) = &f.kind else { return };
                if self.own.contains(name.as_str()) || self.scopes.iter().any(|s| s.contains_key(name)) {
                    return;
                }
                if CHANGED.contains(&name.as_str()) {
                    let to = match args.first().map(|a| &a.kind) {
                        Some(ExprKind::Var(x)) if !x.starts_with('#') => {
                            if let Some(d) = self.find(x) {
                                self.decls[d].writes += 1; // meant to change: not a `let`
                            }
                            format!("leaves `{}` as it was: write `{} = {}({}{})`", x, x, name, x, if args.len() > 1 { ", ..." } else { "" })
                        }
                        _ => "leaves the old one as it was: its result isn't used".into(),
                    };
                    self.out.push(warn(format!("`{}` gives a new value and {}", name, to)));
                } else if COMPUTED.contains(&name.as_str()) {
                    self.out.push(warn(format!("this `{}` does nothing: its result isn't used", name)));
                }
            }
            ExprKind::Binary(op, ..) => {
                let (what, hint) = match op {
                    BinOp::Eq => ("comparison", " (to change a variable, write `=`)"),
                    BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::In => ("comparison", ""),
                    BinOp::And | BinOp::Or => return, // (`ready or start()`)
                    _ => ("calculation", ""),
                };
                self.out.push(warn(format!("this {} does nothing: its result isn't used{}", what, hint)));
            }
            _ => {}
        }
    }
    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { name, mutable, value, span, .. } => {
                self.expr(value);
                self.decls.push(Decl { name: name.clone(), mutable: *mutable, span: *span, reads: 0, writes: 0 });
                let i = self.decls.len() - 1;
                self.scopes.last_mut().unwrap().insert(name.clone(), Some(i));
            }
            Stmt::Assign { target, index, value, .. } => {
                if let Some(i) = index {
                    self.expr(i);
                }
                self.expr(value);
                if let Some(d) = self.find(target) {
                    self.decls[d].writes += 1;
                    if index.is_some() {
                        self.decls[d].reads += 1; // `xs[i] = v` uses the old xs
                    }
                }
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body, false);
            }
            Stmt::For { var, iter, body, .. } => {
                self.expr(iter);
                self.scopes.push(HashMap::new());
                self.bind_other(var);
                self.block(body, false);
                self.scopes.pop();
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => self.expr(e),
        }
    }
    fn expr(&mut self, e: &Expr) {
        let wanted = std::mem::replace(&mut self.wanted, true);
        if !wanted {
            self.thrown_away(e);
        }
        match &e.kind {
            ExprKind::Var(n) => {
                if let Some(d) = self.find(n) {
                    self.decls[d].reads += 1;
                }
            }
            ExprKind::List(xs) => xs.iter().for_each(|x| self.expr(x)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => self.expr(a),
            ExprKind::Call(f, args) => {
                self.expr(f);
                args.iter().for_each(|x| self.expr(x));
            }
            ExprKind::CallNamed(f, args) => {
                self.expr(f);
                args.iter().for_each(|(_, x)| self.expr(x));
            }
            ExprKind::With(a, fs) => {
                self.expr(a);
                fs.iter().for_each(|(_, x)| self.expr(x));
            }
            ExprKind::If(arms, els) => {
                for (c, b) in arms {
                    self.expr(c);
                    self.block(b, wanted);
                }
                if let Some(b) = els {
                    self.block(b, wanted);
                }
            }
            ExprKind::Match(s, arms) => {
                self.expr(s);
                for a in arms {
                    self.scopes.push(HashMap::new());
                    self.pattern(&a.pattern);
                    self.block(&a.body, wanted);
                    self.scopes.pop();
                }
            }
            ExprKind::Lambda(ps, body) => {
                self.scopes.push(HashMap::new());
                ps.iter().for_each(|p| self.bind_other(&p.name));
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::Map(kvs) => kvs.iter().for_each(|(k, v)| {
                self.expr(k);
                self.expr(v);
            }),
            _ => {}
        }
    }
}

fn function(f: &FnDef, own: &HashSet<&str>, out: &mut Vec<Error>) {
    let mut w = W { decls: vec![], scopes: vec![f.params.iter().map(|p| (p.name.clone(), None)).collect()], own, wanted: true, out: vec![] };
    // (`main` and tests give nothing back)
    w.block(&f.body, f.name != "main" && crate::parser::test_name(&f.name).is_none());
    out.append(&mut w.out);
    for d in &w.decls {
        if d.name.starts_with(['_', '#']) {        // (`#`: `let _ = e`)
            continue;
        }
        if d.reads == 0 {
            out.push(Error::new(d.span, format!("`{}` is never used", d.name)).kind("warning"));
        } else if d.mutable && d.writes == 0 {
            // `var (a, b) = ...` makes every name mutable: when another of them is reassigned,
            // `let` would break it (#9), so say how to split instead
            let written: Vec<&str> = w.decls.iter().filter(|o| o.span == d.span && o.mutable && o.writes > 0).map(|o| o.name.as_str()).collect();
            let msg = match written.first() {
                None => format!("`{}` is never reassigned: declare it with `let`", d.name),
                Some(o) => format!(
                    "`{}` is never reassigned, but `{}` in the same `var (...)` is: to make only `{}` mutable, bind the tuple with `let` and copy it (`var {} = ...`)",
                    d.name, o, o, o
                ),
            };
            out.push(Error::new(d.span, msg).kind("warning"));
        }
    }
}

/// An `ensures` that uses a parameter other than through `len` keeps it until the function returns,
/// so an update of it in the body has to copy it.
fn contract_copies(f: &FnDef, out: &mut Vec<Error>) {
    use crate::isolation::{visit_block, visit_expr};
    const UPDATES: &[&str] = &["push", "pop", "truncate", "swap", "add", "remove", "set"];
    if !f.contracts.iter().any(|c| c.ensures) {
        return;
    }
    let is = |e: &Expr, names: &[String]| matches!(&e.kind, ExprKind::Var(n) if names.contains(n));
    let mut mentioned: Vec<(Span, &Expr)> = Vec::new();
    let mut names: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
    let mut bound = std::collections::HashSet::new();
    let Some(block) = crate::contracts::head(&f.body, &mut bound) else { return };
    names.extend(bound);
    for (s, c) in block.iter().zip(&f.contracts).filter(|(_, c)| c.ensures) {
        if let Some((_, cond, message)) = crate::contracts::as_marker(s) {
            mentioned.extend([(c.span, cond), (c.span, message)]);
        }
    }
    let body: Block = block[f.contracts.len()..].to_vec();
    for p in &names {
        let one = std::slice::from_ref(p);
        let Some((span, _)) = mentioned.iter().find(|(_, e)| {
            let (mut all, mut lens) = (0, 0);
            visit_expr(e, &mut |e| {
                all += is(e, one) as usize;
                lens += matches!(&e.kind, ExprKind::Call(g, a) if matches!(&g.kind, ExprKind::Var(l) if l == "len") && a.len() == 1 && is(&a[0], one)) as usize;
            });
            all > lens
        }) else { continue };
        // p, and the variables that start as it (`var ys = xs`)
        let mut same = vec![p.clone()];
        let mut updated = false;
        each_stmt(&body, &mut |s| match s {
            Stmt::Let { name, value, .. } if is(value, &same) => same.push(name.clone()),
            Stmt::Assign { target, index: Some(_), .. } => updated |= same.contains(target),
            _ => {}
        });
        visit_block(&body, &mut |e| {
            updated |= matches!(&e.kind, ExprKind::Call(g, a) if matches!(&g.kind, ExprKind::Var(u) if UPDATES.contains(&u.as_str())) && a.first().map_or(false, |x| is(x, &same)));
        });
        if updated {
            let shown = crate::hygiene::shown;
            out.push(Error::new(*span, format!("this contract keeps `{}` until `{}` returns, so updating it copies it (`len({})` alone doesn't)", shown(p), shown(&f.name), shown(p))).kind("warning"));
        }
    }
}

/// Every statement of a block and of the loops and branches in it, in order
fn each_stmt(b: &Block, f: &mut dyn FnMut(&Stmt)) {
    for s in b {
        f(s);
        match s {
            Stmt::While { body, .. } | Stmt::For { body, .. } => each_stmt(body, f),
            Stmt::Expr(Expr { kind: ExprKind::If(branches, els), .. }) => {
                branches.iter().for_each(|(_, b)| each_stmt(b, f));
                if let Some(b) = els {
                    each_stmt(b, f);
                }
            }
            Stmt::Expr(Expr { kind: ExprKind::Match(_, arms), .. }) => arms.iter().for_each(|a| each_stmt(&a.body, f)),
            _ => {}
        }
    }
}

/// Warnings for a parsed program, in source order.
/// Lint only the main file (the language server shows the open file's warnings)
pub static ONLY_MAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The warnings worth showing whenever a program is checked or run: a line that does nothing
pub fn does_nothing(prog: &Program) -> Vec<Error> {
    lint(prog).into_iter().filter(|w| crate::fixes::code(w) == "unused-result").collect()
}

pub fn lint(prog: &Program) -> Vec<Error> {
    let mut out = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    let only_main = ONLY_MAIN.load(std::sync::atomic::Ordering::Relaxed);
    // (asked once per file: finding out reads the disk, and the editor lints at every keystroke)
    let mut ours: HashMap<u32, bool> = HashMap::new();
    let mut in_project = |line: u32| *ours.entry(line / crate::modules::LINE_BASE).or_insert_with(|| crate::modules::line_in_project(line.max(1)));
    let own: HashSet<&str> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f) } else { None }).filter(|f| f.span.line > 0 && in_project(f.span.line)).map(|f| f.name.as_str()).collect();
    for it in &prog.items {
        match it {
            // (modules can't call the main file's functions)
            Item::Fn(f) if only_main && f.span.line >= crate::modules::LINE_BASE => {}
            Item::Fn(f) => {
                function(f, &own, &mut out);
                contract_copies(f, &mut out);
                // a recursive call doesn't make a function used
                used.extend(crate::graph::free_names(f).into_iter().filter(|n| *n != f.name));
            }
            _ => {}
        }
    }
    for it in &prog.items {
        if let Item::Fn(f) = it {
            // in a module, only private functions (public ones are for other files); the name
            // shown is the module's own
            let module_fn = f.name.contains('.');
            let local = if module_fn { f.name.split_once('.').unwrap().1 } else { f.name.as_str() };
            if f.origin == crate::ast::FnOrigin::User
                && f.name != "main"
                && !local.starts_with('_')
                && !local.starts_with('#')
                && !local.contains('@')
                && !used.contains(&f.name)
                && f.span.line > 0
                && !(only_main && f.span.line >= crate::modules::LINE_BASE)
                && !(module_fn && (crate::modules::PUBLIC.lock().unwrap().contains(&f.name) || f.span.line < crate::modules::LINE_BASE))
            {
                out.push(Error::new(f.span, format!("function `{}` is never called", local)).kind("warning"));
            }
        }
    }
    // the project's own files: not packages it depends on, nor the library
    out.retain(|e| crate::modules::line_in_project(e.span.line));
    out.sort_by_key(|e| (e.span.line, e.span.col));
    out
}
