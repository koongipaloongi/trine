//! Tree-walking interpreter ("Explore" dial).
//!
//! Mutable value semantics: lists and constructor values are immutable shared buffers (Rc).
//! Mutating a list mutates it in place when this variable holds the only reference, and copies
//! it otherwise (copy-on-write). The cost lens counts both, so you can see what your code pays.

use crate::ast::*;
use crate::error::Error;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

#[derive(Clone)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Rc<str>),
    Unit,
    List(Rc<Vec<Value>>),
    Ctor(Rc<str>, Rc<Vec<Value>>),
    CtorFn(Rc<str>, usize),
    Func(Rc<str>),
    Builtin(&'static str),
    Closure(Rc<Closure>),
    IrClosure(Rc<IrClosure>),
    /// `Map[k, v]` and `Set[a]` (a set is a table whose values are all `()`).
    Map(Rc<crate::collections::Table>),
    Set(Rc<crate::collections::Table>),
    /// A capability (`Sys` or `Dir`, see sysio.rs): opaque, unforgeable.
    Cap(Rc<crate::sysio::Cap>),
    /// A generator call not yet run (20b): the function and its arguments. A value, like a
    /// list: every `for` over it runs the body from the start.
    Gen(Rc<(Rc<FnDef>, Vec<Value>)>),
}

/// A `for` loop driving a generator: where `yield` sends each value (see `Interp::run_gen`).
struct Handler {
    id: usize,
    var: String,
    body: Block,
    /// the loop's own variables, set aside while the generator's body runs
    scopes: Vec<HashMap<String, Value>>,
}

/// A closure in the IR VM: the lifted lambda function and its captured values.
pub struct IrClosure {
    pub func: usize,
    pub env: Vec<Value>,
    /// The environment is borrowed from the creating frame, not owned (see `Op::Closure::lent`).
    pub lent: bool,
    /// a generator value (20c): the generator's name, for printing
    pub generator: Option<Rc<str>>,
}

pub struct Closure {
    params: Vec<String>,
    body: Expr,
    env: Vec<(String, Value)>,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub copies: u64,
    pub in_place: u64,
    pub calls: u64,
    pub allocations: u64,
    pub dups: u64,
    pub drops: u64,
    /// Drops that released the last reference (a free any memory manager must do).
    pub frees: u64,
    /// Constructor cells reused in place (drop-reuse / FBIP).
    pub reuses: u64,
    pub bounds_checked: u64,
    pub bounds_elided: u64,
    /// Int `+`/`-` whose overflow check the verifier removed
    pub overflow_elided: u64,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
    static OUTPUT: RefCell<Option<String>> = RefCell::new(None);
}

/// (in place: copying the whole `Stats` in and out of a `Cell` on every count cost the VM ~10%)
#[inline]
pub fn bump(f: impl Fn(&mut Stats)) {
    STATS.with(|s| f(&mut s.borrow_mut()));
}

pub fn stats() -> Stats {
    STATS.with(|s| *s.borrow())
}

thread_local! {
    static EMITTED: Cell<u64> = const { Cell::new(0) };
    /// bytes `eprint` wrote: they count towards `--max-output` too
    static EMITTED_ERR: Cell<u64> = const { Cell::new(0) };
    static TIER: RefCell<Option<Box<dyn FnMut() -> bool>>> = const { RefCell::new(None) };
    static TICKS: Cell<u32> = const { Cell::new(0) };
}

/// The error message that stops the interpreter so the run can continue natively (see `tier_up`).
pub const TIER_UP: &str = "\u{0}tier-up";
/// The error message that ends the run with an exit status (`exit(code)`): this prefix, then the
/// status (0 to 255).
pub const EXIT: &str = "\u{0}exit:";

/// Bytes of program output written so far.
pub fn emitted() -> u64 {
    EMITTED.with(|e| e.get())
}

/// Install a check, called every few thousand steps, that returns true when the run should stop
/// here and continue as a native executable. Trine programs are deterministic (no input), so the
/// native run can replay from the start and skip the output already written.
pub fn tier_up(check: Option<Box<dyn FnMut() -> bool>>) {
    TIER.with(|t| *t.borrow_mut() = check);
}

