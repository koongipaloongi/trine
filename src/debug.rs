//! The debugger's core (docs/DEBUGGING.md): pause a program on a line, look at its variables,
//! step through it.
//!
//! The interpreter calls `Debug::before` before each statement (`Interp::block`) and `enter` /
//! `leave` around each call. `Debug` keeps every caller's variables, decides whether to pause, and
//! hands a `View` of the program to a front end (`Front`): the terminal, an editor or a test.
//! Without a debugger the interpreter only tests an `Option`.
//!
//! What counts as a place to stop is a **line of a function**. Lowering turns one written statement
//! into several (loops, `sum`, patterns, contracts), all on its line, so a second statement on the
//! line where a function already stopped isn't a new stop, unless it is the same statement again
//! (a loop's body). Lines of contracts and of the library are never stopped on.

use crate::ast::*;
use crate::error::Error;
use crate::interp::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

type Scopes = Vec<HashMap<String, Value>>;

/// What the program does next
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    Continue,
    /// to the next line of this function (or of its caller, at its end)
    Over,
    /// to the next line, in whichever function it is
    Into,
    /// to the caller
    Out,
    /// end the program
    Stop,
}

/// Why the program is paused
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    Entry,
    Step,
    Breakpoint,
    /// at a breakpoint whose condition couldn't be worked out, and why
    Condition(String),
    /// asked to, while it ran
    Pause,
    Failed(String),
}

/// A call in progress. `scopes`: its variables (the innermost call's are in the interpreter).
pub struct Frame {
    function: String,
    /// where it is now
    at: Span,
    scopes: Scopes,
    /// the last line it stopped on (or could have), and the statement
    last: Option<(u32, Vec<usize>)>,
    /// a call the compiler added
    hidden: bool,
}

pub struct Break {
    pub id: usize,
    /// absolute (a module's lines are offset, see modules.rs)
    pub line: u32,
    condition: Option<(String, Expr)>,
}

/// What a front end can change while the program is paused or runs
pub struct Control {
    pub breaks: Vec<Break>,
    next_id: usize,
    /// every line that can be stopped on, absolute
    lines: BTreeSet<u32>,
    main: String,
}

pub trait Front {
    /// The program is paused: look, and say how to go on
    fn paused(&mut self, why: &Why, view: &View, control: &mut Control) -> Next;
    /// Called now and then while the program runs. True: pause now.
    fn poll(&mut self, _control: &mut Control) -> bool {
        false
    }
}

enum Mode {
    Entry,
    Run,
    Into,
    /// pause when at most this many calls are in progress
    Down(usize),
}

pub struct Debug {
    front: Box<dyn Front>,
    control: Control,
    frames: Vec<Frame>,
    mode: Mode,
    /// lines of contracts, which look like code of the function
    contracts: HashSet<u32>,
    names: HashMap<String, Vec<String>>,
    count: u32,
    failed: bool,
}

/// The paused program. Frame 0 is the innermost call.
pub struct View<'a> {
    frames: Vec<(&'a Frame, &'a Scopes)>,
    names: &'a HashMap<String, Vec<String>>,
}

/// (file, line in it) of an absolute line
pub fn place(line: u32, main: &str) -> (String, u32) {
    match crate::modules::locate(line) {
        Some((p, _, l)) => (p, l),
        None => (main.to_string(), line),
    }
}

fn in_library(line: u32) -> bool {
    line >= crate::modules::LINE_BASE && crate::modules::locate(line).map_or(true, |(p, _, _)| p.starts_with('<'))
}

/// A name the program wrote (not one the compiler made)
fn written(n: &str) -> bool {
    !n.contains(|c| matches!(c, '#' | '$' | '@' | '.'))
}

/// Where an expression starts. (Its own span is where its operator or argument list is.)
fn start(e: &Expr) -> Span {
    let first = match &e.kind {
        ExprKind::Binary(_, x, _) | ExprKind::Index(x, _) | ExprKind::Try(x) | ExprKind::Field(x, _) | ExprKind::With(x, _) => Some(start(x)),
        ExprKind::Call(f, args) => match &f.kind {
            ExprKind::Var(n) if n.starts_with('#') => None,
            // a method call `x.f(y)` is the call `f(x, y)`
            _ => std::iter::once(start(f)).chain(args.first().map(start)).min_by_key(|s| (s.line, s.col)),
        },
        _ => None,
    };
    first.filter(|s| s.line > 0 && (s.line, s.col) < (e.span.line, e.span.col)).unwrap_or(e.span)
}

