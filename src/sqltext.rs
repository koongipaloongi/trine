//! SQL is written out in the program (docs/DATABASE.md): the SQL given to `query` and `execute` must
//! be a string literal or a `const`, so a value from outside can never become part of a statement.
//! Values go in at each `?`. That makes SQL injection a compile error.
//!
//! Runs after constants are folded, so a `const` is already a literal here.

use crate::ast::*;
use crate::error::Error;
use std::collections::HashSet;

/// The library's functions whose second argument is SQL, and the built-in they end in
const SQL: &[&str] = &["query", "execute", "db_cells", "db_run"];

pub fn check(prog: &Program) -> Result<(), Error> {
    // the library's own `query` is in the program only if the program uses it (parser.rs)
    let library = |n: &str| n == "db_run" || prog.items.iter().any(|i| matches!(i, Item::Fn(f) if f.name == n && f.span.line == 0));
    let names: Vec<&str> = SQL.iter().copied().filter(|n| library(n)).collect();
    for i in &prog.items {
        // (a trait's methods are functions here too)
        if let Item::Fn(f) = i {
            if f.span.line > 0 {
                function(f, &names)?;
            }
        }
    }
    Ok(())
}

fn function(f: &FnDef, names: &[&str]) -> Result<(), Error> {
    // a parameter of that name is the program's own, everywhere in the body
    let names: HashSet<String> = names.iter().filter(|n| !f.params.iter().any(|p| p.name == **n)).map(|n| n.to_string()).collect();
    let free = crate::graph::free_names(f);
    if !names.iter().any(|n| free.contains(n)) {
        return Ok(());
    }
    let mut body = f.body.clone();
    crate::hygiene::mark_free(&mut body, &names);
    let marked = |e: &Expr| matches!(&e.kind, ExprKind::Var(n) if n.strip_prefix("#b.").map_or(false, |n| names.contains(n)));
    let mut bad: Option<Span> = None;
    // innermost first: a name is seen before the call it is in, so calls are looked at on their own
    crate::consts::walk_block(&mut body, &mut |e: &mut Expr| {
        if let ExprKind::Call(g, args) = &mut e.kind {
            if marked(g) {
                match args.get(1) {
                    Some(Expr { kind: ExprKind::Str(_), .. }) | None => {} // (None: the type checker says what is missing)
                    Some(a) => bad = bad.or(Some(a.span)),
                }
                g.kind = ExprKind::Unit;
            }
        }
    });
    // what is left isn't called: `let q = query` would hide the SQL from this check
    crate::consts::walk_block(&mut body, &mut |e: &mut Expr| {
        if marked(e) {
            bad = bad.or(Some(e.span));
        }
    });
    match bad {
        Some(at) => Err(Error::new(at, "the SQL must be written out here, as text or a `const`: put a `?` where a value goes, and give the values in the list after it").kind("type error")),
        None => Ok(()),
    }
}
