//! Ownership IR.
//!
//! A structured, slot-based IR where every operand says how it is used:
//! - `Own`  : the operation takes ownership of one reference (call args, list items, returns ...)
//! - `Bor`  : the operation only reads (arithmetic, indexing, conditions, builtins ...)
//!
//! Lowering produces only `Own`/`Bor`. A later pass (see `perceus.rs`) rewrites every `Own` into
//! `Copy` (dup, then hand over) or `Move` (hand over, no refcount traffic) and inserts explicit
//! `Drop`s. That pass is where the bet is won or lost.

use crate::ast::*;
use crate::graph;
use crate::types::{addr, Repr, TypeInfo};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

pub type Slot = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Own,
    Bor,
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug)]
pub struct Arg {
    pub slot: Slot,
    pub mode: Mode,
}

pub fn own(slot: Slot) -> Arg {
    Arg { slot, mode: Mode::Own }
}
pub fn bor(slot: Slot) -> Arg {
    Arg { slot, mode: Mode::Bor }
}

#[derive(Clone, Debug)]
pub enum Lit {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Rc<str>),
    Unit,
}

#[derive(Clone, Debug)]
pub enum Pat {
    Wild,
    Bind(Slot),
    /// Bound by borrowing from the matched value (no dup, no drop). Set by the Perceus pass.
    BindBor(Slot),
    Int(i64),
    Str(String),
    Bool(bool),
    Ctor(Rc<str>, Vec<Pat>),
}

