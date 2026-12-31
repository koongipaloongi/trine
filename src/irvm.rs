//! IR virtual machine: executes ownership IR and counts the reference-count traffic.
//!
//! The counts are what a compiled program would execute: one *dup* per reference created,
//! one *drop* per reference released, only for heap values (scalars are unboxed in both
//! strategies, so they are never counted). In Perceus mode the VM also acts as a checker:
//! reading a moved slot, dropping twice, or returning with a live owned value is reported as
//! an error, because it would be a use-after-free, double free or leak in compiled code.

use crate::ast::{Span, UnOp};
use crate::error::Error;
use crate::interp::{binop_value, bump, call_builtin, IrClosure, Value};
use crate::ir::*;
use std::rc::Rc;

pub struct Vm<'a> {
    p: &'a IrProgram,
    naive: bool,
    depth: usize,
    /// per function: its alias slots (borrowed parameters and borrowed locals)
    alias_slots: Vec<Vec<usize>>,
    /// per function: frames of returned calls (all slots empty again), kept for the next call
    /// to that function, so a call neither allocates nor clears a frame
    pool: Vec<Vec<Vec<Option<Value>>>>,
    /// per function, per slot: a reuse token (`reuse.*`)
    reuse_slots: Vec<Vec<bool>>,
    /// per function: whether a call to it is a frame of a runtime error's stack (not a trait
    /// dispatcher, not a generator's machinery)
    framed: Vec<bool>,
}

enum Flow {
    Normal,
    Break,
    Continue,
    Return(Value),
}

type VR<T> = Result<T, Error>;

fn rt(sp: Span, msg: impl Into<String>) -> Error {
    Error::new(sp, msg).kind("runtime error")
}

/// A step for the resource limits (S4), counted like the interpreter counts them.
fn step(sp: Span) -> VR<()> {
    crate::interp::tick(sp).map_err(|c| match c {
        crate::interp::Ctrl::Err(e) => e,
        _ => rt(sp, "internal error: step"),
    })
}

fn bug(msg: String) -> Error {
    Error::new(Span::default(), msg).kind("ownership bug")
}

thread_local! {
    /// Addresses of string literals: immortal objects that live in the program image and are
    /// never reference counted (as in Koka, Lean and Swift). Applies to every strategy equally.
    static STATIC_STRS: std::cell::RefCell<std::collections::HashSet<usize>> = Default::default();
}

fn is_static(v: &Value) -> bool {
    match v {
        Value::Str(r) => STATIC_STRS.with(|s| s.borrow().contains(&(Rc::as_ptr(r) as *const u8 as usize))),
        _ => false,
    }
}

fn register_statics(ops: &[Op]) {
    for op in ops {
        match op {
            Op::Lit { lit: Lit::Str(r), .. } => STATIC_STRS.with(|s| {
                s.borrow_mut().insert(Rc::as_ptr(r) as *const u8 as usize);
            }),
            Op::If { then, els, .. } => {
                register_statics(then);
                register_statics(els);
            }
            Op::Loop { body } => register_statics(body),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| register_statics(b)),
            _ => {}
        }
    }
}