/// Where a statement starts, if the program wrote it
fn stop_at(s: &Stmt) -> Option<Span> {
    let at = match s {
        Stmt::Let { name, span, .. } => {
            if !written(name) {
                return None;
            }
            *span
        }
        Stmt::Assign { target, span, .. } => {
            if !written(target) {
                return None;
            }
            *span
        }
        Stmt::While { span, .. } | Stmt::For { span, .. } | Stmt::Return { span, .. } | Stmt::Break { span } | Stmt::Continue { span } => *span,
        Stmt::Expr(e) => {
            if crate::contracts::as_marker(s).is_some() {
                return None;
            }
            start(e)
        }
    };
    (at.line > 0).then_some(at)
}

fn block_lines(b: &Block, out: &mut BTreeSet<u32>) {
    for s in b {
        out.extend(stop_at(s).map(|s| s.line));
        match s {
            Stmt::Let { value, .. } => expr_lines(value, out),
            Stmt::Assign { index, value, .. } => {
                index.iter().for_each(|i| expr_lines(i, out));
                expr_lines(value, out);
            }
            Stmt::While { cond, body, .. } => {
                expr_lines(cond, out);
                block_lines(body, out);
            }
            Stmt::For { iter, body, .. } => {
                expr_lines(iter, out);
                block_lines(body, out);
            }
            Stmt::Return { value: Some(v), .. } => expr_lines(v, out),
            Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(_) if crate::contracts::as_marker(s).is_some() => {}
            Stmt::Expr(e) => expr_lines(e, out),
        }
    }
}

/// The lines of the statements inside an expression
fn expr_lines(e: &Expr, out: &mut BTreeSet<u32>) {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Var(_) => {}
        ExprKind::List(xs) => xs.iter().for_each(|x| expr_lines(x, out)),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
            expr_lines(a, out);
            expr_lines(b, out);
        }
        ExprKind::Unary(_, x) | ExprKind::Try(x) | ExprKind::Field(x, _) => expr_lines(x, out),
        ExprKind::Call(f, args) => {
            expr_lines(f, out);
            args.iter().for_each(|x| expr_lines(x, out));
        }
        ExprKind::CallNamed(f, args) => {
            expr_lines(f, out);
            args.iter().for_each(|(_, x)| expr_lines(x, out));
        }
        ExprKind::With(x, fs) => {
            expr_lines(x, out);
            fs.iter().for_each(|(_, x)| expr_lines(x, out));
        }
        ExprKind::Map(kv) => kv.iter().for_each(|(k, v)| {
            expr_lines(k, out);
            expr_lines(v, out);
        }),
        ExprKind::If(branches, els) => {
            for (c, b) in branches {
                expr_lines(c, out);
                block_lines(b, out);
            }
            els.iter().for_each(|b| block_lines(b, out));
        }
        ExprKind::Match(x, arms) => {
            expr_lines(x, out);
            arms.iter().for_each(|a| block_lines(&a.body, out));
        }
        ExprKind::Lambda(_, body) => {
            out.insert(start(body).line);
            expr_lines(body, out);
        }
    }
}

impl Break {
    pub fn condition(&self) -> Option<&str> {
        self.condition.as_ref().map(|(text, _)| text.as_str())
    }
}

impl Control {
    /// Pause at `line` of `file` (None: the main file), or at the next line that runs something.
    /// Gives the breakpoint's number and where it is.
    pub fn add(&mut self, file: Option<&str>, line: u32, condition: Option<&str>) -> Result<(usize, String, u32), String> {
        let base = match file {
            None => 0,
            Some(f) => self.file(f)?,
        };
        let condition = match condition {
            None => None,
            Some(c) => Some((c.to_string(), parse(c)?)),
        };
        let abs = base + line.min(crate::modules::LINE_BASE - 1);
        let Some(&at) = self.lines.range(abs..base + crate::modules::LINE_BASE).next() else {
            return Err(format!("nothing runs at or after line {} of {}", line, place(base + 1, &self.main).0));
        };
        self.next_id += 1;
        self.breaks.push(Break { id: self.next_id, line: at, condition });
        let (file, line) = place(at, &self.main);
        Ok((self.next_id, file, line))
    }

    /// The first line's offset of a file of the program, named by its path or the end of it
    fn file(&self, name: &str) -> Result<u32, String> {
        let same = |p: &str| {
            let full = |x: &str| crate::modules::canonical(std::path::Path::new(x));
            std::path::Path::new(p).ends_with(name) || full(p) == full(name)
        };
        if same(&self.main) {
            return Ok(0);
        }
        let k = crate::modules::sources().iter().position(|(p, _)| !p.starts_with('<') && same(p));
        k.map(|k| (k as u32 + 1) * crate::modules::LINE_BASE).ok_or_else(|| format!("no file `{}` in this program", name))
    }