#[derive(Clone, Debug)]
pub enum Op {
    Lit { dst: Slot, lit: Lit },
    Mov { dst: Slot, src: Arg },
    /// `checked`: Int `+`/`-` that the verifier hasn't proven free of overflow (see bounds.rs)
    Bin { dst: Slot, op: BinOp, a: Arg, b: Arg, sp: Span, checked: bool },
    Un { dst: Slot, op: UnOp, a: Arg, sp: Span },
    List { dst: Slot, items: Vec<Arg> },
    /// `reuse`: a token from a DropReuse; if it holds a unique cell of the same size, build in place.
    Ctor { dst: Slot, name: Rc<str>, fields: Vec<Arg>, reuse: Option<Slot> },
    Call { dst: Slot, func: usize, args: Vec<Arg>, sp: Span },
    CallVal { dst: Slot, f: Arg, args: Vec<Arg>, sp: Span },
    Builtin { dst: Slot, name: &'static str, args: Vec<Arg>, sp: Span },
    Push { dst: Slot, list: Arg, item: Arg, sp: Span },
    /// `borrow`: the element is borrowed from the list (no dup), set by the Perceus pass.
    /// `checked`: whether a run-time bounds check is needed (false once the verifier proves it in bounds).
    /// `take`: the same element is overwritten right after (`xs[i] = f(xs[i])`) with nothing reading
    /// the list in between, so when the list is unique the element is moved out instead of copied
    /// (making it unique too, so updating it can happen in place). Set by `perceus::mark_takes`.
    /// `obj`: the base is a List whose elements are always heap objects (native: no storage test)
    Index { dst: Slot, base: Arg, idx: Arg, sp: Span, borrow: bool, checked: bool, take: bool, obj: bool },
    SetIndex { list: Slot, idx: Arg, val: Arg, sp: Span, checked: bool, obj: bool },
    /// `lent`: the closure never escapes (it is only handed to grid/sum) and its captures outlive it,
    /// so it borrows them instead of owning them; set by borrow inference.
    Closure { dst: Slot, func: usize, caps: Vec<Arg>, lent: bool },
    FnVal { dst: Slot, func: usize },
    CtorFn { dst: Slot, name: Rc<str>, arity: usize },
    BuiltinVal { dst: Slot, name: &'static str },
    If { cond: Arg, then: Vec<Op>, els: Vec<Op> },
    Loop { body: Vec<Op> },
    Break,
    /// back to the top of the innermost loop (M1 `continue`)
    Continue,
    Match { scrut: Arg, arms: Vec<(Pat, Vec<Op>)>, sp: Span },
    Ret { val: Arg },
    Drop { slot: Slot },
    /// Drop `slot`; if it was a uniquely owned constructor, keep its memory in `token` for reuse.
    DropReuse { slot: Slot, token: Slot },
}

#[derive(Clone, Debug)]
pub struct IrFn {
    pub name: String,
    pub n_params: usize,
    /// Which params are borrowed (caller keeps ownership). Filled in by borrow inference.
    pub borrowed: Vec<bool>,
    /// Lambdas: params that are user parameters (always owned: unknown callers).
    pub may_borrow: Vec<bool>,
    /// Lambdas: the first `n_caps` params are captured values.
    pub n_caps: usize,
    pub n_slots: u32,
    pub slot_names: Vec<String>,
    /// Named variables (true) vs compiler temporaries (false). The naive baseline moves temporaries.
    pub is_var: Vec<bool>,
    /// Slots holding borrowed values (never dropped by this function). Set by the Perceus pass.
    pub borrowed_slots: Vec<bool>,
    /// Native representation of each slot (from the type checker; `Any` when unknown).
    pub slot_types: Vec<Repr>,
    /// Native representation of the return value.
    pub ret: Repr,
    pub body: Vec<Op>,
    /// A generated trait dispatcher: calling it isn't a step for `--max-steps` (S4), so the count
    /// doesn't depend on whether a call was specialized.
    pub uncounted: bool,
}

#[derive(Clone, Debug)]
pub struct IrProgram {
    pub fns: Vec<IrFn>,
    pub index: HashMap<String, usize>,
    /// Drop specialization: when a match arm drops a uniquely owned scrutinee, move its fields
    /// into the binders instead of dup'ing them. Enabled together with drop-reuse.
    pub drop_specialization: bool,
    /// all-Float records held unboxed in native code (`Repr::Rec`): constructor, field count
    pub float_recs: Vec<(String, usize)>,
}

// ---------------- lowering ----------------

struct Lower<'a> {
    ti: Option<&'a TypeInfo>,
    globals: &'a HashMap<String, usize>,
    ctors: &'a HashMap<String, usize>,
    lambdas: &'a mut Vec<IrFn>,
    base: usize, // index of the first lambda in the final program
    scopes: Vec<HashMap<String, Slot>>,
    names: Vec<String>,
    vars: Vec<bool>,
    tys: Vec<Repr>,
    fn_name: String,
    /// what `return` means here (20c: generator drivers and loop bodies over generators)
    ret_mode: RetMode,
    /// generators that can be inlined into the loops over them (see `for_gen_inline`)
    inline_gens: &'a HashMap<String, &'a FnDef>,
    /// loops whose generator is being inlined, innermost last: where `yield` sends values
    inlining: Vec<Inline>,
    /// the loops `break` / `continue` can reach here, innermost last (see `Target`)
    loops: Vec<Target>,
}

/// How `break` and `continue` reach a loop (M1). The checker keeps them inside a loop of the same
/// function, so the innermost entry is theirs.
#[derive(Clone)]
enum Target {
    /// an IR `Loop` directly around the code: `Break` / `Continue`
    Plain,
    /// the body of a loop over an inlined generator, at one `yield`: the body runs in a loop
    /// that runs once, so `continue` is its `Break`. (A body with `break` isn't inlined.)
    InlineYield,
    /// the body of a general loop over a generator, a function of its own (see RetMode): both
    /// return the state; `break` with `done` and `broke` set
    Body { written: Vec<String> },
}

/// A `for` loop whose generator's body is being lowered in place (20c).
struct Inline {
    var: String,
    elem: Repr,
    /// the loop body itself, not a copy: the checker's facts are keyed by node address. It
    /// outlives the `Inline` (both live for one `for_gen_inline` call).
    body: *const Block,
    /// the loop's scopes, set aside while the generator's body is lowered
    scopes: Vec<HashMap<String, Slot>>,
}

/// Generators in the IR (20c). A generator `g(p)` lowers to a counted wrapper returning a
/// closure over `p`, whose function (the *driver*, uncounted) takes `#k` (the loop body) and
/// `#st` (the loop's state) and runs the generator's body; `yield v` is
/// `#st = #k(#st, v); if #st[0]: return`. A `for x in gen` loop lowers its body to a function
/// `(captures..., state, x) -> state`: the state is a list `[done, return value, assigned
/// variables...]`, so variables the body assigns travel in and out by value (Perceus keeps them
/// unique, so in-place updates survive) and a `return` in the body sets `done`, which stops the
/// generator at its next `yield` check and becomes the enclosing function's return. Steps match
/// the interpreter: the wrapper call is one, each body call (= each `yield`) is one, and an
/// empty one-iteration loop after a normal end is the final "no more elements" test.
#[derive(Clone)]
enum RetMode {
    Normal,
    /// in a generator's driver: `return` ends the generator, handing back `#st`
    Gen,
    /// in a loop body over a generator: `return` hands back `[true, value, (broke,) assigned...]`
    /// (`brk`: the body has a `break`, so the state has a `broke` entry)
    Body { written: Vec<String>, brk: bool },
}

/// Does a `break` in `b` leave this loop (not a nested one)?
fn breaks_out(b: &Block) -> bool {
    fn e(x: &Expr) -> bool {
        match &x.kind {
            ExprKind::If(br, els) => br.iter().any(|(c, b)| e(c) || breaks_out(b)) || els.as_ref().map_or(false, breaks_out),
            ExprKind::Match(s, arms) => e(s) || arms.iter().any(|a| breaks_out(&a.body)),
            ExprKind::Call(f, args) => e(f) || args.iter().any(e),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => e(a) || e(b),
            ExprKind::Unary(_, a) | ExprKind::Try(a) => e(a),
            ExprKind::List(xs) => xs.iter().any(e),
            ExprKind::Map(ps) => ps.iter().any(|(k, v)| e(k) || e(v)),
            ExprKind::Field(a, _) => e(a),
            ExprKind::With(a, fs) => e(a) || fs.iter().any(|(_, y)| e(y)),
            ExprKind::CallNamed(f, xs) => e(f) || xs.iter().any(|(_, y)| e(y)),
            // a lambda's body can't break out (the checker); the rest hold no statements
            ExprKind::Lambda(..) | ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Var(_) => false,
        }
    }
    b.iter().any(|s| match s {
        Stmt::Break { .. } => true,
        // a nested loop's own `break`s are its own; its test and iterable aren't
        Stmt::While { cond, .. } => e(cond),
        Stmt::For { iter, .. } => e(iter),
        Stmt::Let { value, .. } => e(value),
        Stmt::Assign { value, index, .. } => e(value) || index.as_ref().map_or(false, e),
        Stmt::Return { value, .. } => value.as_ref().map_or(false, e),
        Stmt::Continue { .. } => false,
        Stmt::Expr(x) => e(x),
    })
}

fn builtin_static(n: &str) -> Option<&'static str> {
    const B: &[&str] = &["print", "len", "push", "range", "str", "sqrt", "float", "int", "abs", "chars", "join", "split", "min", "max", "grid", "sum", "#head", "get", "keys", "values", "remove", "add", "set", "union", "intersection", "difference", "#map", "#in", "#elements", "#mget", "#mset", "args", "env", "read_line", "read_all", "dir", "read_file", "write_file", "list_dir", "subdir", "readonly", "parse_int", "parse_float", "starts_with", "ends_with", "trim", "format_float", "todo", "ord", "chr", "now", "seed", "random", "random_below", "par_map", "python", "py_call", "spawn", "wait", "#slice", "#slice_from", "find", "replace", "lower", "upper", "sort", "sort_by", "reverse", "floor", "ceil", "round", "pow", "exp", "log", "log2", "log10", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "hypot", "#pad", "#fail", "append_file", "open_lines", "next_line", "run", "run_input", "tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "tcp_close", "http", "eprint", "exit", "net", "py_start", "pop", "truncate", "checked_add", "checked_sub", "checked_mul", "checked_div", "checked_rem", "checked_neg", "swap", "fake_sys_from", "fake_dir_from", "attempt_from", "db_open", "db_run", "web_listen", "web_next", "web_reply", "web_file"];
    B.iter().copied().find(|b| *b == n)
}

fn assigns_to(b: &Block, name: &str) -> bool {
    fn e(x: &Expr, n: &str) -> bool {
        match &x.kind {
            ExprKind::If(br, els) => br.iter().any(|(c, b)| e(c, n) || assigns_to(b, n)) || els.as_ref().map_or(false, |b| assigns_to(b, n)),
            ExprKind::Match(s, arms) => e(s, n) || arms.iter().any(|a| assigns_to(&a.body, n)),
            ExprKind::Call(f, args) => e(f, n) || args.iter().any(|a| e(a, n)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => e(a, n) || e(b, n),
            ExprKind::Unary(_, a) | ExprKind::Try(a) => e(a, n),
            ExprKind::List(xs) => xs.iter().any(|a| e(a, n)),
            ExprKind::Map(ps) => ps.iter().any(|(k, v)| e(k, n) || e(v, n)),
            _ => false,
        }
    }
    b.iter().any(|s| match s {
        Stmt::Assign { target, value, .. } => target == name || e(value, name),
        Stmt::While { cond, body, .. } => e(cond, name) || assigns_to(body, name),
        Stmt::For { iter, body, .. } => e(iter, name) || assigns_to(body, name),
        Stmt::Let { value, .. } => e(value, name),
        Stmt::Return { value, .. } => value.as_ref().map_or(false, |v| e(v, name)),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::Expr(x) => e(x, name),
    })
}

impl<'a> Lower<'a> {
    fn slot(&mut self, name: &str) -> Slot {
        self.names.push(name.to_string());
        self.vars.push(true);
        self.tys.push(Repr::Any);
        self.names.len() as Slot - 1
    }
    fn set_ty(&mut self, s: Slot, r: Repr) {
        self.tys[s as usize] = r;
    }
    fn ty_of<T>(&self, map: impl Fn(&TypeInfo) -> Option<Repr>, _node: &T) -> Repr {
        self.ti.and_then(|t| map(t)).unwrap_or(Repr::Any)
    }
    fn temp(&mut self) -> Slot {
        let n = format!("t{}", self.names.len());
        let s = self.slot(&n);
        self.vars[s as usize] = false;
        s
    }
    fn lookup(&self, n: &str) -> Option<Slot> {
        self.scopes.iter().rev().find_map(|s| s.get(n).copied())
    }
    fn bind(&mut self, n: &str) -> Slot {
        let s = self.slot(n);
        self.scopes.last_mut().unwrap().insert(n.to_string(), s);
        s
    }

    fn block(&mut self, b: &Block, out: &mut Vec<Op>) -> Slot {
        self.scopes.push(HashMap::new());
        let mut result = None;
        for (i, s) in b.iter().enumerate() {
            let v = self.stmt(s, out);
            if i == b.len() - 1 {
                result = v;
            }
        }
        self.scopes.pop();
        match result {
            Some(v) => v,
            None => {
                let t = self.temp();
                out.push(Op::Lit { dst: t, lit: Lit::Unit });
                t
            }
        }
    }

    /// Returns the slot holding the value for expression statements, None otherwise.
    fn stmt(&mut self, s: &Stmt, out: &mut Vec<Op>) -> Option<Slot> {
        match s {
            Stmt::Let { name, value, .. } => {
                let v = self.expr(value, out);
                let x = self.bind(name);
                let r = self.ty_of(|t| t.binds.get(&addr(s)).copied(), s);
                self.set_ty(x, r);
                // `let b = xs[i]`: read straight into `b` (no temporary), so the element read can be
                // recognised as borrowable when `b` is only read
                if let Some(Op::Index { dst, .. }) = out.last_mut() {
                    if *dst == v && !self.vars[v as usize] && self.tys[v as usize] == r {
                        *dst = x;
                        return None;
                    }
                }
                out.push(Op::Mov { dst: x, src: own(v) });
                None
            }
            Stmt::Assign { target, index: Some(ix), value, span } if self.ti.map_or(false, |t| t.map_index.contains(&addr(s))) => {
                // `m[k] = v` on a Map: m = #mset(m, k, v), in place when m is unique
                let x = self.lookup(target).expect("checked: assignment target exists");
                let v = self.expr(value, out);
                let k = self.expr(ix, out);
                let t = self.temp();
                // the key and the value are handed over too: a new key is stored, not copied
                out.push(Op::Builtin { dst: t, name: "#mset", args: vec![own(x), own(k), own(v)], sp: *span });
                out.push(Op::Mov { dst: x, src: own(t) });
                None
            }
            Stmt::Assign { target, index, value, .. } => {
                let x = self.lookup(target).expect("checked: assignment target exists");
                match index {
                    None => {
                        let v = self.expr(value, out);
                        out.push(Op::Mov { dst: x, src: own(v) });
                    }
                    Some(ix) => {
                        let i = self.expr(ix, out);
                        let obj = self.ti.map_or(false, |ti| ti.heap_exprs.contains(&addr(value)));
                        let v = self.expr(value, out);
                        out.push(Op::SetIndex { list: x, idx: bor(i), val: own(v), sp: ix.span, checked: true, obj });
                    }
                }
                None
            }
            Stmt::While { cond, body, .. } => {
                let mut lb = Vec::new();
                let c = self.expr(cond, &mut lb);
                if loop_span(&lb).line == 0 {
                    // `while true`: nothing in the test has a position for the loop's step
                    let z = self.lit(Lit::Int(0), &mut lb);
                    let t = self.temp();
                    self.set_ty(t, Repr::Bool);
                    lb.push(Op::Bin { dst: t, op: BinOp::Ge, a: bor(z), b: bor(z), sp: cond.span, checked: true });
                }
                lb.push(Op::If { cond: bor(c), then: vec![], els: vec![Op::Break] });
                self.loops.push(Target::Plain);
                self.block(body, &mut lb);
                self.loops.pop();
                out.push(Op::Loop { body: lb });
                None
            }
            Stmt::For { var, iter, body, .. } if self.ti.map_or(false, |t| t.gen_fors.contains(&addr(s))) => {
                self.for_gen(s, var, iter, body, out);
                None
            }
            Stmt::For { var, iter, body, span } if self.ti.map_or(false, |t| t.poly_fors.contains(&addr(s))) => {
                // generic code over any iterable: a generator, or else a List/Map/Set as a list
                let v = self.expr(iter, out);
                let t = self.slot("for.any");
                out.push(Op::Mov { dst: t, src: own(v) });
                let isg = self.temp();
                self.set_ty(isg, Repr::Bool);
                out.push(Op::Builtin { dst: isg, name: "#is_gen", args: vec![bor(t)], sp: iter.span });
                let mut then = Vec::new();
                self.for_gen_value(s, var, t, body, iter.span, &mut then);
                let mut els = Vec::new();
                let l = self.slot("for.list");
                els.push(Op::Builtin { dst: l, name: "#iter_list", args: vec![bor(t)], sp: iter.span });
                self.for_list(s, var, l, body, *span, iter.span, &mut els);
                out.push(Op::If { cond: bor(isg), then, els });
                None
            }
            Stmt::For { var, iter, body, span } => {
                // `for x in range(..)` counts directly instead of building the list.
                if let ExprKind::Call(f, rargs) = &iter.kind {
                    if let ExprKind::Var(n) = &f.kind {
                        if n == "range" && (rargs.len() == 1 || rargs.len() == 2) && self.lookup(n).is_none() && !self.globals.contains_key(n) {
                            let (lo, hi) = if rargs.len() == 1 {
                                let z = self.lit(Lit::Int(0), out);
                                (z, self.expr(&rargs[0], out))
                            } else {
                                (self.expr(&rargs[0], out), self.expr(&rargs[1], out))
                            };
                            let i = self.slot("for.i");
                            self.set_ty(i, Repr::Int);
                            out.push(Op::Mov { dst: i, src: own(lo) });
                            let end = self.slot("for.end");
                            self.set_ty(end, Repr::Int);
                            out.push(Op::Mov { dst: end, src: own(hi) });
                            let mut lb = Vec::new();
                            let done = self.temp();
                            self.set_ty(done, Repr::Bool);
                            lb.push(Op::Bin { dst: done, op: BinOp::Ge, a: bor(i), b: bor(end), sp: iter.span, checked: true });
                            lb.push(Op::If { cond: bor(done), then: vec![Op::Break], els: vec![] });
                            self.scopes.push(HashMap::new());
                            let x = self.bind(var);
                            self.set_ty(x, Repr::Int);
                            lb.push(Op::Mov { dst: x, src: own(i) });
                            // the counter moves on before the body, so `continue` is a jump to the
                            // top (i < end here, so i + 1 can't overflow)
                            let one = self.temp();
                            self.set_ty(one, Repr::Int);
                            lb.push(Op::Lit { dst: one, lit: Lit::Int(1) });
                            let next = self.temp();
                            self.set_ty(next, Repr::Int);
                            lb.push(Op::Bin { dst: next, op: BinOp::Add, a: bor(i), b: bor(one), sp: *span, checked: true });
                            lb.push(Op::Mov { dst: i, src: own(next) });
                            self.loops.push(Target::Plain);
                            self.block(body, &mut lb);
                            self.loops.pop();
                            self.scopes.pop();
                            out.push(Op::Loop { body: lb });
                            return None;
                        }
                    }
                }
                // Iterate over the value the list had when the loop started (value semantics).
                let keys = self.ti.and_then(|t| t.iters.get(&addr(iter)).copied());
                let list = match &iter.kind {
                    ExprKind::Var(n) if keys.is_none() && self.lookup(n).is_some() && !assigns_to(body, n) => self.lookup(n).unwrap(),
                    _ => {
                        let mut v = self.expr(iter, out);
                        if let Some(k) = keys {
                            // a Map or Set in a specialized copy: its keys or elements
                            let kv = self.temp();
                            out.push(Op::Builtin { dst: kv, name: k, args: vec![bor(v)], sp: iter.span });
                            v = kv;
                        }
                        let t = self.slot("for.list");
                        out.push(Op::Mov { dst: t, src: own(v) });
                        t
                    }
                };
                self.for_list(s, var, list, body, *span, iter.span, out);
                None
            }
            Stmt::Return { value, .. } => {
                let v = match value {
                    Some(e) => self.expr(e, out),
                    None => {
                        let t = self.temp();
                        out.push(Op::Lit { dst: t, lit: Lit::Unit });
                        t
                    }
                };
                self.lower_return(v, out);
                None
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {
                let brk = matches!(s, Stmt::Break { .. });
                match self.loops.last().cloned().expect("checked: break/continue inside a loop") {
                    Target::Plain => out.push(if brk { Op::Break } else { Op::Continue }),
                    Target::InlineYield => {
                        assert!(!brk, "a loop body with `break` isn't inlined");
                        out.push(Op::Break);
                    }
                    Target::Body { written } => {
                        // the body ends here: hand back the state (`break`: done, and broke; the
                        // state has a `broke` entry only when the body has a `break`)
                        let has_broke = matches!(self.ret_mode, RetMode::Body { brk: true, .. });
                        let u = self.lit(Lit::Unit, out);
                        let t = self.state_update(brk, u, &written, has_broke.then_some(brk), out);
                        out.push(Op::Ret { val: own(t) });
                    }
                }
                None
            }
            Stmt::Expr(e) => Some(self.expr(e, out)),
        }
    }

    /// The loop over a list held in `list` (see `Stmt::For`).
    fn for_list(&mut self, s: &Stmt, var: &str, list: Slot, body: &Block, span: Span, iter_span: Span, out: &mut Vec<Op>) {
        {
            {
                let n = self.slot("for.len");
                self.set_ty(n, Repr::Int);
                out.push(Op::Builtin { dst: n, name: "len", args: vec![bor(list)], sp: span });
                let i = self.slot("for.i");
                self.set_ty(i, Repr::Int);
                out.push(Op::Lit { dst: i, lit: Lit::Int(0) });
                let mut lb = Vec::new();
                let done = self.temp();
                self.set_ty(done, Repr::Bool);
                lb.push(Op::Bin { dst: done, op: BinOp::Ge, a: bor(i), b: bor(n), sp: iter_span, checked: true });
                lb.push(Op::If { cond: bor(done), then: vec![Op::Break], els: vec![] });
                self.scopes.push(HashMap::new());
                let x = self.bind(var);
                let r = self.ty_of(|t| t.binds.get(&addr(s)).copied(), s);
                self.set_ty(x, r);
                lb.push(Op::Index { dst: x, base: bor(list), idx: bor(i), sp: span, borrow: false, checked: true, take: false, obj: false });
                // the index moves on before the body, so `continue` is a jump to the top
                let one = self.temp();
                self.set_ty(one, Repr::Int);
                lb.push(Op::Lit { dst: one, lit: Lit::Int(1) });
                let next = self.temp();
                self.set_ty(next, Repr::Int);
                lb.push(Op::Bin { dst: next, op: BinOp::Add, a: bor(i), b: bor(one), sp: span, checked: true });
                lb.push(Op::Mov { dst: i, src: own(next) });
                self.loops.push(Target::Plain);
                self.block(body, &mut lb);
                self.loops.pop();
                self.scopes.pop();
                out.push(Op::Loop { body: lb });
            }
        }
    }

    fn expr(&mut self, e: &Expr, out: &mut Vec<Op>) -> Slot {
        let before = self.names.len() as Slot;
        let s = self.expr_inner(e, out);
        if s >= before && !self.vars[s as usize] {
            let r = self.ty_of(|t| t.exprs.get(&addr(e)).copied(), e);
            self.set_ty(s, r);
        }
        s
    }

    fn expr_inner(&mut self, e: &Expr, out: &mut Vec<Op>) -> Slot {
        let sp = e.span;
        match &e.kind {
            ExprKind::Field(..) | ExprKind::With(..) | ExprKind::CallNamed(..) => {
                unreachable!("record syntax is lowered to `match` before IR lowering (records::desugar)")
            }
            ExprKind::Int(v) => self.lit(Lit::Int(*v), out),
            ExprKind::Float(v) => self.lit(Lit::Float(*v), out),
            ExprKind::Bool(v) => self.lit(Lit::Bool(*v), out),
            ExprKind::Str(s) => self.lit(Lit::Str(s.as_str().into()), out),
            ExprKind::Unit => self.lit(Lit::Unit, out),
            ExprKind::Var(n0) => {
                if let Some(s) = self.lookup(n0) {
                    return s;
                }
                let devirt = self.ti.and_then(|ti| ti.devirt.get(&addr(e)).cloned());
                let n = devirt.as_ref().unwrap_or(n0);
                let t = self.temp();
                if let Some(&f) = self.globals.get(n) {
                    out.push(Op::FnVal { dst: t, func: f });
                } else if let Some(&arity) = self.ctors.get(n) {
                    if arity == 0 {
                        out.push(Op::Ctor { dst: t, name: n.as_str().into(), fields: vec![], reuse: None });
                    } else {
                        out.push(Op::CtorFn { dst: t, name: n.as_str().into(), arity });
                    }
                } else {
                    out.push(Op::BuiltinVal { dst: t, name: builtin_static(n).expect("checked: name exists") });
                }
                t
            }
            ExprKind::List(items) => {
                let args: Vec<Arg> = items.iter().map(|x| own(self.expr(x, out))).collect();
                let t = self.temp();
                out.push(Op::List { dst: t, items: args });
                t
            }
            ExprKind::Map(pairs) => {
                let mut args = Vec::new();
                for (k, v) in pairs {
                    args.push(bor(self.expr(k, out)));
                    args.push(bor(self.expr(v, out)));
                }
                let t = self.temp();
                out.push(Op::Builtin { dst: t, name: "#map", args, sp });
                t
            }
            ExprKind::Binary(BinOp::In, l, r) => {
                let x = self.expr(l, out);
                let c = self.expr(r, out);
                let t = self.temp();
                self.set_ty(t, Repr::Bool);
                out.push(Op::Builtin { dst: t, name: "#in", args: vec![bor(x), bor(c)], sp });
                t
            }
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                let a = self.expr(l, out);
                let t = self.temp();
                let mut rhs = Vec::new();
                let b = self.expr(r, &mut rhs);
                rhs.push(Op::Mov { dst: t, src: own(b) });
                let short = vec![Op::Lit { dst: t, lit: Lit::Bool(*op == BinOp::Or) }];
                let (then, els) = if *op == BinOp::And { (rhs, short) } else { (short, rhs) };
                out.push(Op::If { cond: bor(a), then, els });
                t
            }
            ExprKind::Binary(op, l, r) => {
                let a = self.expr(l, out);
                let b = self.expr(r, out);
                let t = self.temp();
                out.push(Op::Bin { dst: t, op: *op, a: bor(a), b: bor(b), sp, checked: true });
                t
            }
            ExprKind::Unary(op, x) => {
                let a = self.expr(x, out);
                let t = self.temp();
                out.push(Op::Un { dst: t, op: *op, a: bor(a), sp });
                t
            }
            ExprKind::Call(f, args) => {
                if let ExprKind::Var(n0) = &f.kind {
                    // a trait method at a known type calls its impl directly (no run-time dispatch)
                    let devirt = self.ti.and_then(|ti| ti.devirt.get(&addr(&**f)).cloned());
                    let n = devirt.as_ref().unwrap_or(n0);
                    if self.lookup(n0).is_none() {
                        if let Some(&fi) = self.globals.get(n) {
                            let av: Vec<Arg> = args.iter().map(|a| own(self.expr(a, out))).collect();
                            let t = self.temp();
                            out.push(Op::Call { dst: t, func: fi, args: av, sp });
                            return t;
                        }
                        if self.ctors.contains_key(n) {
                            let av: Vec<Arg> = args.iter().map(|a| own(self.expr(a, out))).collect();
                            let t = self.temp();
                            out.push(Op::Ctor { dst: t, name: n.as_str().into(), fields: av, reuse: None });
                            return t;
                        }
                        if n == "#yield" && !self.inlining.is_empty() {
                            let v = self.expr(&args[0], out);
                            self.yield_inline(v, sp, out);
                            return self.lit(Lit::Unit, out);
                        }
                        if n == "#yield" {
                            // `#st = #k(#st, v); if #st[0]: return` (see RetMode)
                            let v = self.expr(&args[0], out);
                            let k = self.lookup("#k").expect("checked: yield in a generator");
                            let st = self.lookup("#st").expect("checked: yield in a generator");
                            let t = self.temp();
                            out.push(Op::CallVal { dst: t, f: bor(k), args: vec![own(st), own(v)], sp });
                            out.push(Op::Mov { dst: st, src: own(t) });
                            let d = self.read_index(st, 0, sp, out);
                            let mut then = Vec::new();
                            let u = self.lit(Lit::Unit, &mut then);
                            self.lower_return(u, &mut then);
                            out.push(Op::If { cond: bor(d), then, els: vec![] });
                            return self.lit(Lit::Unit, out);
                        }
                        if n == "#extern" {
                            // `extern fn` (36a): the signature travels in the builtin's name
                            let sig = match args.first().map(|a| &a.kind) {
                                Some(ExprKind::Str(s)) => s.clone(),
                                _ => String::new(),
                            };
                            let name: &'static str = Box::leak(format!("#extern:{}", sig).into_boxed_str());
                            let av: Vec<Arg> = args.iter().skip(1).map(|a| bor(self.expr(a, out))).collect();
                            let t = self.temp();
                            out.push(Op::Builtin { dst: t, name, args: av, sp });
                            return t;
                        }
                        if let Some(b) = builtin_static(n) {
                            if b == "push" && args.len() == 2 {
                                let l = self.expr(&args[0], out);
                                let x = self.expr(&args[1], out);
                                let t = self.temp();
                                out.push(Op::Push { dst: t, list: own(l), item: own(x), sp });
                                return t;
                            }
                            if b == "get" && args.len() == 2 {
                                // get(m, k) = if k in m: Some(m[k]) else: None
                                let m = self.expr(&args[0], out);
                                let k = self.expr(&args[1], out);
                                let (c, t, v) = (self.temp(), self.temp(), self.temp());
                                self.set_ty(c, Repr::Bool);
                                out.push(Op::Builtin { dst: c, name: "#in", args: vec![bor(k), bor(m)], sp });
                                let then = vec![
                                    Op::Builtin { dst: v, name: "#mget", args: vec![bor(m), bor(k)], sp },
                                    Op::Ctor { dst: t, name: "Some".into(), fields: vec![own(v)], reuse: None },
                                ];
                                let els = vec![Op::Ctor { dst: t, name: "None".into(), fields: vec![], reuse: None }];
                                out.push(Op::If { cond: bor(c), then, els });
                                return t;
                            }
                            // add/remove/pop/truncate/swap take the collection (in place when it's
                            // unique), like push
                            let owns = matches!(b, "add" | "remove" | "pop" | "truncate" | "swap");
                            let av: Vec<Arg> = args.iter().enumerate().map(|(i, a)| if i == 0 && owns { own(self.expr(a, out)) } else { bor(self.expr(a, out)) }).collect();
                            let t = self.temp();
                            out.push(Op::Builtin { dst: t, name: b, args: av, sp });
                            return t;
                        }
                    }
                }
                let fv = self.expr(f, out);
                let av: Vec<Arg> = args.iter().map(|a| own(self.expr(a, out))).collect();
                let t = self.temp();
                out.push(Op::CallVal { dst: t, f: bor(fv), args: av, sp });
                t
            }
            ExprKind::Index(b, i) if self.ti.map_or(false, |t| t.map_index.contains(&addr(e))) => {
                let bv = self.expr(b, out);
                let iv = self.expr(i, out);
                let t = self.temp();
                let r = self.ty_of(|ti| ti.exprs.get(&addr(e)).copied(), e);
                self.set_ty(t, r);
                out.push(Op::Builtin { dst: t, name: "#mget", args: vec![bor(bv), bor(iv)], sp: i.span });
                t
            }
            ExprKind::Index(b, i) => {
                let bv = self.expr(b, out);
                let iv = self.expr(i, out);
                let t = self.temp();
                let obj = self.ti.map_or(false, |ti| ti.list_exprs.contains(&addr(&**b)) && ti.heap_exprs.contains(&addr(e)));
                out.push(Op::Index { dst: t, base: bor(bv), idx: bor(iv), sp: i.span, borrow: false, checked: true, take: false, obj });
                t
            }
            // `if false: x else: y` is y: a branch that can't run isn't lowered (the parser writes
            // one to make a list pattern's value a List for the checker, #15; it costs nothing)
            ExprKind::If(branches, Some(els)) if branches.len() == 1 && matches!(branches[0].0.kind, ExprKind::Bool(false)) => {
                self.scopes.push(HashMap::new());
                let v = self.block(els, out);
                self.scopes.pop();
                v
            }
            ExprKind::If(branches, els) => {
                let t = self.temp();
                let has_else = els.is_some();
                let op = self.lower_if(branches, els.as_ref(), t, has_else);
                // conditions of the first branch are evaluated in `out`; nested ones live in `els`
                out.extend(op);
                if !has_else {
                    out.push(Op::Lit { dst: t, lit: Lit::Unit });
                }
                t
            }
            ExprKind::Match(scrut, arms) if arms.len() == 1 && matches!(arms[0].pattern, Pattern::Bind(_)) => {
                // `match e: x => body` is a let: no Match op, so what follows stays in the same
                // straight-line sequence (records' `with` lowers to this)
                let s = self.expr(scrut, out);
                self.scopes.push(HashMap::new());
                let Pat::Bind(b) = self.pattern(&arms[0].pattern) else { unreachable!() };
                out.push(Op::Mov { dst: b, src: own(s) });
                let v = self.block(&arms[0].body, out);
                self.scopes.pop();
                v
            }
            ExprKind::Match(scrut, arms) => {
                let s = self.expr(scrut, out);
                let t = self.temp();
                let mut irarms = Vec::new();
                for arm in arms {
                    self.scopes.push(HashMap::new());
                    let pat = self.pattern(&arm.pattern);
                    let mut body = Vec::new();
                    let v = self.block(&arm.body, &mut body);
                    body.push(Op::Mov { dst: t, src: own(v) });
                    self.scopes.pop();
                    irarms.push((pat, body));
                }
                out.push(Op::Match { scrut: bor(s), arms: irarms, sp });
                t
            }
            ExprKind::Try(x) => {
                // match x: Some(v)/Ok(v) => v; _ => return x   (None/Err are returned unchanged)
                let s = self.expr(x, out);
                let t = self.temp();
                let r = self.ty_of(|ti| ti.exprs.get(&addr(e)).copied(), e);
                self.set_ty(t, r);
                let ctors: Vec<&str> = match self.ti.and_then(|ti| ti.tries.get(&addr(e)).copied()) {
                    Some(k) => vec![k],
                    None => vec!["Some", "Ok"],
                };
                let mut arms = Vec::new();
                for c in ctors {
                    let v = self.temp();
                    self.set_ty(v, r);
                    arms.push((Pat::Ctor(c.into(), vec![Pat::Bind(v)]), vec![Op::Mov { dst: t, src: own(v) }]));
                }
                // the early return: from the function, also when `?` is in a loop body over a
                // generator (which is a function of its own here, see RetMode)
                let mut fail = Vec::new();
                self.lower_return(s, &mut fail);
                arms.push((Pat::Wild, fail));
                out.push(Op::Match { scrut: bor(s), arms, sp });
                t
            }
            ExprKind::Lambda(params, body) => {
                let caps: Vec<(String, Slot)> = graph::lambda_free_names(params, body)
                    .into_iter()
                    .filter_map(|n| self.lookup(&n).map(|s| (n, s)))
                    .collect();
                let idx = self.base + self.lambdas.len();
                let lname = format!("{}$lambda{}", self.fn_name, self.lambdas.len());
                self.lambdas.push(IrFn {
                    name: lname.clone(),
                    n_params: 0,
                    borrowed: vec![],
                    may_borrow: vec![],
                    n_caps: 0,
                    n_slots: 0,
                    slot_names: vec![],
                    is_var: vec![],
                    borrowed_slots: vec![],
                    slot_types: vec![],
                    ret: Repr::Any,
                    body: vec![],
                    uncounted: false,
                }); // placeholder reserves the index
                // (an unboxed record is captured boxed: closure environments hold `V`s, lent)
                let cap_tys: Vec<Repr> = caps.iter().map(|(_, s)| boxed_rec(self.tys[*s as usize])).collect();
                let mut inner = Lower {
                    ti: self.ti,
                    globals: self.globals,
                    ctors: self.ctors,
                    lambdas: &mut *self.lambdas,
                    base: self.base,
                    scopes: vec![HashMap::new()],
                    names: vec![],
                    vars: vec![],
                    tys: vec![],
                    fn_name: lname.clone(),
                    ret_mode: RetMode::Normal,
                    inline_gens: self.inline_gens,
                    inlining: vec![],
                    loops: vec![],
                };
                for (k, (n, _)) in caps.iter().enumerate() {
                    let b = inner.bind(n);
                    inner.set_ty(b, cap_tys[k]);
                }
                for (k, p) in params.iter().enumerate() {
                    let b = inner.bind(&p.name);
                    let r = inner.ty_of(|t| t.lam_params.get(&(addr(e), k)).copied(), e);
                    inner.set_ty(b, r);
                }
                let mut ib = Vec::new();
                let v = inner.expr(body, &mut ib);
                ib.push(Op::Ret { val: own(v) });
                let lam_ret = inner.ty_of(|t| t.exprs.get(&addr(&**body)).copied(), e);
                let n_params = caps.len() + params.len();
                let mut may_borrow = vec![true; caps.len()];
                may_borrow.extend(vec![false; params.len()]);
                let f = IrFn {
                    name: lname,
                    n_params,
                    borrowed: vec![false; n_params],
                    may_borrow,
                    n_caps: caps.len(),
                    n_slots: inner.names.len() as u32,
                    slot_names: inner.names,
                    borrowed_slots: vec![false; inner.vars.len()],
                    is_var: inner.vars,
                    slot_types: inner.tys,
                    ret: lam_ret,
                    body: ib,
                    uncounted: false,
                };
                self.lambdas[idx - self.base] = f;
                let t = self.temp();
                out.push(Op::Closure { dst: t, func: idx, caps: caps.iter().map(|(_, s)| own(*s)).collect(), lent: false });
                t
            }
        }
    }

    fn lower_if(&mut self, branches: &[(Expr, Block)], els: Option<&Block>, t: Slot, has_else: bool) -> Vec<Op> {
        let mut out = Vec::new();
        let (cond, body) = &branches[0];
        let c = self.expr(cond, &mut out);
        let mut then = Vec::new();
        let v = self.block(body, &mut then);
        if has_else {
            then.push(Op::Mov { dst: t, src: own(v) });
        }
        let els_ops = if branches.len() > 1 {
            self.lower_if(&branches[1..], els, t, has_else)
        } else if let Some(b) = els {
            let mut eo = Vec::new();
            let v = self.block(b, &mut eo);
            eo.push(Op::Mov { dst: t, src: own(v) });
            eo
        } else {
            vec![]
        };
        out.push(Op::If { cond: bor(c), then, els: els_ops });
        out
    }

    fn lower_return(&mut self, v: Slot, out: &mut Vec<Op>) {
        match self.ret_mode.clone() {
            RetMode::Normal => out.push(Op::Ret { val: own(v) }),
            RetMode::Gen => {
                let st = self.lookup("#st").expect("generator state");
                out.push(Op::Ret { val: own(st) });
            }
            RetMode::Body { written, brk } => {
                let t = self.state_update(true, v, &written, brk.then_some(false), out);
                out.push(Op::Ret { val: own(t) });
            }
        }
    }

    /// the incoming state, updated: `[done, value, (broke,) assigned variables...]` (in place:
    /// the state list is always unique, so a yield allocates nothing). `broke` is there when the
    /// loop body has a `break`.
    fn state_update(&mut self, done: bool, v: Slot, written: &[String], broke: Option<bool>, out: &mut Vec<Op>) -> Slot {
        let st = self.lookup("#state").expect("loop state");
        let d = self.lit(Lit::Bool(done), out);
        let put = |me: &mut Self, k: i64, x: Slot, out: &mut Vec<Op>| {
            let i = me.lit(Lit::Int(k), out);
            out.push(Op::SetIndex { list: st, idx: bor(i), val: own(x), sp: Span::default(), checked: true, obj: false });
        };
        put(self, 0, d, out);
        put(self, 1, v, out);
        if let Some(b) = broke {
            let bv = self.lit(Lit::Bool(b), out);
            put(self, 2, bv, out);
        }
        let base = if broke.is_some() { 3 } else { 2 };
        for (k, w) in written.iter().enumerate() {
            let x = self.lookup(w).expect("loop state variable");
            put(self, base + k as i64, x, out);
        }
        st
    }

    fn read_index(&mut self, list: Slot, k: i64, sp: Span, out: &mut Vec<Op>) -> Slot {
        let i = self.lit(Lit::Int(k), out);
        let t = self.temp();
        out.push(Op::Index { dst: t, base: bor(list), idx: bor(i), sp, borrow: false, checked: true, take: false, obj: false });
        t
    }

    /// Read a state list's entry by moving it out (the list is private to the generator protocol
    /// and each entry is read once, so the hole is never seen): values keep their uniqueness.
    fn take_index(&mut self, list: Slot, k: i64, sp: Span, out: &mut Vec<Op>) -> Slot {
        let i = self.lit(Lit::Int(k), out);
        let t = self.temp();
        out.push(Op::Index { dst: t, base: bor(list), idx: bor(i), sp, borrow: false, checked: true, take: true, obj: false });
        t
    }

    /// `for x in g(args)` with a generator that can be inlined: its body is lowered right here,
    /// in its own scope, and each `yield v` lowers the loop body in the loop's scope with
    /// `x = v`, as the interpreter runs it. No closure, no state list: an ordinary loop.
    fn for_gen_inline(&mut self, s: &Stmt, var: &str, g: &FnDef, args: &[Expr], iter: &Expr, body: &Block, out: &mut Vec<Op>) {
        let sp = iter.span;
        let vals: Vec<Slot> = args.iter().map(|a| self.expr(a, out)).collect();
        // the call that made the generator is a step
        self.one_step(sp, out);
        let mut gscope = HashMap::new();
        for (i, (p, v)) in g.params.iter().zip(vals).enumerate() {
            let x = self.slot(&p.name);
            let r = self.ty_of(|t| t.params.get(&(addr(g), i)).copied(), g);
            self.set_ty(x, r);
            out.push(Op::Mov { dst: x, src: own(v) });
            gscope.insert(p.name.clone(), x);
        }
        let elem = self.ty_of(|t| t.binds.get(&addr(s)).copied(), s);
        let mine = std::mem::replace(&mut self.scopes, vec![gscope]);
        self.inlining.push(Inline { var: var.to_string(), elem, body: body as *const Block, scopes: mine });
        self.block(&g.body, out);
        let h = self.inlining.pop().expect("inline");
        self.scopes = h.scopes;
        self.one_step(sp, out);
    }

    /// exactly one step, reported at `sp`: a loop that runs once
    fn one_step(&mut self, sp: Span, out: &mut Vec<Op>) {
        let z = self.lit(Lit::Int(0), out);
        let t = self.temp();
        self.set_ty(t, Repr::Bool);
        out.push(Op::Loop { body: vec![Op::Bin { dst: t, op: BinOp::Ge, a: bor(z), b: bor(z), sp, checked: true }, Op::Break] });
    }

    /// `yield v` inside an inlined generator: the loop body, once, with `x = v`.
    fn yield_inline(&mut self, v: Slot, sp: Span, out: &mut Vec<Op>) {
        let mut h = self.inlining.pop().expect("inline");
        let gen_scopes = std::mem::replace(&mut self.scopes, std::mem::take(&mut h.scopes));
        // one step per element, then the body (a loop that runs once: no `break` in Trine, and
        // `return` leaves the function as it should)
        let z = self.lit(Lit::Int(0), out);
        let t = self.temp();
        self.set_ty(t, Repr::Bool);
        let mut lb = vec![Op::Bin { dst: t, op: BinOp::Ge, a: bor(z), b: bor(z), sp, checked: true }];
        self.scopes.push(HashMap::new());
        let x = self.bind(&h.var);
        self.set_ty(x, h.elem);
        lb.push(Op::Mov { dst: x, src: own(v) });
        // SAFETY: see `Inline::body`
        let body: &Block = unsafe { &*h.body };
        self.loops.push(Target::InlineYield);
        self.block(body, &mut lb);
        self.loops.pop();
        self.scopes.pop();
        lb.push(Op::Break);
        out.push(Op::Loop { body: lb });
        h.scopes = std::mem::replace(&mut self.scopes, gen_scopes);
        self.inlining.push(h);
    }

    /// `for var in g: body` over a generator (see RetMode).
    fn for_gen(&mut self, s: &Stmt, var: &str, iter: &Expr, body: &Block, out: &mut Vec<Op>) {
        if let ExprKind::Call(f, args) = &iter.kind {
            if let ExprKind::Var(n) = &f.kind {
                if self.lookup(n).is_none() {
                    // (a body that can `break` stops the generator: the general loop does that)
                    if let Some(g) = self.inline_gens.get(n).copied().filter(|_| !breaks_out(body)) {
                        return self.for_gen_inline(s, var, g, args, iter, body, out);
                    }
                }
            }
        }
        let g = self.expr(iter, out);
        self.for_gen_value(s, var, g, body, iter.span, out)
    }

    /// The general loop over the generator value in `g` (see RetMode).
    fn for_gen_value(&mut self, s: &Stmt, var: &str, g: Slot, body: &Block, sp: Span, out: &mut Vec<Op>) {
        let (free, assigned) = graph::loop_body_vars(var, body);
        let written: Vec<(String, Slot)> = assigned.iter().filter_map(|n| self.lookup(n).map(|x| (n.clone(), x))).collect();
        let caps: Vec<(String, Slot)> = free.iter().filter(|n| !assigned.contains(*n)).filter_map(|n| self.lookup(n).map(|x| (n.clone(), x))).collect();
        let names: Vec<String> = written.iter().map(|(n, _)| n.clone()).collect();
        // a body that can `break` has a `broke` entry in the state (see RetMode::Body)
        let brk = breaks_out(body);
        let base = if brk { 3 } else { 2 };
        // the body as a function: (captures..., state, x) -> state
        let idx = self.base + self.lambdas.len();
        let lname = format!("{}$for{}", self.fn_name, self.lambdas.len());
        self.lambdas.push(placeholder());
        let cap_tys: Vec<Repr> = caps.iter().map(|(_, x)| boxed_rec(self.tys[*x as usize])).collect();
        let w_tys: Vec<Repr> = written.iter().map(|(_, x)| self.tys[*x as usize]).collect();
        let elem = self.ty_of(|t| t.binds.get(&addr(s)).copied(), s);
        let mut inner = Lower {
            ti: self.ti,
            globals: self.globals,
            ctors: self.ctors,
            lambdas: &mut *self.lambdas,
            base: self.base,
            scopes: vec![HashMap::new()],
            names: vec![],
            vars: vec![],
            tys: vec![],
            fn_name: lname.clone(),
            ret_mode: RetMode::Body { written: names.clone(), brk },
            inline_gens: self.inline_gens,
            inlining: vec![],
            loops: vec![Target::Body { written: names.clone() }],
        };
        for (k, (n, _)) in caps.iter().enumerate() {
            let b = inner.bind(n);
            inner.set_ty(b, cap_tys[k]);
        }
        let stp = inner.bind("#state");
        let x = inner.bind(var);
        inner.set_ty(x, elem);
        let mut ib = Vec::new();
        for (k, n) in names.iter().enumerate() {
            let t = inner.take_index(stp, base + k as i64, sp, &mut ib);
            let b = inner.bind(n);
            inner.set_ty(b, w_tys[k]);
            ib.push(Op::Mov { dst: b, src: own(t) });
        }
        inner.block(body, &mut ib);
        let u = inner.lit(Lit::Unit, &mut ib);
        let t = inner.state_update(false, u, &names, brk.then_some(false), &mut ib);
        ib.push(Op::Ret { val: own(t) });
        let n_params = caps.len() + 2;
        let mut may_borrow = vec![true; caps.len()];
        may_borrow.extend([false, false]);
        self.lambdas[idx - self.base] = IrFn {
            name: lname,
            n_params,
            borrowed: vec![false; n_params],
            may_borrow,
            n_caps: caps.len(),
            n_slots: inner.names.len() as u32,
            slot_names: inner.names,
            borrowed_slots: vec![false; inner.vars.len()],
            is_var: inner.vars,
            slot_types: inner.tys,
            ret: Repr::Any,
            body: ib,
            uncounted: false,
        };
        // the loop: run the generator with the body and the current state, then unpack
        let f = self.lit(Lit::Bool(false), out);
        let u = self.lit(Lit::Unit, out);
        let mut items = vec![own(f), own(u)];
        if brk {
            let b = self.lit(Lit::Bool(false), out);
            items.push(own(b));
        }
        items.extend(written.iter().map(|(_, x)| own(*x)));
        let st0 = self.temp();
        out.push(Op::List { dst: st0, items });
        let k = self.temp();
        out.push(Op::Closure { dst: k, func: idx, caps: caps.iter().map(|(_, x)| own(*x)).collect(), lent: false });
        let r = self.temp();
        out.push(Op::CallVal { dst: r, f: bor(g), args: vec![own(k), own(st0)], sp });
        for (k, (_, x)) in written.iter().enumerate() {
            let t = self.take_index(r, base + k as i64, sp, out);
            out.push(Op::Mov { dst: *x, src: own(t) });
        }
        let d = self.read_index(r, 0, sp, out);
        let mut ret = Vec::new();
        let rv = self.take_index(r, 1, sp, &mut ret);
        self.lower_return(rv, &mut ret);
        // done: a `return` in the body (leave), or a `break` (carry on after the loop)
        let then = if brk {
            let mut t = Vec::new();
            let b = self.read_index(r, 2, sp, &mut t);
            t.push(Op::If { cond: bor(b), then: vec![], els: ret });
            t
        } else {
            ret
        };
        // not done: the final "no more elements" step of a loop (the comparison gives the step its
        // position); a `break` skips it, as the interpreter does
        let mut els = Vec::new();
        let z = self.lit(Lit::Int(0), &mut els);
        let t = self.temp();
        self.set_ty(t, Repr::Bool);
        els.push(Op::Loop { body: vec![Op::Bin { dst: t, op: BinOp::Ge, a: bor(z), b: bor(z), sp, checked: true }, Op::Break] });
        out.push(Op::If { cond: bor(d), then, els });
    }

    fn lit(&mut self, lit: Lit, out: &mut Vec<Op>) -> Slot {
        let t = self.temp();
        let r = match lit {
            Lit::Int(_) => Repr::Int,
            Lit::Float(_) => Repr::Float,
            Lit::Bool(_) => Repr::Bool,
            _ => Repr::Any,
        };
        self.set_ty(t, r);
        out.push(Op::Lit { dst: t, lit });
        t
    }

    fn pattern(&mut self, p: &Pattern) -> Pat {
        match p {
            Pattern::CtorNamed(..) => unreachable!("named patterns are resolved at parse time"),
            Pattern::List(..) => unreachable!("list patterns are rewritten by the parser"),
            Pattern::Wildcard => Pat::Wild,
            Pattern::Bind(n) => {
                let b = self.bind(n);
                let r = self.ty_of(|t| t.pats.get(&addr(p)).copied(), p);
                self.set_ty(b, r);
                Pat::Bind(b)
            }
            Pattern::Int(i) => Pat::Int(*i),
            Pattern::Str(s) => Pat::Str(s.clone()),
            Pattern::Bool(b) => Pat::Bool(*b),
            Pattern::Ctor(c, subs, _) => Pat::Ctor(c.as_str().into(), subs.iter().map(|s| self.pattern(s)).collect()),
        }
    }
}

/// Lower with representations from the type checker when the program checks (it always does on
/// the normal paths); scalar slots then never pay for refcounting decisions.
pub fn lower(prog: &Program) -> IrProgram {
    match crate::types::check(prog) {
        Ok(c) => lower_checked(prog, &c),
        Err(_) => lower_with(prog, None),
    }
}

/// Lower a program `checked` describes (no further type check unless specialization adds copies).
pub fn lower_checked(prog: &Program, checked: &crate::types::Checked) -> IrProgram {
    // trait-constrained generic functions get a copy per known instantiation (see `mono`)
    match crate::mono::specialize_from(prog, checked) {
        Some((p, c)) => lower_with(&p, Some(&c.info)),
        None => lower_with(prog, Some(&checked.info)),
    }
}

/// `lower_unspecialized` for a program `checked` already describes.
pub fn lower_unspecialized_checked(prog: &Program, checked: &crate::types::Checked) -> IrProgram {
    lower_with(prog, Some(&checked.info))
}

/// Lower without specialization (generic code runs through trait dispatchers).
pub fn lower_unspecialized(prog: &Program) -> IrProgram {
    match crate::types::check(prog) {
        Ok(c) => lower_with(prog, Some(&c.info)),
        Err(_) => lower_with(prog, None),
    }
}

/// Lower with the checker's representations, for unboxed native code.
pub fn lower_typed(prog: &Program, ti: &TypeInfo) -> IrProgram {
    lower_with(prog, Some(ti))
}

fn lower_with(prog: &Program, ti: Option<&TypeInfo>) -> IrProgram {
    let fns: Vec<&FnDef> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f) } else { None }).collect();
    let globals: HashMap<String, usize> = fns.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
    let mut ctors = HashMap::new();
    for item in &prog.items {
        if let Item::Type(t) = item {
            for v in &t.variants {
                ctors.insert(v.name.clone(), v.fields.len());
            }
        }
    }
    let inline_gens: HashMap<String, &FnDef> = fns.iter().filter(|f| f.yields.is_some() && ti.map_or(false, |t| inlinable(&f.body, t))).map(|f| (f.name.clone(), *f)).collect();
    let mut lambdas = Vec::new();
    let mut out = Vec::new();
    for f in &fns {
        let mut l = Lower { ti, globals: &globals, ctors: &ctors, lambdas: &mut lambdas, base: fns.len(), scopes: vec![HashMap::new()], names: vec![], vars: vec![], tys: vec![], fn_name: f.name.clone(), ret_mode: RetMode::Normal, inline_gens: &inline_gens, inlining: vec![], loops: vec![] };
        for (i, p) in f.params.iter().enumerate() {
            let b = l.bind(&p.name);
            let r = l.ty_of(|t| t.params.get(&(addr(*f), i)).copied(), *f);
            l.set_ty(b, r);
        }
        let mut body = Vec::new();
        if f.yields.is_some() {
            // a generator: this function returns a closure over its arguments; the closure's
            // function is the driver (see RetMode)
            let params: Vec<Slot> = (0..f.params.len() as Slot).collect();
            let ptys: Vec<Repr> = params.iter().map(|p| l.tys[*p as usize]).collect();
            let idx = l.base + l.lambdas.len();
            let dname = format!("{}$gen", f.name);
            l.lambdas.push(placeholder());
            let mut d = Lower { ti, globals: &globals, ctors: &ctors, lambdas: &mut *l.lambdas, base: fns.len(), scopes: vec![HashMap::new()], names: vec![], vars: vec![], tys: vec![], fn_name: dname.clone(), ret_mode: RetMode::Gen, inline_gens: &inline_gens, inlining: vec![], loops: vec![] };
            for (i, p) in f.params.iter().enumerate() {
                let b = d.bind(&p.name);
                d.set_ty(b, boxed_rec(ptys[i]));
            }
            d.bind("#k");
            let st = d.bind("#st");
            let mut db = Vec::new();
            d.block(&f.body, &mut db);
            db.push(Op::Ret { val: own(st) });
            let n_params = f.params.len() + 2;
            let mut may_borrow = vec![true; f.params.len()];
            may_borrow.extend([false, false]);
            let drv = IrFn {
                name: dname,
                n_params,
                borrowed: vec![false; n_params],
                may_borrow,
                n_caps: f.params.len(),
                n_slots: d.names.len() as u32,
                slot_names: d.names,
                borrowed_slots: vec![false; d.vars.len()],
                is_var: d.vars,
                slot_types: d.tys,
                ret: Repr::Any,
                body: db,
                uncounted: true,
            };
            l.lambdas[idx - l.base] = drv;
            let t = l.temp();
            body.push(Op::Closure { dst: t, func: idx, caps: params.iter().map(|p| own(*p)).collect(), lent: false });
            body.push(Op::Ret { val: own(t) });
        } else {
            let v = l.block(&f.body, &mut body);
            body.push(Op::Ret { val: own(v) });
        }
        out.push(IrFn {
            name: f.name.clone(),
            n_params: f.params.len(),
            borrowed: vec![false; f.params.len()],
            may_borrow: vec![true; f.params.len()],
            n_caps: 0,
            n_slots: l.names.len() as u32,
            slot_names: l.names,
            borrowed_slots: vec![false; l.vars.len()],
            is_var: l.vars,
            slot_types: l.tys,
            ret: ti.and_then(|t| t.fn_ret.get(&f.name).copied()).unwrap_or(Repr::Any),
            body,
            uncounted: matches!(f.origin, crate::ast::FnOrigin::Dispatch { .. }),
        });
    }
    out.extend(lambdas);
    IrProgram { fns: out, index: globals, drop_specialization: false, float_recs: ti.map(|t| t.float_recs.clone()).unwrap_or_default() }
}