thread_local! {
    /// steps (calls + loop iterations) taken, for `--max-steps` (S4)
    static STEPS: Cell<u64> = const { Cell::new(0) };
    static STARTED: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
    /// computing constants at compile time (M10): the steps left, counted 4096 at a time
    static CONST_BUDGET: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Steps a constant may take to compute at compile time: compiling (and the editor) must finish
/// on any program, including one written to hang it
pub const CONST_STEPS: u64 = 10_000_000;

/// Start (Some) or end (None) a compile-time computation's budget
pub fn const_budget(on: bool) {
    CONST_BUDGET.with(|c| c.set(on.then_some(CONST_STEPS)));
}

/// One step: a call of a Trine function or one loop iteration (S4 resource limits; also the
/// tier-up check). The VM calls it at the same points.
#[inline]
pub fn tick(span: Span) -> Result<(), Ctrl> {
    let n = TICKS.with(|t| {
        let n = t.get().wrapping_add(1);
        t.set(n);
        n
    });
    let g = crate::sysio::grants();
    if let Some(max) = g.max_steps {
        let s = STEPS.with(|c| {
            let s = c.get() + 1;
            c.set(s);
            s
        });
        if s > max {
            return Err(Ctrl::Err(Error::new(span, format!("step limit reached (--max-steps={})", max)).kind("runtime error")));
        }
    }
    if n & 4095 == 0 {
        if let Some(left) = CONST_BUDGET.with(|c| c.get()) {
            if left < 4096 {
                return Err(Ctrl::Err(Error::new(span, format!("it takes more than {} steps: a constant must be quick to compute (it is computed every time the program is compiled)", CONST_STEPS)).kind("runtime error")));
            }
            CONST_BUDGET.with(|c| c.set(Some(left - 4096)));
        }
        if let Some(t) = g.max_time {
            let start = STARTED.with(|c| c.get().unwrap_or_else(|| {
                let now = std::time::Instant::now();
                c.set(Some(now));
                now
            }));
            if start.elapsed().as_secs_f64() > t {
                return Err(Ctrl::Err(Error::new(span, format!("time limit reached (--max-time={})", t)).kind("runtime error")));
            }
        }
        if TIER.with(|t| t.borrow_mut().as_mut().map_or(false, |f| f())) {
            return Err(Ctrl::Err(Error::new(span, TIER_UP)));
        }
    }
    Ok(())
}

/// Steps taken so far (counted when `--max-steps` is given).
pub fn steps() -> u64 {
    STEPS.with(|c| c.get())
}

/// Start the `--max-time` clock (called when a run begins).
pub fn start_clock() {
    STARTED.with(|c| c.set(Some(std::time::Instant::now())));
}

/// A debugger's pauses don't count towards `--max-time`: how long they were, and since when the
/// program is paused now
static PAUSES: std::sync::Mutex<(std::time::Duration, Option<std::time::Instant>)> = std::sync::Mutex::new((std::time::Duration::ZERO, None));

pub fn pause_clock() {
    PAUSES.lock().unwrap().1 = Some(std::time::Instant::now());
}

pub fn resume_clock() {
    let mut p = PAUSES.lock().unwrap();
    if let Some(t) = p.1.take() {
        let d = t.elapsed();
        p.0 += d;
        STARTED.with(|c| c.set(c.get().map(|s| s + d)));
    }
}

fn paused() -> std::time::Duration {
    let p = PAUSES.lock().unwrap();
    p.0 + p.1.map_or(std::time::Duration::ZERO, |t| t.elapsed())
}

/// What a deadline set by `deadline` is for; a newer one (or `no_deadline`) replaces it.
static DEADLINE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// End the process with `message` if it is still at the same work `secs` after the clock started.
/// `tick` stops a program that is computing; this also stops one that waits (for input, a
/// connection, another program), and a compiler that a program keeps busy.
pub fn deadline(secs: f64, message: String) {
    use std::sync::atomic::Ordering::SeqCst;
    let mine = DEADLINE.fetch_add(1, SeqCst) + 1;
    let spent = STARTED.with(|c| c.get()).map_or(0.0, |s| s.elapsed().as_secs_f64());
    let left = std::time::Duration::from_secs_f64((secs - spent).max(0.0));
    let (start, before) = (std::time::Instant::now(), paused());
    std::thread::spawn(move || {
        while let Some(more) = (left + (paused() - before)).checked_sub(start.elapsed()).filter(|d| !d.is_zero()) {
            std::thread::sleep(more.max(std::time::Duration::from_millis(5)));
        }
        if DEADLINE.load(SeqCst) == mine {
            eprintln!("{}", message);
            crate::dap::last_words(&message);
            crate::sysio::kill_children();
            std::process::exit(1);
        }
    });
}

/// The work a deadline was set for is over (or a native program now keeps its own time).
pub fn no_deadline() {
    DEADLINE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// `--max-output`: would printing `n` more bytes exceed the limit?
pub fn output_over(n: usize) -> Option<u64> {
    let max = crate::sysio::grants().max_output?;
    (emitted() + EMITTED_ERR.with(|e| e.get()) + n as u64 > max).then_some(max)
}

fn emit(line: &str) {
    EMITTED.with(|e| e.set(e.get() + line.len() as u64 + 1));
    OUTPUT.with(|o| {
        let mut o = o.borrow_mut();
        match o.as_mut() {
            Some(buf) => {
                buf.push_str(line);
                buf.push('\n');
            }
            None if to_sink(false, line) => {}
            None => println!("{}", line),
        }
    });
}

thread_local! {
    static SINK: RefCell<Option<Box<dyn FnMut(bool, &str)>>> = const { RefCell::new(None) };
}

/// Send what the program prints to `f` instead (is it standard error?, the text with its newline)
pub fn output_to(f: Option<Box<dyn FnMut(bool, &str)>>) {
    SINK.with(|s| *s.borrow_mut() = f);
}

fn to_sink(err: bool, line: &str) -> bool {
    SINK.with(|s| s.borrow_mut().as_mut().map(|f| f(err, &format!("{}\n", line))).is_some())
}

/// Capture program output into a string instead of stdout (used by tests).
pub fn capture_output(on: bool) {
    OUTPUT.with(|o| *o.borrow_mut() = if on { Some(String::new()) } else { None });
}
pub fn take_output() -> String {
    OUTPUT.with(|o| o.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Str(s) => write!(f, "{}", s),
            other => write!(f, "{}", other.repr()),
        }
    }
}

impl Value {
    /// Does this value own a heap object that reference counting must track?
    /// Current reference count of the heap object (1 = this is the last reference).
    pub fn rc_count(&self) -> usize {
        match self {
            Value::Str(r) => Rc::strong_count(r),
            Value::List(r) => Rc::strong_count(r),
            Value::Ctor(_, r) => Rc::strong_count(r),
            Value::Closure(r) => Rc::strong_count(r),
            Value::IrClosure(r) => Rc::strong_count(r),
            Value::Map(r) | Value::Set(r) => Rc::strong_count(r),
            Value::Cap(r) => Rc::strong_count(r),
            Value::Gen(r) => Rc::strong_count(r),
            _ => 0,
        }
    }

    pub fn is_heap(&self) -> bool {
        match self {
            Value::Str(_) | Value::List(_) | Value::Closure(_) | Value::IrClosure(_) | Value::Map(_) | Value::Set(_) | Value::Cap(_) | Value::Gen(_) => true,
            Value::Ctor(_, fields) => !fields.is_empty(),
            _ => false,
        }
    }

    /// Representation used inside containers: strings are quoted.
    pub fn repr(&self) -> String {
        match self {
            Value::Int(v) => v.to_string(),
            Value::Float(v) => format!("{:?}", v),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => format!("{:?}", s.as_ref()),
            Value::Unit => "()".into(),
            Value::List(xs) => format!("[{}]", xs.iter().map(|x| x.repr()).collect::<Vec<_>>().join(", ")),
            // constructors from a module print without the module (`Circle`, not `geo.Circle`)
            Value::Ctor(n, _) if n.as_ref() == "#Task" => "<task>".into(),
            Value::Ctor(n, xs) if n.starts_with("#T") => format!("({})", xs.iter().map(|x| x.repr()).collect::<Vec<_>>().join(", ")),
            Value::Ctor(n, xs) if xs.is_empty() => n.rsplit('.').next().unwrap_or(n).to_string(),
            Value::Ctor(n, xs) => format!("{}({})", n.rsplit('.').next().unwrap_or(n), xs.iter().map(|x| x.repr()).collect::<Vec<_>>().join(", ")),
            Value::CtorFn(n, _) | Value::Func(n) => format!("<fn {}>", n),
            Value::Builtin(n) => format!("<builtin {}>", n),
            Value::IrClosure(c) if c.generator.is_some() => format!("<generator {}>", c.generator.as_ref().unwrap().rsplit('.').next().unwrap_or("")),
            Value::Closure(_) | Value::IrClosure(_) => "<lambda>".into(),
            Value::Map(t) => format!("{{{}}}", t.iter().map(|(k, v)| format!("{}: {}", k.repr(), v.repr())).collect::<Vec<_>>().join(", ")),
            Value::Set(t) if t.len() == 0 => "set()".into(),
            Value::Set(t) => format!("{{{}}}", t.iter().map(|(k, _)| k.repr()).collect::<Vec<_>>().join(", ")),
            Value::Cap(c) => crate::sysio::repr(c),
            Value::Gen(g) => format!("<generator {}>", g.0.name.rsplit('.').next().unwrap_or("")),
        }
    }
}

pub enum Ctrl {
    Return(Value),
    Err(Error),
    /// `break` / `continue`, on their way to the innermost loop (the checker keeps them inside
    /// a loop of the same function or lambda)
    Break,
    Continue,
    /// a `break` that left a loop body over a generator: it unwinds through the generator's own
    /// body (whose loops let it pass) to the `for` loop with this handler id
    Stop(usize),
}

impl From<Ctrl> for Error {
    fn from(c: Ctrl) -> Self {
        match c {
            Ctrl::Err(e) => e,
            Ctrl::Return(_) => Error::new(Span::default(), "unexpected return"),
            Ctrl::Break | Ctrl::Continue | Ctrl::Stop(_) => Error::new(Span::default(), "internal error: `break` or `continue` outside a loop"),
        }
    }
}

impl From<Error> for Ctrl {
    fn from(e: Error) -> Self {
        Ctrl::Err(e)
    }
}

type R<T> = Result<T, Ctrl>;

/// `path:line:col: runtime error: message` of a failure that `attempt_from` stops. None for what ends
/// the program all the same: `exit`, a limit, the switch to native code.
pub fn failure(e: &Error) -> Option<String> {
    let limit = ["step limit", "time limit", "memory limit", "output limit"].iter().any(|l| e.msg.strip_prefix(l).map_or(false, |r| r.starts_with(" reached (--max-")));
    if e.kind != "runtime error" || limit || e.msg.starts_with('\0') {
        return None;
    }
    crate::sqlite::undo_unfinished();
    let (path, line) = match crate::modules::locate(e.span.line) {
        Some((path, _, line)) => (path, line),
        None => (crate::modules::main_path(), e.span.line),
    };
    Some(format!("{}:{}:{}: runtime error: {}", path, line, e.span.col, e.msg))
}

/// `Ok(v)` or `Err(text)`
pub fn result(r: Result<Value, String>) -> Value {
    match r {
        Ok(v) => Value::Ctor("Ok".into(), Rc::new(vec![v])),
        Err(m) => Value::Ctor("Err".into(), Rc::new(vec![Value::Str(m.as_str().into())])),
    }
}

fn rt(span: Span, msg: impl Into<String>) -> Ctrl {
    Ctrl::Err(Error::new(span, msg).kind("runtime error"))
}

pub struct Interp {
    fns: HashMap<String, Rc<FnDef>>,
    ctors: HashMap<String, usize>,
    scopes: Vec<HashMap<String, Value>>,
    depth: usize,
    /// generators being driven, innermost last (20b)
    handlers: Vec<Handler>,
    next_handler: usize,
    /// a `return` in a loop body is unwinding through generator bodies to the loop with this id
    escaping: Option<usize>,
    /// `Var` reads that are a local variable's last use (lastuse.rs): they move the value out
    /// instead of sharing it, so it stays unique and updates to it happen in place (#8)
    moves: std::collections::HashSet<usize>,
    /// calls may nest this deep (`--max-depth`, #17)
    max_depth: usize,
    /// a debugger watching this run (debug.rs)
    debug: Option<Box<crate::debug::Debug>>,
}


impl Interp {
    pub fn new(prog: &Program) -> Self {
        let mut fns = HashMap::new();
        let mut ctors = HashMap::new();
        for item in &prog.items {
            match item {
                Item::Fn(f) => {
                    fns.insert(f.name.clone(), Rc::new(f.clone()));
                }
                Item::Type(t) => {
                    for v in &t.variants {
                        ctors.insert(v.name.clone(), v.fields.len());
                    }
                }
                Item::Trait(_) | Item::Impl(_) => {}
            }
        }
        let moves = fns.values().flat_map(|f| crate::lastuse::last_uses(f)).collect();
        Interp { fns, ctors, scopes: vec![], depth: 0, handlers: vec![], next_handler: 0, escaping: None, moves, max_depth: crate::sysio::max_depth(), debug: None }
    }

    /// Run under a debugger. Variables are then never moved out at their last use, so that they
    /// can be looked at until their scope ends: more is copied, and nothing else changes.
    pub fn debug(&mut self, d: crate::debug::Debug) {
        self.moves.clear();
        self.debug = Some(Box::new(d));
    }

    /// The variables of a call that starts; gives the caller's, to put back with `leave`
    fn enter(&mut self, frame: HashMap<String, Value>, function: &str, hidden: bool, span: Span) -> Vec<HashMap<String, Value>> {
        let saved = std::mem::replace(&mut self.scopes, vec![frame]);
        match &mut self.debug {
            None => saved,
            Some(d) => {
                d.enter(function, hidden, span, saved);
                vec![]
            }
        }
    }

    fn leave(&mut self, saved: Vec<HashMap<String, Value>>) {
        self.scopes = match &mut self.debug {
            None => saved,
            Some(d) => d.leave(),
        };
    }

    /// Run one function that takes nothing (a test, M7)
    pub fn run_fn(&mut self, name: &str) -> Result<(), Error> {
        let f = self.fns.get(name).cloned().ok_or_else(|| Error::new(Span { line: 1, col: 1 }, format!("no function `{}`", name)))?;
        match self.call_fn(&f, vec![], f.span) {
            Ok(_) | Err(Ctrl::Return(_)) => Ok(()),
            Err(c) => {
                let mut e: Error = c.into();
                crate::stack::resolve(&mut e);
                Err(e)
            }
        }
    }

    pub fn run_main(&mut self) -> Result<(), Error> {
        let main = match self.fns.get("main") {
            Some(f) => f.clone(),
            None => return Err(Error::new(Span { line: 1, col: 1 }, "no `main` function to run")),
        };
        let args = if main.params.is_empty() { vec![] } else { vec![crate::sysio::sys()] };
        match self.call_fn(&main, args, main.span) {
            Ok(_) => Ok(()),
            Err(Ctrl::Return(_)) => Ok(()),
            Err(c) => {
                let mut e: Error = c.into();
                crate::stack::resolve(&mut e);
                Err(e)
            }
        }
    }

    /// Evaluate a standalone expression (REPL) with no local variables.
    pub fn eval_expr(&mut self, e: &Expr) -> Result<Value, Error> {
        self.scopes = vec![HashMap::new()];
        match self.expr(e) {
            Ok(v) => Ok(v),
            Err(Ctrl::Return(v)) => Ok(v),
            Err(c) => Err(c.into()),
        }
    }

    fn lookup(&self, n: &str, span: Span) -> R<Value> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(n) {
                return Ok(v.clone());
            }
        }
        if self.fns.contains_key(n) {
            return Ok(Value::Func(n.into()));
        }
        if let Some(&arity) = self.ctors.get(n) {
            return Ok(if arity == 0 { Value::Ctor(n.into(), Rc::new(vec![])) } else { Value::CtorFn(n.into(), arity) });
        }
        if let Some(b) = crate::types::is_builtin(n).then(|| builtin_name(n)) {
            return Ok(Value::Builtin(b));
        }
        Err(rt(span, format!("unknown name `{}`", n)))
    }

    /// a last use: the variable's value, moved out (the variable is never read again)
    fn take_var(&mut self, n: &str) -> Option<Value> {
        self.var_mut(n).map(|v| std::mem::replace(v, Value::Unit))
    }

    /// `c[ix]` moved out of a unique list or map `c`, leaving a placeholder until it is put back;
    /// `None` (read it the usual way) when `c` is shared or `ix` isn't there
    fn take_row(&mut self, c: &str, ix: &str) -> Option<Value> {
        let i = self.scopes.iter().rev().find_map(|s| s.get(ix)).cloned()?;
        match self.var_mut(c)? {
            Value::List(rc) => {
                let v = Rc::get_mut(rc)?;
                let Value::Int(i) = i else { return None };
                let slot = v.get_mut(usize::try_from(i).ok()?)?;
                Some(std::mem::replace(slot, Value::Unit))
            }
            Value::Map(rc) => {
                let t = Rc::get_mut(rc)?;
                t.get_mut(&i).map(|slot| std::mem::replace(slot, Value::Unit))
            }
            _ => None,
        }
    }

    fn var_mut(&mut self, n: &str) -> Option<&mut Value> {
        for s in self.scopes.iter_mut().rev() {
            if let Some(v) = s.get_mut(n) {
                return Some(v);
            }
        }
        None
    }

    fn call_fn(&mut self, f: &Rc<FnDef>, args: Vec<Value>, span: Span) -> R<Value> {
        if !matches!(f.origin, crate::ast::FnOrigin::Dispatch { .. }) {
            tick(span)?;
        }
        if f.yields.is_some() {
            // a generator: nothing runs until a `for` loops over it
            bump(|s| s.allocations += 1);
            return Ok(Value::Gen(Rc::new((f.clone(), args))));
        }
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(rt(span, "stack overflow: recursion is too deep"));
        }
        bump(|s| s.calls += 1);
        let mut frame = HashMap::new();
        for (p, a) in f.params.iter().zip(args) {
            frame.insert(p.name.clone(), a);
        }
        let saved = self.enter(frame, &f.name, !matches!(f.origin, crate::ast::FnOrigin::User | crate::ast::FnOrigin::Impl { .. }), span);
        let r = self.block(&f.body);
        self.leave(saved);
        self.depth -= 1;
        match r {
            Ok(v) => Ok(v),
            Err(Ctrl::Return(v)) => Ok(v),
            // an error collects the calls it leaves, for its stack (stack.rs)
            Err(Ctrl::Err(mut e)) => {
                if !matches!(f.origin, crate::ast::FnOrigin::Dispatch { .. }) {
                    e.unwound(span);
                }
                Err(Ctrl::Err(e))
            }
            Err(e) => Err(e),
        }
    }

    fn apply(&mut self, fv: Value, args: Vec<Value>, span: Span) -> R<Value> {
        match fv {
            Value::Func(n) => {
                let f = self.fns[n.as_ref()].clone();
                self.call_fn(&f, args, span)
            }
            Value::CtorFn(n, _) => {
                bump(|s| s.allocations += 1);
                Ok(Value::Ctor(n, Rc::new(args)))
            }
            Value::Builtin(b) if b == "grid" || b == "sum" || b == "par_map" || b == "spawn" || b == "sort_by" || b == "attempt_from" => self.higher(b, args, span),
            Value::Builtin(b) => self.builtin(b, args, span),
            Value::Closure(c) => {
                tick(span)?;
                self.depth += 1;
                if self.depth > self.max_depth {
                    return Err(rt(span, "stack overflow: recursion is too deep"));
                }
                bump(|s| s.calls += 1);
                let mut frame: HashMap<String, Value> = c.env.iter().cloned().collect();
                for (p, a) in c.params.iter().zip(args) {
                    frame.insert(p.clone(), a);
                }
                let saved = self.enter(frame, "<lambda>", false, span);
                let r = match &mut self.debug {
                    None => self.expr(&c.body),
                    Some(d) => match d.before_expr(&c.body, &self.scopes) {
                        Ok(()) => self.expr(&c.body).or_else(|e| self.failed(e)),
                        Err(e) => Err(Ctrl::Err(e)),
                    },
                };
                self.leave(saved);
                self.depth -= 1;
                // no frame of its own: a lambda's body is part of the function that wrote it, as
                // in the VM and native stacks (a call through one, or a task's, showed twice, #12)
                // `return` / `?` inside a lambda leaves the lambda (as in the IR engines)
                match r {
                    Err(Ctrl::Return(v)) => Ok(v),
                    other => other,
                }
            }
            other => Err(rt(span, format!("{} is not a function", other.repr()))),
        }
    }

    /// `for var in g: body` over a generator (20b). The generator's body runs on this Rust stack;
    /// each `yield v` runs the loop body right there, with the loop's own variables swapped back
    /// in (`yield_value`), so the two interleave exactly as written: no threads, no copying of
    /// the generator's state. There is no `break`, so the only early exits are errors (which
    /// just propagate) and a `return` in the loop body, which unwinds through the generator's
    /// body tagged with this loop's id (`escaping`) and becomes the enclosing function's return.
    /// `Ok(true)`: a `break` in the loop body stopped it (no final "no more elements" step).
    fn run_gen(&mut self, g: &Rc<(Rc<FnDef>, Vec<Value>)>, var: &str, body: &Block, span: Span) -> R<bool> {
        let (f, args) = (&g.0, &g.1);
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(rt(span, "stack overflow: recursion is too deep"));
        }
        let mut frame = HashMap::new();
        for (p, a) in f.params.iter().zip(args.iter()) {
            frame.insert(p.name.clone(), a.clone());
        }
        let id = self.next_handler;
        self.next_handler += 1;
        let mine = self.enter(frame, &f.name, false, span);
        self.handlers.push(Handler { id, var: var.to_string(), body: body.clone(), scopes: mine });
        let r = self.block(&f.body);
        let h = self.handlers.pop().expect("generator handler");
        self.leave(h.scopes);
        self.depth -= 1;
        match r {
            Ok(_) => Ok(false),
            Err(Ctrl::Stop(i)) if i == id => Ok(true),
            Err(Ctrl::Return(v)) if self.escaping == Some(id) => {
                self.escaping = None;
                Err(Ctrl::Return(v))
            }
            // unwinding to an outer loop
            Err(Ctrl::Return(v)) if self.escaping.is_some() => Err(Ctrl::Return(v)),
            // the generator's own `return`: it is finished
            Err(Ctrl::Return(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn yield_value(&mut self, v: Value, span: Span) -> R<()> {
        // the checker only allows `yield` directly in a generator's body, so the innermost
        // handler is the loop driving this generator
        tick(span)?;
        let Some(mut h) = self.handlers.pop() else { return Err(rt(span, "`yield` outside a generator")) };
        let mut gen_scopes = std::mem::replace(&mut self.scopes, std::mem::take(&mut h.scopes));
        let mut aside = None;
        if let Some(d) = &mut self.debug {
            let (f, mine) = d.set_aside(std::mem::take(&mut gen_scopes));
            self.scopes = mine;
            aside = Some(f);
        }
        self.scopes.push(HashMap::from([(h.var.clone(), v)]));
        let r = self.block(&h.body);
        self.scopes.pop();
        match (&mut self.debug, aside) {
            (Some(d), Some(f)) => self.scopes = d.resume(f, std::mem::take(&mut self.scopes)),
            _ => h.scopes = std::mem::replace(&mut self.scopes, gen_scopes),
        }
        let id = h.id;
        self.handlers.push(h);
        match r {
            // `continue`: this element is done
            Ok(_) | Err(Ctrl::Continue) => Ok(()),
            Err(Ctrl::Break) => Err(Ctrl::Stop(id)),
            Err(Ctrl::Return(v)) => {
                if self.escaping.is_none() {
                    self.escaping = Some(id);
                }
                Err(Ctrl::Return(v))
            }
            Err(e) => Err(e),
        }
    }

    fn block(&mut self, b: &Block) -> R<Value> {
        self.scopes.push(HashMap::new());
        let mut last = Value::Unit;
        let mut result = Ok(());
        for s in b {
            let r = match &mut self.debug {
                None => self.stmt(s),
                Some(d) => match d.before(s, &self.scopes) {
                    Ok(()) => self.stmt(s).or_else(|e| self.failed(e)),
                    Err(e) => Err(Ctrl::Err(e)),
                },
            };
            match r {
                Ok(v) => last = v,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        self.scopes.pop();
        result.map(|_| last)
    }

    /// (debugging) an error on its way out: the debugger sees the first place it reaches
    fn failed(&mut self, c: Ctrl) -> R<Value> {
        if let (Ctrl::Err(e), Some(d)) = (&c, &mut self.debug) {
            d.failed(e, &self.scopes)?;
        }
        Err(c)
    }

    fn stmt(&mut self, s: &Stmt) -> R<Value> {
        match s {
            Stmt::Let { name, value, .. } => {
                // `g[r][c] = v`'s row comes out of its container (put back after the update), so
                // a unique row updates in place; native code and the VM do the same (#8)
                if crate::parser::is_row_take(name) {
                    if let ExprKind::Index(b, i) = &value.kind {
                        if let (ExprKind::Var(c), ExprKind::Var(ix)) = (&b.kind, &i.kind) {
                            if let Some(row) = self.take_row(c, ix) {
                                self.scopes.last_mut().unwrap().insert(name.clone(), row);
                                return Ok(Value::Unit);
                            }
                        }
                    }
                }
                let v = self.expr(value)?;
                self.scopes.last_mut().unwrap().insert(name.clone(), v);
                Ok(Value::Unit)
            }
            Stmt::Assign { target, index, value, span } => {
                // Reuse analysis (Perceus-style, in miniature): `xs = push(xs, v)` appends in place
                // when `xs` holds the only reference, because the old value is dead after this line.
                if index.is_none() {
                    if let ExprKind::Call(f, args) = &value.kind {
                        if let (ExprKind::Var(fname), [Expr { kind: ExprKind::Var(a0), .. }, item]) = (&f.kind, args.as_slice()) {
                            if (fname == "add" || fname == "remove") && a0 == target && !self.shadowed(fname) {
                                // `s = add(s, x)`: the old value is dead after this line, so a set
                                // nobody else holds changes in place
                                let item_v = self.expr(item)?;
                                let slot = self.var_mut(target).ok_or_else(|| rt(*span, format!("unknown variable `{}`", target)))?;
                                if matches!(slot, Value::Set(_) | Value::Map(_)) {
                                    let old = std::mem::replace(slot, Value::Unit);
                                    let name: &'static str = if fname == "add" { "add" } else { "remove" };
                                    let new = builtin_own(name, vec![old, item_v], *span).map_err(Ctrl::Err)?;
                                    *self.var_mut(target).unwrap() = new;
                                    return Ok(Value::Unit);
                                }
                            }
                            if fname == "push" && a0 == target && !self.shadowed("push") {
                                let item_v = self.expr(item)?;
                                let slot = self.var_mut(target).ok_or_else(|| rt(*span, format!("unknown variable `{}`", target)))?;
                                if let Value::List(rc) = slot {
                                    if Rc::get_mut(rc).is_some() {
                                        bump(|s| s.in_place += 1);
                                    } else {
                                        bump(|s| {
                                            s.copies += 1;
                                            s.allocations += 1
                                        });
                                    }
                                    Rc::make_mut(rc).push(item_v);
                                    return Ok(Value::Unit);
                                }
                            }
                        }
                    }
                }
                let v = self.expr(value)?;
                match index {
                    None => {
                        let slot = self.var_mut(target).ok_or_else(|| rt(*span, format!("unknown variable `{}`", target)))?;
                        *slot = v;
                    }
                    Some(ix) => {
                        let iv = self.expr(ix)?;
                        let slot = self.var_mut(target).ok_or_else(|| rt(*span, format!("unknown variable `{}`", target)))?;
                        if let Value::Map(rc) = slot {
                            if Rc::get_mut(rc).is_some() {
                                bump(|s| s.in_place += 1);
                            } else {
                                bump(|s| {
                                    s.copies += 1;
                                    s.allocations += 1
                                });
                            }
                            Rc::make_mut(rc).insert(iv, v);
                            return Ok(Value::Unit);
                        }
                        let i = match iv {
                            Value::Int(i) => i,
                            _ => return Err(rt(ix.span, "index must be an Int")),
                        };
                        match slot {
                            Value::List(rc) => {
                                let len = rc.len();
                                if i < 0 || i as usize >= len {
                                    return Err(rt(ix.span, format!("index {} is out of bounds for a list of length {}{}", i, len, crate::text::neg_hint(i))));
                                }
                                if Rc::get_mut(rc).is_some() {
                                    bump(|s| s.in_place += 1);
                                } else {
                                    bump(|s| {
                                        s.copies += 1;
                                        s.allocations += 1
                                    });
                                }
                                Rc::make_mut(rc)[i as usize] = v;
                            }
                            _ => return Err(rt(*span, format!("`{}` is not a list", target))),
                        }
                    }
                }
                Ok(Value::Unit)
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    // a step per test of the condition, the last (false) one included: the same
                    // count as compiled loops
                    tick(cond.span)?;
                    match self.expr(cond)? {
                        Value::Bool(true) => match self.block(body) {
                            Ok(_) | Err(Ctrl::Continue) => {}
                            Err(Ctrl::Break) => break,
                            Err(e) => return Err(e),
                        },
                        Value::Bool(false) => break,
                        _ => return Err(rt(cond.span, "condition must be a Bool")),
                    }
                }
                Ok(Value::Unit)
            }
            Stmt::For { var, iter, body, .. } => {
                // `for i in range(...)` counts instead of building the list first (range(10**8)
                // took seconds and gigabytes before the first round); steps, the allocation the
                // cost lens reports and the errors are the same as for the list
                if let ExprKind::Call(f, args) = &iter.kind {
                    if matches!(&f.kind, ExprKind::Var(n) if n == "range") && matches!(self.expr(f)?, Value::Builtin("range")) {
                        let mut av = Vec::with_capacity(args.len());
                        for a in args {
                            av.push(self.expr(a)?);
                        }
                        let (start, stop, step) = match av.as_slice() {
                            [Value::Int(n)] => (0, *n, 1),
                            [Value::Int(a), Value::Int(z)] => (*a, *z, 1),
                            [Value::Int(a), Value::Int(z), Value::Int(st)] if *st != 0 => (*a, *z, *st),
                            _ => {
                                call_builtin("range", &av, iter.span).map_err(Ctrl::Err)?; // its error
                                unreachable!("range accepted arguments the loop doesn't")
                            }
                        };
                        bump(|s| s.allocations += 1);
                        let mut i = start;
                        while if step > 0 { i < stop } else { i > stop } {
                            tick(iter.span)?;
                            self.scopes.push(HashMap::from([(var.clone(), Value::Int(i))]));
                            let r = self.block(body);
                            self.scopes.pop();
                            match r {
                                Ok(_) | Err(Ctrl::Continue) => {}
                                Err(Ctrl::Break) => return Ok(Value::Unit),
                                Err(e) => return Err(e),
                            }
                            match i.checked_add(step) {
                                Some(n) => i = n,
                                None => break,
                            }
                        }
                        tick(iter.span)?;
                        return Ok(Value::Unit);
                    }
                }
                let xs = match self.expr(iter)? {
                    Value::List(xs) => xs,
                    Value::Gen(g) => {
                        if !self.run_gen(&g, var, body, iter.span)? {
                            tick(iter.span)?;
                        }
                        return Ok(Value::Unit);
                    }
                    // a generic loop (`Iter`) over a Map or a Set: what the checker's rewrite to
                    // `keys`/`#elements` does for a known type
                    Value::Map(t) | Value::Set(t) => {
                        bump(|s| s.allocations += 1);
                        Rc::new(t.keys())
                    }
                    _ => return Err(rt(iter.span, "can only loop over a List, Map, Set or generator")),
                };
                // a step per element plus the final "no more elements" test, as compiled loops count
                for x in xs.iter() {
                    tick(iter.span)?;
                    self.scopes.push(HashMap::from([(var.clone(), x.clone())]));
                    let r = self.block(body);
                    self.scopes.pop();
                    match r {
                        Ok(_) | Err(Ctrl::Continue) => {}
                        // no final "no more elements" test after a `break`
                        Err(Ctrl::Break) => return Ok(Value::Unit),
                        Err(e) => return Err(e),
                    }
                }
                tick(iter.span)?;
                Ok(Value::Unit)
            }
            Stmt::Break { .. } => Err(Ctrl::Break),
            Stmt::Continue { .. } => Err(Ctrl::Continue),
            Stmt::Return { value, .. } => {
                let v = match value {
                    Some(e) => self.expr(e)?,
                    None => Value::Unit,
                };
                Err(Ctrl::Return(v))
            }
            Stmt::Expr(e) => self.expr(e),
        }
    }

    fn shadowed(&self, n: &str) -> bool {
        self.scopes.iter().any(|s| s.contains_key(n)) || self.fns.contains_key(n)
    }

    fn expr(&mut self, e: &Expr) -> R<Value> {
        let sp = e.span;
        Ok(match &e.kind {
            ExprKind::Field(..) | ExprKind::With(..) | ExprKind::CallNamed(..) => {
                return Err(Ctrl::Err(Error::new(sp, "internal: record syntax reached the interpreter without being lowered")))
            }
            ExprKind::Int(v) => Value::Int(*v),
            ExprKind::Float(v) => Value::Float(*v),
            ExprKind::Str(s) => Value::Str(s.as_str().into()),
            ExprKind::Bool(b) => Value::Bool(*b),
            ExprKind::Unit => Value::Unit,
            ExprKind::Var(n) => {
                if self.moves.contains(&(e as *const Expr as usize)) {
                    if let Some(v) = self.take_var(n) {
                        return Ok(v);
                    }
                }
                self.lookup(n, sp)?
            }
            ExprKind::Map(pairs) => {
                let mut kv = Vec::with_capacity(pairs.len());
                for (k, v) in pairs {
                    let k = self.expr(k)?;
                    let v = self.expr(v)?;
                    kv.push((k, v));
                }
                bump(|s| s.allocations += 1);
                crate::collections::map_from(kv)
            }
            ExprKind::List(items) => {
                let mut v = Vec::with_capacity(items.len());
                for it in items {
                    v.push(self.expr(it)?);
                }
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(v))
            }
            ExprKind::Unary(op, x) => {
                let v = self.expr(x)?;
                match (op, v) {
                    (UnOp::Neg, Value::Int(i)) => Value::Int(i.checked_neg().ok_or_else(|| rt(sp, "integer overflow"))?),
                    (UnOp::Neg, Value::Float(f)) => Value::Float(-f),
                    (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
                    (_, v) => return Err(rt(sp, format!("bad operand {}", v.repr()))),
                }
            }
            ExprKind::Binary(op, l, r) => {
                // short-circuit
                if let BinOp::And | BinOp::Or = op {
                    let lv = self.expr(l)?;
                    return match (op, lv) {
                        (BinOp::And, Value::Bool(false)) => Ok(Value::Bool(false)),
                        (BinOp::Or, Value::Bool(true)) => Ok(Value::Bool(true)),
                        (_, Value::Bool(_)) => self.expr(r),
                        _ => Err(rt(l.span, "expected a Bool")),
                    };
                }
                let lv = self.expr(l)?;
                let rv = self.expr(r)?;
                binop(*op, lv, rv, sp)?
            }
            ExprKind::Call(f, args) if matches!(&f.kind, ExprKind::Var(n) if n == "#yield") => {
                let v = self.expr(&args[0])?;
                self.yield_value(v, sp)?;
                Value::Unit
            }
            ExprKind::Call(f, args) => {
                let fv = self.expr(f)?;
                let mut av = Vec::with_capacity(args.len());
                for a in args {
                    av.push(self.expr(a)?);
                }
                self.apply(fv, av, sp)?
            }
            ExprKind::Index(b, i) => {
                let bv = self.expr(b)?;
                let iv = self.expr(i)?;
                if let Value::Map(t) = &bv {
                    return match t.get(&iv) {
                        Some(v) => Ok(v.clone()),
                        None => Err(rt(i.span, format!("key {} is not in the map", iv.repr()))),
                    };
                }
                let idx = match iv {
                    Value::Int(i) => i,
                    _ => return Err(rt(i.span, "index must be an Int")),
                };
                match bv {
                    // a tuple's part (constants and the REPL run before lowering; checked by types.rs)
                    Value::Ctor(_, parts) => parts[idx as usize].clone(),
                    Value::List(xs) => {
                        if idx < 0 || idx as usize >= xs.len() {
                            return Err(rt(i.span, format!("index {} is out of bounds for a list of length {}{}", idx, xs.len(), crate::text::neg_hint(idx))));
                        }
                        xs[idx as usize].clone()
                    }
                    Value::Str(s) => {
                        let c = s.chars().nth(idx.max(0) as usize).filter(|_| idx >= 0);
                        match c {
                            Some(c) => Value::Str(c.to_string().into()),
                            None => return Err(rt(i.span, format!("index {} is out of bounds for a string of length {}{}", idx, s.chars().count(), crate::text::neg_hint(idx)))),
                        }
                    }
                    other => return Err(rt(b.span, format!("can't index into {}", other.repr()))),
                }
            }
            ExprKind::If(branches, els) => {
                for (c, b) in branches {
                    match self.expr(c)? {
                        Value::Bool(true) => {
                            let v = self.block(b)?;
                            return Ok(if els.is_some() { v } else { Value::Unit });
                        }
                        Value::Bool(false) => {}
                        _ => return Err(rt(c.span, "condition must be a Bool")),
                    }
                }
                match els {
                    Some(b) => self.block(b)?,
                    None => Value::Unit,
                }
            }
            ExprKind::Match(scrut, arms) => {
                let v = self.expr(scrut)?;
                for arm in arms {
                    let mut binds = Vec::new();
                    if match_pattern(&arm.pattern, &v, &mut binds) {
                        // the bindings are all the arm needs: letting go of the matched value
                        // first leaves them unique when it was (a moved record's fields, #8)
                        drop(v);
                        self.scopes.push(binds.into_iter().collect());
                        let r = self.block(&arm.body);
                        self.scopes.pop();
                        return r;
                    }
                }
                return Err(rt(sp, format!("no match arm matched {}", v.repr())));
            }
            ExprKind::Lambda(params, body) => {
                // Capture by value: a snapshot of every visible local.
                let mut env = Vec::new();
                for s in &self.scopes {
                    for (k, v) in s {
                        env.push((k.clone(), v.clone()));
                    }
                }
                bump(|s| s.allocations += 1);
                Value::Closure(Rc::new(Closure { params: params.iter().map(|p| p.name.clone()).collect(), body: (**body).clone(), env }))
            }
            ExprKind::Try(x) => {
                let v = self.expr(x)?;
                let unwrapped = match &v {
                    Value::Ctor(c, fs) if (&**c == "Some" || &**c == "Ok") && fs.len() == 1 => Some(fs[0].clone()),
                    _ => None,
                };
                match unwrapped {
                    Some(inner) => inner,
                    // `None` / `Err(x)` is returned as is: its representation doesn't depend on the success type
                    None => return Err(Ctrl::Return(v)),
                }
            }
        })
    }

    /// Builtins that call back into the program (reference semantics for kernels).
    fn higher(&mut self, b: &'static str, args: Vec<Value>, sp: Span) -> R<Value> {
        match (b, args.as_slice()) {
            ("grid", [Value::Int(n), Value::Int(m), f]) => {
                let f = f.clone();
                let mut rows = Vec::new();
                for i in 0..*n {
                    let mut row = Vec::new();
                    for j in 0..*m {
                        row.push(self.apply(f.clone(), vec![Value::Int(i), Value::Int(j)], sp)?);
                    }
                    rows.push(Value::List(Rc::new(row)));
                }
                Ok(Value::List(Rc::new(rows)))
            }
            // a task (28b): the reference semantics runs it right here, at the spawn
            // a failure in `f` is an Err (what keeps a server going, std/web.tr)
            ("attempt_from", [f]) => {
                let f = f.clone();
                let (depth, scopes, handlers) = (self.depth, self.scopes.len(), self.handlers.len());
                match self.apply(f, vec![], sp) {
                    Ok(v) => Ok(result(Ok(v))),
                    Err(Ctrl::Err(e)) => match failure(&e) {
                        Some(text) => {
                            self.depth = depth;
                            self.scopes.truncate(scopes);
                            self.handlers.truncate(handlers);
                            self.escaping = None;
                            if let Some(d) = &mut self.debug {
                                d.survived();
                            }
                            Ok(result(Err(text)))
                        }
                        None => Err(Ctrl::Err(e)),
                    },
                    Err(c) => Err(c),
                }
            }
            ("spawn", [f]) => {
                let v = self.apply(f.clone(), vec![], sp)?;
                Ok(Value::Ctor(Rc::from("#Task"), Rc::new(vec![v])))
            }
            ("sort_by", [Value::List(xs), f]) => {
                // one key per element, left to right; then a stable sort by key
                let f = f.clone();
                let mut keys = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    keys.push(self.apply(f.clone(), vec![x.clone()], sp)?);
                }
                Ok(Value::List(Rc::new(sort_by_keys(xs, &keys, sp)?)))
            }
            ("par_map", [f, Value::List(xs)]) => {
                // the reference semantics is an ordinary map, in order
                let f = f.clone();
                let mut out = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    out.push(self.apply(f.clone(), vec![x.clone()], sp)?);
                }
                Ok(Value::List(Rc::new(out)))
            }
            ("sum", [Value::Int(k), init, f]) => {
                let f = f.clone();
                let mut acc = init.clone();
                for t in 0..*k {
                    let v = self.apply(f.clone(), vec![Value::Int(t)], sp)?;
                    acc = binop(BinOp::Add, acc, v, sp)?;
                }
                Ok(acc)
            }
            _ => Err(rt(sp, format!("bad arguments to `{}`", b))),
        }
    }

    fn builtin(&mut self, b: &'static str, args: Vec<Value>, sp: Span) -> R<Value> {
        // given the list itself (moved on its last use), these change it in place
        if matches!(b, "pop" | "truncate" | "swap") {
            return builtin_own(b, args, sp).map_err(Ctrl::Err);
        }
        call_builtin(b, &args, sp).map_err(Ctrl::Err)
    }
}

/// `add(s, x)` / `remove(c, k)` given ownership of the collection: changes it in place when no one
/// else holds it (`Rc::make_mut`), otherwise copies first.
pub fn builtin_own(b: &'static str, mut args: Vec<Value>, sp: Span) -> Result<Value, Error> {
    if matches!(b, "pop" | "truncate" | "swap") {
        return list_own(b, args, sp);
    }
    if b == "#mset" {
        let (v, k, m) = (args.pop().unwrap(), args.pop().unwrap(), args.pop().unwrap());
        return match m {
            Value::Map(mut t) => {
                Rc::make_mut(&mut t).insert(k, v);
                Ok(Value::Map(t))
            }
            _ => Err(Error::new(sp, "bad arguments to `#mset`").kind("runtime error")),
        };
    }
    let x = args.pop().unwrap();
    let c = args.pop().unwrap();
    Ok(match (b, c) {
        ("add", Value::Set(mut t)) => {
            if Rc::get_mut(&mut t).is_some() {
                bump(|s| s.in_place += 1);
            }
            Rc::make_mut(&mut t).insert(x, Value::Unit);
            Value::Set(t)
        }
        ("remove", Value::Set(mut t)) => {
            Rc::make_mut(&mut t).remove(&x);
            Value::Set(t)
        }
        ("remove", Value::Map(mut t)) => {
            Rc::make_mut(&mut t).remove(&x);
            Value::Map(t)
        }

        _ => return Err(Error::new(sp, format!("bad arguments to `{}`", b)).kind("runtime error")),
    })
}

/// `pop(xs)`, `truncate(xs, n)` and `swap(c, i, v)` given the collection (#14, #19): in place when
/// nobody else holds it, otherwise on a copy. The messages are the native runtime's too.
fn list_own(b: &'static str, args: Vec<Value>, sp: Span) -> Result<Value, Error> {
    let rt = |m: String| Error::new(sp, m).kind("runtime error");
    let pair = |a: Value, b: Value| Value::Ctor(Rc::from("#T2"), Rc::new(vec![a, b]));
    let unique = |rc: &mut Rc<Vec<Value>>| {
        if Rc::get_mut(rc).is_some() {
            bump(|s| s.in_place += 1);
        } else {
            bump(|s| {
                s.copies += 1;
                s.allocations += 1
            });
        }
    };
    let mut args = args.into_iter();
    let c = args.next().unwrap();
    match (b, c) {
        ("pop", Value::List(mut xs)) => {
            if xs.is_empty() {
                return Ok(pair(Value::List(xs), opt(None)));
            }
            unique(&mut xs);
            let last = Rc::make_mut(&mut xs).pop();
            Ok(pair(Value::List(xs), opt(last)))
        }
        ("truncate", Value::List(mut xs)) => {
            let Some(Value::Int(n)) = args.next() else { return Err(rt("bad arguments to `truncate`".into())) };
            if n < 0 || n as usize > xs.len() {
                return Err(rt(format!("can't truncate a list of length {} to {}", xs.len(), n)));
            }
            if (n as usize) < xs.len() {
                unique(&mut xs);
                Rc::make_mut(&mut xs).truncate(n as usize);
            }
            Ok(Value::List(xs))
        }
        ("swap", Value::List(mut xs)) => {
            let (Some(Value::Int(i)), Some(v)) = (args.next(), args.next()) else { return Err(rt("bad arguments to `swap`".into())) };
            if i < 0 || i as usize >= xs.len() {
                return Err(rt(format!("index {} is out of bounds for a list of length {}{}", i, xs.len(), crate::text::neg_hint(i))));
            }
            unique(&mut xs);
            let old = std::mem::replace(&mut Rc::make_mut(&mut xs)[i as usize], v);
            Ok(pair(old, Value::List(xs)))
        }
        ("swap", Value::Map(mut t)) => {
            let (Some(k), Some(v)) = (args.next(), args.next()) else { return Err(rt("bad arguments to `swap`".into())) };
            if !t.contains(&k) {
                return Err(rt(format!("key {} is not in the map", k.repr())));
            }
            if Rc::get_mut(&mut t).is_some() {
                bump(|s| s.in_place += 1);
            }
            let old = std::mem::replace(Rc::make_mut(&mut t).get_mut(&k).unwrap(), v);
            Ok(pair(old, Value::Map(t)))
        }
        _ => Err(rt(format!("bad arguments to `{}`", b))),
    }
}

/// `range(a, z)` as a list; one too large to allocate is "out of memory" (as native code says),
/// not a panic or an abort
fn int_range(a: i64, z: i64) -> Vec<Value> {
    let n = if z > a { (z as i128 - a as i128) as usize } else { 0 };
    let mut v = Vec::new();
    if v.try_reserve_exact(n).is_err() {
        crate::memcap::out_of_memory();
    }
    v.extend((a..z).map(Value::Int));
    v
}

/// `checked_add` and the rest (#16): `None` where the operator would stop the program (overflow,
/// division by zero); `/` and `%` round as the operators do (floor division)
fn checked(b: &str, args: &[Value]) -> Option<Option<i64>> {
    Some(match (b, args) {
        ("checked_add", [Value::Int(a), Value::Int(c)]) => a.checked_add(*c),
        ("checked_sub", [Value::Int(a), Value::Int(c)]) => a.checked_sub(*c),
        ("checked_mul", [Value::Int(a), Value::Int(c)]) => a.checked_mul(*c),
        ("checked_div", [Value::Int(_), Value::Int(0)]) | ("checked_rem", [Value::Int(_), Value::Int(0)]) => None,
        ("checked_div", [Value::Int(a), Value::Int(c)]) => floor_div(*a, *c),
        ("checked_rem", [Value::Int(a), Value::Int(c)]) => floor_mod(*a, *c),
        ("checked_neg", [Value::Int(a)]) => a.checked_neg(),
        _ => return None,
    })
}

    // `extern fn` (36a): the interpreter passes the signature as the first argument, the VM in the name
fn call_extern(b: &str, args: &[Value], sp: Span) -> Result<Value, Error> {
    fn rt(sp: Span, m: impl Into<String>) -> Error {
        Error::new(sp, m).kind("runtime error")
    }
    {
        let (sig, rest) = match (b.strip_prefix("#extern:"), args) {
            (Some(s), _) => (s.to_string(), args),
            (None, [Value::Str(s), rest @ ..]) => (s.to_string(), rest),
            _ => return Err(rt(sp, "bad extern call")),
        };
        let symbol = sig.split(':').next().unwrap_or("").to_string();
        let parsed = crate::ffi::parse_sig(&sig).ok_or_else(|| rt(sp, "bad extern signature"))?;
        if !crate::ffi::is_pure(&symbol, parsed.lib) {
            if !crate::sysio::grants().allow_c {
                return Err(rt(sp, format!("calling the C function `{}` needs permission (run with --allow-c)", symbol)));
            }
            crate::sysio::c_effect();
        }
        let (letters, ret) = (parsed.params.to_vec(), parsed.ret);
        if !crate::ffi::takes_pointers(&letters, ret) {
            let mut ns = Vec::new();
            for a in rest {
                ns.push(match a {
                    Value::Int(i) => crate::ffi::Num::I(*i),
                    Value::Float(f) => crate::ffi::Num::F(*f),
                    Value::Bool(x) => crate::ffi::Num::B(*x),
                    _ => return Err(rt(sp, "extern arguments are numbers")),
                });
            }
            return Ok(match crate::ffi::call(&sig, &ns).map_err(|m| rt(sp, m))? {
                crate::ffi::Num::I(i) => Value::Int(i),
                crate::ffi::Num::F(f) => Value::Float(f),
                crate::ffi::Num::B(x) => Value::Bool(x),
                crate::ffi::Num::Unit => Value::Unit,
            });
        }
        // 36b: strings, bytes and `var`s
        let bytes = |v: &Value| -> Result<Vec<u8>, Error> {
            let Value::List(xs) = v else { return Err(rt(sp, "expected a List[Int] of bytes")) };
            xs.iter()
                .map(|x| match x {
                    Value::Int(b) if (0..=255).contains(b) => Ok(*b as u8),
                    Value::Int(b) => Err(rt(sp, format!("{} isn't a byte (0 to 255): a List[Int] passed to C holds bytes", b))),
                    _ => Err(rt(sp, "expected a List[Int] of bytes")),
                })
                .collect()
        };
        let mut cargs = Vec::new();
        for (a, l) in rest.iter().zip(&letters) {
            cargs.push(match (l, a) {
                (b'i', Value::Int(i)) => crate::ffi::Arg::N(crate::ffi::Num::I(*i)),
                (b'f', Value::Float(f)) => crate::ffi::Arg::N(crate::ffi::Num::F(*f)),
                (b'b', Value::Bool(x)) => crate::ffi::Arg::N(crate::ffi::Num::B(*x)),
                (b's', Value::Str(t)) => crate::ffi::Arg::Str(std::ffi::CString::new(t.as_bytes()).map_err(|_| rt(sp, "a string passed to C can't contain a NUL character (C strings end at the first one)"))?),
                (b'y', v) => crate::ffi::Arg::Bytes(bytes(v)?),
                (b'Y', v) => crate::ffi::Arg::BytesMut(bytes(v)?),
                (b'P', Value::Int(i)) => crate::ffi::Arg::IntMut(*i),
                _ => return Err(rt(sp, "bad extern argument")),
            });
        }
        let out = crate::ffi::call_args(&sig, &mut cargs).map_err(|m| rt(sp, m))?;
        let r = match (ret, out) {
            (b's', crate::ffi::Out::Str(Some(t))) => Value::Str(t.into()),
            (b's', crate::ffi::Out::Str(None)) => return Err(rt(sp, format!("the C function `{}` returned NULL (declare the result `Option[Str]` if it can)", symbol))),
            (_, crate::ffi::Out::Str(Some(t))) => Value::Ctor("Some".into(), Rc::new(vec![Value::Str(t.into())])),
            (_, crate::ffi::Out::Str(None)) => Value::Ctor("None".into(), Rc::new(vec![])),
            (_, crate::ffi::Out::N(n)) => match n {
                crate::ffi::Num::I(i) => Value::Int(i),
                crate::ffi::Num::F(f) => Value::Float(f),
                crate::ffi::Num::B(x) => Value::Bool(x),
                crate::ffi::Num::Unit => Value::Unit,
            },
        };
        // with `var` parameters: (result, their new values)
        let vars: Vec<Value> = cargs
            .into_iter()
            .filter_map(|a| match a {
                crate::ffi::Arg::BytesMut(b) => Some(Value::List(Rc::new(b.into_iter().map(|x| Value::Int(x as i64)).collect()))),
                crate::ffi::Arg::IntMut(i) => Some(Value::Int(i)),
                _ => None,
            })
            .collect();
        if vars.is_empty() {
            return Ok(r);
        }
        let mut all = vec![r];
        all.extend(vars);
        Ok(Value::Ctor(crate::parser::tuple_name(all.len()).into(), Rc::new(all)))
    }
}

pub fn call_builtin(b: &'static str, args: &[Value], sp: Span) -> Result<Value, Error> {
    fn rt(sp: Span, m: impl Into<String>) -> Error {
        Error::new(sp, m).kind("runtime error")
    }
    {
        let bad = || rt(sp, format!("bad arguments to `{}`", b));
        Ok(match (b, args) {
            ("print", [v]) => {
                let text = v.to_string();
                if let Some(max) = output_over(text.len() + 1) {
                    return Err(rt(sp, format!("output limit reached (--max-output={})", max)));
                }
                emit(&text);
                Value::Unit
            }
            ("eprint", [v]) => {
                crate::sysio::c_effect(); // stderr isn't replayed: no tier-up after it
                use std::io::Write;
                let text = v.to_string();
                if let Some(max) = output_over(text.len() + 1) {
                    return Err(rt(sp, format!("output limit reached (--max-output={})", max)));
                }
                EMITTED_ERR.with(|e| e.set(e.get() + text.len() as u64 + 1));
                std::io::stdout().flush().ok();
                if !to_sink(true, &text) {
                    eprintln!("{}", text);
                }
                Value::Unit
            }
            ("exit", [Value::Int(code)]) => {
                if !(0..=255).contains(code) {
                    return Err(rt(sp, format!("exit status {} is out of range (0 to 255)", code)));
                }
                return Err(Error::new(sp, format!("{}{}", EXIT, code)));
            }
            ("str", [v]) => Value::Str(v.to_string().into()),
            ("#head", [v]) => Value::Str(match v {
                Value::Int(_) => "#Int".into(),
                Value::Float(_) => "#Float".into(),
                Value::Bool(_) => "#Bool".into(),
                Value::Str(_) => "#Str".into(),
                Value::Unit => "#Unit".into(),
                Value::List(_) => "#List".into(),
                Value::Map(_) => "#Map".into(),
                Value::Set(_) => "#Set".into(),
                Value::Cap(_) => "#Cap".into(),
                Value::Ctor(n, _) => n.clone(),
                _ => "#Fn".into(),
            }),
            ("fake_sys_from" | "fake_dir_from", _) => crate::sysio::fake(args).map_err(|m| rt(sp, m))?,
            ("seed", [Value::Cap(c)]) if matches!(**c, crate::sysio::Cap::Sys) => match crate::sysio::seed() {
                Some(v) => Value::Int(v),
                None => return Err(rt(sp, "seed: the operating system gave no random bytes (Trine never falls back to a guessable seed)")),
            },
            (_, [Value::Cap(_), ..]) => match crate::sysio::builtin(b, args) {
                Some(v) => v,
                None => return Err(rt(sp, format!("bad arguments to {}", b))),
            },
            ("len", [Value::Map(t)]) | ("len", [Value::Set(t)]) => Value::Int(t.len() as i64),
            ("#map", kvs) => {
                bump(|s| s.allocations += 1);
                crate::collections::map_from(kvs.chunks(2).map(|p| (p[0].clone(), p[1].clone())).collect())
            }
            ("set", [Value::List(xs)]) => {
                bump(|s| s.allocations += 1);
                crate::collections::set_from(xs.iter().cloned())
            }
            ("get", [Value::Map(t), k]) => match t.get(k) {
                Some(v) => Value::Ctor("Some".into(), Rc::new(vec![v.clone()])),
                None => Value::Ctor("None".into(), Rc::new(vec![])),
            },
            // generic loops (`Iter`, compiled): is it a generator; otherwise, as a list
            ("wait", [Value::Ctor(n, xs)]) if n.as_ref() == "#Task" => xs[0].clone(),
            ("#is_gen", [v]) => Value::Bool(matches!(v, Value::IrClosure(c) if c.generator.is_some()) || matches!(v, Value::Gen(_))),
            ("#iter_list", [Value::List(xs)]) => Value::List(xs.clone()),
            ("#iter_list", [Value::Map(t)]) | ("#iter_list", [Value::Set(t)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(t.keys()))
            }
            ("keys", [Value::Map(t)]) | ("#elements", [Value::Set(t)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(t.keys()))
            }
            ("values", [Value::Map(t)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(t.values()))
            }
            ("#in", [x, Value::Map(t)]) | ("#in", [x, Value::Set(t)]) => Value::Bool(t.contains(x)),
            ("#mget", [Value::Map(t), k]) => match t.get(k) {
                Some(v) => v.clone(),
                None => return Err(rt(sp, format!("key {} is not in the map", k.repr()))),
            },
            ("#in", [x, Value::List(xs)]) => {
                for y in xs.iter() {
                    if values_eq(x, y, sp).map_err(Error::from)? {
                        return Ok(Value::Bool(true));
                    }
                }
                Value::Bool(false)
            }
            ("#in", [Value::Str(x), Value::Str(s)]) => Value::Bool(s.contains(&**x)),
            ("add", [Value::Set(_), _]) | ("remove", [Value::Set(_), _]) | ("remove", [Value::Map(_), _]) => {
                // value semantics: the caller still has the old one (in-place forms: `builtin_own`)
                bump(|s| {
                    s.copies += 1;
                    s.allocations += 1
                });
                return builtin_own(b, args.to_vec(), sp);
            }
            ("union", [Value::Set(a), Value::Set(b2)]) => {
                bump(|s| s.allocations += 1);
                crate::collections::set_from(a.keys().into_iter().chain(b2.keys()))
            }
            ("intersection", [Value::Set(a), Value::Set(b2)]) => {
                bump(|s| s.allocations += 1);
                crate::collections::set_from(a.keys().into_iter().filter(|k| b2.contains(k)))
            }
            ("difference", [Value::Set(a), Value::Set(b2)]) => {
                bump(|s| s.allocations += 1);
                crate::collections::set_from(a.keys().into_iter().filter(|k| !b2.contains(k)))
            }
            ("pop" | "truncate" | "swap", _) => builtin_own(b, args.to_vec(), sp)?,
            (b, _) if b.starts_with("checked_") && checked(b, args).is_some() => opt(checked(b, args).unwrap().map(Value::Int)),
            ("len", [Value::List(xs)]) => Value::Int(xs.len() as i64),
            ("len", [Value::Str(s)]) => Value::Int(s.chars().count() as i64),
            ("push", [Value::List(xs), x]) => {
                // Value semantics: the caller's list is unchanged, so this must copy.
                bump(|s| {
                    s.copies += 1;
                    s.allocations += 1
                });
                let mut v = (**xs).clone();
                v.push(x.clone());
                Value::List(Rc::new(v))
            }
            ("range", [Value::Int(n)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(int_range(0, *n)))
            }
            ("range", [Value::Int(a), Value::Int(z)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(int_range(*a, *z)))
            }
            ("range", [Value::Int(a), Value::Int(z), Value::Int(st)]) => {
                if *st == 0 {
                    return Err(rt(sp, "range: the step can't be 0"));
                }
                bump(|s| s.allocations += 1);
                let mut v = Vec::new();
                let mut i = *a;
                while if *st > 0 { i < *z } else { i > *z } {
                    v.push(Value::Int(i));
                    match i.checked_add(*st) {
                        Some(n) => i = n,
                        None => break,
                    }
                }
                Value::List(Rc::new(v))
            }
            ("#pad", [v, Value::Int(w), Value::Int(code)]) => {
                let text = match v {
                    Value::Str(s) => s.to_string(),
                    other => other.to_string(),
                };
                let n = text.chars().count() as i64;
                let fill = (*w - n).max(0) as usize;
                let right = *code == 2 || (*code == 0 && matches!(v, Value::Int(_) | Value::Float(_)));
                let (l, r) = if *code == 3 { (fill / 2, fill - fill / 2) } else if right { (fill, 0) } else { (0, fill) };
                Value::Str(format!("{}{}{}", " ".repeat(l), text, " ".repeat(r)).into())
            }
            ("sqrt", [Value::Float(f)]) => Value::Float(f.sqrt()),
            ("float", [Value::Int(i)]) => Value::Float(*i as f64),
            ("int", [Value::Float(f)]) => Value::Int(float_to_int(f.trunc(), *f, sp)?),
            ("floor", [Value::Float(f)]) => Value::Int(float_to_int(f.floor(), *f, sp)?),
            ("ceil", [Value::Float(f)]) => Value::Int(float_to_int(f.ceil(), *f, sp)?),
            ("round", [Value::Float(f)]) => Value::Int(float_to_int(f.round_ties_even(), *f, sp)?),
            ("pow", [Value::Float(x), Value::Float(y)]) => Value::Float(x.powf(*y)),
            ("pow", [Value::Int(x), Value::Int(y)]) => {
                if *y < 0 {
                    return Err(rt(sp, "pow: a negative exponent needs Floats"));
                }
                // 0, 1 and -1 directly; otherwise at most 63 products before an overflow
                Value::Int(match *x {
                    0 => (*y == 0) as i64,
                    1 => 1,
                    -1 => if y % 2 == 0 { 1 } else { -1 },
                    _ => {
                        let mut r: i64 = 1;
                        for _ in 0..*y {
                            r = r.checked_mul(*x).ok_or_else(|| rt(sp, "integer overflow"))?;
                        }
                        r
                    }
                })
            }
            ("exp", [Value::Float(x)]) => Value::Float(x.exp()),
            ("log", [Value::Float(x)]) => Value::Float(x.ln()),
            ("log2", [Value::Float(x)]) => Value::Float(x.log2()),
            ("log10", [Value::Float(x)]) => Value::Float(x.log10()),
            ("sin", [Value::Float(x)]) => Value::Float(x.sin()),
            ("cos", [Value::Float(x)]) => Value::Float(x.cos()),
            ("tan", [Value::Float(x)]) => Value::Float(x.tan()),
            ("asin", [Value::Float(x)]) => Value::Float(x.asin()),
            ("acos", [Value::Float(x)]) => Value::Float(x.acos()),
            ("atan", [Value::Float(x)]) => Value::Float(x.atan()),
            ("atan2", [Value::Float(y), Value::Float(x)]) => Value::Float(y.atan2(*x)),
            ("hypot", [Value::Float(x), Value::Float(y)]) => Value::Float(x.hypot(*y)),
            ("abs", [Value::Int(i)]) => Value::Int(i.checked_abs().ok_or_else(|| rt(sp, "integer overflow"))?),
            ("abs", [Value::Float(f)]) => Value::Float(f.abs()),
            ("min", [a, z]) => {
                if compare(a, z, sp)? == std::cmp::Ordering::Greater { z.clone() } else { a.clone() }
            }
            ("max", [a, z]) => {
                if compare(a, z, sp)? == std::cmp::Ordering::Less { z.clone() } else { a.clone() }
            }
            ("chars", [Value::Str(s)]) => {
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(s.chars().map(|c| Value::Str(c.to_string().into())).collect()))
            }
            ("join", [Value::List(xs), Value::Str(sep)]) => {
                let parts: Vec<String> = xs.iter().map(|x| x.to_string()).collect();
                Value::Str(parts.join(sep).into())
            }
            ("random", [Value::Int(st)]) => Value::Int(crate::sysio::splitmix(*st)),
            ("random_below", [Value::Int(st), Value::Int(n)]) => {
                if *n <= 0 {
                    return Err(rt(sp, format!("random_below: the bound must be positive, got {}", n)));
                }
                Value::Int(((*st as u64) % (*n as u64)) as i64)
            }
            ("ord", [Value::Str(t)]) => {
                let mut cs = t.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => Value::Int(c as i64),
                    _ => return Err(rt(sp, format!("ord: expected one character, got {}", t.chars().count()))),
                }
            }
            ("chr", [Value::Int(n)]) => match u32::try_from(*n).ok().and_then(char::from_u32) {
                Some(c) => Value::Str(c.to_string().into()),
                None => return Err(rt(sp, format!("chr: {} is not a Unicode character", n))),
            },
            ("todo", [Value::Str(m)]) => return Err(rt(sp, format!("not implemented: {}", m))),
            ("#fail", [Value::Str(m)]) => return Err(rt(sp, m.to_string())),
            ("parse_int", [Value::Str(s)]) => opt(crate::text::parse_int(s).map(Value::Int)),
            ("parse_float", [Value::Str(s)]) => opt(crate::text::parse_float(s).map(Value::Float)),
            ("starts_with", [Value::Str(s), Value::Str(p)]) => Value::Bool(s.starts_with(&**p)),
            ("ends_with", [Value::Str(s), Value::Str(p)]) => Value::Bool(s.ends_with(&**p)),
            ("trim", [Value::Str(s)]) => Value::Str(crate::text::trim(s).into()),
            ("#slice", [Value::Str(s), Value::Int(lo), Value::Int(hi)]) => match crate::text::slice(s, *lo, *hi) {
                Some(t) => Value::Str(t.into()),
                None => return Err(rt(sp, crate::text::slice_error(*lo, Some(*hi), "string", s.chars().count() as i64))),
            },
            ("#slice_from", [Value::Str(s), Value::Int(lo)]) => {
                let n = s.chars().count() as i64;
                match crate::text::slice(s, *lo, n) {
                    Some(t) => Value::Str(t.into()),
                    None => return Err(rt(sp, crate::text::slice_error(*lo, None, "string", n))),
                }
            }
            ("#slice", [Value::List(xs), Value::Int(lo), Value::Int(hi)]) => {
                let n = xs.len() as i64;
                if *lo < 0 || *hi < *lo || *hi > n {
                    return Err(rt(sp, crate::text::slice_error(*lo, Some(*hi), "list", n)));
                }
                Value::List(Rc::new(xs[*lo as usize..*hi as usize].to_vec()))
            }
            ("#slice_from", [Value::List(xs), Value::Int(lo)]) => {
                let n = xs.len() as i64;
                if *lo < 0 || *lo > n {
                    return Err(rt(sp, crate::text::slice_error(*lo, None, "list", n)));
                }
                Value::List(Rc::new(xs[*lo as usize..].to_vec()))
            }
            ("find", [Value::Str(s), Value::Str(sub)]) => opt(crate::text::find(s, sub).map(Value::Int)),
            ("replace", [Value::Str(s), Value::Str(old), Value::Str(new)]) => match crate::text::replace(s, old, new) {
                Some(t) => Value::Str(t.into()),
                None => return Err(rt(sp, "replace: the text to replace is empty")),
            },
            ("lower", [Value::Str(s)]) => Value::Str(s.to_ascii_lowercase().into()),
            ("sort", [Value::List(xs)]) => Value::List(Rc::new(sort_by_keys(xs, xs, sp)?)),
            ("reverse", [Value::List(xs)]) => Value::List(Rc::new(xs.iter().rev().cloned().collect())),
            ("upper", [Value::Str(s)]) => Value::Str(s.to_ascii_uppercase().into()),
            ("format_float", [Value::Float(x), Value::Int(d)]) => match crate::text::format_float(*x, *d) {
                Some(t) => Value::Str(t.into()),
                None => return Err(rt(sp, format!("format_float: {} decimal places (use 0 to 17)", d))),
            },
            ("split", [Value::Str(s), Value::Str(sep)]) => {
                if sep.is_empty() {
                    return Err(rt(sp, "split: separator must not be empty"));
                }
                bump(|s| s.allocations += 1);
                Value::List(Rc::new(s.split(sep.as_ref()).map(|p| Value::Str(p.into())).collect()))
            }
            _ if b.starts_with("#extern") => return call_extern(b, args, sp),
            _ => return Err(bad()),
        })
    }
}