    /// Does a breakpoint pause here?
    pub fn hit(&self, line: u32, view: &View) -> Option<Why> {
        self.breaks.iter().filter(|b| b.line == line).find_map(|b| match &b.condition {
            None => Some(Why::Breakpoint),
            Some((text, c)) => match view.value(0, c) {
                Ok(Value::Bool(false)) => None,
                Ok(Value::Bool(true)) => Some(Why::Breakpoint),
                Ok(v) => Some(Why::Condition(format!("`{}` is {}, not true or false", text, short(&v, 60)))),
                Err(m) => Some(Why::Condition(format!("can't work out `{}`: {}", text, m))),
            },
        })
    }

    /// Remove every breakpoint of a file (an editor sends a file's breakpoints all together)
    pub fn clear(&mut self, file: &str) {
        if let Ok(base) = self.file(file) {
            self.breaks.retain(|b| b.line / crate::modules::LINE_BASE * crate::modules::LINE_BASE != base);
        }
    }

    pub fn main(&self) -> &str {
        &self.main
    }
}

fn parse(src: &str) -> Result<Expr, String> {
    let toks = crate::lexer::lex(src).map_err(|e| e.msg)?;
    crate::parser::parse_expr_only(toks).map_err(|e| e.msg)
}

impl Debug {
    /// `path`: the main file, as written
    pub fn new(prog: &Program, path: &str, front: Box<dyn Front>) -> Debug {
        let (mut lines, mut contracts, mut names) = (BTreeSet::new(), HashSet::new(), HashMap::new());
        for it in &prog.items {
            match it {
                Item::Fn(f) if matches!(f.origin, FnOrigin::User | FnOrigin::Impl { .. }) => {
                    contracts.extend(f.contracts.iter().map(|c| c.span.line));
                    if !in_library(f.span.line) {
                        block_lines(&f.body, &mut lines);
                    }
                }
                Item::Type(t) => names.extend(t.variants.iter().map(|v| (v.name.clone(), v.names.clone()))),
                _ => {}
            }
        }
        lines.retain(|l| *l > 0 && !contracts.contains(l));
        let control = Control { breaks: vec![], next_id: 0, lines, main: path.to_string() };
        Debug { front, control, frames: vec![], mode: Mode::Entry, contracts, names, count: 0, failed: false }
    }

    pub fn control(&mut self) -> &mut Control {
        &mut self.control
    }

    /// A call starts: the caller's variables are kept here until `leave`
    pub fn enter(&mut self, function: &str, hidden: bool, at: Span, callers: Scopes) {
        if let Some(f) = self.frames.last_mut() {
            f.scopes = callers;
        }
        self.frames.push(Frame { function: function.to_string(), at, scopes: vec![], last: None, hidden });
    }

    /// The call is over: the caller's variables
    pub fn leave(&mut self) -> Scopes {
        self.frames.pop();
        self.frames.last_mut().map(|f| std::mem::take(&mut f.scopes)).unwrap_or_default()
    }

    /// A generator gives a value to the loop that runs it: its frame is set aside (with its
    /// variables) while the loop's body runs in the loop's own frame, whose variables these are
    pub fn set_aside(&mut self, scopes: Scopes) -> (Frame, Scopes) {
        let mut f = self.frames.pop().expect("a generator's frame");
        f.scopes = scopes;
        (f, self.frames.last_mut().map(|f| std::mem::take(&mut f.scopes)).unwrap_or_default())
    }

    /// ... and goes on: `scopes` are the loop's, and the generator's come back
    pub fn resume(&mut self, mut f: Frame, scopes: Scopes) -> Scopes {
        let mine = std::mem::take(&mut f.scopes);
        if let Some(l) = self.frames.last_mut() {
            l.scopes = scopes;
        }
        self.frames.push(f);
        mine
    }

    /// Before a statement. Err: the program is to end.
    pub fn before(&mut self, s: &Stmt, scopes: &Scopes) -> Result<(), Error> {
        match stop_at(s) {
            Some(at) => self.stop(at, s as *const Stmt as usize, scopes),
            None => Ok(()),
        }
    }

    /// Before the body of a lambda, which is an expression
    pub fn before_expr(&mut self, e: &Expr, scopes: &Scopes) -> Result<(), Error> {
        self.stop(start(e), e as *const Expr as usize, scopes)
    }

    fn stop(&mut self, at: Span, id: usize, scopes: &Scopes) -> Result<(), Error> {
        self.count = self.count.wrapping_add(1);
        let asked = self.count & 255 == 0 && self.front.poll(&mut self.control);
        if !self.control.lines.contains(&at.line) {
            // (a pause asked for in a hidden line happens at the next one that can be seen)
            if asked {
                self.mode = Mode::Into;
            }
            return Ok(());
        }
        let depth = self.frames.len();
        let Some(f) = self.frames.last_mut() else { return Ok(()) };
        f.at = at;
        // one stop for all that is on a line, until a statement comes round again (a loop's next pass)
        if let Some((line, seen)) = &mut f.last {
            if *line == at.line && !seen.contains(&id) && !asked {
                seen.push(id);
                return Ok(());
            }
        }
        f.last = Some((at.line, vec![id]));
        let mut why = match self.mode {
            Mode::Entry => Some(Why::Entry),
            Mode::Into => Some(Why::Step),
            Mode::Down(n) if depth <= n => Some(Why::Step),
            _ => None,
        };
        if asked {
            why = Some(Why::Pause);
        }
        if self.control.breaks.iter().any(|b| b.line == at.line) {
            why = self.control.hit(at.line, &view(&self.frames, scopes, &self.names)).or(why);
        }
        match why {
            Some(w) => self.pause(w, scopes),
            None => Ok(()),
        }
    }