fn placeholder() -> IrFn {
    IrFn {
        name: String::new(),
        n_params: 0,
        borrowed: vec![],
        may_borrow: vec![],
        n_caps: 0,
        n_slots: 0,
        slot_names: vec![],
        is_var: vec![],
        borrowed_slots: vec![],
        slot_types: vec![],
        ret: Repr::Any,
        body: vec![],
        uncounted: false,
    }
}

// ---------------- printing ("ghost hints") ----------------

pub fn print_program(p: &IrProgram) -> String {
    let mut s = String::new();
    for f in &p.fns {
        let params: Vec<String> = (0..f.n_params)
            .map(|i| format!("{}{}", f.slot_names[i], if f.borrowed[i] { ": borrowed" } else { "" }))
            .collect();
        let _ = writeln!(s, "fn {}({}):", f.name, params.join(", "));
        print_ops(&f.body, f, 1, &mut s);
        s.push('\n');
    }
    s
}

fn a(f: &IrFn, x: &Arg) -> String {
    let n = &f.slot_names[x.slot as usize];
    match x.mode {
        Mode::Own => format!("own {}", n),
        Mode::Bor => n.clone(),
        Mode::Copy => format!("dup {}", n),
        Mode::Move => format!("move {}", n),
    }
}

fn args(f: &IrFn, xs: &[Arg]) -> String {
    xs.iter().map(|x| a(f, x)).collect::<Vec<_>>().join(", ")
}

