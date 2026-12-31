//! Native backend (roadmap #23): ownership IR -> C -> machine code.
//!
//! The C is a direct transcription of the IR after the Perceus pass (borrowing + drop-reuse) and
//! the bounds verifier:
//! - `dup x` / `move x` / borrowed operands become exactly those reference-count operations;
//! - `drop` and `drop-reuse` become releases, and `@reuse` allocations rewrite the old cell in place;
//! - index operations the verifier proved in bounds become plain loads with no check;
//! - `match` becomes an if-chain (never `switch`, so `break` keeps meaning "leave the loop").
//! The runtime (`runtime/trine_rt.h`) matches the interpreter's behaviour byte for byte.

use crate::ast::{BinOp, Program, Span, UnOp};
use crate::ir::*;
use crate::types::Repr;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const RUNTIME: &str = include_str!("../runtime/trine_rt.h");
/// The operating-system layer the runtime includes (M0 P1).
pub const PLATFORM: &str = include_str!("../runtime/rt_platform.h");
pub const SQLITE: &str = include_str!("../runtime/rt_sqlite.h");
pub const SERVE: &str = include_str!("../runtime/rt_serve.h");

const BUILTINS: &[&str] = &["print", "len", "push", "range", "str", "sqrt", "float", "int", "abs", "chars", "join", "split", "min", "max", "grid", "sum", "#head", "get", "keys", "values", "remove", "add", "set", "union", "intersection", "difference", "#map", "#in", "#elements", "#mget", "#mset", "args", "env", "read_line", "read_all", "dir", "read_file", "write_file", "list_dir", "subdir", "readonly", "parse_int", "parse_float", "starts_with", "ends_with", "trim", "format_float", "todo", "ord", "chr", "now", "seed", "random", "random_below", "par_map", "python", "py_call", "spawn", "wait", "#slice", "#slice_from", "find", "replace", "lower", "upper", "sort", "sort_by", "reverse", "floor", "ceil", "round", "pow", "exp", "log", "log2", "log10", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "hypot", "#pad", "#fail", "append_file", "open_lines", "next_line", "run", "run_input", "tcp_connect", "tcp_send", "tcp_read_line", "tcp_read_all", "tcp_close", "http", "eprint", "exit", "net", "py_start", "pop", "truncate", "checked_add", "checked_sub", "checked_mul", "checked_div", "checked_rem", "checked_neg", "swap", "fake_sys_from", "fake_dir_from", "attempt_from", "db_open", "db_run", "web_listen", "web_next", "web_reply", "web_file"];

fn c_string(bytes: &[u8]) -> String {
    // octal escapes for every byte: safe against hex-digit runs and trigraphs
    let mut s = String::from("\"");
    for b in bytes {
        let _ = write!(s, "\\{:03o}", b);
    }
    s.push('"');
    s
}

struct Gen<'a> {
    ir: &'a IrProgram,
    kernels: HashMap<usize, (crate::sched::Kernel, crate::sched::FnSched)>,
    grids_seen: usize,
    ctor_id: HashMap<String, usize>,
    /// constructors that are the only variant of their type: matching them needs no test
    /// (the type checker guarantees the value is built by it)
    only_variant: std::collections::HashSet<String>,
    lits: Vec<String>, // string literal contents, by index
    lit_index: HashMap<String, usize>,
    out: String,
    fi: usize,
    /// constructor -> bit i set if field i may hold a reference (scalar fields need no drop)
    drop_mask: HashMap<String, u64>,
    /// (scrutinee slot, constructor) of the match arms being emitted, innermost last
    /// enclosing `match s: C(..)` arms: (s, C, per field: the slot bound to it when it is a scalar
    /// field whose binding is never reassigned in the arm)
    arm_ctx: Vec<(u32, String, Vec<Option<u32>>)>,
    /// reuse tokens filled by a DropReuse earlier in the current block: (constructor, field slots
    /// still equal to the cell's contents). A Ctor of the same constructor then writes only the
    /// fields that changed (`r.with(x: ..)` on a unique record touches one field).
    reuse_info: HashMap<u32, (String, Vec<Option<u32>>)>,
    /// drop specialization (#48): arms that bind fields of a scrutinee they drop at once.
    /// (scrutinee slot, name of the "was unique" flag, per field: moved into an owned binder)
    spec_drop: Vec<(u32, String, Vec<bool>)>,
    /// boxes made for operands lent to an operation that wants a `V` (45a): declared before the
    /// line that uses them and dropped after it
    tmp_boxes: std::cell::RefCell<Vec<(String, String)>>,
}

fn cty(r: Repr) -> String {
    match r {
        Repr::Int => "int64_t".into(),
        Repr::Float => "double".into(),
        Repr::Bool => "int".into(),
        Repr::Any => "V".into(),
        Repr::Rec(i) => format!("TR{}", i),
    }
}
fn zero(r: Repr) -> String {
    match r {
        Repr::Int | Repr::Bool => "0".into(),
        Repr::Float => "0.0".into(),
        Repr::Any => "UNIT".into(),
        Repr::Rec(i) => format!("((TR{}){{{{0}}}})", i),
    }
}
/// Convert a C expression from one representation to another (boxing / unboxing).
fn conv(e: &str, from: Repr, to: Repr) -> String {
    match (from, to) {
        _ if from == to => e.to_string(),
        (Repr::Int, Repr::Any) => format!("mk_int({})", e),
        (Repr::Float, Repr::Any) => format!("mk_float({})", e),
        (Repr::Bool, Repr::Any) => format!("mk_bool({})", e),
        (Repr::Any, Repr::Int) => format!("({}).u.i", e),
        (Repr::Any, Repr::Float) => format!("({}).u.f", e),
        (Repr::Any, Repr::Bool) => format!("((int)({}).u.i)", e),
        // an all-Float record (45a): boxing makes a new owned cell; unboxing an owned value
        // releases it (`get` and pattern bindings unbox borrowed values without the release)
        (Repr::Rec(i), Repr::Any) => format!("box_TR{}({})", i, e),
        (Repr::Any, Repr::Rec(i)) => format!("unbox_take_TR{}({})", i, e),
        (a, b) => conv(&conv(e, a, Repr::Any), Repr::Any, b),
    }
}

impl<'a> Gen<'a> {
    fn s(&self, slot: Slot) -> String {
        format!("s{}", slot)
    }
    fn ty(&self, slot: Slot) -> Repr {
        self.ir.fns[self.fi].slot_types.get(slot as usize).copied().unwrap_or(Repr::Any)
    }
    /// Operand as a boxed value, honouring dup/move/borrow.
    fn arg(&self, a: &Arg) -> String {
        self.get(a, Repr::Any)
    }
    /// Operand in the representation `want`.
    fn get(&self, a: &Arg, want: Repr) -> String {
        let have = self.ty(a.slot);
        let name = format!("s{}", a.slot);
        if have == Repr::Any && want == Repr::Any {
            return match a.mode {
                Mode::Copy => format!("cpy({})", name),
                Mode::Move | Mode::Bor => name,
                Mode::Own => panic!("un-annotated operand in {}", self.ir.fns[self.fi].name),
            };
        }
        if let (Repr::Any, Repr::Rec(i)) = (have, want) {
            // only a moved value is ours to release
            return if a.mode == Mode::Move { format!("unbox_take_TR{}({})", i, name) } else { format!("unbox_TR{}({})", i, name) };
        }
        if let (Repr::Rec(i), Repr::Any, Mode::Bor) = (have, want, a.mode) {
            // lent as a `V`: a box that lives for the one operation
            let mut t = self.tmp_boxes.borrow_mut();
            let v = format!("bx_{}_{}", a.slot, t.len());
            t.push((format!("V {} = box_TR{}({});", v, i, name), format!("drop({});", v)));
            return v;
        }
        conv(&name, have, want) // scalars carry no reference count: copy = move = borrow
    }
    /// `dst = e;` where `e` has representation `from`.
    fn set(&self, dst: Slot, e: &str, from: Repr) -> String {
        format!("s{} = {};", dst, conv(e, from, self.ty(dst)))
    }
    fn lit(&mut self, s: &str) -> usize {
        if let Some(&i) = self.lit_index.get(s) {
            return i;
        }
        let i = self.lits.len();
        self.lits.push(s.to_string());
        self.lit_index.insert(s.to_string(), i);
        i
    }
    fn line(&mut self, d: usize, s: &str) {
        let tmps = std::mem::take(&mut *self.tmp_boxes.borrow_mut());
        if tmps.is_empty() {
            let _ = writeln!(self.out, "{}{}", "    ".repeat(d), s);
        } else {
            let pre: Vec<&str> = tmps.iter().map(|(a, _)| a.as_str()).collect();
            let post: Vec<&str> = tmps.iter().map(|(_, b)| b.as_str()).collect();
            let _ = writeln!(self.out, "{}{{ {} {} {} }}", "    ".repeat(d), pre.join(" "), s, post.join(" "));
        }
    }
    /// a position for the runtime: the column also carries the call depth (`DPC`), so an error
    /// knows how much of the call-site record (`rt_cs`) is its stack
    fn sp(sp: &Span) -> String {
        format!("{}, {} | DPC", sp.line, sp.col)
    }

    fn pat_cond(&self, p: &Pat, e: &str) -> String {
        match p {
            Pat::Wild | Pat::Bind(_) | Pat::BindBor(_) => "1".into(),
            Pat::Int(k) => format!("({e}.tag == T_INT && {e}.u.i == INT64_C({k}))"),
            Pat::Bool(b) => format!("({e}.tag == T_BOOL && {e}.u.i == {})", *b as i32),
            // short literals (one-character cases above all) compare bytes inline, no memcmp call
            Pat::Str(s) if s.len() <= 4 => {
                let bytes: String = s.bytes().enumerate().map(|(i, b)| format!(" && (unsigned char)AS_STR({e})->data[{i}] == {b}")).collect();
                format!("(IS_OBJ({e}, K_STR) && AS_STR({e})->len == {n}{bytes})", n = s.len())
            }
            Pat::Str(s) => format!("(IS_OBJ({e}, K_STR) && AS_STR({e})->len == {n} && memcmp(AS_STR({e})->data, {lit}, {n}) == 0)", n = s.len(), lit = c_string(s.as_bytes())),
            Pat::Ctor(name, subs) => {
                let id = self.ctor_id[name.as_ref()];
                let mut parts = if self.only_variant.contains(name.as_ref()) { vec![] } else { vec![format!("CTOR_IS({e}, {id})")] };
                for (i, sp) in subs.iter().enumerate() {
                    let c = self.pat_cond(sp, &format!("CTOR_F({e}, {i})"));
                    if c != "1" {
                        parts.push(c);
                    }
                }
                if parts.is_empty() {
                    return "1".into();
                }
                format!("({})", parts.join(" && "))
            }
        }
    }

    /// The pending drop-specialized scrutinee `slot`, if this drop is its (first) drop.
    fn take_spec(&mut self, slot: u32) -> Option<(String, Vec<bool>)> {
        let i = self.spec_drop.iter().rposition(|(s, _, _)| *s == slot)?;
        let (_, u, moved) = self.spec_drop[i].clone();
        // later drops of the same slot (there are none in valid code) take the normal path
        self.spec_drop[i].0 = u32::MAX;
        Some((u, moved))
    }