    fn pause(&mut self, why: Why, scopes: &Scopes) -> Result<(), Error> {
        let depth = self.frames.len();
        crate::interp::pause_clock();
        let next = self.front.paused(&why, &view(&self.frames, scopes, &self.names), &mut self.control);
        crate::interp::resume_clock();
        self.mode = match next {
            Next::Continue => Mode::Run,
            Next::Into => Mode::Into,
            Next::Over => Mode::Down(depth),
            Next::Out => Mode::Down(depth - 1),
            Next::Stop => return Err(Error::new(Span::default(), format!("{}0", crate::interp::EXIT))),
        };
        Ok(())
    }

    /// The program goes on after a failure (a web app does), so the next one is worth a pause too
    pub fn survived(&mut self) {
        self.failed = false;
    }

    /// The program failed: pause once, where it happened, with every call still there
    pub fn failed(&mut self, e: &Error, scopes: &Scopes) -> Result<(), Error> {
        if self.failed || e.msg.starts_with(crate::interp::EXIT) || e.msg == crate::interp::TIER_UP {
            return Ok(());
        }
        self.failed = true;
        if let Some(f) = self.frames.last_mut() {
            if e.span.line > 0 {
                f.at = e.span;
            }
        }
        // (however the front end goes on, the program ends with its own error, unless it survives it)
        let _ = self.pause(Why::Failed(e.msg.clone()), scopes);
        Ok(())
    }
}

fn view<'a>(frames: &'a [Frame], scopes: &'a Scopes, names: &'a HashMap<String, Vec<String>>) -> View<'a> {
    let top = frames.len().saturating_sub(1);
    let frames = frames.iter().enumerate().rev().filter(|(_, f)| !f.hidden).map(|(i, f)| (f, if i == top { scopes } else { &f.scopes })).collect();
    View { frames, names }
}

