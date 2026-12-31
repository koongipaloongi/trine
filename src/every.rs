//! Every mistake in a program, not only the first.
//!
//! The checker stops at the first type error. To find the next one, the expression at fault is
//! replaced by a hole, a value that fits any type (`HOLE`), and the program is checked again. A
//! hole only takes requirements away, and with fewer requirements no new conflict can appear: what
//! is still wrong was wrong before. The exception is a type that can no longer be told, so once
//! there is a hole, errors asking for an annotation are left out (they come back if they're real).
//! What a hole can't stand for is taken out whole, with everything that uses it: a function's
//! signature (its body goes too), a type, a trait or an impl.
//!
//! Syntax errors are found by parsing each top-level definition on its own.

use crate::ast::*;
use crate::error::Error;
use crate::modules::LINE_BASE;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// a variable of any type (no program can write this name)
pub const HOLE: &str = "#hole";

/// More than this helps nobody: the rest shows once these are fixed.
const MOST: usize = 20;

fn hole(span: Span) -> Expr {
    Expr { kind: ExprKind::Var(HOLE.into()), span }
}

fn same(a: Span, b: Span) -> bool {
    a.line == b.line && a.col == b.col
}

/// Every type error of `prog`, by position, given the first. `again` checks a changed program;
/// it isn't started when one as long as the `last` check would end after `limit`.
pub fn type_errors(prog: &Program, first: Error, limit: Duration, mut last: Duration, again: &dyn Fn(&Program) -> Option<Error>) -> Vec<Error> {
    if last > limit {
        return vec![first];
    }
    let start = Instant::now();
    let mut p = prog.clone();
    let mut found: Vec<Error> = Vec::new();
    // unknown names already reported, by function: using one again is the same mistake
    let mut unknown: HashSet<(usize, String)> = HashSet::new();
    let mut hollow: HashSet<String> = HashSet::new();
    let mut next = Some(first);
    // (each round takes something out of the program; the bound is for a mistake in that)
    for _ in 0..200 {
        let Some(e) = next.take() else { break };
        let at = place(&p, e.span);
        let again_unknown = e.msg.starts_with("unknown name `") && !unknown.insert((at.unwrap_or(usize::MAX), e.msg.clone()));
        // one line, one mistake: `[(1, 2), (3, 4)]` against a pair of Strs disagrees four times.
        // Names that don't exist are each their own
        let name = |e: &Error| e.msg.starts_with("unknown name `");
        let seen = found.iter().any(|f| same(f.span, e.span) || f.span.line == e.span.line && !(name(f) && name(&e)));
        if !again_unknown && !seen && (found.is_empty() || !undecided(&e)) {
            found.push(e.clone());
        }
        if found.len() >= MOST || start.elapsed() + last > limit || !take_out(&mut p, at, e.span, &mut hollow) {
            break;
        }
        let t = Instant::now();
        next = again(&p);
        last = t.elapsed();
    }
    // the main file first, then the modules, each from the top
    found.sort_by_key(|e| (e.span.line, e.span.col));
    found
}

/// An error that a hole can cause: a type isn't known where it has to be, or is one the program
/// doesn't have yet.
fn undecided(e: &Error) -> bool {
    matches!(crate::fixes::code(e), "ambiguous-field" | "ambiguous-collection") || ["no type has a field", "can't tell", "annotation", "annotate", "isn't known", "ambiguous", "must be known"].iter().any(|w| e.msg.contains(w))
}