    fn pat_binds(&mut self, p: &Pat, e: &str, d: usize) {
        match p {
            Pat::Bind(s) | Pat::BindBor(s) if matches!(self.ty(*s), Repr::Rec(_)) => {
                // a field of a cell, borrowed: unbox without releasing it
                let Repr::Rec(i) = self.ty(*s) else { unreachable!() };
                let line = format!("s{} = unbox_TR{}({});", s, i, e);
                self.line(d, &line)
            }
            Pat::Bind(s) | Pat::BindBor(s) if self.ty(*s) != Repr::Any => {
                let line = format!("s{} = {};", s, conv(e, Repr::Any, self.ty(*s)));
                self.line(d, &line)
            }
            Pat::Bind(s) => self.line(d, &format!("s{} = cpy({});", s, e)),
            Pat::BindBor(s) => self.line(d, &format!("s{} = {};", s, e)),
            Pat::Ctor(_, subs) => {
                for (i, sp) in subs.iter().enumerate() {
                    self.pat_binds(sp, &format!("CTOR_F({e}, {i})"), d);
                }
            }
            _ => {}
        }
    }

    fn ops(&mut self, ops: &[Op], d: usize) {
        let saved = std::mem::take(&mut self.reuse_info);
        for op in ops {
            self.op(op, d);
            if matches!(op, Op::If { .. } | Op::Loop { .. } | Op::Match { .. }) {
                self.reuse_info.clear(); // a nested block may have refilled a token
            }
        }
        self.reuse_info = saved;
    }