impl View<'_> {
    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    /// (function, absolute position) of a call in progress
    pub fn frame(&self, i: usize) -> (String, Span) {
        let f = self.frames[i].0;
        (crate::hygiene::shown(f.function.split('@').next().unwrap_or("")).to_string(), f.at)
    }

    /// The variables of a call, the innermost scope first, by name in each; one that is hidden by
    /// another of the same name is left out
    pub fn vars(&self, i: usize) -> Vec<(String, Value)> {
        let mut seen = HashSet::new();
        let mut out = vec![];
        for s in self.frames.get(i).map(|f| f.1).into_iter().flatten().rev() {
            let mut names: Vec<&String> = s.keys().filter(|n| written(n)).collect();
            names.sort();
            for n in names {
                let shown = crate::hygiene::shown(n);
                if seen.insert(shown.to_string()) {
                    out.push((shown.to_string(), s[n].clone()));
                }
            }
        }
        out
    }

    /// What an expression is in a call. Only reads: it can't call a function of the program.
    pub fn eval(&self, i: usize, src: &str) -> Result<Value, String> {
        self.value(i, &parse(src)?)
    }

    fn value(&self, i: usize, e: &Expr) -> Result<Value, String> {
        let bool_of = |e: &Expr| match self.value(i, e)? {
            Value::Bool(b) => Ok(b),
            v => Err(format!("{} is not true or false", short(&v, 60))),
        };
        match &e.kind {
            ExprKind::Int(n) => Ok(Value::Int(*n)),
            ExprKind::Float(x) => Ok(Value::Float(*x)),
            ExprKind::Str(s) => Ok(Value::Str(s.as_str().into())),
            ExprKind::Bool(b) => Ok(Value::Bool(*b)),
            ExprKind::Unit => Ok(Value::Unit),
            ExprKind::Var(n) => {
                let renamed = format!("{}'", n);
                let scopes = self.frames.get(i).map(|f| f.1).into_iter().flatten().rev();
                if let Some(v) = scopes.filter_map(|s| s.get(n).or_else(|| s.get(&renamed))).next() {
                    return Ok(v.clone());
                }
                match self.names.contains_key(n) && self.names[n].is_empty() && n.starts_with(char::is_uppercase) {
                    true => Ok(Value::Ctor(n.as_str().into(), Default::default())),
                    false => Err(format!("no variable `{}` here", n)),
                }
            }
            ExprKind::Unary(UnOp::Not, x) => Ok(Value::Bool(!bool_of(x)?)),
            ExprKind::Unary(UnOp::Neg, x) => match self.value(i, x)? {
                Value::Int(n) => n.checked_neg().map(Value::Int).ok_or_else(|| "integer overflow".into()),
                Value::Float(x) => Ok(Value::Float(-x)),
                v => Err(format!("{} is not a number", short(&v, 60))),
            },
            ExprKind::Binary(BinOp::And, a, b) => Ok(Value::Bool(bool_of(a)? && bool_of(b)?)),
            ExprKind::Binary(BinOp::Or, a, b) => Ok(Value::Bool(bool_of(a)? || bool_of(b)?)),
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.value(i, a)?, self.value(i, b)?);
                let op = match (op, &a, &b) {
                    (BinOp::FloorDiv, Value::Int(_), Value::Int(_)) => BinOp::Div,
                    (BinOp::FloorDiv, ..) => return Err("`//` is for whole numbers".into()),
                    _ => *op,
                };
                crate::interp::binop_value(op, a, b, e.span).map_err(|e| e.msg)
            }
            ExprKind::Index(x, k) => {
                let (x, k) = (self.value(i, x)?, self.value(i, k)?);
                match (&x, &k) {
                    (Value::Map(t), _) => t.get(&k).cloned().ok_or_else(|| format!("key {} is not in the map", short(&k, 60))),
                    (Value::List(xs), Value::Int(n)) => usize::try_from(*n).ok().and_then(|n| xs.get(n)).cloned().ok_or_else(|| format!("index {} is out of bounds for a list of length {}", n, xs.len())),
                    (Value::Ctor(c, xs), Value::Int(n)) if c.starts_with("#T") => usize::try_from(*n).ok().and_then(|n| xs.get(n)).cloned().ok_or_else(|| format!("this tuple has {} parts", xs.len())),
                    (Value::Str(s), Value::Int(n)) => usize::try_from(*n).ok().and_then(|n| s.chars().nth(n)).map(|c| Value::Str(c.to_string().into())).ok_or_else(|| format!("index {} is out of bounds for this string", n)),
                    _ => Err(format!("can't take {} of {}", short(&k, 40), short(&x, 60))),
                }
            }
            ExprKind::Field(x, name) => {
                let v = self.value(i, x)?;
                let Value::Ctor(c, xs) = &v else { return Err(format!("{} has no field `{}`", short(&v, 60), name)) };
                let at = self.names.get(c.as_ref()).and_then(|ns| ns.iter().position(|n| n == name));
                at.and_then(|k| xs.get(k)).cloned().ok_or_else(|| format!("{} has no field `{}`", short(&v, 60), name))
            }
            ExprKind::Call(f, _) if !matches!(&f.kind, ExprKind::Var(n) if n.starts_with("#T")) => Err("the debugger doesn't call functions".into()),
            _ => Err("the debugger can show names, fields, indexes, arithmetic and comparisons".into()),
        }
    }

    /// The parts of a value: a list's elements, a map's entries, a record's fields. At most `max`.
    pub fn children(&self, v: &Value, max: usize) -> Vec<(String, Value)> {
        match v {
            Value::List(xs) => xs.iter().take(max).enumerate().map(|(i, x)| (format!("[{}]", i), x.clone())).collect(),
            Value::Map(t) => t.iter().take(max).map(|(k, v)| (short(k, 60), v.clone())).collect(),
            Value::Set(t) => t.iter().take(max).enumerate().map(|(i, (k, _))| (i.to_string(), k.clone())).collect(),
            Value::Ctor(c, xs) => {
                let names = self.names.get(c.as_ref());
                xs.iter().take(max).enumerate().map(|(i, x)| (names.and_then(|n| n.get(i)).cloned().unwrap_or_else(|| i.to_string()), x.clone())).collect()
            }
            _ => vec![],
        }
    }
}

/// A value as the program would print it inside a list, but no longer than about `max`: it stops
/// writing there, so a list of a million elements costs nothing
pub fn short(v: &Value, max: usize) -> String {
    let mut out = String::new();
    if !write(v, max, &mut out) {
        out.push_str("...");
    }
    out
}