fn builtin_name(n: &str) -> &'static str {
    // Map to the 'static name in the builtin table.
    match n {
        "print" => "print",
        "len" => "len",
        "push" => "push",
        "range" => "range",
        "str" => "str",
        "sqrt" => "sqrt",
        "float" => "float",
        "int" => "int",
        "abs" => "abs",
        "chars" => "chars",
        "join" => "join",
        "split" => "split",
        "min" => "min",
        "max" => "max",
        "grid" => "grid",
        "sum" => "sum",
        "#head" => "#head",
        "#extern" => "#extern",
        "get" => "get",
        "keys" => "keys",
        "values" => "values",
        "remove" => "remove",
        "add" => "add",
        "set" => "set",
        "union" => "union",
        "intersection" => "intersection",
        "difference" => "difference",
        "#map" => "#map",
        "#in" => "#in",
        "#elements" => "#elements",
        "#mget" => "#mget",
        "#mset" => "#mset",
        "args" => "args",
        "env" => "env",
        "read_line" => "read_line",
        "read_all" => "read_all",
        "dir" => "dir",
        "read_file" => "read_file",
        "write_file" => "write_file",
        "list_dir" => "list_dir",
        "subdir" => "subdir",
        "python" => "python",
        "spawn" => "spawn",
        "wait" => "wait",
        "py_call" => "py_call",
        "readonly" => "readonly",
        "parse_int" => "parse_int",
        "parse_float" => "parse_float",
        "starts_with" => "starts_with",
        "ends_with" => "ends_with",
        "trim" => "trim",
        "#slice" => "#slice",
        "#slice_from" => "#slice_from",
        "find" => "find",
        "replace" => "replace",
        "lower" => "lower",
        "upper" => "upper",
        "sort" => "sort",
        "sort_by" => "sort_by",
        "reverse" => "reverse",
        "#pad" => "#pad",
        "#fail" => "#fail",
        "append_file" => "append_file",
        "open_lines" => "open_lines",
        "next_line" => "next_line",
        "run" => "run",
        "run_input" => "run_input",
        "tcp_connect" => "tcp_connect",
        "tcp_send" => "tcp_send",
        "tcp_read_line" => "tcp_read_line",
        "tcp_read_all" => "tcp_read_all",
        "tcp_close" => "tcp_close",
        "http" => "http",
        "eprint" => "eprint",
        "exit" => "exit",
        "net" => "net",
        "fake_sys_from" => "fake_sys_from",
        "fake_dir_from" => "fake_dir_from",
        "attempt_from" => "attempt_from",
        "db_open" => "db_open",
        "db_run" => "db_run",
        "web_listen" => "web_listen",
        "web_next" => "web_next",
        "web_reply" => "web_reply",
        "web_file" => "web_file",
        "py_start" => "py_start",
        "pop" => "pop",
        "truncate" => "truncate",
        "checked_add" => "checked_add",
        "checked_sub" => "checked_sub",
        "checked_mul" => "checked_mul",
        "checked_div" => "checked_div",
        "checked_rem" => "checked_rem",
        "checked_neg" => "checked_neg",
        "swap" => "swap",
        "floor" => "floor",
        "ceil" => "ceil",
        "round" => "round",
        "pow" => "pow",
        "exp" => "exp",
        "log" => "log",
        "log2" => "log2",
        "log10" => "log10",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "asin" => "asin",
        "acos" => "acos",
        "atan" => "atan",
        "atan2" => "atan2",
        "hypot" => "hypot",
        "format_float" => "format_float",
        "todo" => "todo",
        "ord" => "ord",
        "now" => "now",
        "seed" => "seed",
        "random" => "random",
        "random_below" => "random_below",
        "par_map" => "par_map",
        "chr" => "chr",
        _ => unreachable!(),
    }
}