    fn op(&mut self, op: &Op, d: usize) {
        match op {
            Op::Lit { dst, lit } => {
                let (v, r) = match lit {
                    Lit::Int(i) => (format!("INT64_C({})", i), Repr::Int),
                    Lit::Float(f) => {
                        let mut t = format!("{:?}", f);
                        if !t.contains('.') && !t.contains('e') && !t.contains("inf") && !t.contains("NaN") {
                            t.push_str(".0");
                        }
                        (t, Repr::Float)
                    }
                    Lit::Bool(b) => (format!("{}", *b as i32), Repr::Bool),
                    Lit::Unit => ("UNIT".into(), Repr::Any),
                    Lit::Str(s) => (format!("L{}", self.lit(s)), Repr::Any),
                };
                let line = self.set(*dst, &v, r);
                self.line(d, &line);
            }
            Op::Mov { dst, src } => {
                let want = self.ty(*dst);
                let a = self.get(src, want);
                self.line(d, &format!("{} = {};", self.s(*dst), a));
            }
            Op::Bin { dst, op, a, b, sp, checked } => {
                let at = Self::sp(sp);
                let (ta, tb) = (self.ty(a.slot), self.ty(b.slot));
                if let (Repr::Rec(i), true, BinOp::Eq | BinOp::Ne) = (ta, ta == tb, op) {
                    let e = format!("{}eq_TR{}(s{}, s{})", if *op == BinOp::Ne { "!" } else { "" }, i, a.slot, b.slot);
                    let line = self.set(*dst, &e, Repr::Bool);
                    self.line(d, &line);
                    return;
                }
                if ta == tb && ta.scalar() {
                    // unboxed scalars: plain C, overflow and NaN rules preserved
                    let (x, y) = (format!("s{}", a.slot), format!("s{}", b.slot));
                    let (e, r): (String, Repr) = match (ta, op) {
                        (Repr::Int, BinOp::Add | BinOp::Sub | BinOp::Mul) if !*checked => {
                            // proven not to overflow (bounds.rs): plain C, re-validated under TRINE_VERIFY_BOUNDS
                            let (o, f) = match op {
                                BinOp::Add => ("+", "add"),
                                BinOp::Sub => ("-", "sub"),
                                _ => ("*", "mul"),
                            };
                            let line = self.set(*dst, &format!("ARITH_ERASED({x}, {o}, {f}, {y}, {at})"), Repr::Int);
                            self.line(d, &line);
                            return;
                        }
                        (Repr::Int, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                            let f = match op { BinOp::Add => "add", BinOp::Sub => "sub", _ => "mul" };
                            let line = format!("{{ int64_t r_; if (__builtin_{f}_overflow({x}, {y}, &r_)) rt_error({at}, OVERFLOW_MSG); {} }}", self.set(*dst, "r_", Repr::Int));
                            self.line(d, &line);
                            return;
                        }
                        (Repr::Int, BinOp::Div) => (format!("rt_idiv({x}, {y}, {at})"), Repr::Int),
                        (Repr::Int, BinOp::Mod) => (format!("rt_imod({x}, {y}, {at})"), Repr::Int),
                        (Repr::Float, BinOp::Add) => (format!("({x} + {y})"), Repr::Float),
                        (Repr::Float, BinOp::Sub) => (format!("({x} - {y})"), Repr::Float),
                        (Repr::Float, BinOp::Mul) => (format!("({x} * {y})"), Repr::Float),
                        (Repr::Float, BinOp::Div) => (format!("({x} / {y})"), Repr::Float),
                        (Repr::Float, BinOp::Mod) => (format!("rt_fmod({x}, {y})"), Repr::Float),
                        (Repr::Float, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) => {
                            let o = match op { BinOp::Lt => "<", BinOp::Le => "<=", BinOp::Gt => ">", _ => ">=" };
                            (format!("((isnan({x}) || isnan({y})) ? (rt_error({at}, \"can't compare NaN\"), 0) : ({x} {o} {y}))"), Repr::Bool)
                        }
                        (_, BinOp::Lt) => (format!("({x} < {y})"), Repr::Bool),
                        (_, BinOp::Le) => (format!("({x} <= {y})"), Repr::Bool),
                        (_, BinOp::Gt) => (format!("({x} > {y})"), Repr::Bool),
                        (_, BinOp::Ge) => (format!("({x} >= {y})"), Repr::Bool),
                        (_, BinOp::Eq) => (format!("({x} == {y})"), Repr::Bool),
                        (_, BinOp::Ne) => (format!("({x} != {y})"), Repr::Bool),
                        _ => unreachable!("bool arithmetic is rejected by the checker"),
                    };
                    let line = self.set(*dst, &e, r);
                    self.line(d, &line);
                    return;
                }
                let (x, y) = (self.arg(a), self.arg(b));
                let (e, r) = match op {
                    BinOp::Add => (format!("rt_add({x}, {y}, {at})"), Repr::Any),
                    BinOp::Sub => (format!("rt_sub({x}, {y}, {at})"), Repr::Any),
                    BinOp::Mul => (format!("rt_mul({x}, {y}, {at})"), Repr::Any),
                    BinOp::Div | BinOp::FloorDiv => (format!("rt_div({x}, {y}, {at})"), Repr::Any),
                    BinOp::Mod => (format!("rt_mod({x}, {y}, {at})"), Repr::Any),
                    BinOp::Eq => (format!("EQ_FAST({x}, {y}, {at})"), Repr::Bool),
                    BinOp::Ne => (format!("(!EQ_FAST({x}, {y}, {at}))"), Repr::Bool),
                    BinOp::Lt => (format!("CMP_FAST({x}, {y}, <, {at})"), Repr::Bool),
                    BinOp::Le => (format!("CMP_FAST({x}, {y}, <=, {at})"), Repr::Bool),
                    BinOp::Gt => (format!("CMP_FAST({x}, {y}, >, {at})"), Repr::Bool),
                    BinOp::Ge => (format!("CMP_FAST({x}, {y}, >=, {at})"), Repr::Bool),
                    BinOp::And | BinOp::Or => unreachable!("lowered to branches"),
                    BinOp::In => unreachable!("lowered to the #in builtin"),
                };
                if a.mode == Mode::Move && ta == Repr::Any && *op == BinOp::Add {
                    // the left operand is given up: a unique string is appended to in place
                    let line = self.set(*dst, &format!("rt_add_own(s{}, {y}, {at})", a.slot), r);
                    self.line(d, &line);
                } else if a.mode == Mode::Move && ta == Repr::Any {
                    // the left operand is consumed (string reuse): release it after the operation
                    let inner = e.replacen(&x, "c_", 1);
                    let line = format!("{{ V c_ = s{}; {} drop(c_); }}", a.slot, self.set(*dst, &inner, r));
                    self.line(d, &line);
                } else {
                    let line = self.set(*dst, &e, r);
                    self.line(d, &line);
                }
            }
            Op::Un { dst, op, a, sp } => {
                let ta = self.ty(a.slot);
                let at = Self::sp(sp);
                let (e, r) = match (op, ta) {
                    (UnOp::Neg, Repr::Int) => (format!("(s{0} == INT64_MIN ? (rt_error({1}, \"integer overflow\"), 0) : -s{0})", a.slot, at), Repr::Int),
                    (UnOp::Neg, Repr::Float) => (format!("(-s{})", a.slot), Repr::Float),
                    (UnOp::Neg, _) => (format!("rt_neg({}, {})", self.arg(a), at), Repr::Any),
                    (UnOp::Not, _) => (format!("(!{})", self.get(a, Repr::Bool)), Repr::Bool),
                };
                let line = self.set(*dst, &e, r);
                self.line(d, &line);
            }
            Op::List { dst, items } if !items.is_empty() && matches!(self.ty(items[0].slot), Repr::Rec(_)) && items.iter().all(|it| self.ty(it.slot) == self.ty(items[0].slot)) => {
                // a literal list of all-Float records: flat from the start (45b)
                let Repr::Rec(r) = self.ty(items[0].slot) else { unreachable!() };
                let xs: Vec<String> = items.iter().map(|it| format!("s{}", it.slot)).collect();
                let line = format!("s{} = mk_list_TR{}((TR{}[]){{{}}}, {});", dst, r, r, xs.join(", "), items.len());
                self.line(d, &line);
            }
            Op::List { dst, items } => {
                let n = items.len();
                let mut s = format!("{{ List *l_ = list_new({n}); ");
                for it in items.iter() {
                    let _ = write!(s, "list_push_raw(l_, {}); ", self.arg(it));
                }
                let _ = write!(s, "{} = mk_obj(l_); }}", self.s(*dst));
                self.line(d, &s);
            }
            Op::Ctor { dst, fields, reuse, .. } if matches!(self.ty(*dst), Repr::Rec(_)) => {
                // an unboxed record (45a): a struct value; a reuse token isn't needed
                let Repr::Rec(i) = self.ty(*dst) else { unreachable!() };
                let fs: Vec<String> = fields.iter().map(|f| self.get(f, Repr::Float)).collect();
                let tok = reuse.map(|t| format!(" rt_tok_free(s{t}); s{t} = UNIT;")).unwrap_or_default();
                if let Some(t) = reuse {
                    self.reuse_info.remove(t);
                }
                let line = format!("s{} = (TR{}){{{{{}}}}};{}", dst, i, fs.join(", "), tok);
                self.line(d, &line);
            }
            Op::Ctor { dst, name, fields, reuse } => {
                let id = self.ctor_id[name.as_ref()];
                if fields.is_empty() {
                    self.line(d, &format!("{} = NC{};", self.s(*dst), id));
                    return;
                }
                let n = fields.len();
                let alloc = match reuse {
                    Some(t) => format!("ctor_alloc(s{t}.tag == T_OBJ ? AS_CTOR(s{t}) : NULL, {id}, {n}); s{t} = UNIT;"),
                    None => format!("ctor_new({id}, {n});"),
                };
                let mut s = format!("{{ ");
                // evaluate the fields before touching the reuse token
                for (i, f) in fields.iter().enumerate() {
                    let _ = write!(s, "V f{}_ = {}; ", i, self.arg(f));
                }
                // one scalar field: an immediate value, no heap cell (42a)
                let mut imm_guard = None;
                if n == 1 {
                    let tok = reuse.map(|t| format!("rt_tok_free(s{t}); s{t} = UNIT; ")).unwrap_or_default();
                    if self.ty(fields[0].slot).scalar() {
                        let _ = write!(s, "{tok}{} = mk_imm({id}, f0_); }}", self.s(*dst));
                        if let Some(t) = reuse { self.reuse_info.remove(t); }
                        self.line(d, &s);
                        return;
                    }
                    // decided at run time; the cell code below goes in the `else`
                    let head = s.clone();
                    imm_guard = Some(format!("{head}if (IS_SCALAR(f0_)) {{ {tok}{} = mk_imm({id}, f0_); }} else {{ ", self.s(*dst)));
                    s = "{ ".to_string();
                }
                let wrap = |body: &str| match &imm_guard { Some(g) => format!("{g}{body} }} }}"), None => body.to_string() };
                if let Some(t) = reuse {
                    if let Some((c, stable)) = self.reuse_info.remove(t).filter(|(c, st)| c == name.as_ref() && st.len() == n) {
                        // the token is this very constructor's cell when it was unique: write
                        // only the fields that changed (scalar fields kept their contents)
                        let _ = c;
                        let _ = write!(s, "Ctor *c_; if (s{t}.tag == T_OBJ) {{ c_ = AS_CTOR(s{t}); ");
                        for (i, f) in fields.iter().enumerate() {
                            if stable[i] != Some(f.slot) {
                                let _ = write!(s, "c_->f[{i}] = f{i}_; ");
                            }
                        }
                        let _ = write!(s, "}} else {{ c_ = ctor_new({id}, {n}); ");
                        for i in 0..n {
                            let _ = write!(s, "c_->f[{i}] = f{i}_; ");
                        }
                        let _ = write!(s, "}} s{t} = UNIT; {} = mk_obj(c_); }}", self.s(*dst));
                        self.line(d, &wrap(&s));
                        return;
                    }
                }
                let _ = write!(s, "Ctor *c_ = {} ", alloc);
                for i in 0..n {
                    let _ = write!(s, "c_->f[{i}] = f{i}_; ");
                }
                let _ = write!(s, "{} = mk_obj(c_); }}", self.s(*dst));
                self.line(d, &wrap(&s));
            }
            Op::Call { dst, func, args, sp } => {
                let callee = &self.ir.fns[*func];
                let a: Vec<String> = args.iter().enumerate().map(|(i, x)| self.get(x, callee.slot_types[i])).collect();
                let mut all = vec!["dp + 1".to_string()];
                all.extend(a);
                let call = format!("f{}({})", func, all.join(", "));
                // the call site, for a runtime error's stack (a dispatcher's own calls aren't frames)
                let site = if self.ir.fns[self.fi].uncounted || callee.name.contains('$') { "-1".to_string() } else { format!("{}LL", ((sp.line as i64) << 16) | (sp.col as i64 & 0xffff)) };
                let line = if callee.uncounted || !COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) {
                    format!("if (dp >= TRINE_MAX_DEPTH) rt_error({}, STACK_MSG); RT_SITE(dp, {}); {}", Self::sp(sp), site, self.set(*dst, &call, callee.ret))
                } else {
                    format!("if (__builtin_expect(dp >= TRINE_MAX_DEPTH || --rt_steps < 0, 0)) rt_call_limit(dp, {}); RT_SITE(dp, {}); {}", Self::sp(sp), site, self.set(*dst, &call, callee.ret))
                };
                self.line(d, &line);
            }
            Op::CallVal { dst, f, args, sp } => {
                let fv = self.arg(f);
                let a: Vec<String> = args.iter().map(|x| self.arg(x)).collect();
                let arr = if a.is_empty() { "UNIT".to_string() } else { a.join(", ") };
                let call = format!("rt_call_value(dp, {}, av_, {}, {})", fv, args.len(), Self::sp(sp));
                let line = format!("{{ V av_[] = {{{}}}; {} }}", arr, self.set(*dst, &call, Repr::Any));
                self.line(d, &line);
            }
            Op::Builtin { dst, name, args, sp } => {
                let a: Vec<String> = args.iter().map(|x| self.arg(x)).collect();
                let at = Self::sp(sp);
                if *name == "grid" && self.grids_seen == 0 && self.kernels.contains_key(&self.fi) {
                    self.grids_seen += 1;
                    if let Some(code) = self.scheduled_grid(*dst, args, sp) {
                        for l in code.lines() {
                            self.line(d, l);
                        }
                        return;
                    }
                }
                let (e, r) = match (*name, a.len()) {
                    (n, _) if n.starts_with("#extern:") && {
                        let s = crate::ffi::parse_sig(&n["#extern:".len()..]).unwrap();
                        crate::ffi::takes_pointers(s.params, s.ret)
                    } => {
                        // 36b: through a wrapper that converts strings and byte lists
                        let sig = crate::ffi::parse_sig(&n["#extern:".len()..]).unwrap();
                        let xs: Vec<String> = args.iter().zip(sig.params).map(|(x, l)| match l {
                            b'i' => self.get(x, Repr::Int),
                            b'f' => self.get(x, Repr::Float),
                            b'b' => self.get(x, Repr::Bool),
                            b'P' => self.get(x, Repr::Int),
                            _ => self.get(x, Repr::Any),
                        }).collect();
                        let mut all = xs;
                        all.push(at.to_string());
                        (format!("trine_xw_{}({})", sig.symbol, all.join(", ")), Repr::Any)
                    }
                    (n, _) if n.starts_with("#extern:") => {
                        // `extern fn` (36a): a direct C call on unboxed numbers
                        let sig = crate::ffi::parse_sig(&n["#extern:".len()..]).unwrap();
                        let rep = |l: u8| match l { b'i' => Repr::Int, b'f' => Repr::Float, _ => Repr::Bool };
                        let xs: Vec<String> = args.iter().zip(sig.params).map(|(x, l)| self.get(x, rep(*l))).collect();
                        let mut call = format!("trine_x_{}({})", sig.symbol, xs.join(", "));
                        if !crate::ffi::is_pure(sig.symbol, sig.lib) {
                            call = format!("(rt_need_c(\"{}\", {}), {})", sig.symbol, at, call);
                        }
                        match sig.ret {
                            b'v' => (format!("({}, UNIT)", call), Repr::Any),
                            b'b' => (format!("({} != 0)", call), Repr::Bool),
                            l => (call, rep(l)),
                        }
                    }
                    ("#is_gen", 1) => (format!("rt_is_gen({})", a[0]), Repr::Bool),
                    ("#iter_list", 1) => (format!("rt_iter_list({}, {})", a[0], at), Repr::Any),
                    ("print", 1) => (format!("rt_print({})", a[0]), Repr::Any),
                    ("len", 1) => (format!("rt_len_i({}, {})", a[0], at), Repr::Int),
                    // the list is handed over (in place when unique): pop, truncate, swap (#14, #19)
                    ("pop", 1) | ("truncate", 2) | ("swap", 3) if args[0].mode != crate::ir::Mode::Bor => {
                        let id = BUILTINS.iter().position(|b| b == name).unwrap();
                        let rest: Vec<String> = args[1..].iter().map(|x| self.get(x, Repr::Any)).collect();
                        let rest = if rest.is_empty() { "UNIT".to_string() } else { rest.join(", ") };
                        (format!("rt_list_own({}, {}, (V[]){{{}}}, {})", id, self.arg(&args[0]), rest, at), Repr::Any)
                    }
                    // the collection is handed over (in place when unique): add, remove, m[k] = v
                    ("add", 2) | ("remove", 2) | ("#mset", 3) => {
                        let id = BUILTINS.iter().position(|b| b == name).unwrap();
                        let rest: Vec<String> = args[1..].iter().map(|x| self.get(x, Repr::Any)).collect();
                        (format!("rt_coll_own({}, {}, (V[]){{{}}}, {})", id, self.arg(&args[0]), rest.join(", "), at), Repr::Any)
                    }
                    // typed fast paths (same results as the generic builtin)
                    ("str", 1) if self.ty(args[0].slot) == Repr::Int => (format!("rt_str_i({})", self.get(&args[0], Repr::Int)), Repr::Any),
                    ("sqrt", 1) if self.ty(args[0].slot) == Repr::Float => (format!("sqrt({})", self.get(&args[0], Repr::Float)), Repr::Float),
                    ("float", 1) if self.ty(args[0].slot) == Repr::Int => (format!("((double){})", self.get(&args[0], Repr::Int)), Repr::Float),
                    ("min", 2) if self.ty(args[0].slot) == Repr::Int && self.ty(args[1].slot) == Repr::Int => {
                        let (x, y) = (self.get(&args[0], Repr::Int), self.get(&args[1], Repr::Int));
                        (format!("({x} < {y} ? {x} : {y})"), Repr::Int)
                    }
                    ("max", 2) if self.ty(args[0].slot) == Repr::Int && self.ty(args[1].slot) == Repr::Int => {
                        let (x, y) = (self.get(&args[0], Repr::Int), self.get(&args[1], Repr::Int));
                        (format!("({x} > {y} ? {x} : {y})"), Repr::Int)
                    }
                    ("grid", 3) => (format!("rt_grid(dp, {}, {}, {}, {})", a[0], a[1], a[2], at), Repr::Any),
                    ("sum", 3) => (format!("rt_sum(dp, {}, {}, {}, {})", a[0], a[1], a[2], at), Repr::Any),
                    ("par_map", 2) => (format!("rt_par_map(dp, {}, {}, {})", a[0], a[1], at), Repr::Any),
                    ("sort_by", 2) => (format!("rt_sort_by(dp, {}, {}, {})", a[0], a[1], at), Repr::Any),
                    ("spawn", 1) => (format!("rt_spawn(dp, {}, {})", a[0], at), Repr::Any),
                    ("attempt_from", 1) => (format!("rt_attempt(dp, {}, {})", a[0], at), Repr::Any),
                    ("wait", 1) => (format!("rt_wait({}, {})", a[0], at), Repr::Any),
                    _ => {
                        let id = BUILTINS.iter().position(|b| b == name).unwrap();
                        (format!("rt_builtin({}, (V[]){{{}}}, {}, {})", id, if a.is_empty() { "UNIT".into() } else { a.join(", ") }, a.len(), at), Repr::Any)
                    }
                };
                let line = self.set(*dst, &e, r);
                self.line(d, &line);
            }
            Op::Push { dst, list, item, sp } => {
                let l = self.arg(list);
                let f = match self.ty(item.slot) {
                    Repr::Int => "rt_push_i",
                    Repr::Float => "rt_push_f",
                    Repr::Bool => "rt_push_b",
                    Repr::Any | Repr::Rec(_) => "rt_push",
                };
                let x = if f == "rt_push" { self.arg(item) } else { format!("s{}", item.slot) };
                let e = match self.ty(item.slot) {
                    // a record: flat storage (45b)
                    Repr::Rec(r) => format!("push_TR{}({}, s{}, {})", r, l, item.slot, Self::sp(sp)),
                    _ => format!("{}({}, {}, {})", f, l, x, Self::sp(sp)),
                };
                let line = self.set(*dst, &e, Repr::Any);
                self.line(d, &line);
            }
            Op::Index { dst, base, idx, sp, borrow, checked, take, obj } => {
                let (b, i) = (self.arg(base), self.get(idx, Repr::Int));
                let args = format!("{}, {}, {}, {}", b, i, *checked as i32, Self::sp(sp));
                let line = match self.ty(*dst) {
                    Repr::Int => format!("s{} = rt_index_i({});", dst, args),
                    Repr::Float => format!("s{} = rt_index_f({});", dst, args),
                    Repr::Bool => format!("s{} = rt_index_b({});", dst, args),
                    // (a take reads in place: the cell stays for `set_index_TR` to refill)
                    Repr::Rec(r) => format!("s{} = index_TR{}({});", dst, r, args),
                    Repr::Any if *take && *obj => format!("s{} = rt_index_take_o(&s{}, {}, {}, {});", dst, base.slot, i, *checked as i32, Self::sp(sp)),
                    Repr::Any if *take => format!("s{} = rt_index_take(&s{}, {}, {}, {});", dst, base.slot, i, *checked as i32, Self::sp(sp)),
                    Repr::Any => {
                        let e = format!("{}({})", if *obj { "rt_index_o" } else { "rt_index" }, args);
                        format!("s{} = {};", dst, if *borrow { e } else { format!("cpy({})", e) })
                    }
                };
                self.line(d, &line);
            }
            Op::SetIndex { list, idx, val, sp, checked, obj } => {
                let i = self.get(idx, Repr::Int);
                let tail = format!("{}, {}", *checked as i32, Self::sp(sp));
                let line = match self.ty(val.slot) {
                    Repr::Int => format!("rt_set_index_i(&s{}, {}, s{}, {});", list, i, val.slot, tail),
                    Repr::Float => format!("rt_set_index_f(&s{}, {}, s{}, {});", list, i, val.slot, tail),
                    Repr::Bool => format!("rt_set_index_b(&s{}, {}, s{}, {});", list, i, val.slot, tail),
                    // a record stored into a list: the old element's cell is refilled when unique
                    Repr::Rec(r) => format!("set_index_TR{}(&s{}, {}, s{}, {});", r, list, i, val.slot, tail),
                    Repr::Any => format!("{}(&s{}, {}, {}, {});", if *obj { "rt_set_index_o" } else { "rt_set_index" }, list, i, self.arg(val), tail),
                };
                self.line(d, &line);
            }
            Op::Closure { dst, func, caps, lent } => {
                let mut s = format!("{{ Closure *c_ = closure_new({}, {}); ", func, caps.len());
                if *lent {
                    s.push_str("c_->lent = 1; ");
                }
                for (i, c) in caps.iter().enumerate() {
                    let _ = write!(s, "c_->env[{}] = {}; ", i, self.arg(c));
                }
                let _ = write!(s, "{} = mk_obj(c_); }}", self.s(*dst));
                self.line(d, &s);
            }
            Op::FnVal { dst, func } => {
                let line = self.set(*dst, &format!("mk_fn({})", func), Repr::Any);
                self.line(d, &line);
            }
            Op::CtorFn { dst, name, arity } => {
                let id = self.ctor_id[name.as_ref()];
                self.line(d, &format!("{} = mk_ctorfn({}, {});", self.s(*dst), id, arity));
            }
            Op::BuiltinVal { dst, name } => {
                let id = BUILTINS.iter().position(|b| b == name).unwrap();
                self.line(d, &format!("{} = mk_builtin({});", self.s(*dst), id));
            }
            Op::If { cond, then, els } => {
                let c = self.get(cond, Repr::Bool);
                self.line(d, &format!("if ({}) {{", c));
                self.ops(then, d + 1);
                if els.is_empty() {
                    self.line(d, "}");
                } else {
                    self.line(d, "} else {");
                    self.ops(els, d + 1);
                    self.line(d, "}");
                }
            }
            Op::Loop { body } => {
                if COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) {
                    let sp = crate::ir::loop_span(body);
                    self.line(d, &format!("for (;;) {{ STEP_LOOP({}, {});", sp.line, sp.col));
                } else {
                    self.line(d, "for (;;) {");
                }
                self.ops(body, d + 1);
                self.line(d, "}");
            }
            Op::Break => self.line(d, "break;"),
            Op::Continue => self.line(d, "continue;"),
            Op::Match { scrut, arms, .. } if matches!(self.ty(scrut.slot), Repr::Rec(_)) => {
                // an unboxed record: one constructor, Float fields; every pattern matches
                let (p, body) = &arms[0];
                self.line(d, "{");
                match p {
                    Pat::Bind(b) | Pat::BindBor(b) => {
                        let line = format!("s{} = {};", b, self.get(&Arg { slot: scrut.slot, mode: Mode::Bor }, self.ty(*b)));
                        self.line(d + 1, &line);
                    }
                    Pat::Ctor(_, subs) => {
                        for (k, q) in subs.iter().enumerate() {
                            if let Pat::Bind(b) | Pat::BindBor(b) = q {
                                let line = self.set(*b, &format!("s{}.f[{}]", scrut.slot, k), Repr::Float);
                                self.line(d + 1, &line);
                            }
                        }
                    }
                    _ => {}
                }
                self.ops(body, d + 1);
                self.line(d, "}");
            }
            Op::Match { scrut, arms, sp } => {
                let mv = self.arg(scrut);
                self.line(d, &format!("{{ V m_{} = {};", d, mv));
                let m = format!("m_{}", d);
                let mut total = false;
                for (k, (p, body)) in arms.iter().enumerate() {
                    let c = self.pat_cond(p, &m);
                    if c == "1" {
                        // irrefutable: the remaining arms (and the failure) are unreachable
                        total = true;
                        self.line(d, if k == 0 { "{" } else { "else {" });
                    } else {
                        self.line(d, &format!("{}if ({}) {{", if k == 0 { "" } else { "else " }, c));
                    }
                    // Drop specialization: the arm drops the scrutinee before anything else. If it is
                    // unique, its fields move into the binders (no dup) and only the cell is freed.
                    let prefix = body.iter().take_while(|o| matches!(o, Op::Drop { .. } | Op::DropReuse { .. })).count();
                    let drops_scrut = body[..prefix].iter().any(|o| matches!(o, Op::Drop { slot } | Op::DropReuse { slot, .. } if *slot == scrut.slot));
                    let flat = matches!(p, Pat::Ctor(_, subs) if !subs.is_empty() && subs.iter().all(|q| matches!(q, Pat::Wild | Pat::Bind(_) | Pat::BindBor(_))));
                    let spec = drops_scrut && flat && scrut.mode == Mode::Bor && self.ty(scrut.slot) == Repr::Any;
                    if let (true, Pat::Ctor(_, subs)) = (spec, p) {
                        let u = format!("u_{}", d);
                        self.line(d + 1, &format!("int {u} = {m}.tag == T_OBJ && RC_OF(&AS_CTOR({m})->h) == 1;"));
                        let mut moved = Vec::new();
                        for (i, q) in subs.iter().enumerate() {
                            let f = format!("CTOR_F({m}, {i})");
                            match q {
                                Pat::Bind(b) if self.ty(*b) == Repr::Any => {
                                    self.line(d + 1, &format!("s{b} = {u} ? {f} : cpy({f});"));
                                    moved.push(true);
                                }
                                q => {
                                    self.pat_binds(q, &f, d + 1);
                                    // a scalar: nothing to drop (an unboxed record copied out of the field is not a move)
                                    moved.push(matches!(q, Pat::Bind(b) if self.ty(*b).scalar()));
                                }
                            }
                        }
                        self.spec_drop.push((scrut.slot, u, moved));
                    } else {
                        self.pat_binds(p, &m, d + 1);
                    }
                    // (only while the scrutinee's slot still holds the matched value)
                    let ctx = if let (Pat::Ctor(cn, subs), false) = (p, writes_slot(body, scrut.slot)) {
                        let mask = self.drop_mask.get(cn.as_ref()).copied().unwrap_or(u64::MAX);
                        let stable = subs
                            .iter()
                            .enumerate()
                            .map(|(k, q)| match q {
                                Pat::Bind(b) | Pat::BindBor(b) if k < 64 && mask & (1u64 << k) == 0 && !writes_slot(body, *b) => Some(*b),
                                _ => None,
                            })
                            .collect();
                        Some((scrut.slot, cn.to_string(), stable))
                    } else {
                        None
                    };
                    if let Some(c) = ctx.clone() {
                        self.arm_ctx.push(c);
                    }
                    self.ops(body, d + 1);
                    if ctx.is_some() {
                        self.arm_ctx.pop();
                    }
                    if spec {
                        self.spec_drop.pop();
                    }
                    self.line(d, "}");
                    if total {
                        break;
                    }
                }
                if !total {
                    self.line(d, &format!("else rt_error({}, \"no match arm matched\");", Self::sp(sp)));
                }
                self.line(d, "}");
            }
            Op::Ret { val } => {
                let r = self.ir.fns[self.fi].ret;
                let v = self.get(val, r);
                self.line(d, &format!("return {};", v));
            }
            Op::Drop { slot } => {
                if let Some((u, moved)) = self.take_spec(*slot) {
                    // unique: release the fields that weren't moved into binders, then the cell
                    let rest: String = moved.iter().enumerate().filter(|(_, m)| !**m).map(|(i, _)| format!("drop(c_->f[{i}]); ")).collect();
                    self.line(d, &format!("if ({u}) {{ Ctor *c_ = AS_CTOR(s{slot}); {rest}trine_live--; rt_free(&c_->h); }} else drop(s{slot});"));
                } else if self.ty(*slot) == Repr::Any {
                    self.line(d, &format!("drop(s{});", slot))
                }
            }
            Op::DropReuse { slot, token } if self.spec_drop.iter().any(|(s, _, _)| s == slot) => {
                let (u, moved) = self.take_spec(*slot).unwrap();
                // unique: keep the cell for reuse; fields moved into binders are already owned there
                let rest: String = moved.iter().enumerate().map(|(i, m)| if *m { format!("c_->f[{i}] = UNIT; ") } else { format!("drop(c_->f[{i}]); c_->f[{i}] = UNIT; ") }).collect();
                let ctx = self.arm_ctx.iter().rev().find(|(s, _, _)| s == slot).cloned();
                if let Some((_, c, _)) = ctx {
                    // every field is rewritten by the rebuild: nothing is "unchanged" in this cell
                    self.reuse_info.insert(*token, (c, vec![None; moved.len()]));
                }
                self.line(d, &format!("if ({u}) {{ Ctor *c_ = AS_CTOR(s{slot}); {rest}s{token} = mk_obj(c_); }} else {{ drop(s{slot}); s{token} = UNIT; }}"));
            }
            Op::DropReuse { slot, token } => {
                if self.ty(*slot) == Repr::Any {
                    // inside `match s: C(..)`, s is a C: only its reference fields need dropping
                    let ctx = self.arm_ctx.iter().rev().find(|(s, _, _)| s == slot).cloned();
                    let mask = ctx.as_ref().and_then(|(_, c, _)| self.drop_mask.get(c)).copied();
                    let arity_known = ctx.as_ref().map_or(false, |(_, _, st)| !st.is_empty() && st.len() < 64);
                    if let Some((_, c, stable)) = ctx {
                        if mask.is_some() {
                            self.reuse_info.insert(*token, (c, stable));
                        }
                    }
                    match mask {
                        // the arm's constructor has fields (a mask exists only for those): no kind test
                        Some(m) if arity_known => self.line(d, &format!("{{ Ctor *t_ = rt_drop_reuse_k(s{slot}, UINT64_C({m})); s{token} = t_ ? mk_obj(t_) : UNIT; }}")),
                        Some(m) => self.line(d, &format!("{{ Ctor *t_ = rt_drop_reuse_m(s{slot}, UINT64_C({m})); s{token} = t_ ? mk_obj(t_) : UNIT; }}")),
                        None => self.line(d, &format!("{{ Ctor *t_ = rt_drop_reuse(s{slot}); s{token} = t_ ? mk_obj(t_) : UNIT; }}")),
                    }
                } else {
                    self.line(d, &format!("s{token} = UNIT; /* scalar: nothing to reuse */"));
                }
            }
        }
    }

    /// The scheduled fast path for this function's first grid (None: use the reference call).
    fn scheduled_grid(&self, dst: Slot, args: &[Arg], sp: &Span) -> Option<String> {
        // a scheduled kernel doesn't call the lambdas, so it can't count their steps: with
        // `--max-steps` the reference evaluation runs (same results, exact count)
        if COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let (k, s) = self.kernels.get(&self.fi)?;
        // the closure passed to grid, and the outer slots of its captures
        fn find(ops: &[Op], slot: Slot) -> Option<(usize, Vec<Arg>)> {
            for op in ops {
                match op {
                    Op::Closure { dst, func, caps, .. } if *dst == slot => return Some((*func, caps.clone())),
                    Op::If { then, els, .. } => {
                        if let Some(r) = find(then, slot).or_else(|| find(els, slot)) {
                            return Some(r);
                        }
                    }
                    Op::Loop { body } => {
                        if let Some(r) = find(body, slot) {
                            return Some(r);
                        }
                    }
                    Op::Match { arms, .. } => {
                        for (_, b) in arms {
                            if let Some(r) = find(b, slot) {
                                return Some(r);
                            }
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        let (func, caps) = find(&self.ir.fns[self.fi].body, args[2].slot)?;
        let lam = &self.ir.fns[func];
        let mut cap = HashMap::new();
        for (q, a) in caps.iter().enumerate() {
            cap.insert(lam.slot_names[q].clone(), (format!("s{}", a.slot), self.ty(a.slot)));
        }
        if k.captures().iter().any(|n| !cap.contains_key(n)) {
            return None;
        }
        let n = self.get(&args[0], Repr::Int);
        let m = self.get(&args[1], Repr::Int);
        let fallback = format!("rt_grid(dp, {}, {}, {}, {})", self.arg(&args[0]), self.arg(&args[1]), self.arg(&args[2]), Self::sp(sp));
        Some(crate::sched::emit(k, s, &cap, &n, &m, &fallback, &format!("s{}", dst)))
    }

    fn function(&mut self, fi: usize) {
        self.fi = fi;
        self.grids_seen = 0;
        let f = &self.ir.fns[fi];
        self.line(0, &format!("/* {} */", f.name.replace("*/", "")));
        self.line(0, &format!("static {} {{", signature(f, fi)));
        for i in f.n_params..f.n_slots as usize {
            let r = f.slot_types.get(i).copied().unwrap_or(Repr::Any);
            self.line(1, &format!("{} s{} = {};", cty(r), i, zero(r)));
        }
        let body = f.body.clone();
        let ret_zero = zero(f.ret);
        self.ops(&body, 1);
        self.line(1, &format!("return {};", ret_zero));
        self.line(0, "}");
        self.line(0, "");
    }
}

/// Every function takes its call depth `dp` as a hidden first argument: the recursion limit costs
/// one register compare per call instead of a global counter updated around every call.
fn signature(f: &IrFn, fi: usize) -> String {
    let mut params = vec!["int64_t dp".to_string()];
    params.extend((0..f.n_params).map(|i| format!("{} s{}", cty(f.slot_types.get(i).copied().unwrap_or(Repr::Any)), i)));
    format!("{} f{}({})", cty(f.ret), fi, params.join(", "))
}

/// Generate the complete C translation unit for a prepared (Perceus + verified) IR program.
pub fn generate(prog: &Program, ir: &IrProgram, path: &str) -> String {
    generate_scheduled(prog, ir, path, None, None).0
}

/// As `generate`, applying a schedule. Returns the C and a report line per scheduled function.
pub fn generate_scheduled(prog: &Program, ir: &IrProgram, path: &str, sched: Option<&crate::sched::Schedule>, ti: Option<&crate::types::TypeInfo>) -> (String, Vec<String>) {
    let mut kernels = HashMap::new();
    let mut report = Vec::new();
    if let (Some(sc), Some(ti)) = (sched, ti) {
        for (name, fs) in &sc.fns {
            let fdef = prog.items.iter().find_map(|i| match i {
                crate::ast::Item::Fn(f) if &f.name == name => Some(f),
                _ => None,
            });
            let fi = ir.index.get(name).copied();
            match (fdef, fi) {
                (Some(f), Some(fi)) => match crate::sched::extract(f, ti).and_then(|k| crate::sched::validate(&k, fs).map(|_| k)) {
                    Ok(k) => {
                        report.push(format!("schedule {}: applied ({})", name, crate::sched::describe(fs)));
                        kernels.insert(fi, (k, fs.clone()));
                    }
                    Err(e) => report.push(format!("schedule {}: NOT applied, reference code used: {}", name, e)),
                },
                _ => report.push(format!("schedule {}: NOT applied: no function named `{}`", name, name)),
            }
        }
    }
    let mut ctor_id = HashMap::new();
    let mut ctor_names = Vec::new();
    let mut only_variant = std::collections::HashSet::new();
    for item in &prog.items {
        if let crate::ast::Item::Type(t) = item {
            if t.variants.len() == 1 {
                only_variant.insert(t.variants[0].name.clone());
            }
            for v in &t.variants {
                ctor_id.insert(v.name.clone(), ctor_names.len());
                ctor_names.push(v.name.clone());
            }
        }
    }
    let mut drop_mask = HashMap::new();
    for item in &prog.items {
        if let crate::ast::Item::Type(t) = item {
            for v in &t.variants {
                let mut m = 0u64;
                for (i, f) in v.fields.iter().enumerate() {
                    let scalar = matches!(f, crate::ast::TypeExpr::Named(n, a) if a.is_empty() && matches!(n.as_str(), "Int" | "Float" | "Bool"));
                    if !scalar || i >= 64 {
                        m |= 1u64 << i.min(63);
                    }
                }
                drop_mask.insert(v.name.clone(), m);
            }
        }
    }
    let mut g = Gen { ir, kernels, grids_seen: 0, ctor_id, only_variant, lits: vec![], lit_index: HashMap::new(), out: String::new(), fi: 0, drop_mask, arm_ctx: vec![], reuse_info: HashMap::new(), spec_drop: vec![], tmp_boxes: Default::default() };
    for fi in 0..ir.fns.len() {
        g.function(fi);
    }
    let body = std::mem::take(&mut g.out);

    let mut c = String::new();
    let _ = writeln!(c, "/* generated by trine from {} */", path);
    if COUNT_STEPS.load(std::sync::atomic::Ordering::Relaxed) {
        c.push_str("#define TRINE_COUNT_STEPS 1\n");
    }
    // a program that survives failures (runtime: "a failure that doesn't end the program")
    if crate::types::mentions(prog, "attempt_from") {
        c.push_str("#define TRINE_SERVE 1\n");
    }
    if crate::types::mentions(prog, "web_next") {
        c.push_str("#define TRINE_WEB 1\n");
    }
    if crate::types::mentions(prog, "db_open") {
        c.push_str("#define TRINE_DB 1\n");
    }
    // no tasks: no object is ever shared between threads (see RC_OF in the runtime)
    if !["spawn", "par_map"].iter().any(|n| crate::types::mentions(prog, n)) {
        c.push_str("#define TRINE_ONE_THREAD 1\n");
    }
    c.push_str("#include \"trine_rt.h\"\n\n");
    // all-Float records as C structs (45a), with their boxing and unboxing
    for (i, (ctor, n)) in ir.float_recs.iter().enumerate() {
        let Some(&id) = g.ctor_id.get(ctor) else { continue };
        let _ = writeln!(c, "typedef struct {{ double f[{n}]; }} TR{i};");
        let puts: String = (0..*n).map(|k| format!("c->f[{k}] = mk_float(r.f[{k}]); ")).collect();
        let _ = writeln!(c, "static inline V box_TR{i}(TR{i} r) {{ Ctor *c = ctor_new({id}, {n}); {puts}return mk_obj(c); }}");
        let gets: String = (0..*n).map(|k| format!("r.f[{k}] = CTOR_F(v, {k}).u.f; ")).collect();
        let _ = writeln!(c, "static inline TR{i} unbox_TR{i}(V v) {{ TR{i} r; {gets}return r; }}");
        let _ = writeln!(c, "static inline TR{i} unbox_take_TR{i}(V v) {{ TR{i} r = unbox_TR{i}(v); drop(v); return r; }}");
        let eqs: Vec<String> = (0..*n).map(|k| format!("a.f[{k}] == b.f[{k}]")).collect();
        let _ = writeln!(c, "static inline int eq_TR{i}(TR{i} a, TR{i} b) {{ return {}; }}", eqs.join(" && "));
        let fills: String = (0..*n).map(|k| format!("c->f[{k}] = mk_float(r.f[{k}]); ")).collect();
        // element copies field by field, not `memcpy`: the C compiler then keeps the fields in
        // registers and drops the copies of fields nobody reads or that didn't change (a
        // `memcpy` of a 7-field record stayed a library call)
        let load: String = (0..*n).map(|k| format!("r.f[{k}] = p[{k}]; ")).collect();
        let store: String = (0..*n).map(|k| format!("p[{k}] = r.f[{k}]; ")).collect();
        let _ = writeln!(
            c,
            "static __attribute__((noinline, cold)) void set_index_slow_TR{i}(V *slot, int64_t i, TR{i} r, int checked, int line, int col) {{ if (IS_OBJ(*slot, K_LIST)) {{ List *l = AS_LIST(*slot); if (RC_OF(&l->h) == 1 && (!checked || (i >= 0 && i < l->len)) && l->st == ST_V) {{ V *e = &LV(l)[i]; if (IS_OBJ(*e, K_CTOR) && RC_OF(&AS_CTOR(*e)->h) == 1 && AS_CTOR(*e)->ctor == {id} && AS_CTOR(*e)->n == {n}) {{ Ctor *c = AS_CTOR(*e); {fills}return; }} }} }} rt_set_index(slot, i, box_TR{i}(r), checked, line, col); }}\n\
static inline __attribute__((always_inline)) void set_index_TR{i}(V *slot, int64_t i, TR{i} r, int checked, int line, int col) {{ if (__builtin_expect(IS_OBJ(*slot, K_LIST), 1)) {{ List *l = AS_LIST(*slot); if (__builtin_expect(RC_OF(&l->h) == 1 && l->st == ST_R0 + {i} && (!checked || (i >= 0 && i < l->len)), 1)) {{ VERIFY_ERASED(checked, i, l->len, line, col) double *p = LF(l) + i * {n}; {store}return; }} }} set_index_slow_TR{i}(slot, i, r, checked, line, col); }}"
        );
        // 45b: lists of them store the fields flat
        let _ = writeln!(c, "static inline V mk_list_TR{i}(const TR{i} *xs, int64_t n) {{ List *l = list_new(n); l->st = ST_R0 + {i}; list_grow(l, n); memcpy(LF(l), xs, sizeof(TR{i}) * n); l->len = n; return mk_obj(l); }}");
        let _ = writeln!(
            c,
            "static __attribute__((noinline, cold)) TR{i} index_slow_TR{i}(V base, int64_t i, int checked, int line, int col) {{ return unbox_TR{i}(rt_index(base, i, checked, line, col)); }}\n\
static inline __attribute__((always_inline)) TR{i} index_TR{i}(V base, int64_t i, int checked, int line, int col) {{ if (__builtin_expect(IS_OBJ(base, K_LIST), 1)) {{ List *l = AS_LIST(base); if (__builtin_expect(l->st == ST_R0 + {i} && (!checked || (i >= 0 && i < l->len)), 1)) {{ VERIFY_ERASED(checked, i, l->len, line, col) TR{i} r; const double *p = LF(l) + i * {n}; {load}return r; }} }} return index_slow_TR{i}(base, i, checked, line, col); }}"
        );
        let _ = writeln!(
            c,
            "static inline V push_TR{i}(V list, TR{i} r, int line, int col) {{ if (IS_OBJ(list, K_LIST)) {{ List *l = AS_LIST(list); if (l->st == ST_R0 + {i} || (l->st == ST_EMPTY && l->len == 0)) {{ if (RC_OF(&l->h) != 1) {{ List *c = list_clone(l); drop(list); list = mk_obj(c); l = c; }} if (l->st == ST_EMPTY) {{ if (l->cap) {{ buf_free(l->d, l->dcls); l->d = NULL; l->dcls = 0; l->cap = 0; }} l->st = ST_R0 + {i}; }} list_grow(l, l->len + 1); {{ double *p = LF(l) + l->len * {n}; {store}}} l->len++; return list; }} }} return rt_push(list, box_TR{i}(r), line, col); }}"
        );
    }
    for i in 0..g.lits.len() {
        let _ = writeln!(c, "static V L{};", i);
    }
    for i in 0..ctor_names.len() {
        let _ = writeln!(c, "static V NC{};", i);
    }
    for (fi, f) in ir.fns.iter().enumerate() {
        let _ = writeln!(c, "static {};", signature(f, fi));
    }
    let names: Vec<String> = ctor_names.iter().map(|n| c_string(n.as_bytes())).collect();
    let _ = writeln!(c, "static const char *const ctor_names_[] = {{{}}};", if names.is_empty() { "\"\"".into() } else { names.join(", ") });
    let fnames: Vec<String> = ir.fns.iter().map(|f| c_string(f.name.as_bytes())).collect();
    let _ = writeln!(c, "static const char *const fn_names_[] = {{{}}};\n", fnames.join(", "));
    // record kinds with flat list storage (45b): fields per record, constructor id
    let rn: Vec<String> = g.ir.float_recs.iter().map(|(_, n)| n.to_string()).collect();
    let rc: Vec<String> = g.ir.float_recs.iter().map(|(k, _)| g.ctor_id.get(k).copied().unwrap_or(0).to_string()).collect();
    let _ = writeln!(c, "static const int rec_n_[] = {{{}}};\nstatic const int rec_ctor_[] = {{{}}};\n", if rn.is_empty() { "0".into() } else { rn.join(", ") }, if rc.is_empty() { "0".into() } else { rc.join(", ") });

    // call stacks in runtime errors (stack.rs): module paths, and the function each line is in
    {
        let mods = crate::modules::sources();
        let mut paths = vec![c_string(path.as_bytes())];
        paths.extend(mods.iter().map(|(p, _)| c_string(p.as_bytes())));
        let _ = writeln!(c, "static const char *const mod_paths_[] = {{{}}};", paths.join(", "));
        let mut starts: Vec<(i64, String)> = Vec::new();
        let main_src = crate::stack::main_src();
        let main_src = if main_src.is_empty() { std::fs::read_to_string(path).unwrap_or_default() } else { main_src };
        for (l, n) in crate::stack::fn_starts(&main_src, None) {
            starts.push((l as i64, n));
        }
        for (k, (p, s)) in mods.iter().enumerate() {
            let module = if p.starts_with('<') { None } else { std::path::Path::new(p).file_stem().map(|x| x.to_string_lossy().into_owned()) };
            for (l, n) in crate::stack::fn_starts(s, module.as_deref()) {
                starts.push(((k as i64 + 1) * crate::modules::LINE_BASE as i64 + l as i64, n));
            }
        }
        starts.sort();
        if starts.is_empty() {
            starts.push((0, "?".into()));
        }
        let ls: Vec<String> = starts.iter().map(|(l, _)| format!("{}LL", l)).collect();
        let ns: Vec<String> = starts.iter().map(|(_, n)| c_string(n.as_bytes())).collect();
        let _ = writeln!(c, "static const int64_t fn_at_line_[] = {{{}}};\nstatic const char *const fn_at_name_[] = {{{}}};\n", ls.join(", "), ns.join(", "));
    }
    // literals and nullary constructors are immortal objects created once
    c.push_str("static void trine_init_literals(void) {\n");
    let _ = writeln!(c, "    trine_path = {};", c_string(path.as_bytes()));
    c.push_str("    trine_ctor_names = ctor_names_;\n    trine_fn_names = fn_names_;\n");
    c.push_str("    trine_mod_paths = mod_paths_; trine_n_mods = sizeof mod_paths_ / sizeof *mod_paths_;\n");
    c.push_str("    trine_fn_at_line = fn_at_line_; trine_fn_at_name = fn_at_name_; trine_n_fn_at = sizeof fn_at_line_ / sizeof *fn_at_line_;\n");
    c.push_str("    trine_rec_n = rec_n_; trine_rec_ctor = rec_ctor_;\n");
    for (var, name) in [("ok", "Ok"), ("err", "Err"), ("some", "Some"), ("none", "None"), ("t2", "#T2"), ("t3", "#T3")] {
        if let Some(i) = ctor_names.iter().position(|n| n == name) {
            let _ = writeln!(c, "    trine_ctor_{} = {};", var, i);
        }
    }
    for (i, s) in g.lits.iter().enumerate() {
        let _ = writeln!(c, "    L{} = str_lit({}, {});", i, c_string(s.as_bytes()), s.len());
    }
    for i in 0..ctor_names.len() {
        let _ = writeln!(c, "    {{ Ctor *n_ = malloc(sizeof(Ctor)); n_->h.rc = -1; n_->h.kind = K_CTOR; n_->ctor = {}; n_->n = 0; NC{} = mk_obj(n_); }}", i, i);
    }
    c.push_str("}\n\n");

    // which parameters are borrowed (calls through function values must respect it)
    c.push_str("static int trine_param_borrowed(int fn, int k) {\n    switch (fn) {\n");
    for (fi, f) in ir.fns.iter().enumerate() {
        let bs: Vec<String> = (0..f.n_params).filter(|&k| f.borrowed[k]).map(|k| format!("k == {}", k)).collect();
        if !bs.is_empty() {
            let _ = writeln!(c, "    case {}: return {};", fi, bs.join(" || "));
        }
    }
    c.push_str("    }\n    return 0;\n}\n\n");

    // `extern fn` (36a): C functions under private names, so they can't clash with the runtime's headers
    let mut externs = std::collections::BTreeSet::new();
    fn collect_ext(ops: &[Op], out: &mut std::collections::BTreeSet<&'static str>) {
        for op in ops {
            match op {
                Op::Builtin { name, .. } if name.starts_with("#extern:") => {
                    out.insert(*name);
                }
                Op::If { then, els, .. } => { collect_ext(then, out); collect_ext(els, out); }
                Op::Loop { body } => collect_ext(body, out),
                Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| collect_ext(b, out)),
                _ => {}
            }
        }
    }
    for f in &ir.fns { collect_ext(&f.body, &mut externs); }
    if !externs.is_empty() {
        c.push_str("#define TRINE_LABEL_STR2(x) #x\n#define TRINE_LABEL_STR(x) TRINE_LABEL_STR2(x)\n#define TRINE_LABEL TRINE_LABEL_STR(__USER_LABEL_PREFIX__)\n");
    }
    for n in &externs {
        let sig = crate::ffi::parse_sig(&n["#extern:".len()..]).unwrap();
        let ps: Vec<&str> = sig.params.iter().map(|l| crate::ffi::c_type(*l)).collect();
        let ps = if ps.is_empty() { "void".to_string() } else { ps.join(", ") };
        // the C name under the platform's label prefix (`_hypot` on macOS); on Windows the name
        // the C runtime actually exports (`_j0` for `j0`)
        let name = crate::ffi::c_name(sig.symbol);
        if crate::ffi::is_pure(sig.symbol, sig.lib) {
            // a C library function declared by <math.h>/<stdlib.h>: call it through its real
            // prototype, so the compiler converts (`long` is 32 bits on Windows and wasm32, where
            // a mismatched signature would be wrong or, in WebAssembly, invalid)
            let names: Vec<String> = (0..sig.params.len()).map(|i| format!("a{}", i)).collect();
            let decl: Vec<String> = sig.params.iter().zip(&names).map(|(l, n)| format!("{} {}", crate::ffi::c_type(*l), n)).collect();
            let decl = if decl.is_empty() { "void".to_string() } else { decl.join(", ") };
            let ret = crate::ffi::c_type(sig.ret);
            let call = format!("{}({})", sig.symbol, names.join(", "));
            let body = if sig.ret == b'v' { format!("{};", call) } else { format!("return ({}){};", ret, call) };
            let _ = writeln!(c, "static inline {} trine_x_{}({}) {{ {} }}", ret, sig.symbol, decl, body);
            continue;
        }
        let link = crate::sysio::grants().allow_c || LINK_C.load(std::sync::atomic::Ordering::Relaxed);
        match sig.lib {
            // a library is loaded, and runs code, as soon as an executable linked to it starts:
            // without --allow-c the program is built without it (every call stops at rt_need_c)
            Some(_) if !link => {
                let decl: Vec<String> = sig.params.iter().enumerate().map(|(i, l)| format!("{} a{}", crate::ffi::c_type(*l), i)).collect();
                let decl = if decl.is_empty() { "void".to_string() } else { decl.join(", ") };
                let _ = writeln!(c, "static {} trine_x_{}({}) {{ abort(); }}", crate::ffi::c_type(sig.ret), sig.symbol, decl);
            }
            lib => {
                let _ = writeln!(c, "extern {} trine_x_{}({}) __asm__(TRINE_LABEL \"{}\");", crate::ffi::c_type(sig.ret), sig.symbol, ps, name);
                if let Some(l) = lib {
                    // (read back by build_checked: link the library)
                    let _ = writeln!(c, "/* trine-link: {} */", l);
                }
            }
        }
        if crate::ffi::takes_pointers(sig.params, sig.ret) {
            // 36b: the wrapper: C strings and guarded byte buffers in, `var`s and strings back
            let mut params = Vec::new();
            let mut pre = String::new();
            let mut pass = Vec::new();
            let mut post = String::new();
            let mut outs = Vec::new();
            for (i, l) in sig.params.iter().enumerate() {
                match l {
                    b'i' => { params.push(format!("int64_t a{}", i)); pass.push(format!("a{}", i)); }
                    b'f' => { params.push(format!("double a{}", i)); pass.push(format!("a{}", i)); }
                    b'b' => { params.push(format!("int a{}", i)); pass.push(format!("a{}", i)); }
                    b's' => { params.push(format!("V a{}", i)); pass.push(format!("rt_ffi_cstr(a{}, line, col)", i)); }
                    b'y' | b'Y' => {
                        params.push(format!("V a{}", i));
                        let _ = write!(pre, "    int64_t n{i}; uint8_t *b{i} = rt_ffi_bytes(a{i}, &n{i}, line, col);\n");
                        pass.push(format!("b{}", i));
                        let _ = write!(post, "    rt_ffi_check(b{i}, n{i}, \"{s}\", line, col);\n", s = sig.symbol);
                        if *l == b'Y' { outs.push(format!("rt_ffi_list(b{}, n{})", i, i)); } else { let _ = write!(post, "    free(b{});\n", i); }
                    }
                    _ => {
                        params.push(format!("int64_t a{}", i));
                        pass.push(format!("&a{}", i));
                        outs.push(format!("mk_int(a{})", i));
                    }
                }
            }
            params.push("int line".into());
            params.push("int col".into());
            let call = format!("trine_x_{}({})", sig.symbol, pass.join(", "));
            let (rdecl, rval) = match sig.ret {
                b'v' => (format!("{};", call), "UNIT".to_string()),
                b'i' => (format!("int64_t r_ = {};", call), "mk_int(r_)".into()),
                b'f' => (format!("double r_ = {};", call), "mk_float(r_)".into()),
                b'b' => (format!("int r_ = {};", call), "mk_bool(r_ != 0)".into()),
                l => (format!("const char *r_ = {};", call), format!("rt_ffi_str(r_, {}, \"{}\", line, col)", (l == b'o') as i32, sig.symbol)),
            };
            let result = if outs.is_empty() {
                format!("    return {};\n", rval)
            } else {
                let tn = crate::parser::tuple_name(outs.len() + 1);
                let ti = ctor_names.iter().position(|n| *n == tn).unwrap_or(0);
                let mut s = format!("    Ctor *t_ = ctor_new({}, {});\n    t_->f[0] = {};\n", ti, outs.len() + 1, rval);
                for (j, o) in outs.iter().enumerate() {
                    let _ = write!(s, "    t_->f[{}] = {};\n", j + 1, o);
                }
                s + "    return mk_obj(t_);\n"
            };
            let _ = write!(c, "static V trine_xw_{}({}) {{\n    rt_need_c(\"{}\", line, col);\n{}    {}\n{}{}}}\n", sig.symbol, params.join(", "), sig.symbol, pre, rdecl, post, result);
        }
    }

    // the Python bridge's driver (37a): one copy of the protocol, shared with the interpreter
    if ir.fns.iter().any(|f| uses_builtin(&f.body, "python") || uses_builtin(&f.body, "py_start")) {
        let _ = writeln!(c, "static const char *trine_py_driver = {};", c_string(crate::sysio::PY_DRIVER.as_bytes()));
    } else {
        c.push_str("static const char *trine_py_driver = \"\";\n");
    }

    // generators (20c): drivers aren't steps when called, and their closures print by name
    c.push_str("static int trine_fn_uncounted(int fn) {\n    switch (fn) {\n");
    for (fi, f) in ir.fns.iter().enumerate() {
        if f.uncounted { let _ = writeln!(c, "    case {}: return 1;", fi); }
    }
    c.push_str("    }\n    return 0;\n}\n");
    c.push_str("static const char *trine_gen_name(int fn) {\n    switch (fn) {\n");
    for (fi, f) in ir.fns.iter().enumerate() {
        if let Some(n) = f.name.strip_suffix("$gen") {
            let _ = writeln!(c, "    case {}: return {};", fi, c_string(n.rsplit('.').next().unwrap_or(n).as_bytes()));
        }
    }
    c.push_str("    }\n    return 0;\n}\n\n");

    // which functions are pure scalar code (par_map may run them on several threads)
    let pure = pure_fns(ir);
    c.push_str("static int trine_fn_pure(int fn) {\n    switch (fn) {\n");
    for (fi, p) in pure.iter().enumerate() {
        if *p { let _ = writeln!(c, "    case {}: return 1;", fi); }
    }
    c.push_str("    }\n    return 0;\n}\n\n");

    // dispatch for calls through function values (arguments arrive owned)
    c.push_str("static V trine_dispatch(int64_t dp, int fn, V *a, int n, int line, int col) {\n    (void)n; (void)line; (void)col;\n    switch (fn) {\n");
    let n_globals = ir.index.len();
    for (fi, f) in ir.fns.iter().enumerate() {
        let mut args: Vec<String> = vec!["dp".into()];
        args.extend((0..f.n_params).map(|k| conv(&format!("a[{}]", k), Repr::Any, f.slot_types[k])));
        let call = conv(&format!("f{}({})", fi, args.join(", ")), f.ret, Repr::Any);
        if fi < n_globals {
            // a global function called by value: release arguments it only borrowed
            let drops: String = (0..f.n_params).filter(|&k| f.borrowed[k] && f.slot_types[k] == Repr::Any).map(|k| format!(" drop(a[{}]);", k)).collect();
            let _ = writeln!(c, "    case {}: {{ V r_ = {};{} return r_; }}", fi, call, drops);
        } else {
            // a lambda: captures are lent by the closure (or dup'ed by rt_call_value), params owned
            let _ = writeln!(c, "    case {}: return {};", fi, call);
        }
    }
    c.push_str("    }\n    return UNIT;\n}\n\n");
    let main = ir.index.get("main").copied().unwrap_or(0);
    let main_ret = ir.fns.get(main).map(|f| f.ret).unwrap_or(Repr::Any);
    let tests = TEST_ENTRY.lock().unwrap().clone();
    match ir.fns.get(main) {
        // `trine test --native` (M7): the test numbered by $TRINE_TEST instead of main
        _ if tests.is_some() => {
            c.push_str("static V trine_main(void) {\n    const char *t_ = getenv(\"TRINE_TEST\");\n    switch (t_ ? atoi(t_) : -1) {\n");
            for (k, name) in tests.unwrap().iter().enumerate() {
                if let Some(&fi) = ir.index.get(name) {
                    let _ = writeln!(c, "    case {}: {{ V r_ = {}; drop(r_); break; }}", k, conv(&format!("f{}(1)", fi), ir.fns[fi].ret, Repr::Any));
                }
            }
            c.push_str("    }\n    return UNIT;\n}\n\n");
        }
        // `main(sys)`: the root capability, created once here and nowhere else
        Some(f) if f.n_params == 1 => {
            let drop_sys = if f.borrowed[0] { " drop(s_);" } else { "" };
            let _ = writeln!(c, "static V trine_main(void) {{ V s_ = trine_sys(); V r_ = {};{} return r_; }}\n", conv(&format!("f{}(1, s_)", main), main_ret, Repr::Any), drop_sys);
        }
        _ => {
            let _ = writeln!(c, "static V trine_main(void) {{ return {}; }}\n", conv(&format!("f{}(1)", main), main_ret, Repr::Any));
        }
    }
    c.push_str(&body);
    (c, report)
}

/// Does any op in `ops` (or a pattern in it) assign `slot`?
fn writes_slot(ops: &[Op], slot: u32) -> bool {
    fn pat(p: &Pat, slot: u32) -> bool {
        match p {
            Pat::Bind(b) | Pat::BindBor(b) => *b == slot,
            Pat::Ctor(_, subs) => subs.iter().any(|q| pat(q, slot)),
            _ => false,
        }
    }
    ops.iter().any(|op| {
        crate::perceus::defs(op).contains(&slot)
            || match op {
                Op::If { then, els, .. } => writes_slot(then, slot) || writes_slot(els, slot),
                Op::Loop { body } => writes_slot(body, slot),
                Op::Match { arms, .. } => arms.iter().any(|(p, b)| pat(p, slot) || writes_slot(b, slot)),
                Op::DropReuse { token, .. } => *token == slot,
                _ => false,
            }
    })
}

/// Link the libraries of `extern "z" fn` even without `--allow-c`: `trine build` makes an
/// executable to keep, and doesn't run it
pub static LINK_C: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Is a C compiler available? (Probed once per process.)
pub fn have_cc() -> bool {
    static CC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CC.get_or_init(|| crate::toolchain::find().is_some())
}

/// Build with AddressSanitizer + UBSan (testing; also the `TRINE_SANITIZE` environment variable).
/// Emit step counting (for `--max-steps`, S4). Off by default: a counter on every call and loop
/// iteration costs real speed (it blocks GCC's recursion optimizations: fib 7 → 55 ms).
pub static COUNT_STEPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `trine build --release` (25a): -O3. Results don't change (no fast-math; contraction stays off).
pub static RELEASE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Profile-guided builds (`--pgo`): Some((true, dir)) writes a profile there, Some((false, dir)) uses it.
pub static PGO: std::sync::Mutex<Option<(bool, PathBuf)>> = std::sync::Mutex::new(None);

pub static SANITIZE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Compile to a native executable. Returns its path.
pub fn build(prog: &Program, source_path: &str, out: Option<&Path>, debug: bool, emit_c: Option<&Path>) -> Result<PathBuf, String> {
    build_scheduled(prog, source_path, out, debug, emit_c, None, false).map(|(p, _)| p)
}

/// Compile to a native executable, optionally applying a schedule. Returns the path and report.
pub fn build_scheduled(prog: &Program, source_path: &str, out: Option<&Path>, debug: bool, emit_c: Option<&Path>, sched: Option<&crate::sched::Schedule>, native_cpu: bool) -> Result<(PathBuf, Vec<String>), String> {
    let checked = crate::types::check(prog).map_err(|_| "program doesn't type-check".to_string())?;
    build_checked(prog, &checked, source_path, out, debug, emit_c, sched, native_cpu)
}

/// `build_scheduled` for a program `checked` already describes (no repeated type check).
#[allow(clippy::too_many_arguments)]
pub fn build_checked(prog: &Program, checked: &crate::types::Checked, source_path: &str, out: Option<&Path>, debug: bool, emit_c: Option<&Path>, sched: Option<&crate::sched::Schedule>, native_cpu: bool) -> Result<(PathBuf, Vec<String>), String> {
    let spec = crate::mono::specialize_from(prog, checked);
    let (prog, checked) = match &spec {
        Some((p, c)) => (p, c),
        None => (prog, checked),
    };
    let mut ir = crate::perceus::prepare(&lower_typed(prog, &checked.info), crate::perceus::Strategy::Perceus { borrow: true, reuse: true });
    crate::bounds::verify(&mut ir, false);
    let (c, report) = generate_scheduled(prog, &ir, source_path, sched, Some(&checked.info));
    static BUILD_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let id = BUILD_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("trine-build-{}-{}", std::process::id(), id));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let c_path = dir.join("program.c");
    std::fs::write(&c_path, &c).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("trine_rt.h"), RUNTIME).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("rt_platform.h"), PLATFORM).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("rt_sqlite.h"), SQLITE).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("rt_serve.h"), SERVE).map_err(|e| e.to_string())?;
    if let Some(p) = emit_c {
        std::fs::write(p, &c).map_err(|e| e.to_string())?;
    }
    let exe = match out {
        Some(p) => p.to_path_buf(),
        None => dir.join(format!("program{}", crate::toolchain::exe_suffix())),
    };
    crate::interp::no_deadline(); // the C compiler takes the time it takes
    let mut cmd = crate::toolchain::compiler()?;
    let cc = cmd.get_program().to_string_lossy().into_owned();
    // -ffp-contract=off: never fuse a*b+c into one rounding (FMA); results must match the
    // interpreter bit for bit, and schedules must not change them either.
    cmd.arg(&c_path).arg("-o").arg(&exe).arg("-std=gnu11").arg("-w").arg("-ffp-contract=off").arg("-I").arg(&dir);
    if debug {
        cmd.args(["-O1", "-g", "-DTRINE_VERIFY_BOUNDS", "-DTRINE_STACKS"]);
    } else if RELEASE.load(std::sync::atomic::Ordering::Relaxed) {
        cmd.args(["-O3", "-fno-semantic-interposition"]);
    } else {
        cmd.args(["-O2"]);
    }
    if let Some((generate, pdir)) = PGO.lock().unwrap().clone() {
        if generate {
            cmd.arg(format!("-fprofile-generate={}", pdir.display()));
        } else {
            cmd.arg(format!("-fprofile-use={}", pdir.display())).arg("-fprofile-partial-training").arg("-Wno-missing-profile").arg("-fprofile-correction");
        }
    }
    if native_cpu {
        cmd.arg("-march=native"); // wider SIMD; contraction stays off, so results are unchanged
    }
    if std::env::var_os("TRINE_SANITIZE").is_some() || SANITIZE.load(std::sync::atomic::Ordering::Relaxed) {
        // testing: any memory error or undefined behaviour in generated code or the runtime aborts
        cmd.args(["-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-fno-omit-frame-pointer"]);
    }
    if std::env::var_os("TRINE_TSAN").is_some() {
        // testing: data races between tasks (28b) abort
        cmd.args(["-g", "-fsanitize=thread", "-fno-omit-frame-pointer"]);
    }
    // libraries of `extern "z" fn` declarations (36b)
    let mut libs: Vec<&str> = c.lines().filter_map(|l| l.strip_prefix("/* trine-link: ").and_then(|r| r.strip_suffix(" */"))).collect();
    libs.sort();
    libs.dedup();
    for l in libs {
        cmd.arg(format!("-l{}", l));
    }
    cmd.args(crate::toolchain::target_link_flags());
    cmd.args(crate::toolchain::repro_flags());
    // 35c: the shared build cache. The same C, runtime, compiler and flags make the same
    // executable, so one built by any project on this machine is reused (keyed by all of them).
    let cache = build_cache_key(&cmd, &c, &dir).filter(|_| PGO.lock().unwrap().is_none() && std::env::var_os("TRINE_NO_BUILD_CACHE").is_none());
    if let Some(k) = &cache {
        let hit = crate::packages::private_dir("build").map(|d| d.join(format!("{}{}", k, crate::toolchain::exe_suffix())));
        if let Some(hit) = hit.filter(|h| h.is_file() && std::fs::copy(h, &exe).is_ok()) {
            let _ = hit;
            if out.is_some() {
                std::fs::remove_dir_all(&dir).ok();
            }
            BUILD_CACHE_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Ok((exe, report));
        }
    }
    let output = cmd.output().map_err(|e| format!("can't run C compiler `{}`: {} (set CC to choose one)", cc, e))?;
    if out.is_some() {
        std::fs::remove_dir_all(&dir).ok(); // the executable lives elsewhere: clean up the build dir
    }
    if !output.status.success() {
        return Err(format!("C compilation failed (this is a Trine bug):\n{}", String::from_utf8_lossy(&output.stderr)));
    }
    if let (Some(k), Some(bdir)) = (&cache, crate::packages::private_dir("build")) {
        let dest = bdir.join(format!("{}{}", k, crate::toolchain::exe_suffix()));
        let tmp = bdir.join(format!("tmp-{}-{}", std::process::id(), id));
        if std::fs::copy(&exe, &tmp).is_ok() && std::fs::rename(&tmp, &dest).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    Ok((exe, report))
}