fn pat(f: &IrFn, p: &Pat) -> String {
    match p {
        Pat::Wild => "_".into(),
        Pat::Bind(s) => f.slot_names[*s as usize].clone(),
        Pat::BindBor(s) => format!("&{}", f.slot_names[*s as usize]),
        Pat::Int(i) => i.to_string(),
        Pat::Str(x) => format!("{:?}", x),
        Pat::Bool(b) => b.to_string(),
        Pat::Ctor(n, subs) if subs.is_empty() => n.to_string(),
        Pat::Ctor(n, subs) => format!("{}({})", n, subs.iter().map(|q| pat(f, q)).collect::<Vec<_>>().join(", ")),
    }
}

fn print_ops(ops: &[Op], f: &IrFn, depth: usize, s: &mut String) {
    let ind = "  ".repeat(depth);
    let n = |x: &Slot| f.slot_names[*x as usize].clone();
    for op in ops {
        match op {
            Op::Lit { dst, lit } => {
                let _ = writeln!(s, "{}{} = {:?}", ind, n(dst), lit);
            }
            Op::Mov { dst, src } => {
                let _ = writeln!(s, "{}{} = {}", ind, n(dst), a(f, src));
            }
            Op::Bin { dst, op, a: x, b: y, .. } => {
                let _ = writeln!(s, "{}{} = {:?}({}, {})", ind, n(dst), op, a(f, x), a(f, y));
            }
            Op::Un { dst, op, a: x, .. } => {
                let _ = writeln!(s, "{}{} = {:?}({})", ind, n(dst), op, a(f, x));
            }
            Op::List { dst, items } => {
                let _ = writeln!(s, "{}{} = [{}]", ind, n(dst), args(f, items));
            }
            Op::Ctor { dst, name, fields, reuse } => {
                let at = reuse.map(|t| format!(" @reuse {}", n(&t))).unwrap_or_default();
                let _ = writeln!(s, "{}{} = {}({}){}", ind, n(dst), name, args(f, fields), at);
            }
            Op::Call { dst, func, args: xs, .. } => {
                let _ = writeln!(s, "{}{} = call #{}({})", ind, n(dst), func, args(f, xs));
            }
            Op::CallVal { dst, f: fv, args: xs, .. } => {
                let _ = writeln!(s, "{}{} = {}({})", ind, n(dst), a(f, fv), args(f, xs));
            }
            Op::Builtin { dst, name, args: xs, .. } => {
                let _ = writeln!(s, "{}{} = {}({})", ind, n(dst), name, args(f, xs));
            }
            Op::Push { dst, list, item, .. } => {
                let _ = writeln!(s, "{}{} = push({}, {})", ind, n(dst), a(f, list), a(f, item));
            }
            Op::Index { dst, base, idx, borrow, checked, take, .. } => {
                let tag = if *checked { "" } else { "   # proven in bounds" };
                let _ = writeln!(s, "{}{} = {}{}[{}]{}", ind, n(dst), if *borrow { "&" } else if *take { "take " } else { "" }, a(f, base), a(f, idx), tag);
            }
            Op::SetIndex { list, idx, val, checked, .. } => {
                let tag = if *checked { "" } else { "   # proven in bounds" };
                let _ = writeln!(s, "{}{}[{}] = {}{}", ind, n(list), a(f, idx), a(f, val), tag);
            }
            Op::Closure { dst, func, caps, lent } => {
                let kind = if *lent { "lent closure" } else { "closure" };
                let _ = writeln!(s, "{}{} = {} #{}[{}]", ind, n(dst), kind, func, args(f, caps));
            }
            Op::FnVal { dst, func } => {
                let _ = writeln!(s, "{}{} = fn #{}", ind, n(dst), func);
            }
            Op::CtorFn { dst, name, .. } => {
                let _ = writeln!(s, "{}{} = ctor {}", ind, n(dst), name);
            }
            Op::BuiltinVal { dst, name } => {
                let _ = writeln!(s, "{}{} = builtin {}", ind, n(dst), name);
            }
            Op::If { cond, then, els } => {
                let _ = writeln!(s, "{}if {}:", ind, a(f, cond));
                print_ops(then, f, depth + 1, s);
                if !els.is_empty() {
                    let _ = writeln!(s, "{}else:", ind);
                    print_ops(els, f, depth + 1, s);
                }
            }
            Op::Loop { body } => {
                let _ = writeln!(s, "{}loop:", ind);
                print_ops(body, f, depth + 1, s);
            }
            Op::Break => {
                let _ = writeln!(s, "{}break", ind);
            }
            Op::Continue => {
                let _ = writeln!(s, "{}continue", ind);
            }
            Op::Match { scrut, arms, .. } => {
                let _ = writeln!(s, "{}match {}:", ind, a(f, scrut));
                for (p, body) in arms {
                    let _ = writeln!(s, "{}  {} =>", ind, pat(f, p));
                    print_ops(body, f, depth + 2, s);
                }
            }
            Op::Ret { val } => {
                let _ = writeln!(s, "{}return {}", ind, a(f, val));
            }
            Op::Drop { slot } => {
                let _ = writeln!(s, "{}drop {}", ind, n(slot));
            }
            Op::DropReuse { slot, token } => {
                let _ = writeln!(s, "{}{} = drop-reuse {}", ind, n(token), n(slot));
            }
        }
    }
}