fn match_pattern(p: &Pattern, v: &Value, binds: &mut Vec<(String, Value)>) -> bool {
    match (p, v) {
        (Pattern::Wildcard, _) => true,
        (Pattern::Bind(n), v) => {
            binds.push((n.clone(), v.clone()));
            true
        }
        (Pattern::Int(a), Value::Int(b)) => a == b,
        (Pattern::Str(a), Value::Str(b)) => a.as_str() == b.as_ref(),
        (Pattern::Bool(a), Value::Bool(b)) => a == b,
        (Pattern::Ctor(n, subs, _), Value::Ctor(m, fields)) => {
            n.as_str() == m.as_ref() && subs.len() == fields.len() && subs.iter().zip(fields.iter()).all(|(sp, fv)| match_pattern(sp, fv, binds))
        }
        _ => false,
    }
}

fn opt(v: Option<Value>) -> Value {
    match v {
        Some(x) => Value::Ctor("Some".into(), Rc::new(vec![x])),
        None => Value::Ctor("None".into(), Rc::new(vec![])),
    }
}

fn values_eq(a: &Value, b: &Value, sp: Span) -> R<bool> {
    if matches!(a, Value::Ctor(n, _) if n.as_ref() == "#Task") || matches!(b, Value::Ctor(n, _) if n.as_ref() == "#Task") {
        return Err(rt(sp, "tasks can't be compared for equality"));
    }
    Ok(match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Float(x), Value::Float(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Unit, Value::Unit) => true,
        (Value::List(x), Value::List(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            if x.len() != y.len() {
                return Ok(false);
            }
            for (p, q) in x.iter().zip(y.iter()) {
                if !values_eq(p, q, sp)? {
                    return Ok(false);
                }
            }
            true
        }
        (Value::Map(x), Value::Map(y)) | (Value::Set(x), Value::Set(y)) => {
            if Rc::ptr_eq(x, y) {
                return Ok(true);
            }
            let err = std::cell::RefCell::new(None);
            let same = x.same(y, &|p, q| match values_eq(p, q, sp) {
                Ok(b) => b,
                Err(e) => {
                    *err.borrow_mut() = Some(e);
                    false
                }
            });
            if let Some(e) = err.into_inner() {
                return Err(e);
            }
            same
        }
        (Value::Cap(_), _) | (_, Value::Cap(_)) => return Err(rt(sp, "capabilities can't be compared for equality")),
        (Value::Gen(_), _) | (_, Value::Gen(_)) => return Err(rt(sp, "generators can't be compared for equality")),
        (Value::Ctor(n, x), Value::Ctor(m, y)) => {
            if n != m {
                return Ok(false);
            }
            for (p, q) in x.iter().zip(y.iter()) {
                if !values_eq(p, q, sp)? {
                    return Ok(false);
                }
            }
            true
        }
        _ => return Err(rt(sp, "functions can't be compared for equality")),
    })
}