/// `trine test --native`: build a program whose entry runs one of these functions (by $TRINE_TEST)
pub static TEST_ENTRY: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// Builds served from the shared cache (tests)
pub static BUILD_CACHE_HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The shared build cache's key: sha256 of the C source, the runtime headers, the compiler's
/// identity (its path and `--version`) and every argument except the per-build paths
fn build_cache_key(cmd: &std::process::Command, c: &str, dir: &Path) -> Option<String> {
    static IDENT: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());
    let prog = cmd.get_program().to_string_lossy().into_owned();
    let ident = {
        let mut g = IDENT.lock().unwrap();
        match g.iter().find(|(p, _)| *p == prog) {
            Some((_, v)) => v.clone(),
            None => {
                let o = std::process::Command::new(cmd.get_program()).arg("--version").output().ok()?;
                let v = String::from_utf8_lossy(&o.stdout).into_owned();
                g.push((prog.clone(), v.clone()));
                v
            }
        }
    };
    let mut data = Vec::new();
    for part in [b"trine-build-1".as_slice(), prog.as_bytes(), ident.as_bytes(), c.as_bytes(), RUNTIME.as_bytes(), PLATFORM.as_bytes(), SQLITE.as_bytes(), SERVE.as_bytes()] {
        data.extend_from_slice(part.len().to_string().as_bytes());
        data.push(0);
        data.extend_from_slice(part);
    }
    let mut after_o = false;
    for a in cmd.get_args() {
        let a = a.to_string_lossy();
        // the build directory and output path differ every build; the rest are flags
        if std::mem::replace(&mut after_o, a == "-o") {
            data.extend_from_slice(b"<out>");
        } else if Path::new(a.as_ref()).starts_with(dir) || a.contains("trine-build-") {
            data.extend_from_slice(b"<dir>");
        } else {
            data.extend_from_slice(a.as_bytes());
        }
        data.push(0);
    }
    Some(crate::hash::hex(&crate::hash::sha256(&data))[..40].to_string())
}