thread_local! {
    /// Heap objects that borrowed (alias) slots of the current frame point at. The VM's aliases
    /// hold real `Rc` clones, which compiled code doesn't have: discounting them makes "is this
    /// the last reference?" match native code (callers' aliases aren't seen: a rare overcount).
    static ALIASES: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// aliases held by the frames of callers (fixed while the callee runs)
    static OUTER: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn heap_ptr(v: &Value) -> usize {
    match v {
        Value::Str(r) => Rc::as_ptr(r) as *const u8 as usize,
        Value::List(r) => Rc::as_ptr(r) as *const u8 as usize,
        Value::Ctor(_, r) => Rc::as_ptr(r) as *const u8 as usize,
        Value::Map(r) | Value::Set(r) => Rc::as_ptr(r) as *const u8 as usize,
        Value::IrClosure(r) => Rc::as_ptr(r) as *const u8 as usize,
        _ => 0,
    }
}

/// References to `v` as compiled code counts them (aliases excluded).
fn rc_native(v: &Value) -> usize {
    let n = v.rc_count();
    if n <= 1 {
        return n;
    }
    let p = heap_ptr(v);
    let here = ALIASES.with(|a| a.borrow().iter().filter(|x| **x == p).count());
    let outer = OUTER.with(|a| a.borrow().iter().filter(|x| **x == p).count());
    n - (here + outer).min(n - 1)
}

fn clear_aliases() {
    ALIASES.with(|a| a.borrow_mut().clear());
}

fn counted(v: &Value) -> bool {
    v.is_heap() && !is_static(v)
}

fn count_dup(v: &Value) {
    if counted(v) {
        bump(|s| s.dups += 1);
    }
}

/// Release one reference. If it was the last one, the object is freed, which in turn releases
/// every reference the object holds (counted recursively, as compiled code would execute them).
/// Bounds checks: executed (needed at run time) vs elided (proven by the verifier).
/// Elided accesses are still validated here, so a verifier bug is reported, never silent.
fn count_check(checked: bool) {
    bump(|s| if checked { s.bounds_checked += 1 } else { s.bounds_elided += 1 });
}

fn count_drop(v: &Value) {
    if counted(v) {
        let frees = rc_native(v) == 1;
        bump(|s| {
            s.drops += 1;
            if frees {
                s.frees += 1
            }
        });
        if frees {
            release_children(v);
        }
    }
}

fn release_children(v: &Value) {
    match v {
        Value::List(xs) => xs.iter().for_each(count_drop),
        Value::Ctor(_, fs) => fs.iter().for_each(count_drop),
        Value::IrClosure(c) if !c.lent => c.env.iter().for_each(count_drop),
        Value::Map(t) | Value::Set(t) => t.iter().for_each(|(k, v)| {
            count_drop(k);
            count_drop(v);
        }),
        _ => {}
    }
}

/// Empty a uniquely owned constructor cell for reuse. Fields still held elsewhere (by binders that
/// took them over) are moved, not released, when `moved_out` is set; all others are released.
fn clear_cell(v: &mut Value, moved_out: bool) {
    if let Value::Ctor(_, rc) = v {
        if let Some(fields) = Rc::get_mut(rc) {
            for f in fields.iter_mut() {
                if !(moved_out && rc_native(f) > 1) {
                    count_drop(f);
                }
                *f = Value::Unit;
            }
        }
    }
}

/// Copying a list duplicates a reference to every heap element.
fn count_copy(xs: &[Value]) {
    let heap = xs.iter().filter(|x| counted(x)).count() as u64;
    bump(|s| {
        s.copies += 1;
        s.allocations += 1;
        s.dups += heap;
    });
}

fn matches(p: &Pat, v: &Value, binds: &mut Vec<(Slot, Value, bool)>) -> bool {
    match (p, v) {
        (Pat::Wild, _) => true,
        (Pat::Bind(s), v) => {
            binds.push((*s, v.clone(), false));
            true
        }
        (Pat::BindBor(s), v) => {
            binds.push((*s, v.clone(), true));
            true
        }
        (Pat::Int(a), Value::Int(b)) => a == b,
        (Pat::Str(a), Value::Str(b)) => a.as_str() == b.as_ref(),
        (Pat::Bool(a), Value::Bool(b)) => a == b,
        (Pat::Ctor(n, subs), Value::Ctor(m, fields)) => n == m && subs.len() == fields.len() && subs.iter().zip(fields.iter()).all(|(q, f)| matches(q, f, binds)),
        _ => false,
    }
}

impl<'a> Vm<'a> {
    pub fn new(p: &'a IrProgram, naive: bool) -> Self {
        STATIC_STRS.with(|s| s.borrow_mut().clear());
        for f in &p.fns {
            register_statics(&f.body);
        }
        let alias_slots = p.fns.iter().map(|f| (0..f.n_slots as usize).filter(|&s| (s < f.n_params && f.borrowed[s]) || f.borrowed_slots[s]).collect()).collect();
        OUTER.with(|o| o.borrow_mut().clear());
        let reuse_slots = p.fns.iter().map(|f| f.slot_names.iter().map(|n| n.starts_with("reuse.")).collect()).collect();
        let framed = p.fns.iter().map(|f| !f.uncounted && !f.name.contains('$')).collect();
        Vm { p, naive, depth: 0, alias_slots, pool: vec![Vec::new(); p.fns.len()], reuse_slots, framed }
    }

    /// Run one function that takes nothing (a test, M7)
    pub fn run_fn(&mut self, name: &str) -> VR<()> {
        let fi = *self.p.index.get(name).ok_or_else(|| rt(Span { line: 1, col: 1 }, format!("no function `{}`", name)))?;
        let v = self.call(fi, vec![], Span::default()).map_err(|mut e| {
            crate::stack::resolve(&mut e);
            e
        })?;
        count_drop(&v);
        Ok(())
    }

    pub fn run_main(&mut self) -> VR<()> {
        let main = *self.p.index.get("main").ok_or_else(|| rt(Span { line: 1, col: 1 }, "no `main` function to run"))?;
        let args = if self.p.fns[main].n_params == 1 { vec![crate::sysio::sys()] } else { vec![] };
        let v = self.call(main, args, Span::default()).map_err(|mut e| {
            crate::stack::resolve(&mut e);
            e
        })?;
        count_drop(&v);
        Ok(())
    }

    fn slot_name(&self, fi: usize, s: Slot) -> String {
        format!("`{}` in {}", self.p.fns[fi].slot_names[s as usize], self.p.fns[fi].name)
    }

    fn read(&self, frame: &mut [Option<Value>], a: &Arg, fi: usize) -> VR<Value> {
        let s = a.slot as usize;
        match a.mode {
            Mode::Copy => {
                let v = frame[s].clone().ok_or_else(|| bug(format!("use after move: {}", self.slot_name(fi, a.slot))))?;
                count_dup(&v);
                Ok(v)
            }
            Mode::Move => frame[s].take().ok_or_else(|| bug(format!("use after move: {}", self.slot_name(fi, a.slot)))),
            Mode::Bor => frame[s].clone().ok_or_else(|| bug(format!("borrow after move: {}", self.slot_name(fi, a.slot)))),
            Mode::Own => Err(bug(format!("un-annotated operand {}", self.slot_name(fi, a.slot)))),
        }
    }

    fn write(&self, frame: &mut [Option<Value>], s: Slot, v: Value, fi: usize) -> VR<()> {
        if let Some(old) = frame[s as usize].replace(v) {
            if counted(&old) && !self.p.fns[fi].borrowed_slots[s as usize] {
                if self.naive {
                    count_drop(&old);
                } else {
                    return Err(bug(format!("leak: overwrote a live value in {}", self.slot_name(fi, s))));
                }
            }
        }
        Ok(())
    }

    /// Record the current frame's alias slots (see ALIASES).
    fn set_aliases(&self, frame: &[Option<Value>], fi: usize) {
        ALIASES.with(|a| {
            let mut a = a.borrow_mut();
            a.clear();
            for &s in &self.alias_slots[fi] {
                if let Some(v) = &frame[s] {
                    if v.is_heap() {
                        a.push(heap_ptr(v));
                    }
                }
            }
        });
    }

    /// Before a call: this frame's aliases stay alive (and unchanged) until the call returns.
    fn push_outer(&self, frame: &[Option<Value>], fi: usize) -> usize {
        if self.alias_slots[fi].is_empty() {
            return usize::MAX; // nothing to record (most frames): no thread-local access
        }
        OUTER.with(|o| {
            let mut o = o.borrow_mut();
            let mark = o.len();
            for &s in &self.alias_slots[fi] {
                if let Some(v) = &frame[s] {
                    if v.is_heap() {
                        o.push(heap_ptr(v));
                    }
                }
            }
            mark
        })
    }

    fn pop_outer(mark: usize) {
        if mark != usize::MAX {
            OUTER.with(|o| o.borrow_mut().truncate(mark));
        }
    }

    /// A frame for function `fi`, all slots empty, from the pool when one is there
    fn new_frame(&mut self, fi: usize) -> Vec<Option<Value>> {
        match self.pool[fi].pop() {
            Some(fr) => fr,
            None => vec![None; self.p.fns[fi].n_slots as usize],
        }
    }

    fn call(&mut self, fi: usize, args: Vec<Value>, sp: Span) -> VR<Value> {
        let mut frame = self.new_frame(fi);
        for (i, a) in args.into_iter().enumerate() {
            frame[i] = Some(a);
        }
        self.call_frame(fi, frame, sp)
    }

    /// Run function `fi` in `frame` (its arguments already in the first slots)
    fn call_frame(&mut self, fi: usize, mut frame: Vec<Option<Value>>, sp: Span) -> VR<Value> {
        self.depth += 1;
        if self.depth > crate::sysio::max_depth() {
            return Err(rt(sp, "stack overflow: recursion is too deep"));
        }
        bump(|s| s.calls += 1);
        if !self.p.fns[fi].uncounted {
            step(sp)?;
        }
        let p = self.p;
        let f = &p.fns[fi];
        // (a call left recorded by an error is part of the stack at the error: stack.rs). The
        // machinery of generators (`walk$gen`, loop bodies `f$for1`) isn't a frame.
        let flow = match self.exec(&f.body, &mut frame, fi) {
            Ok(fl) => fl,
            Err(mut e) => {
                if self.framed[fi] {
                    e.unwound(sp);
                }
                return Err(e);
            }
        };
        let ret = match flow {
            Flow::Return(v) => v,
            _ => Value::Unit,
        };
        for (s, slot) in frame.iter_mut().enumerate() {
            if let Some(v) = slot.take() {
                if (s < f.n_params && f.borrowed[s]) || f.borrowed_slots[s] {
                    continue; // lent to us; the owner releases it
                }
                if self.reuse_slots[fi][s] {
                    count_drop(&v); // an unused reuse token is a plain free
                    continue;
                }
                if counted(&v) {
                    if self.naive {
                        count_drop(&v);
                    } else {
                        return Err(bug(format!("leak: {} still owned at return", self.slot_name(fi, s as Slot))));
                    }
                }
            }
        }
        self.depth -= 1;
        // (every slot was taken above: the frame is empty again)
        self.pool[fi].push(frame);
        Ok(ret)
    }

    fn call_value(&mut self, fv: Value, args: Vec<Value>, sp: Span) -> VR<Value> {
        match fv {
            Value::IrClosure(c) => self.call_closure(&c, args, sp),
            Value::Func(name) => {
                let fi = self.p.index[name.as_ref()];
                let borrowed = self.p.fns[fi].borrowed.clone();
                // An unknown call site passes ownership; lend borrowed params and release them after.
                let lent: Vec<Value> = args.iter().enumerate().filter(|(i, _)| borrowed[*i]).map(|(_, v)| v.clone()).collect();
                let r = self.call(fi, args, sp)?;
                lent.iter().for_each(count_drop);
                Ok(r)
            }
            Value::Builtin(b) => {
                let r = if b == "grid" || b == "sum" || b == "par_map" || b == "spawn" || b == "sort_by" || b == "attempt_from" { self.higher(b, &args, sp)? } else { call_builtin(b, &args, sp)? };
                args.iter().for_each(count_drop);
                Ok(r)
            }
            Value::CtorFn(n, _) => {
                bump(|s| s.allocations += 1);
                Ok(Value::Ctor(n, Rc::new(args)))
            }
            other => Err(rt(sp, format!("{} is not a function", other.repr()))),
        }
    }

    /// A closure's captured values, then the arguments, straight into the callee's frame
    fn call_closure(&mut self, c: &Rc<IrClosure>, args: impl IntoIterator<Item = Value>, sp: Span) -> VR<Value> {
        let p = self.p;
        let callee = &p.fns[c.func];
        let mut fr = self.new_frame(c.func);
        let n = c.env.len();
        for (k, ev) in c.env.iter().enumerate() {
            if !callee.borrowed[k] {
                count_dup(ev);
            }
            fr[k] = Some(ev.clone());
        }
        for (k, a) in args.into_iter().enumerate() {
            fr[n + k] = Some(a);
        }
        self.call_frame(c.func, fr, sp)
    }

    /// grid / sum: builtins that call back into the program.
    fn higher(&mut self, b: &str, args: &[Value], sp: Span) -> VR<Value> {
        match (b, args) {
            ("grid", [Value::Int(n), Value::Int(m), f]) => {
                let mut rows = Vec::new();
                for i in 0..*n {
                    let mut row = Vec::new();
                    for j in 0..*m {
                        row.push(self.call_value(f.clone(), vec![Value::Int(i), Value::Int(j)], sp)?);
                    }
                    bump(|s| s.allocations += 1);
                    rows.push(Value::List(Rc::new(row)));
                }
                bump(|s| s.allocations += 1);
                Ok(Value::List(Rc::new(rows)))
            }
            ("attempt_from", [f]) => {
                let (depth, outer, aliases) = (self.depth, OUTER.with(|o| o.borrow().len()), ALIASES.with(|a| a.borrow().clone()));
                match self.call_value(f.clone(), vec![], sp) {
                    Ok(v) => Ok(crate::interp::result(Ok(v))),
                    Err(e) => match crate::interp::failure(&e) {
                        Some(text) => {
                            self.depth = depth;
                            OUTER.with(|o| o.borrow_mut().truncate(outer));
                            ALIASES.with(|a| *a.borrow_mut() = aliases);
                            Ok(crate::interp::result(Err(text)))
                        }
                        None => Err(e),
                    },
                }
            }
            ("spawn", [f]) => {
                let v = self.call_value(f.clone(), vec![], sp)?;
                Ok(Value::Ctor(Rc::from("#Task"), Rc::new(vec![v])))
            }
            ("sort_by", [Value::List(xs), f]) => {
                let mut keys = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    keys.push(self.call_value(f.clone(), vec![x.clone()], sp)?);
                }
                bump(|s| s.allocations += 1);
                Ok(Value::List(Rc::new(crate::interp::sort_by_keys(xs, &keys, sp).map_err(crate::error::Error::from)?)))
            }
            ("par_map", [f, Value::List(xs)]) => {
                let mut out = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    out.push(self.call_value(f.clone(), vec![x.clone()], sp)?);
                }
                bump(|s| s.allocations += 1);
                Ok(Value::List(Rc::new(out)))
            }
            ("sum", [Value::Int(k), init, f]) => {
                let mut acc = init.clone();
                for t in 0..*k {
                    let v = match f {
                        Value::IrClosure(c) => self.call_closure(c, [Value::Int(t)], sp)?,
                        _ => self.call_value(f.clone(), vec![Value::Int(t)], sp)?,
                    };
                    acc = binop_value(crate::ast::BinOp::Add, acc, v, sp)?;
                }
                Ok(acc)
            }
            _ => Err(rt(sp, format!("bad arguments to `{}`", b))),
        }
    }

    fn exec(&mut self, ops: &[Op], frame: &mut Vec<Option<Value>>, fi: usize) -> VR<Flow> {
        for op in ops {
            match op {
                Op::Lit { dst, lit } => {
                    let v = match lit {
                        Lit::Int(i) => Value::Int(*i),
                        Lit::Float(f) => Value::Float(*f),
                        Lit::Bool(b) => Value::Bool(*b),
                        Lit::Unit => Value::Unit,
                        Lit::Str(s) => {
                            bump(|s| s.allocations += 1);
                            Value::Str(s.clone())
                        }
                    };
                    self.write(frame, *dst, v, fi)?;
                }
                Op::Mov { dst, src } => {
                    let v = self.read(frame, src, fi)?;
                    self.write(frame, *dst, v, fi)?;
                }
                Op::Bin { dst, op, a, b, sp, checked } => {
                    // Int with Int, the common case: no reference counts to keep, no dispatch
                    if let (Some(Value::Int(p)), Some(Value::Int(q))) = (&frame[a.slot as usize], &frame[b.slot as usize]) {
                        use crate::ast::BinOp as B;
                        let (p, q) = (*p, *q);
                        let fast = match op {
                            B::Add => p.checked_add(q).map(Value::Int),
                            B::Sub => p.checked_sub(q).map(Value::Int),
                            B::Mul => p.checked_mul(q).map(Value::Int),
                            B::Lt => Some(Value::Bool(p < q)),
                            B::Le => Some(Value::Bool(p <= q)),
                            B::Gt => Some(Value::Bool(p > q)),
                            B::Ge => Some(Value::Bool(p >= q)),
                            B::Eq => Some(Value::Bool(p == q)),
                            B::Ne => Some(Value::Bool(p != q)),
                            _ => None,
                        };
                        if let Some(v) = fast {
                            if !*checked {
                                bump(|s| s.overflow_elided += 1); // (counted as the general path counts it)
                            }
                            if a.mode == Mode::Move {
                                frame[a.slot as usize] = None;
                            }
                            if b.mode == Mode::Move {
                                frame[b.slot as usize] = None;
                            }
                            self.write(frame, *dst, v, fi)?;
                            continue;
                        }
                    }
                    let x = self.read(frame, a, fi)?;
                    let y = self.read(frame, b, fi)?;
                    if !*checked {
                        // proven free of overflow: still validated here, so a verifier bug is reported
                        if let (Value::Int(p), Value::Int(q)) = (&x, &y) {
                            let ok = match op {
                                crate::ast::BinOp::Add => p.checked_add(*q).is_some(),
                                crate::ast::BinOp::Sub => p.checked_sub(*q).is_some(),
                                crate::ast::BinOp::Mul => p.checked_mul(*q).is_some(),
                                _ => true,
                            };
                            if !ok {
                                return Err(bug(format!("verifier bug: {} {:?} {} proven not to overflow", p, op, q)));
                            }
                            bump(|s| s.overflow_elided += 1);
                        }
                    }
                    let consumed = a.mode == Mode::Move && counted(&x);
                    let reused = consumed && matches!((&x, *op), (Value::Str(rc), crate::ast::BinOp::Add) if Rc::strong_count(rc) == 1);
                    if reused {
                        bump(|s| s.in_place += 1); // unique string: appended in place
                    } else if consumed {
                        count_drop(&x);
                    }
                    let v = binop_value(*op, x, y, *sp)?;
                    self.write(frame, *dst, v, fi)?;
                }
                Op::Un { dst, op, a, sp } => {
                    let x = self.read(frame, a, fi)?;
                    let v = match (op, x) {
                        (UnOp::Neg, Value::Int(i)) => Value::Int(i.checked_neg().ok_or_else(|| rt(*sp, "integer overflow"))?),
                        (UnOp::Neg, Value::Float(f)) => Value::Float(-f),
                        (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
                        (_, v) => return Err(rt(*sp, format!("bad operand {}", v.repr()))),
                    };
                    self.write(frame, *dst, v, fi)?;
                }
                Op::List { dst, items } => {
                    let mut v = Vec::with_capacity(items.len());
                    for a in items {
                        v.push(self.read(frame, a, fi)?);
                    }
                    bump(|s| s.allocations += 1);
                    self.write(frame, *dst, Value::List(Rc::new(v)), fi)?;
                }
                Op::Ctor { dst, name, fields, reuse } => {
                    let mut v = Vec::with_capacity(fields.len());
                    for a in fields {
                        v.push(self.read(frame, a, fi)?);
                    }
                    if let Some(tok) = reuse {
                        if let Some(Value::Ctor(old_name, mut rc)) = frame[*tok as usize].take() {
                            if rc.len() == v.len() {
                                if let Some(cell) = Rc::get_mut(&mut rc) {
                                    *cell = v; // build in place: no free, no allocation
                                    bump(|s| s.reuses += 1);
                                    self.write(frame, *dst, Value::Ctor(name.clone(), rc), fi)?;
                                    continue;
                                }
                            }
                            count_drop(&Value::Ctor(old_name, rc)); // wrong size: free it after all
                        }
                    }
                    if !v.is_empty() {
                        bump(|s| s.allocations += 1);
                    }
                    self.write(frame, *dst, Value::Ctor(name.clone(), Rc::new(v)), fi)?;
                }
                Op::Call { dst, func, args, sp } => {
                    // the arguments go straight into the callee's frame
                    let mut fr = self.new_frame(*func);
                    for (i, a) in args.iter().enumerate() {
                        fr[i] = Some(self.read(frame, a, fi)?);
                    }
                    let mark = self.push_outer(frame, fi);
                    let v = self.call_frame(*func, fr, *sp);
                    Self::pop_outer(mark);
                    self.write(frame, *dst, v?, fi)?;
                }
                Op::CallVal { dst, f, args, sp } => {
                    let fv = self.read(frame, f, fi)?;
                    let mut av = Vec::with_capacity(args.len());
                    for a in args {
                        av.push(self.read(frame, a, fi)?);
                    }
                    let mark = self.push_outer(frame, fi);
                    let v = self.call_value(fv, av, *sp);
                    Self::pop_outer(mark);
                    self.write(frame, *dst, v?, fi)?;
                }
                Op::Builtin { dst, name, args, sp } => {
                    let mut av = Vec::with_capacity(args.len());
                    for a in args {
                        av.push(self.read(frame, a, fi)?);
                    }
                    let v = if *name == "grid" || *name == "sum" || *name == "par_map" || *name == "spawn" || *name == "sort_by" || *name == "attempt_from" {
                        self.higher(name, &av, *sp)?
                    } else if matches!(*name, "pop" | "truncate" | "swap") && args[0].mode != Mode::Bor {
                        // the list is handed over: changed in place when nobody else has it (#14, #19)
                        crate::interp::builtin_own(name, av, *sp)?
                    } else if (*name == "add" || *name == "remove" || *name == "#mset") && args[0].mode != Mode::Bor {
                        // the collection is handed over: changed in place when nobody else has it
                        if av[0].rc_count() != 1 {
                            if let Value::Map(t) | Value::Set(t) = &av[0] {
                                let ks: Vec<Value> = t.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect();
                                count_copy(&ks);
                            }
                        } else {
                            bump(|s| s.in_place += 1);
                        }
                        crate::interp::builtin_own(name, av, *sp)?
                    } else {
                        call_builtin(name, &av, *sp)?
                    };
                    self.write(frame, *dst, v, fi)?;
                }
                Op::Push { dst, list, item, sp } => {
                    let lv = self.read(frame, list, fi)?;
                    let iv = self.read(frame, item, fi)?;
                    match lv {
                        Value::List(mut rc) => {
                            if Rc::get_mut(&mut rc).is_some() {
                                bump(|s| s.in_place += 1);
                            } else {
                                count_copy(&rc);
                            }
                            Rc::make_mut(&mut rc).push(iv);
                            self.write(frame, *dst, Value::List(rc), fi)?;
                        }
                        other => return Err(rt(*sp, format!("push: {} is not a list", other.repr()))),
                    }
                }
                Op::Index { dst, base, idx, sp, borrow, checked, take, .. } => {
                    if *take {
                        // a unique list gives up the element (it is overwritten next): no copy
                        let i = match &frame[idx.slot as usize] {
                            Some(Value::Int(i)) => Some(*i),
                            _ => None,
                        };
                        if let (Some(i), Some(Value::List(xs))) = (i, frame[base.slot as usize].as_mut()) {
                            if let Some(v) = Rc::get_mut(xs) {
                                if i >= 0 && (i as usize) < v.len() {
                                    count_check(*checked);
                                    let el = std::mem::replace(&mut v[i as usize], Value::Unit);
                                    self.write(frame, *dst, el, fi)?;
                                    continue;
                                }
                            }
                        }
                    }
                    let b = self.read(frame, base, fi)?;
                    let iv = self.read(frame, idx, fi)?;
                    if let Value::Map(t) = &b {
                        let v = match t.get(&iv) {
                            Some(v) => v.clone(),
                            None => return Err(rt(*sp, format!("key {} is not in the map", iv.repr()))),
                        };
                        if !*borrow {
                            count_dup(&v);
                        }
                        drop(b);
                        self.write(frame, *dst, v, fi)?;
                        continue;
                    }
                    let i = match iv {
                        Value::Int(i) => i,
                        _ => return Err(rt(*sp, "index must be an Int")),
                    };
                    count_check(*checked);
                    let v = match &b {
                        Value::List(xs) => {
                            if i < 0 || i as usize >= xs.len() {
                                if !*checked {
                                    return Err(bug(format!("verifier bug: index {} proven in bounds but list has length {}", i, xs.len())));
                                }
                                return Err(rt(*sp, format!("index {} is out of bounds for a list of length {}{}", i, xs.len(), crate::text::neg_hint(i))));
                            }
                            let v = xs[i as usize].clone();
                            if !*borrow {
                                count_dup(&v);
                            }
                            v
                        }
                        Value::Str(s) if !*checked && (i < 0 || i as usize >= s.chars().count()) => {
                            return Err(bug(format!("verifier bug: index {} proven in bounds but string has length {}", i, s.chars().count())));
                        }
                        Value::Str(s) => match s.chars().nth(i.max(0) as usize).filter(|_| i >= 0) {
                            Some(c) => {
                                bump(|s| s.allocations += 1);
                                Value::Str(c.to_string().into())
                            }
                            None => return Err(rt(*sp, format!("index {} is out of bounds for a string of length {}{}", i, s.chars().count(), crate::text::neg_hint(i)))),
                        },
                        other => return Err(rt(*sp, format!("can't index into {}", other.repr()))),
                    };
                    drop(b);
                    self.write(frame, *dst, v, fi)?;
                }
                Op::SetIndex { list, idx, val, sp, checked, .. } => {
                    let iv = self.read(frame, idx, fi)?;
                    let v = self.read(frame, val, fi)?;
                    if let Some(Value::Map(rc)) = frame[*list as usize].as_mut() {
                        if Rc::get_mut(rc).is_some() {
                            bump(|s| s.in_place += 1);
                        } else {
                            let ks: Vec<Value> = rc.iter().flat_map(|(k, v)| [k.clone(), v.clone()]).collect();
                            count_copy(&ks);
                        }
                        let t = Rc::make_mut(rc);
                        if let Some(old) = t.get(&iv) {
                            count_drop(&old.clone());
                            // the old key object stays; the new key is released
                            count_drop(&iv);
                        }
                        t.insert(iv, v);
                        continue;
                    }
                    let i = match iv {
                        Value::Int(i) => i,
                        _ => return Err(rt(*sp, "index must be an Int")),
                    };
                    count_check(*checked);
                    match frame[*list as usize].as_mut() {
                        Some(Value::List(rc)) => {
                            if i < 0 || i as usize >= rc.len() {
                                if !*checked {
                                    return Err(bug(format!("verifier bug: index {} proven in bounds but list has length {}", i, rc.len())));
                                }
                                return Err(rt(*sp, format!("index {} is out of bounds for a list of length {}{}", i, rc.len(), crate::text::neg_hint(i))));
                            }
                            if Rc::get_mut(rc).is_some() {
                                bump(|s| s.in_place += 1);
                            } else {
                                count_copy(rc);
                            }
                            let old = std::mem::replace(&mut Rc::make_mut(rc)[i as usize], v);
                            count_drop(&old);
                        }
                        Some(_) => return Err(rt(*sp, "not a list")),
                        None => return Err(bug(format!("assignment into moved slot {}", self.slot_name(fi, *list)))),
                    }
                }
                Op::Closure { dst, func, caps, lent } => {
                    let mut env = Vec::with_capacity(caps.len());
                    for a in caps {
                        env.push(self.read(frame, a, fi)?);
                    }
                    bump(|s| s.allocations += 1);
                    self.write(frame, *dst, Value::IrClosure(Rc::new(IrClosure { func: *func, env, lent: *lent, generator: self.p.fns[*func].name.strip_suffix("$gen").map(Rc::from) })), fi)?;
                }
                Op::FnVal { dst, func } => {
                    let v = Value::Func(self.p.fns[*func].name.as_str().into());
                    self.write(frame, *dst, v, fi)?;
                }
                Op::CtorFn { dst, name, arity } => self.write(frame, *dst, Value::CtorFn(name.clone(), *arity), fi)?,
                Op::BuiltinVal { dst, name } => self.write(frame, *dst, Value::Builtin(name), fi)?,
                Op::If { cond, then, els } => {
                    let c = self.read(frame, cond, fi)?;
                    let branch = match c {
                        Value::Bool(true) => then,
                        Value::Bool(false) => els,
                        _ => return Err(rt(Span::default(), "condition must be a Bool")),
                    };
                    match self.exec(branch, frame, fi)? {
                        Flow::Normal => {}
                        other => return Ok(other),
                    }
                }
                Op::Loop { body } => loop {
                    // the position is only worked out when the step limit is reached
                    step(Span::default()).map_err(|mut e| {
                        e.span = crate::ir::loop_span(body);
                        e
                    })?;
                    match self.exec(body, frame, fi)? {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                },
                Op::Break => return Ok(Flow::Break),
                Op::Continue => return Ok(Flow::Continue),
                Op::Match { scrut, arms, sp } => {
                    // Is the scrutinee uniquely owned right now (before we take a borrow of it)?
                    // (only asked when some arm could use it: drop specialization below)
                    let may_specialize = self.p.drop_specialization
                        && scrut.mode == crate::ir::Mode::Bor
                        && arms.iter().any(|(pat, body)| {
                            matches!(pat, Pat::Ctor(_, subs) if !subs.is_empty())
                                && body.iter().take_while(|o| matches!(o, Op::Drop { .. } | Op::DropReuse { .. })).any(|o| matches!(o, Op::Drop { slot } | Op::DropReuse { slot, .. } if *slot == scrut.slot))
                        });
                    let unique = may_specialize && {
                        self.set_aliases(frame, fi);
                        let u = frame[scrut.slot as usize].as_ref().map_or(false, |x| counted(x) && rc_native(x) == 1);
                        clear_aliases();
                        u
                    };
                    let v = self.read(frame, scrut, fi)?;
                    let mut chosen = None;
                    for (k, (pat, _)) in arms.iter().enumerate() {
                        let mut binds = Vec::new();
                        if matches(pat, &v, &mut binds) {
                            chosen = Some((k, binds));
                            break;
                        }
                    }
                    drop(v);
                    match chosen {
                        Some((k, binds)) => {
                            let body = &arms[k].1;
                            // Drop specialization: the arm drops the unique scrutinee up front, so its
                            // fields move into the binders (no dups) and the cell is freed or reused
                            // without releasing them.
                            let prefix = body.iter().take_while(|o| matches!(o, Op::Drop { .. } | Op::DropReuse { .. })).count();
                            let pos = body[..prefix].iter().position(|o| matches!(o, Op::Drop { slot } | Op::DropReuse { slot, .. } if *slot == scrut.slot));
                            // (flat patterns only, as native code does it: see cgen's drop specialization)
                            let top_ctor = matches!(arms[k].0, Pat::Ctor(_, ref subs) if !subs.is_empty() && subs.iter().all(|q| matches!(q, Pat::Wild | Pat::Bind(_) | Pat::BindBor(_))))
                                && scrut.mode == crate::ir::Mode::Bor;
                            let moved = self.p.drop_specialization && unique && top_ctor && pos.is_some();
                            for (s, fv, borrowed) in binds {
                                if !borrowed && !moved {
                                    count_dup(&fv);
                                }
                                self.write(frame, s, fv, fi)?;
                            }
                            let flow = if moved {
                                let idx = pos.unwrap();
                                let mut cell = frame[scrut.slot as usize].take().unwrap();
                                self.set_aliases(frame, fi);
                                clear_cell(&mut cell, true);
                                match &body[idx] {
                                    Op::DropReuse { token, .. } => frame[*token as usize] = Some(cell),
                                    _ => count_drop(&cell),
                                }
                                clear_aliases();
                                match self.exec(&body[..idx], frame, fi)? {
                                    Flow::Normal => self.exec(&body[idx + 1..], frame, fi)?,
                                    other => other,
                                }
                            } else {
                                self.exec(body, frame, fi)?
                            };
                            match flow {
                                Flow::Normal => {}
                                other => return Ok(other),
                            }
                        }
                        None => return Err(rt(*sp, "no match arm matched")),
                    }
                }
                Op::Ret { val } => {
                    let v = self.read(frame, val, fi)?;
                    return Ok(Flow::Return(v));
                }
                Op::DropReuse { slot, token } => {
                    let v = frame[*slot as usize].take().ok_or_else(|| bug(format!("double drop: {}", self.slot_name(fi, *slot))))?;
                    self.set_aliases(frame, fi);
                    let reusable = matches!(&v, Value::Ctor(_, rc) if !rc.is_empty()) && rc_native(&v) == 1;
                    if reusable {
                        // Keep the cell; release its fields (anyone who needs them holds a dup).
                        let mut v = v;
                        clear_cell(&mut v, false);
                        frame[*token as usize] = Some(v);
                    } else {
                        count_drop(&v);
                        frame[*token as usize] = None;
                    }
                    clear_aliases();
                }
                Op::Drop { slot } => {
                    let v = frame[*slot as usize].take().ok_or_else(|| bug(format!("double drop: {}", self.slot_name(fi, *slot))))?;
                    if counted(&v) && !self.alias_slots[fi].is_empty() {
                        // (children freed with it may be aliased here too)
                        self.set_aliases(frame, fi);
                        count_drop(&v);
                        clear_aliases();
                    } else {
                        count_drop(&v);
                    }
                }
            }
        }
        Ok(Flow::Normal)
    }
}