/// A whole-number Float `w` (from `f`) as an Int; an error when it doesn't fit (NaN, inf, huge).
fn float_to_int(w: f64, f: f64, sp: Span) -> R<i64> {
    if !w.is_finite() || w >= 9.2e18 || w <= -9.2e18 {
        return Err(rt(sp, format!("can't convert {} to Int", Value::Float(f).repr())));
    }
    Ok(w as i64)
}

/// `xs` sorted by `keys` (one per element), stably: equal keys keep their order. Comparing a
/// NaN is an error, as `<` is.
pub fn sort_by_keys(xs: &[Value], keys: &[Value], sp: Span) -> R<Vec<Value>> {
    let mut idx: Vec<usize> = (0..xs.len()).collect();
    let mut err = None;
    idx.sort_by(|&i, &j| match compare(&keys[i], &keys[j], sp) {
        Ok(c) => c,
        Err(e) => {
            err.get_or_insert(e);
            std::cmp::Ordering::Equal
        }
    });
    if let Some(e) = err {
        return Err(e);
    }
    Ok(idx.into_iter().map(|i| xs[i].clone()).collect())
}

fn compare(a: &Value, b: &Value, sp: Span) -> R<std::cmp::Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => x.partial_cmp(y).ok_or_else(|| rt(sp, "can't compare NaN")),
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y)),
        // tuples: element by element
        (Value::Ctor(n, xs), Value::Ctor(m, ys)) if n.starts_with("#T") && n == m => {
            for (x, y) in xs.iter().zip(ys.iter()) {
                let c = compare(x, y, sp)?;
                if c != std::cmp::Ordering::Equal {
                    return Ok(c);
                }
            }
            Ok(std::cmp::Ordering::Equal)
        }
        _ => Err(rt(sp, "values are not comparable")),
    }
}

