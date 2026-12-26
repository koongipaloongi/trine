//! Contracts (K1, docs/CONTRACTS.md): `requires COND[, MESSAGE]` and `ensures COND[, MESSAGE]` in
//! the first lines of a function's body.
//!
//! The parser puts each one at the head of the body as a hidden call, so every pass over a body
//! (names, constants, records, hashes) sees its expressions with no special case:
//!
//! ```text
//! #requires(fn() => COND, fn() => MESSAGE)
//! #ensures(fn(result) => COND, fn(result) => MESSAGE)
//! ```
//!
//! Lambdas, so that nothing in a condition can leave the function, and so the message is only
//! computed when it is shown. The text for messages and tools is in `FnDef::contracts`.

use crate::ast::*;
use crate::error::Error;
use crate::lexer::{Tok, Token};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub const REQUIRES: &str = "#requires";
pub const ENSURES: &str = "#ensures";
/// The name of the returned value in an `ensures`
pub const RESULT: &str = "result";

/// The words that start a contract, when a file also uses them as ordinary names: then `requires (x)`,
/// `requires [x]` and `requires -x` stay what they were (a call, an index, a subtraction).
#[derive(Clone, Copy, Default)]
pub struct Bound {
    requires: bool,
    ensures: bool,
}

impl Bound {
    /// A name is bound somewhere other than at the start of a line (`fn requires`, `let requires`,
    /// a parameter), except by a `match` arm.
    pub fn of(toks: &[Token]) -> Bound {
        let used = |word: &str| {
            toks.iter().enumerate().any(|(i, t)| {
                matches!(&t.tok, Tok::Ident(w) if w == word)
                    && match i.checked_sub(1).map(|j| &toks[j].tok) {
                        None | Some(Tok::Newline | Tok::Indent | Tok::Dedent) => toks.get(i + 1).map_or(false, |n| n.tok == Tok::FatArrow),
                        Some(Tok::Dot) => false,
                        _ => true,
                    }
            })
        };
        Bound { requires: used("requires"), ensures: used("ensures") }
    }

    fn has(self, word: &str) -> bool {
        if word == "requires" { self.requires } else { self.ensures }
    }

    /// Does a line that starts with `word`, then `next`, start a contract? Only where it could mean
    /// nothing else.
    pub fn starts(self, word: &Tok, next: &Tok) -> bool {
        let Tok::Ident(w) = word else { return false };
        if w != "requires" && w != "ensures" {
            return false;
        }
        match next {
            Tok::LParen | Tok::LBracket | Tok::Minus => !self.has(w),
            Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) | Tok::True | Tok::False | Tok::Not | Tok::LBrace | Tok::If | Tok::Match | Tok::Fn => true,
            _ => false,
        }
    }
}

/// The hidden call for a contract. No message: an empty one.
pub fn marker(ensures: bool, cond: Expr, message: Option<Expr>, span: Span) -> Stmt {
    let ex = |kind| Expr { kind, span };
    let message = message.unwrap_or_else(|| ex(ExprKind::Str(String::new())));
    let params = if ensures { vec![Param { name: RESULT.into(), ty: None }] } else { vec![] };
    let lambda = |body: Expr| ex(ExprKind::Lambda(params.clone(), Box::new(body)));
    let name = if ensures { ENSURES } else { REQUIRES };
    Stmt::Expr(ex(ExprKind::Call(Box::new(ex(ExprKind::Var(name.into()))), vec![lambda(cond), lambda(message)])))
}

/// A contract's hidden call: (the call, its condition, its message)
pub fn as_marker(s: &Stmt) -> Option<(&Expr, &Expr, &Expr)> {
    let Stmt::Expr(e) = s else { return None };
    let ExprKind::Call(f, args) = &e.kind else { return None };
    let ExprKind::Var(n) = &f.kind else { return None };
    if n != REQUIRES && n != ENSURES {
        return None;
    }
    let [Expr { kind: ExprKind::Lambda(_, cond), .. }, Expr { kind: ExprKind::Lambda(_, message), .. }] = &args[..] else { unreachable!("made by `marker`") };
    Some((e, cond, message))
}