/// False: it was cut
fn write(v: &Value, max: usize, out: &mut String) -> bool {
    if out.len() >= max {
        return false;
    }
    let mut all = |open: &str, items: &mut dyn Iterator<Item = (Option<&Value>, &Value)>, close: &str| {
        out.push_str(open);
        for (i, (k, x)) in items.enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            if let Some(k) = k {
                if !write(k, max, out) {
                    return false;
                }
                out.push_str(": ");
            }
            if !write(x, max, out) {
                return false;
            }
        }
        out.push_str(close);
        true
    };
    match v {
        Value::Str(s) => {
            let part: String = s.chars().take(max - out.len()).collect();
            out.push_str(&format!("{:?}", part));
            part.len() == s.len()
        }
        Value::List(xs) => all("[", &mut xs.iter().map(|x| (None, x)), "]"),
        Value::Ctor(n, _) if n.as_ref() == "#Task" => all("<task>", &mut std::iter::empty(), ""),
        Value::Ctor(n, xs) if n.starts_with("#T") => all("(", &mut xs.iter().map(|x| (None, x)), ")"),
        Value::Ctor(n, xs) if !xs.is_empty() => all(&format!("{}(", n.rsplit('.').next().unwrap_or(n)), &mut xs.iter().map(|x| (None, x)), ")"),
        Value::Map(t) => all("{", &mut t.iter().map(|(k, v)| (Some(k), v)), "}"),
        Value::Set(t) if t.len() > 0 => all("{", &mut t.iter().map(|(k, _)| (None, k)), "}"),
        other => {
            out.push_str(&other.repr());
            true
        }
    }
}

/// Steps into everything and looks at every variable of every call: `tools/conform.py` checks that
/// a program can't tell (TRINE_DEBUG_WALK=1 with `trine debug`). After 100,000 stops it lets the
/// program run on, still under the debugger.
#[derive(Default)]
pub struct Walk(u32);

