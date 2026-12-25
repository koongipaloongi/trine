//! Hygiene for generated code (M2). The parser and `records::desugar` write loops that call
//! builtins (`push`, `len`, `range`, `keys`, ...). A program may use those names for its own
//! variables or functions (`fn count(keys: List[Str])`), which would capture the generated calls.
//!
//! So the parser writes its generated references as `#b.push`, and this pass, run once on the
//! completed program, renames the program's own bindings of those names (`keys` -> `keys'`, a
//! name no source can spell) and then turns `#b.push` into `push`. After it, every `push` in the
//! program is the builtin, including the ones `records::desugar` adds later.

use crate::ast::*;
use std::collections::HashSet;

/// Builtins that generated code calls by name.
pub const GENERATED: &[&str] = &["push", "len", "range", "keys", "join", "str", "chars"];

/// The marker for a generated reference to builtin `n`.
pub fn builtin_ref(n: &str) -> String {
    format!("#b.{}", n)
}

/// The name as the program wrote it (without the hygiene suffix), for messages and tools.
pub fn shown(n: &str) -> &str {
    n.strip_suffix('\'').unwrap_or(n)
}

fn renamed(n: &str) -> String {
    format!("{}'", n)
}

/// Mark `b`'s references to `names` from outside it (`limit` -> `#b.limit`), so that it can be put
/// anywhere in a function whose own bindings `protect` then renames.
pub fn mark_free(b: &mut Block, names: &HashSet<String>) {
    let none = HashSet::new();
    Walker { mode: Mode::Mark, scopes: vec![HashSet::new()], globals: &none, reserved: names }.block(b);
}

/// Rename `b`'s own bindings of `names`, then turn the marked references into the plain names.
pub fn protect(b: &mut Block, names: &HashSet<String>) {
    let none = HashSet::new();
    Walker { mode: Mode::Rename, scopes: vec![HashSet::new()], globals: &none, reserved: names }.block(b);
}

pub fn run(prog: &mut Program) {
    let generated: HashSet<String> = GENERATED.iter().map(|n| n.to_string()).collect();
    let reserved = |n: &str| GENERATED.contains(&n);
    // the program's own functions with a reserved name
    let mut globals: HashSet<String> = HashSet::new();
    for it in prog.items.iter_mut() {
        if let Item::Fn(f) = it {
            if reserved(&f.name) {
                globals.insert(f.name.clone());
                f.name = renamed(&f.name);
            }
        }
    }
    for it in prog.items.iter_mut() {
        if let Item::Fn(f) = it {
            if f.span.line == 0 && f.origin == FnOrigin::User {
                // the library's functions (line 0) bind none of these names and mean the builtins
                strip_markers(&mut f.body);
                continue;
            }
            let mut w = Walker { mode: Mode::Rename, scopes: vec![HashSet::new()], globals: &globals, reserved: &generated };
            for p in f.params.iter_mut() {
                w.bind(&mut p.name);
            }
            w.block(&mut f.body);
        }
    }
}

/// `#b.x` -> `x` in code that needs no renaming
fn strip_markers(b: &mut Block) {
    let none = HashSet::new();
    let mut w = Walker { mode: Mode::Strip, scopes: vec![HashSet::new()], globals: &none, reserved: &none };
    w.block(b);
}

#[derive(PartialEq)]
enum Mode {
    /// rename bindings of the reserved names, and strip markers
    Rename,
    /// only strip markers (library code)
    Strip,
    /// mark the references to reserved names that nothing in the code binds
    Mark,
}

struct Walker<'a> {
    mode: Mode,
    scopes: Vec<HashSet<String>>,
    globals: &'a HashSet<String>,
    reserved: &'a HashSet<String>,
}

impl Walker<'_> {
    /// A binding: renamed if reserved, and in scope from here
    fn bind(&mut self, n: &mut String) {
        if self.mode != Mode::Strip && self.reserved.contains(n.as_str()) {
            self.scopes.last_mut().unwrap().insert(n.clone());
            if self.mode == Mode::Rename {
                *n = renamed(n);
            }
        }
    }

    /// A reference: to a renamed binding (the innermost one with that name), the builtin
    /// (generated `#b.` references), or left alone
    fn refer(&self, n: &mut String) {
        if self.mode == Mode::Mark {
            if self.reserved.contains(n.as_str()) && !self.scopes.iter().any(|s| s.contains(n.as_str())) {
                *n = builtin_ref(n);
            }
        } else if let Some(b) = n.strip_prefix("#b.") {
            *n = b.to_string();
        } else if self.reserved.contains(n.as_str()) && (self.scopes.iter().any(|s| s.contains(n.as_str())) || self.globals.contains(n.as_str())) {
            *n = renamed(n);
        }
    }

    fn block(&mut self, b: &mut Block) {
        self.scopes.push(HashSet::new());
        for s in b.iter_mut() {
            self.stmt(s);
        }
        self.scopes.pop();
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.expr(value);
                self.bind(name);
            }
            Stmt::Assign { target, index, value, .. } => {
                if let Some(i) = index {
                    self.expr(i);
                }
                self.expr(value);
                self.refer(target);
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { var, iter, body, .. } => {
                self.expr(iter);
                self.scopes.push(HashSet::new());
                self.bind(var);
                self.block(body);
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

    fn pattern(&mut self, p: &mut Pattern) {
        match p {
            Pattern::Bind(n) => self.bind(n),
            Pattern::Ctor(_, ps, _) => ps.iter_mut().for_each(|q| self.pattern(q)),
            Pattern::CtorNamed(_, ps, _) => ps.iter_mut().for_each(|(_, q)| self.pattern(q)),
            _ => {}
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Var(n) => self.refer(n),
            ExprKind::List(xs) => xs.iter_mut().for_each(|x| self.expr(x)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => self.expr(a),
            ExprKind::Call(f, xs) => {
                self.expr(f);
                xs.iter_mut().for_each(|x| self.expr(x));
            }
            ExprKind::CallNamed(f, xs) => {
                self.expr(f);
                xs.iter_mut().for_each(|(_, x)| self.expr(x));
            }
            ExprKind::With(a, fs) => {
                self.expr(a);
                fs.iter_mut().for_each(|(_, x)| self.expr(x));
            }
            ExprKind::If(branches, els) => {
                for (c, b) in branches.iter_mut() {
                    self.expr(c);
                    self.block(b);
                }
                if let Some(b) = els {
                    self.block(b);
                }
            }
            ExprKind::Match(s, arms) => {
                self.expr(s);
                for a in arms.iter_mut() {
                    self.scopes.push(HashSet::new());
                    self.pattern(&mut a.pattern);
                    self.block(&mut a.body);
                    self.scopes.pop();
                }
            }
            ExprKind::Lambda(ps, body) => {
                self.scopes.push(HashSet::new());
                for p in ps.iter_mut() {
                    self.bind(&mut p.name);
                }
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::Map(ps) => ps.iter_mut().for_each(|(k, v)| {
                self.expr(k);
                self.expr(v);
            }),
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit => {}
        }
    }
}