/// The checks of one function, as ordinary statements (`records::desugar` puts them in its body).
pub struct Checks<'a> {
    name: String,
    params: &'a [String],
    requires: Block,
    ensures: Block,
    /// the function's code, after its contracts
    body: &'a [Stmt],
    /// hidden name -> the value on entry that an `ensures` needs: a parameter, or its length
    kept: BTreeMap<String, Expr>,
}

impl<'a> Checks<'a> {
    /// `params`: the names a condition can mention that the body could bind again
    pub fn new(name: &str, params: &'a [String], body: &'a [Stmt]) -> Checks<'a> {
        let name = crate::hygiene::shown(name.split('@').next().unwrap()).to_string();
        Checks { name, params, body, requires: vec![], ensures: vec![], kept: BTreeMap::new() }
    }

    pub fn add(&mut self, c: &Contract, mut cond: Expr, mut message: Expr) {
        let span = c.span;
        let ex = |kind| Expr { kind, span };
        let var = |n: &str| ex(ExprKind::Var(n.to_string()));
        let call = |f: &str, a: Expr| ex(ExprKind::Call(Box::new(var(f)), vec![a]));
        if c.ensures {
            for p in self.params {
                let (len, value) = (format!("#len_{}", p), format!("#in_{}", p));
                for e in [&mut cond, &mut message] {
                    // `len(p)` on entry instead of `p` until the end: the body can then still
                    // update p in place
                    if !binds(e, p) {
                        crate::consts::walk(e, &mut |e| {
                            if matches!(&e.kind, ExprKind::Call(f, a) if matches!(&f.kind, ExprKind::Var(l) if l == "len") && matches!(&a[..], [Expr { kind: ExprKind::Var(v), .. }] if v == p)) {
                                *e = var(&len);
                                self.kept.insert(len.clone(), call("len", var(p)));
                            }
                        });
                    }
                    // where the body never binds the name again, it still means the parameter at the
                    // end: a second reference to it would only add counting
                    if crate::graph::free_names_expr(e).contains(p) && block_binds(self.body, p) {
                        self.kept.insert(value.clone(), var(p));
                    }
                }
            }
        }
        let text = match c.ensures {
            false => format!("the caller of `{}` broke its contract: requires {}", self.name, c.text),
            true => format!("`{}` broke its contract: ensures {}", self.name, c.text),
        };
        let text = if matches!(&message.kind, ExprKind::Str(m) if m.is_empty()) {
            ex(ExprKind::Str(text))
        } else {
            ex(ExprKind::Binary(BinOp::Add, Box::new(ex(ExprKind::Str(text + ": "))), Box::new(message)))
        };
        let broken = ex(ExprKind::Unary(UnOp::Not, Box::new(cond)));
        let check = Stmt::Expr(ex(ExprKind::If(vec![(broken, vec![Stmt::Expr(call("#fail", text))])], None)));
        if c.ensures { self.ensures.push(check) } else { self.requires.push(check) }
    }

    /// (What to do before the body: every `requires`, then keep the values the `ensures` need;
    /// what to do before leaving, where `result` is bound, empty without an `ensures`.)
    pub fn finish(self) -> (Block, Block) {
        let bind = |name: &str, value: Expr| Stmt::Let { name: name.to_string(), mutable: false, ty: None, span: value.span, value };
        let mut entry = self.requires;
        let mut exit = Vec::new();
        for (hidden, value) in self.kept {
            if let Some(p) = hidden.strip_prefix("#in_") {
                exit.push(bind(p, Expr { kind: ExprKind::Var(hidden.clone()), span: value.span }));
            }
            entry.push(bind(&hidden, value));
        }
        exit.extend(self.ensures);
        (entry, exit)
    }
}