impl Front for Walk {
    fn paused(&mut self, _: &Why, view: &View, _: &mut Control) -> Next {
        for i in 0..view.depth().min(20) {
            for (_, v) in view.vars(i) {
                std::hint::black_box((short(&v, 60), view.children(&v, 10).len()));
            }
        }
        self.0 += 1;
        if self.0 > 100_000 {
            return Next::Continue;
        }
        Next::Into
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Look = Box<dyn FnMut(&Why, &View)>;

    /// Answers each pause with the next of `steps`, then with `rest`
    struct Script {
        steps: std::collections::VecDeque<Next>,
        rest: Next,
        seen: Rc<RefCell<Vec<String>>>,
        look: Look,
    }

    impl Front for Script {
        fn paused(&mut self, why: &Why, view: &View, _: &mut Control) -> Next {
            let (f, at) = view.frame(0);
            self.seen.borrow_mut().push(format!("{}:{}", f, at.line));
            (self.look)(why, view);
            self.steps.pop_front().unwrap_or(self.rest)
        }
    }

    /// Run `src` with breakpoints: the places it paused at, its output and its error
    fn session(src: &str, breaks: &[(u32, Option<&str>)], steps: &[Next], rest: Next, look: Look) -> (Vec<String>, String, Option<String>) {
        let (_, prog) = crate::modules::load_src("t.tr", src.to_string()).unwrap();
        let checked = crate::types::check(&prog).map_err(|e| e.msg).unwrap();
        let low = crate::records::desugar(&prog, &checked.info);
        let seen = Rc::new(RefCell::new(vec![]));
        let mut d = Debug::new(&prog, "t.tr", Box::new(Script { steps: steps.iter().copied().collect(), rest, seen: seen.clone(), look }));
        for (l, c) in breaks {
            d.control().add(None, *l, *c).unwrap();
        }
        let mut it = crate::interp::Interp::new(&low);
        it.debug(d);
        crate::interp::capture_output(true);
        let r = it.run_main();
        let out = crate::interp::take_output();
        crate::interp::capture_output(false);
        let places = seen.borrow().clone();
        (places, out, r.err().map(|e| e.msg))
    }

    fn trace(src: &str, steps: &[Next], rest: Next) -> String {
        session(src, &[], steps, rest, Box::new(|_, _| ())).0.join(" ")
    }

    /// What `exprs` are at the first pause on `line`
    fn at(src: &str, line: u32, frame: usize, exprs: &[&str]) -> Vec<String> {
        let got = Rc::new(RefCell::new(vec![]));
        let (g, es) = (got.clone(), exprs.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        session(src, &[(line, None)], &[], Next::Continue, Box::new(move |why, v| {
            if *why == Why::Breakpoint && g.borrow().is_empty() {
                *g.borrow_mut() = es.iter().map(|e| v.eval(frame, e).map_or_else(|m| m, |v| short(&v, 200))).collect();
            }
        }));
        let r = got.borrow().clone();
        r
    }

    const CALL: &str = "fn twice(n):\n  let m = n * 2\n  m\n\nfn main():\n  let a = twice(1)\n  print(a)\n";

    #[test]
    fn step_goes_into_a_call_and_over_does_not() {
        assert_eq!(trace(CALL, &[], Next::Into), "main:6 twice:2 twice:3 main:7");
        assert_eq!(trace(CALL, &[], Next::Over), "main:6 main:7");
    }

    #[test]
    fn out_returns_to_the_caller() {
        assert_eq!(trace(CALL, &[Next::Into, Next::Out], Next::Over), "main:6 twice:2 main:7");
    }

    #[test]
    fn recursion_over_stays_in_its_own_call() {
        let src = "fn down(n):\n  if n > 0:\n    down(n - 1)\n  print(n)\n\nfn main():\n  down(2)\n";
        assert_eq!(trace(src, &[Next::Into], Next::Over), "main:7 down:2 down:3 down:4");
    }

    #[test]
    fn over_walks_a_generator_loops_body() {
        let src = "fn three() yields Int:\n  yield 1\n  yield 2\n  yield 3\n\nfn main():\n  for x in three():\n    let y = x\n    print(y)\n  print(0)\n";
        assert_eq!(trace(src, &[], Next::Over), "main:7 main:8 main:9 main:8 main:9 main:8 main:9 main:10");
        assert_eq!(trace(src, &[Next::Into], Next::Into), "main:7 three:2 main:8 main:9 three:3 main:8 main:9 three:4 main:8 main:9 main:10");
    }

    #[test]
    fn a_one_line_loop_body_pauses_every_time() {
        let src = "fn main():\n  for i in range(0, 3):\n    print(i)\n  for s in [\"a\", \"b\"]:\n    print(s)\n";
        assert_eq!(trace(src, &[], Next::Over), "main:2 main:3 main:3 main:3 main:4 main:5 main:5");
        // the whole loop on one line: once for each pass, and an `if` or a match is still one stop
        let src = "fn main():\n  var t = 0\n  for i in range(3): t += i\n  if t > 1: print(t) else: print(0)\n  print(t)\n";
        assert_eq!(trace(src, &[], Next::Over), "main:2 main:3 main:3 main:3 main:4 main:5");
    }

    #[test]
    fn lines_the_compiler_adds_are_not_stopped_on() {
        let src = "type P = P(x: Int, y: Int)\n\nfn half(n: Int) -> Int:\n  requires n > 0\n  ensures result <= n\n  let q = (n, n / 2)\n  q[1]\n\nfn main():\n  let p = P(x: 1, y: 2)\n  let r = p.with(y: half(8))\n  print(r.y)\n";
        assert_eq!(trace(src, &[], Next::Into), "main:10 main:11 half:6 half:7 main:12");
    }

    #[test]
    fn a_lambda_and_a_task_can_be_stepped_into() {
        let src = "fn go(f, n):\n  f(n)\n\nfn job(n: Int) -> Int:\n  n + 1\n\nfn main():\n  print(go(fn(x) => x * 2, 4))\n  let t = spawn(fn() => job(1))\n  print(await(t))\n";
        let t = trace(src, &[], Next::Into);
        assert!(t.starts_with("main:8 go:2 <lambda>:8 main:9") && t.contains("job:5"), "{}", t);
    }

    #[test]
    fn the_program_prints_the_same_and_stop_ends_it() {
        assert_eq!(session(CALL, &[], &[], Next::Into, Box::new(|_, _| ())).1, "2\n");
        let (_, out, err) = session(CALL, &[], &[Next::Stop], Next::Stop, Box::new(|_, _| ()));
        assert_eq!((out.as_str(), err), ("", Some(format!("{}0", crate::interp::EXIT))));
    }

    #[test]
    fn a_breakpoint_moves_to_a_line_that_runs() {
        let src = "fn f(n: Int) -> Int:\n  requires n > 0\n\n  # a note\n  n + 1\n\nfn main():\n  print(f(1))\n";
        for line in 1..=5 {
            let (_, prog) = crate::modules::load_src("t.tr", src.to_string()).unwrap();
            let mut d = Debug::new(&prog, "t.tr", Box::new(Script { steps: Default::default(), rest: Next::Continue, seen: Default::default(), look: Box::new(|_, _| ()) }));
            assert_eq!(d.control().add(None, line, None).unwrap().2, 5);
            assert!(d.control().add(None, 9, None).unwrap_err().contains("nothing runs"));
            assert!(d.control().add(Some("other.tr"), 1, None).unwrap_err().contains("no file `other.tr`"));
            assert!(d.control().add(None, 5, Some("n >")).is_err());
        }
        assert_eq!(session(src, &[(2, None)], &[], Next::Continue, Box::new(|_, _| ())).0, ["main:8", "f:5"]);
    }

    #[test]
    fn a_condition_pauses_only_when_true() {
        let src = "fn main():\n  for i in range(0, 5):\n    print(i)\n";
        let hits = |c| session(src, &[(3, Some(c))], &[], Next::Continue, Box::new(|_, _| ())).0.len() - 1;
        assert_eq!((hits("i == 3"), hits("i > 2 and not (i == 4)"), hits("i < 0"), hits("true")), (1, 1, 0, 5));
    }

    #[test]
    fn a_condition_that_fails_pauses_and_says_why() {
        let whys = Rc::new(RefCell::new(vec![]));
        let w = whys.clone();
        session("fn main():\n  print(1)\n  print(2)\n", &[(3, Some("nope > 1"))], &[], Next::Continue, Box::new(move |why, _| w.borrow_mut().push(why.clone())));
        assert_eq!(whys.borrow()[1], Why::Condition("can't work out `nope > 1`: no variable `nope` here".into()));
    }

    const VALUES: &str = "type Order = Order(id: Int, total: Int)\n\nfn show(o: Order, keys: List[Int]):\n  let x = 1\n  if x == 1:\n    let x = \"in\"\n    print(x)\n  print(o.id + keys[0])\n\nfn main():\n  let p = (1, \"b\")\n  let xs = [5, 6]\n  let m = {\"a\": 1}\n  show(Order(id: 7, total: 9), xs)\n";

    #[test]
    fn variables_by_scope_and_shadowing() {
        let got = Rc::new(RefCell::new(String::new()));
        let g = got.clone();
        session(VALUES, &[(7, None)], &[], Next::Continue, Box::new(move |why, v| {
            if *why == Why::Breakpoint {
                *g.borrow_mut() = v.vars(0).iter().map(|(n, v)| format!("{}={}", n, short(v, 50))).collect::<Vec<_>>().join(" ");
            }
        }));
        assert_eq!(*got.borrow(), "x=\"in\" keys=[5, 6] o=Order(7, 9)");
    }

    #[test]
    fn a_variable_stays_after_its_last_use() {
        assert_eq!(at("fn main():\n  let xs = [1]\n  let ys = push(xs, 2)\n  print(ys)\n", 4, 0, &["xs", "ys"]), ["[1]", "[1, 2]"]);
    }

    #[test]
    fn caller_frames_have_their_own_variables() {
        assert_eq!(at(VALUES, 7, 1, &["p", "p[1]", "xs[0] + 1", "m[\"a\"]", "o"]), ["(1, \"b\")", "\"b\"", "6", "1", "no variable `o` here"]);
    }

    #[test]
    fn fields_and_positions_evaluate() {
        assert_eq!(at(VALUES, 8, 0, &["o.total", "o.total // 2", "o.total > 3 and x == 1", "6 in keys", "-o.id"]), ["9", "4", "true", "true", "-7"]);
    }

    #[test]
    fn errors_are_messages_not_crashes() {
        let got = at(VALUES, 8, 0, &["zz", "keys[9]", "keys[-1]", "1 / 0", "9223372036854775807 + 1", "o.nope", "1 + \"a\"", "o < o", "x and true", "keys[\"a\"]", "3 in x", "1 +"]);
        for (m, want) in got.iter().zip(["no variable", "out of bounds", "out of bounds", "division by zero", "overflow", "no field", "unsupported", "comparable", "not true or false", "can't take", "", ""]) {
            assert!(m.contains(want), "{} / {}", m, want);
        }
        for call in ["show(o, keys)", "len(keys)"] {
            assert_eq!(at(VALUES, 8, 0, &[call]), ["the debugger doesn't call functions"]);
        }
    }

    #[test]
    fn a_million_elements_show_at_once() {
        let v = Value::List(Rc::new((0..1_000_000).map(Value::Int).collect()));
        let long = Value::Str("é".repeat(1_000_000).into());
        let t = std::time::Instant::now();
        let (a, b) = (short(&v, 180), short(&long, 180));
        assert!(t.elapsed().as_millis() < 50 && a.chars().count() <= 200 && b.chars().count() <= 200, "{} {}", a, b);
        assert!(a.starts_with("[0, 1, ") && a.ends_with("..."), "{}", a);
        assert_eq!(short(&Value::List(Rc::new(vec![Value::Int(1), Value::Str("a".into())])), 180), "[1, \"a\"]");
    }

    #[test]
    fn a_failure_pauses_once_with_its_variables() {
        let got = Rc::new(RefCell::new(vec![]));
        let g = got.clone();
        let src = "fn part(n):\n  10 / n\n\nfn main():\n  let k = 3\n  print(part(k - 3))\n";
        let (_, _, err) = session(src, &[], &[], Next::Continue, Box::new(move |why, v| {
            if let Why::Failed(m) = why {
                g.borrow_mut().push(format!("{} {:?} n={} k={}", m, v.frame(0).1.line, short(&v.eval(0, "n").unwrap(), 9), short(&v.eval(1, "k").unwrap(), 9)));
            }
        }));
        assert_eq!(*got.borrow(), ["division by zero 2 n=0 k=3"]);
        assert_eq!(err.as_deref(), Some("division by zero"));
    }
}