/// `/` on Ints: floor division, rounding toward negative infinity (SPEC 4; Python's `//`).
/// `None` on overflow (`MIN / -1`); the caller has ruled out division by zero.
pub fn floor_div(a: i64, b: i64) -> Option<i64> {
    let (q, r) = (a.checked_div(b)?, a.checked_rem(b)?);
    Some(if r != 0 && (r < 0) != (b < 0) { q - 1 } else { q })
}

/// `%` on Ints: the remainder matching floor division, with the sign of the divisor.
pub fn floor_mod(a: i64, b: i64) -> Option<i64> {
    let r = a.checked_rem(b)?;
    Some(if r != 0 && (r < 0) != (b < 0) { r + b } else { r })
}

/// `%` on Floats: the same rule, the sign of the divisor (Python's `%`).
pub fn float_mod(a: f64, b: f64) -> f64 {
    let r = a % b;
    if r != 0.0 && (r < 0.0) != (b < 0.0) { r + b } else { r }
}

pub fn binop_value(op: BinOp, l: Value, r: Value, sp: Span) -> Result<Value, Error> {
    binop(op, l, r, sp).map_err(Error::from)
}

fn binop(op: BinOp, l: Value, r: Value, sp: Span) -> R<Value> {
    use BinOp::*;
    if op == In {
        return Ok(call_builtin("#in", &[l, r], sp)?);
    }
    let op = if op == FloorDiv { Div } else { op }; // (only Ints get here: types.rs)
    let overflow = || rt(sp, "integer overflow (Trine Ints never silently wrap)");
    Ok(match (op, &l, &r) {
        (Add, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_add(*b).ok_or_else(overflow)?),
        (Sub, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_sub(*b).ok_or_else(overflow)?),
        (Mul, Value::Int(a), Value::Int(b)) => Value::Int(a.checked_mul(*b).ok_or_else(overflow)?),
        (Div, Value::Int(_), Value::Int(0)) | (Mod, Value::Int(_), Value::Int(0)) => return Err(rt(sp, "division by zero")),
        (Div, Value::Int(a), Value::Int(b)) => Value::Int(floor_div(*a, *b).ok_or_else(overflow)?),
        (Mod, Value::Int(a), Value::Int(b)) => Value::Int(floor_mod(*a, *b).ok_or_else(overflow)?),
        (Add, Value::Float(a), Value::Float(b)) => Value::Float(a + b),
        (Sub, Value::Float(a), Value::Float(b)) => Value::Float(a - b),
        (Mul, Value::Float(a), Value::Float(b)) => Value::Float(a * b),
        (Div, Value::Float(a), Value::Float(b)) => Value::Float(a / b),
        (Mod, Value::Float(a), Value::Float(b)) => Value::Float(float_mod(*a, *b)),
        (Add, Value::List(a), Value::List(b)) => {
            let mut v = Vec::with_capacity(a.len() + b.len());
            v.extend(a.iter().cloned());
            v.extend(b.iter().cloned());
            Value::List(Rc::new(v))
        }
        (Add, Value::Str(a), Value::Str(b)) => {
            bump(|s| s.allocations += 1);
            Value::Str(format!("{}{}", a, b).into())
        }
        (Eq, a, b) => Value::Bool(values_eq(a, b, sp)?),
        (Ne, a, b) => Value::Bool(!values_eq(a, b, sp)?),
        (Lt, a, b) => Value::Bool(compare(a, b, sp)? == std::cmp::Ordering::Less),
        (Le, a, b) => Value::Bool(compare(a, b, sp)? != std::cmp::Ordering::Greater),
        (Gt, a, b) => Value::Bool(compare(a, b, sp)? == std::cmp::Ordering::Greater),
        (Ge, a, b) => Value::Bool(compare(a, b, sp)? != std::cmp::Ordering::Less),
        _ => return Err(rt(sp, format!("unsupported operands {} and {}", l.repr(), r.repr()))),
    })
}

pub fn reset_stats() {
    STATS.with(|s| *s.borrow_mut() = Stats::default());
}