/// The names a function's `ensures` checks use from outside it: functions, methods and builtins.
/// `bound`: its parameters.
pub fn outside_names(exit: &Block, bound: &[String]) -> HashSet<String> {
    let mut names = HashSet::new();
    for s in exit {
        if let Stmt::Expr(e) = s {
            names.extend(crate::graph::free_names_expr(e));
        }
    }
    names.retain(|n| n != RESULT && !n.starts_with('#') && !bound.contains(n));
    names
}

/// Does a statement of `b` bind or assign the name `n`, not looking inside expressions?
fn block(b: &[Stmt], n: &str) -> bool {
    b.iter().any(|s| match s {
        Stmt::Let { name, .. } => name == n,
        Stmt::Assign { target, .. } => target == n,
        Stmt::For { var, body, .. } => var == n || block(body, n),
        Stmt::While { body, .. } => block(body, n),
        _ => false,
    })
}

/// Does anything in `b` bind or assign the name `n`?
fn block_binds(b: &[Stmt], n: &str) -> bool {
    let mut b = b.to_vec();
    let mut found = block(&b, n);
    crate::consts::walk_block(&mut b, &mut |e| found |= binds(e, n));
    found
}

/// `check` with `result` read from the variable `to`; None if something in it binds `result` itself.
pub fn result_from(check: &Block, to: &str) -> Option<Block> {
    if block_binds(check, RESULT) {
        return None;
    }
    let mut out = check.clone();
    crate::consts::walk_block(&mut out, &mut |e| {
        if matches!(&e.kind, ExprKind::Var(v) if v == RESULT) {
            e.kind = ExprKind::Var(to.to_string());
        }
    });
    Some(out)
}

/// Does anything inside `e` bind the name `n`?
fn binds(e: &Expr, n: &str) -> bool {
    let mut found = false;
    crate::isolation::visit_expr(e, &mut |e| {
        found |= match &e.kind {
            ExprKind::Lambda(ps, _) => ps.iter().any(|p| p.name == n),
            ExprKind::Match(_, arms) => arms.iter().any(|a| pattern_binds(&a.pattern, n) || block(&a.body, n)),
            ExprKind::If(branches, els) => branches.iter().any(|(_, b)| block(b, n)) || els.as_ref().map_or(false, |b| block(b, n)),
            _ => false,
        }
    });
    found
}

/// Every name a pattern binds
pub fn pattern_names(p: &Pattern, f: &mut dyn FnMut(&str)) {
    match p {
        Pattern::Bind(n) => f(n),
        Pattern::Ctor(_, ps, _) => ps.iter().for_each(|q| pattern_names(q, f)),
        _ => {}
    }
}

pub fn pattern_binds(p: &Pattern, n: &str) -> bool {
    let mut found = false;
    pattern_names(p, &mut |b| found |= b == n);
    found
}

/// The block that starts with a function's contracts: its body, or inside the `match`es that take
/// its tuple parameters apart. Adds the names bound on the way.
pub fn head<'a>(body: &'a Block, bound: &mut HashSet<String>) -> Option<&'a Block> {
    for s in body {
        match s {
            // (nothing but contracts comes before a contract)
            _ if as_marker(s).is_some() => return Some(body),
            Stmt::Let { name, .. } => {
                bound.insert(name.clone());
            }
            Stmt::Expr(Expr { kind: ExprKind::Match(_, arms), .. }) if arms.len() == 1 => {
                pattern_names(&arms[0].pattern, &mut |n| {
                    bound.insert(n.to_string());
                });
                return head(&arms[0].body, bound);
            }
            _ => return None,
        }
    }
    None
}

/// What calling a builtin does that a contract can't: (`a contract can't ...`, "`f` ...")
fn builtin_effect(n: &str) -> Option<(&'static str, &'static str)> {
    match n {
        "print" | "eprint" => Some(("print", "prints")),
        "exit" => Some(("exit the program", "exits the program")),
        "spawn" => Some(("start a task", "starts a task")),
        "wait" => Some(("wait for a task", "waits for a task")),
        _ => None,
    }
}