/// Where a loop's step is reported (`--max-steps`): the first position in its body, which is the
/// loop's test (a `while` condition, a `for` loop's "no more elements" comparison), as in the
/// interpreter.
pub fn loop_span(body: &[Op]) -> Span {
    for op in body {
        let sp = match op {
            Op::Bin { sp, .. } | Op::Un { sp, .. } | Op::Call { sp, .. } | Op::CallVal { sp, .. } | Op::Builtin { sp, .. } | Op::Push { sp, .. } | Op::Index { sp, .. } | Op::SetIndex { sp, .. } | Op::Match { sp, .. } => Some(*sp),
            Op::If { then, els, .. } => {
                let a = loop_span(then);
                if a.line != 0 { Some(a) } else { let b = loop_span(els); (b.line != 0).then_some(b) }
            }
            _ => None,
        };
        if let Some(sp) = sp {
            if sp.line != 0 {
                return sp;
            }
        }
    }
    Span::default()
}

/// Can a generator's body be lowered into the loops over it? Not when it can leave early
/// (`return`, `?`: there is no `break` to leave just the inlined part) or loops over a generator
/// itself (recursion, and yields that would have to cross a function boundary).
fn inlinable(b: &Block, ti: &TypeInfo) -> bool {
    fn e(x: &Expr, ti: &TypeInfo) -> bool {
        match &x.kind {
            ExprKind::Try(_) => false,
            ExprKind::If(br, els) => br.iter().all(|(c, b)| e(c, ti) && inlinable(b, ti)) && els.as_ref().map_or(true, |b| inlinable(b, ti)),
            ExprKind::Match(s, arms) => e(s, ti) && arms.iter().all(|a| inlinable(&a.body, ti)),
            ExprKind::Call(f, args) => e(f, ti) && args.iter().all(|a| e(a, ti)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => e(a, ti) && e(b, ti),
            ExprKind::Unary(_, a) => e(a, ti),
            ExprKind::List(xs) => xs.iter().all(|a| e(a, ti)),
            ExprKind::Map(ps) => ps.iter().all(|(k, v)| e(k, ti) && e(v, ti)),
            // a lambda's `return`/`?` are its own; it can't yield
            _ => true,
        }
    }
    b.iter().all(|s| match s {
        Stmt::Return { .. } => false,
        Stmt::For { .. } if ti.gen_fors.contains(&addr(s)) => false,
        Stmt::For { iter, body, .. } => e(iter, ti) && inlinable(body, ti),
        Stmt::While { cond, body, .. } => e(cond, ti) && inlinable(body, ti),
        Stmt::Let { value, .. } => e(value, ti),
        Stmt::Assign { value, index, .. } => e(value, ti) && index.as_ref().map_or(true, |i| e(i, ti)),
        // the generator's own loops
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::Expr(x) => e(x, ti),
    })
}

/// Captures live in closure environments as `V`s (lent to the lambda), so an unboxed record is
/// captured boxed (45a).
fn boxed_rec(r: Repr) -> Repr {
    if matches!(r, Repr::Rec(_)) { Repr::Any } else { r }
}