/// The item an error is in.
fn place(p: &Program, sp: Span) -> Option<usize> {
    let mut best: Option<(Span, usize)> = None;
    for (i, it) in p.items.iter().enumerate() {
        let s = match it {
            Item::Fn(f) if matches!(f.origin, FnOrigin::Dispatch { .. }) => continue,
            Item::Fn(f) => f.span,
            Item::Type(t) => t.span,
            Item::Trait(t) => t.span,
            Item::Impl(t) => t.span,
        };
        // the last one starting at or before the error, in the same file
        if s.line / LINE_BASE == sp.line / LINE_BASE && (s.line, s.col) <= (sp.line, sp.col) && best.map_or(true, |(b, _)| (b.line, b.col) <= (s.line, s.col)) {
            best = Some((s, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Take what's at `sp` out of the program. False: there is nothing left to take.
fn take_out(p: &mut Program, at: Option<usize>, sp: Span, hollow: &mut HashSet<String>) -> bool {
    let Some(at) = at else { return false };
    if let Item::Fn(f) = &mut p.items[at] {
        if !same(f.span, sp) && cut(&mut f.body, sp) {
            return true;
        }
        if hollow.insert(f.name.clone()) {
            empty(f);
            return true;
        }
    }
    let gone = p.items.remove(at);
    let mut names = names_of(&gone);
    if let Item::Impl(t) = &gone {
        drop_methods(p, t);
    }
    // whatever uses what's gone can't be judged
    while let Some(n) = names.pop() {
        let quoted = format!("{:?}", n);
        let mut i = 0;
        while i < p.items.len() {
            if !format!("{:?}", p.items[i]).contains(&quoted) {
                i += 1;
                continue;
            }
            match &mut p.items[i] {
                Item::Fn(f) if !matches!(f.origin, FnOrigin::Dispatch { .. }) => {
                    hollow.insert(f.name.clone());
                    empty(f);
                    i += 1;
                }
                Item::Fn(_) => {
                    p.items.remove(i);
                }
                _ => {
                    let it = p.items.remove(i);
                    if let Item::Impl(t) = &it {
                        drop_methods(p, t);
                    }
                    names.extend(names_of(&it));
                    i = 0;
                }
            }
        }
    }
    true
}

/// The names that go with an item.
fn names_of(it: &Item) -> Vec<String> {
    match it {
        Item::Fn(f) => vec![f.name.clone()],
        Item::Type(t) => std::iter::once(t.name.clone()).chain(t.variants.iter().map(|v| v.name.clone())).collect(),
        Item::Trait(t) => std::iter::once(t.name.clone()).chain(t.methods.iter().map(|m| m.name.clone())).collect(),
        Item::Impl(t) => t.methods.iter().map(|m| m.0.clone()).chain(std::iter::once(t.trait_name.clone())).collect(),
    }
}

/// An impl's methods are functions of their own.
fn drop_methods(p: &mut Program, t: &ImplDef) {
    let TypeExpr::Named(of, _) = &t.ty else { return };
    p.items.retain(|it| !matches!(it, Item::Fn(f) if matches!(&f.origin, FnOrigin::Impl { trait_name, head } if *trait_name == t.trait_name && head == of)));
}

/// A function about which nothing is known but how many parameters it takes.
fn empty(f: &mut FnDef) {
    f.params.iter_mut().for_each(|q| q.ty = None);
    f.ret = None;
    f.yields = None;
    f.where_.clear();
    f.contracts.clear();
    f.body = vec![Stmt::Expr(hole(f.span))];
}

/// Put a hole at `sp`: the expression there, else the statement's. False: nothing is there (or a
/// hole already is).
fn cut(b: &mut Block, sp: Span) -> bool {
    // outermost first, so a call goes with its function's name
    fn expr(e: &mut Expr, sp: Span) -> bool {
        if same(e.span, sp) {
            let new = !matches!(&e.kind, ExprKind::Var(n) if n == HOLE);
            *e = hole(sp);
            return new;
        }
        if let ExprKind::Match(_, arms) = &e.kind {
            if arms.iter().any(|a| same(a.span, sp) || pattern(&a.pattern, sp)) {
                let at = e.span;
                *e = hole(at);
                return true;
            }
        }
        // what a tuple's part is depends on the number itself, so it goes with its index
        if matches!(&e.kind, ExprKind::Index(_, i) if same(i.span, sp)) {
            *e = hole(e.span);
            return true;
        }
        let mut hit = false;
        match &mut e.kind {
            ExprKind::If(arms, els) => {
                for (c, b) in arms {
                    hit |= expr(c, sp);
                    hit |= cut(b, sp);
                }
                if let Some(b) = els {
                    hit |= cut(b, sp);
                }
            }
            ExprKind::Match(x, arms) => {
                hit |= expr(x, sp);
                for a in arms {
                    hit |= cut(&mut a.body, sp);
                }
            }
            ExprKind::List(xs) => xs.iter_mut().for_each(|x| hit |= expr(x, sp)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                hit |= expr(a, sp);
                hit |= expr(b, sp);
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) | ExprKind::Lambda(_, a) => hit |= expr(a, sp),
            ExprKind::Call(g, xs) => {
                hit |= expr(g, sp);
                xs.iter_mut().for_each(|x| hit |= expr(x, sp));
            }
            ExprKind::CallNamed(g, xs) => {
                hit |= expr(g, sp);
                xs.iter_mut().for_each(|(_, x)| hit |= expr(x, sp));
            }
            ExprKind::With(a, xs) => {
                hit |= expr(a, sp);
                xs.iter_mut().for_each(|(_, x)| hit |= expr(x, sp));
            }
            ExprKind::Map(kvs) => {
                for (k, v) in kvs {
                    hit |= expr(k, sp);
                    hit |= expr(v, sp);
                }
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Var(_) => {}
        }
        hit
    }
    fn pattern(p: &Pattern, sp: Span) -> bool {
        match p {
            Pattern::Ctor(_, ps, s) | Pattern::List(ps, _, s) => same(*s, sp) || ps.iter().any(|q| pattern(q, sp)),
            Pattern::CtorNamed(_, ps, s) => same(*s, sp) || ps.iter().any(|(_, q)| pattern(q, sp)),
            _ => false,
        }
    }
    let mut hit = false;
    for s in b.iter_mut() {
        let here = same(crate::types::stmt_span(s), sp);
        let inner = match s {
            Stmt::Let { value, .. } => expr(value, sp),
            Stmt::Assign { index, value, .. } => {
                let i = index.as_mut().map_or(false, |i| expr(i, sp));
                expr(value, sp) || i
            }
            Stmt::While { cond, body, .. } => {
                let c = expr(cond, sp);
                cut(body, sp) || c
            }
            Stmt::For { iter, body, .. } => {
                let c = expr(iter, sp);
                cut(body, sp) || c
            }
            Stmt::Return { value: Some(v), .. } => expr(v, sp),
            Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } => false,
            Stmt::Expr(e) => expr(e, sp),
        };
        hit |= inner;
        if inner || !here {
            continue;
        }
        // the statement itself: a `let` keeps its name, anything else goes
        match s {
            Stmt::Let { value, ty, .. } if ty.is_some() || !same(value.span, sp) => {
                *ty = None;
                *value = hole(sp);
                hit = true;
            }
            Stmt::Let { .. } | Stmt::Expr(_) => {}
            other => {
                *other = Stmt::Expr(hole(sp));
                hit = true;
            }
        }
    }
    hit
}

/// What a line that starts a definition starts with
const STARTS: [&str; 9] = ["fn ", "pub ", "type ", "trait ", "impl ", "test ", "const ", "async ", "import "];

/// Every syntax error of a file, given the first.
pub fn syntax_errors(src: &str, first: Error) -> Vec<Error> {
    let lines: Vec<&str> = src.lines().collect();
    let starts: Vec<usize> = (0..lines.len()).filter(|&i| STARTS.iter().any(|s| lines[i].starts_with(s))).collect();
    let mut found = vec![first];
    let line = found[0].span.line as usize;
    for (k, &i) in starts.iter().enumerate() {
        // the definitions before the error were read; the one it's in has been reported
        if i < line {
            continue;
        }
        let part = lines[i..starts.get(k + 1).copied().unwrap_or(lines.len())].join("\n") + "\n";
        let r = crate::lexer::lex(&part).and_then(|t| crate::parser::parse_raw(t, &part));
        if let Err(mut e) = r {
            e.span.line += i as u32;
            found.push(e);
            if found.len() >= MOST {
                break;
            }
        }
    }
    found
}

/// Several errors as one message, each as `render` shows it; people also get a count.
pub fn render(errors: &[Error], path: &str, src: &str) -> String {
    let mut out: Vec<String> = errors.iter().map(|e| e.render(path, src)).collect();
    if errors.len() > 1 && !crate::error::JSON.load(std::sync::atomic::Ordering::Relaxed) {
        out.push(if errors.len() >= MOST { format!("the first {} errors", MOST) } else { format!("{} errors", errors.len()) });
    }
    out.join("\n")
}

/// The usual case: a program that didn't check, as a message with every error in it.
pub fn report(prog: &Program, first: Error, path: &str, src: &str) -> String {
    render(&all(prog, first), path, src)
}

pub fn all(prog: &Program, first: Error) -> Vec<Error> {
    type_errors(prog, first, Duration::from_secs(2), Duration::ZERO, &|p| crate::types::check_holes(p, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checks_made(limit: Duration, last: Duration) -> usize {
        let src = "fn main():\n  print(a)\n  print(b)\n";
        let prog = crate::parser::parse(crate::lexer::lex(src).unwrap(), src).unwrap();
        let made = std::cell::Cell::new(0);
        let first = Error::new(Span { line: 2, col: 9 }, "unknown name `a`");
        type_errors(&prog, first, limit, last, &|_| {
            made.set(made.get() + 1);
            None
        });
        made.get()
    }

    /// The editor's time per keystroke: a further check starts only if one as long as the last fits.
    #[test]
    fn a_check_that_would_not_fit_is_not_started() {
        let ms = Duration::from_millis;
        assert_eq!(checks_made(ms(30), ms(40)), 0);
        assert_eq!(checks_made(ms(10_000), ms(1)), 1);
    }
}