/// Checking a contract changes nothing (K1): follow every function its conditions and messages
/// mention, through the functions those mention (a trait method's dispatcher mentions every impl).
/// Values that hold functions or capabilities are the type checker's part.
pub fn check_effects(prog: &Program) -> Result<(), Error> {
    let fns: HashMap<&str, &FnDef> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some((f.name.as_str(), f)) } else { None }).collect();
    // functions found to have no effect
    let mut pure: HashSet<String> = HashSet::new();
    for item in &prog.items {
        let Item::Fn(f) = item else { continue };
        if f.contracts.is_empty() {
            continue;
        }
        let mut bound: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
        let Some(block) = head(&f.body, &mut bound) else { continue };
        for (call, _, _) in block.iter().map_while(as_marker) {
            for name in crate::graph::free_names_expr(call) {
                if bound.contains(&name) {
                    continue;
                }
                if let Some(path) = effect(&name, &fns, &mut pure) {
                    let mut at = call.span;
                    crate::isolation::visit_expr(call, &mut |e| {
                        if matches!(&e.kind, ExprKind::Var(n) if *n == name) {
                            at = e.span;
                        }
                    });
                    return Err(Error::new(at, describe(&path, &fns)).kind("type error"));
                }
            }
        }
    }
    Ok(())
}

/// The shortest way from the function `name` to an effect, if there is one: the names of the
/// functions called, ending with the builtin or C function that has it.
fn effect(name: &str, fns: &HashMap<&str, &FnDef>, pure: &mut HashSet<String>) -> Option<Vec<String>> {
    let mut from: HashMap<String, Option<String>> = HashMap::from([(name.to_string(), None)]);
    let mut queue = VecDeque::from([name.to_string()]);
    while let Some(n) = queue.pop_front() {
        if pure.contains(&n) {
            continue;
        }
        let has_effect = match fns.get(n.as_str()) {
            Some(f) => match &f.origin {
                FnOrigin::Extern { symbol, lib } => !crate::ffi::is_pure(symbol, lib.as_deref()),
                _ => {
                    for m in crate::graph::free_names(f) {
                        if !from.contains_key(&m) {
                            from.insert(m.clone(), Some(n.clone()));
                            queue.push_back(m);
                        }
                    }
                    false
                }
            },
            None => builtin_effect(&n).is_some(),
        };
        if has_effect {
            let mut path = vec![n];
            while let Some(Some(m)) = from.get(path.last().unwrap()) {
                path.push(m.clone());
            }
            path.reverse();
            return Some(path);
        }
    }
    pure.extend(from.into_keys());
    None
}

fn describe(path: &[String], fns: &HashMap<&str, &FnDef>) -> String {
    let (first, last) = (&path[0], path.last().unwrap());
    let c_function = fns.contains_key(last.as_str());
    if path.len() == 1 {
        return match builtin_effect(first) {
            Some((verb, _)) if !c_function => format!("a contract can't {}: checking a contract must not change anything", verb),
            _ => format!("`{}` is a C function that may do anything, so it can't be used in a contract", first),
        };
    }
    let does = match builtin_effect(last) {
        Some((_, does)) if !c_function => does.to_string(),
        _ => format!("calls the C function `{}`", last),
    };
    // a trait method's dispatcher, then the impl it calls: only the impl is something to look at
    let steps: Vec<&String> = path.iter().enumerate().filter(|(i, n)| !path.get(i + 1).map_or(false, |m| m.starts_with(&format!("{}@", n)))).map(|(_, n)| n).collect();
    let shown = |n: &str| match n.split_once('@') {
        Some((method, ty)) => format!("`{}` for {}", method, ty),
        None => format!("`{}`", crate::hygiene::shown(n)),
    };
    let mut how = format!("{} calls {}", shown(steps[0]), shown(steps[1]));
    for n in &steps[2..] {
        how += &format!(", which calls {}", shown(n));
    }
    format!("`{}` {}, so it can't be used in a contract ({})", crate::hygiene::shown(first), does, how)
}