/// Functions that touch nothing but scalars: every slot and the result are Int/Float/Bool, and the
/// body only does arithmetic, control flow, calls to other pure functions and pure math builtins.
/// They allocate nothing and share no state, so `par_map` may run them on several threads.
fn pure_fns(ir: &IrProgram) -> Vec<bool> {
    fn ops_ok(ops: &[Op], pure: &[bool]) -> bool {
        ops.iter().all(|op| match op {
            Op::Lit { .. } | Op::Mov { .. } | Op::Bin { .. } | Op::Un { .. } | Op::Break | Op::Continue | Op::Ret { .. } | Op::Drop { .. } => true,
            Op::If { then, els, .. } => ops_ok(then, pure) && ops_ok(els, pure),
            Op::Loop { body } => ops_ok(body, pure),
            Op::Call { func, .. } => pure.get(*func).copied().unwrap_or(false),
            Op::Builtin { name, .. } if name.starts_with("#extern:") => {
                // pure C math is thread-safe (lgamma writes the global `signgam`)
                crate::ffi::parse_sig(&name["#extern:".len()..]).is_some_and(|s| crate::ffi::is_pure(s.symbol, s.lib) && s.symbol != "lgamma")
            }
            Op::Builtin { name, .. } => matches!(*name, "sqrt" | "abs" | "min" | "max" | "float" | "int"),
            _ => false,
        })
    }
    // `Any` slots are allowed when they only ever hold Unit (statement results such as an `if`)
    fn unit_only(f: &IrFn) -> bool {
        fn walk(ops: &[Op], f: &IrFn, bad: &mut Vec<bool>, movs: &mut Vec<(usize, usize)>) {
            for op in ops {
                let any = |d: &Slot| !f.slot_types[*d as usize].scalar();
                match op {
                    Op::Lit { dst, lit: Lit::Unit } => { let _ = dst; }
                    Op::Lit { dst, .. } | Op::Bin { dst, .. } | Op::Un { dst, .. } | Op::Call { dst, .. } | Op::Builtin { dst, .. } => {
                        if any(dst) { bad[*dst as usize] = true; }
                    }
                    Op::Mov { dst, src } => {
                        if any(dst) {
                            movs.push((*dst as usize, src.slot as usize))
                        }
                    }
                    Op::If { then, els, .. } => { walk(then, f, bad, movs); walk(els, f, bad, movs); }
                    Op::Loop { body } => walk(body, f, bad, movs),
                    _ => {}
                }
            }
        }
        if !f.ret.scalar() || f.slot_types[..f.n_params].iter().any(|t| !t.scalar()) { return false; }
        // (records would be boxed in worker threads, whose allocator isn't shared: not pure here)
        if f.slot_types.iter().any(|t| matches!(t, Repr::Rec(_))) { return false; }
        let mut bad = vec![false; f.slot_types.len()];
        let mut movs = Vec::new();
        walk(&f.body, f, &mut bad, &mut movs);
        loop {
            let mut changed = false;
            for &(d, s) in &movs {
                let src_bad = f.slot_types[s] != Repr::Any || bad[s];
                if src_bad && !bad[d] { bad[d] = true; changed = true; }
            }
            if !changed { break; }
        }
        !bad.iter().any(|b| *b)
    }
    let scalar = |f: &IrFn| unit_only(f);
    let mut pure: Vec<bool> = ir.fns.iter().map(|f| scalar(f)).collect();
    loop {
        let mut changed = false;
        for i in 0..ir.fns.len() {
            if pure[i] && !ops_ok(&ir.fns[i].body, &pure) { pure[i] = false; changed = true; }
        }
        if !changed { return pure; }
    }
}

fn uses_builtin(ops: &[Op], name: &str) -> bool {
    ops.iter().any(|op| match op {
        Op::Builtin { name: n, .. } | Op::BuiltinVal { name: n, .. } => *n == name,
        Op::If { then, els, .. } => uses_builtin(then, name) || uses_builtin(els, name),
        Op::Loop { body } => uses_builtin(body, name),
        Op::Match { arms, .. } => arms.iter().any(|(_, b)| uses_builtin(b, name)),
        _ => false,
    })
}
