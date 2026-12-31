//! Recursive-descent parser for Trine v0.

use std::collections::{HashMap, HashSet};
use crate::ast::*;
use crate::error::Error;
use crate::lexer::{Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    depth: usize,
    /// `import "path" [as name]` lines, and the names marked `pub` (modules, #18)
    imports: Vec<Import>,
    public: Vec<String>,
    consts: Vec<String>,
    /// a destructuring `let` just parsed: the rest of its block goes inside (see `destructure`)
    pending: Option<(Pattern, String, bool, Span)>,
    /// hidden variables made so far (`#d0`, ...)
    hidden: usize,
    /// parsing a `match` arm's pattern: the only place a list pattern may appear (#15)
    in_arm: bool,
    /// tuple parameters of the function being parsed: `fn((a, b)) => ...` takes `#d` and takes it
    /// apart at the top of the body
    param_pats: Vec<(String, Pattern, Span)>,
    /// the file's text, for the wording of its contracts
    src: String,
    /// `requires` / `ensures` used as ordinary names in this file
    bound: crate::contracts::Bound,
    /// parsing an `impl`'s methods (one may be called `main`)
    in_impl: bool,
}

// Tuples (M1). `(a, b)` is the constructor `#T2(a, b)` of a hidden data type
// `type #T2[a0, a1] = #T2(a0, a1)`, declared by `finish` for each size a program uses, so every
// later pass (checking, equality, map keys, patterns, ownership, native code) treats tuples as
// the data values they are; only printing (`(1, "a")`) and type names (`(Int, Str)`) differ.
thread_local! {
    static TUPLE_SIZES: std::cell::RefCell<std::collections::BTreeSet<usize>> = Default::default();
}

/// The constructor (and type) name of tuples of `n` elements.
pub fn tuple_name(n: usize) -> String {
    TUPLE_SIZES.with(|t| t.borrow_mut().insert(n));
    format!("#T{}", n)
}

/// Parse with `f`, returning also the tuple sizes the parse asked for (a cached parse must ask
/// for them again when it is reused)
pub fn with_tuple_sizes<T>(f: impl FnOnce() -> T) -> (T, Vec<usize>) {
    let saved = TUPLE_SIZES.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let r = f();
    let mine: Vec<usize> = TUPLE_SIZES.with(|t| t.borrow().iter().copied().collect());
    TUPLE_SIZES.with(|t| t.borrow_mut().extend(saved));
    (r, mine)
}

/// `#T3` -> Some(3)
pub fn tuple_size(name: &str) -> Option<usize> {
    name.strip_prefix("#T").and_then(|d| d.parse().ok())
}

/// The hidden tuple types used since the last call, as type definitions.
fn tuple_types(prog: &Program) -> Vec<Item> {
    let sizes: Vec<usize> = TUPLE_SIZES.with(|t| std::mem::take(&mut *t.borrow_mut())).into_iter().collect();
    sizes
        .into_iter()
        .filter(|n| !prog.items.iter().any(|i| matches!(i, Item::Type(t) if tuple_size(&t.name) == Some(*n))))
        .map(|n| {
            let params: Vec<String> = (0..n).map(|i| format!("a{}", i)).collect();
            let name = format!("#T{}", n);
            Item::Type(TypeDef {
                name: name.clone(),
                variants: vec![Variant { name, fields: params.iter().map(|p| TypeExpr::Named(p.clone(), vec![])).collect(), names: vec![], span: Span::default() }],
                params,
                span: Span::default(),
            })
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct Import {
    pub path: String,
    pub alias: Option<String>,
    pub span: Span,
}

/// A file parsed but not yet completed (no prelude, names not resolved): what modules.rs merges.
#[derive(Clone)]
pub struct RawFile {
    pub prog: Program,
    pub imports: Vec<Import>,
    pub public: Vec<String>,
    /// `const NAME = expr`: kept as zero-argument functions until consts.rs folds them
    pub consts: Vec<String>,
}

fn parser(toks: Vec<Token>, depth: usize) -> Parser {
    let bound = crate::contracts::Bound::of(&toks);
    Parser { src: String::new(), bound, in_impl: false, toks, pos: 0, depth, imports: vec![], public: vec![], consts: vec![], pending: None, hidden: 0, in_arm: false, param_pats: vec![] }
}

/// a test's function name: `#test:` and the test's name (M7)
pub const TEST_PREFIX: &str = "#test:";

/// the test's name, if `fname` (possibly module-qualified) is a test function
pub fn test_name(fname: &str) -> Option<&str> {
    fname.find(TEST_PREFIX).map(|i| &fname[i + TEST_PREFIX.len()..])
}

/// `src`: the text `toks` came from.
pub fn parse_raw(toks: Vec<Token>, src: &str) -> PResult<RawFile> {
    let mut p = parser(toks, 0);
    p.src = src.to_string();
    let prog = p.program()?;
    Ok(RawFile { prog, imports: p.imports, public: p.public, consts: p.consts })
}

/// Complete a (merged) program: the prelude, named fields and arguments, trait dispatchers.
pub fn finish(mut prog: Program) -> PResult<Program> {
    add_library(&mut prog)?;
    // builtins that return triples (M2)
    let used = crate::types::names_used(&prog);
    if ["run", "run_input", "http"].iter().any(|n| used.contains(*n)) {
        tuple_name(3);
    }
    if used.contains("web_listen") || used.contains("web_next") {
        tuple_name(3);
    }
    if used.contains("db_run") {
        tuple_name(2);
        tuple_name(3);
    }
    let mut tuples = tuple_types(&prog);
    tuples.append(&mut prog.items);
    prog.items = tuples;
    add_prelude(&mut prog);
    crate::records::resolve_names(&mut prog)?;
    add_dispatchers(&mut prog);
    crate::externs::desugar(&mut prog)?;
    crate::asyncs::desugar(&mut prog)?;
    crate::hygiene::run(&mut prog);
    Ok(prog)
}

/// Maximum nesting of expressions/blocks. Bounds recursion in every later pass (checker, IR,
/// interpreter), so hostile input fails fast with a clear error instead of exhausting the stack.
pub const MAX_NESTING: usize = 256;
/// Maximum operators in one chain like `a + b + c ...` (each one adds a level to the tree).
pub const MAX_CHAIN: usize = 10_000;

type PResult<T> = Result<T, Error>;

pub fn parse(toks: Vec<Token>, src: &str) -> PResult<Program> {
    finish(parse_raw(toks, src)?.prog)
}

/// The run-time "head" of a value as `#head` reports it: `#Int`, `#List`, ... for built-in types and
/// the constructor name for data values (constructor names are unique, so they identify the type).
fn heads_of(ty: &str, prog: &Program) -> Vec<String> {
    match ty {
        "Int" | "Float" | "Bool" | "Str" | "List" | "Unit" | "Map" | "Set" => vec![format!("#{}", ty)],
        _ => prog
            .items
            .iter()
            .find_map(|i| match i {
                Item::Type(t) if t.name == ty => Some(t.variants.iter().map(|v| v.name.clone()).collect()),
                _ => None,
            })
            .unwrap_or_default(),
    }
}

/// For each trait method, a function that dispatches on the run-time type of `self`. Calls whose
/// receiver type is known statically skip it (the IR calls `method@Head` directly).
fn add_dispatchers(prog: &mut Program) {
    let mut out = Vec::new();
    for it in &prog.items {
        let Item::Trait(t) = it else { continue };
        for m in &t.methods {
            let sp = m.span;
            let mk = |kind| Expr { kind, span: sp };
            let var = |n: &str| Expr { kind: ExprKind::Var(n.to_string()), span: sp };
            let args: Vec<Expr> = m.params.iter().map(|p| var(&p.name)).collect();
            let mut arms = Vec::new();
            for it2 in &prog.items {
                let Item::Impl(imp) = it2 else { continue };
                if imp.trait_name != t.name || !imp.methods.iter().any(|(n, _)| n == &m.name) {
                    continue;
                }
                let TypeExpr::Named(head, _) = &imp.ty else { continue };
                for h in heads_of(head, prog) {
                    let call = mk(ExprKind::Call(Box::new(var(&format!("{}@{}", m.name, head))), args.clone()));
                    arms.push(Arm { pattern: Pattern::Str(h), body: vec![Stmt::Expr(call)], span: sp });
                }
            }
            if arms.is_empty() {
                // no impls: never called (the checker requires an impl for every use)
                arms.push(Arm { pattern: Pattern::Wildcard, body: vec![Stmt::Expr(var("self"))], span: sp });
            }
            let scrut = mk(ExprKind::Call(Box::new(var("#head")), vec![var("self")]));
            let body = vec![Stmt::Expr(mk(ExprKind::Match(Box::new(scrut), arms)))];
            out.push(Item::Fn(FnDef {
                name: m.name.clone(),
                params: m.params.iter().map(|p| Param { name: p.name.clone(), ty: None }).collect(),
                ret: None,
                body,
                span: sp,
                where_: vec![],
                origin: FnOrigin::Dispatch { trait_name: t.name.clone() },
                yields: None,
                contracts: vec![],
            }));
        }
    }
    prog.items.extend(out);
}

/// The standard generic types, available in every program unless it defines a type or constructor
/// with the same name (then the program's own definition wins and the prelude type is left out).
const PRELUDE: [(&str, &[&str], &str); 2] = [
    ("Option", &["Some", "None"], "type Option[a] = Some(a) | None\n"),
    ("Result", &["Ok", "Err"], "type Result[a, e] = Ok(a) | Err(e)\n"),
];

fn add_prelude(prog: &mut Program) {
    let mut names: Vec<&str> = Vec::new();
    for it in &prog.items {
        if let Item::Type(td) = it {
            names.push(&td.name);
            names.extend(td.variants.iter().map(|v| v.name.as_str()));
        }
    }
    let mut extra = Vec::new();
    for (ty, ctors, src) in PRELUDE {
        if names.contains(&ty) || ctors.iter().any(|c| names.contains(c)) {
            continue;
        }
        let toks = crate::lexer::lex(src).expect("prelude lexes");
        let mut p = parser(toks, 0);
        let mut items = p.program().expect("prelude parses").items;
        for it in &mut items {
            if let Item::Type(td) = it {
                td.span = Span::default();
                td.variants.iter_mut().for_each(|v| v.span = Span::default());
            }
        }
        extra.extend(items);
    }
    extra.append(&mut prog.items);
    prog.items = extra;
}

/// Parse a single expression (used by the REPL).
pub fn parse_expr_only(toks: Vec<Token>) -> PResult<Expr> {
    let mut p = parser(toks, 0);
    let e = p.expr()?;
    while p.at(&Tok::Newline) {
        p.advance();
    }
    if !p.at(&Tok::Eof) {
        return Err(p.err("unexpected input after expression"));
    }
    Ok(e)
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Int(v) => format!("integer {}", v),
        Tok::Float(v) => format!("float {}", v),
        Tok::Str(_) => "string literal".into(),
        Tok::Ident(n) => format!("'{}'", n),
        Tok::Newline => "end of line".into(),
        Tok::Indent => "indented block".into(),
        Tok::Dedent => "end of block".into(),
        Tok::Eof => "end of file".into(),
        other => format!("{:?}", other).to_lowercase(),
    }
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    fn at(&self, t: &Tok) -> bool {
        self.peek() == t
    }
    fn advance(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    /// An expression that ended with an indented block (`match`, multi-line `if`) is complete:
    /// a following line starting with `(`, `[`, `-` ... is a new statement, not a continuation.
    fn after_block(&self) -> bool {
        self.prev_tok() == Some(&Tok::Dedent)
    }

    fn prev_tok(&self) -> Option<&Tok> {
        if self.pos == 0 { None } else { Some(&self.toks[self.pos - 1].tok) }
    }
    fn err(&self, msg: impl Into<String>) -> Error {
        Error::new(self.span(), msg).kind("syntax error")
    }
    fn expect(&mut self, t: Tok, what: &str) -> PResult<Token> {
        if self.at(&t) {
            Ok(self.advance())
        } else {
            Err(self.err(format!("expected {}, found {}", what, describe(self.peek()))))
        }
    }
    fn ident(&mut self, what: &str) -> PResult<String> {
        match self.peek().clone() {
            Tok::Ident(n) => {
                self.advance();
                Ok(n)
            }
            other => Err(self.err(format!("expected {}, found {}", what, describe(&other)))),
        }
    }
    fn skip_newlines(&mut self) {
        while self.at(&Tok::Newline) {
            self.advance();
        }
    }

    fn program(&mut self) -> PResult<Program> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Eof => break,
                Tok::Type => items.push(Item::Type(self.typedef()?)),
                Tok::Fn => items.push(Item::Fn(self.fndef()?)),
                Tok::Trait => items.push(Item::Trait(self.traitdef()?)),
                Tok::Impl => {
                    let (imp, fns) = self.impldef()?;
                    items.push(Item::Impl(imp));
                    items.extend(fns.into_iter().map(Item::Fn));
                }
                Tok::Ident(w) if w == "import" => {
                    let span = self.span();
                    self.advance();
                    let path = match self.peek().clone() {
                        Tok::Str(s) => {
                            self.advance();
                            s
                        }
                        _ => return Err(self.err("expected a file name in quotes after `import`, like `import \"util.tr\"`")),
                    };
                    let alias = if matches!(self.peek(), Tok::Ident(a) if a == "as") {
                        self.advance();
                        Some(self.ident("module name after `as`")?)
                    } else {
                        None
                    };
                    if !self.at(&Tok::Eof) {
                        self.expect(Tok::Newline, "end of line after the import")?;
                    }
                    self.imports.push(Import { path, alias, span });
                }
                Tok::Ident(w) if w == "const" => {
                    let f = self.constdef()?;
                    items.push(Item::Fn(f));
                }
                Tok::Ident(w) if w == "extern" => {
                    let f = self.externdef()?;
                    items.push(Item::Fn(f));
                }
                Tok::Ident(w) if w == "async" && matches!(self.peek_at(1), Tok::Fn) => {
                    let f = self.asyncdef()?;
                    items.push(Item::Fn(f));
                }
                // `test "name":` (M7): a function `trine test` runs; nothing else calls it
                Tok::Ident(w) if w == "test" && matches!(self.peek_at(1), Tok::Str(_)) => {
                    let span = self.advance().span;
                    let Tok::Str(name) = self.advance().tok.clone() else { unreachable!() };
                    let fname = format!("{}{}", TEST_PREFIX, name);
                    if items.iter().any(|i| matches!(i, Item::Fn(f) if f.name == fname)) {
                        return Err(Error::new(span, format!("two tests are named \"{}\"", name)).kind("syntax error"));
                    }
                    self.expect(Tok::Colon, "':' after the test's name")?;
                    if self.contract_at(2) {
                        return Err(self.err("a test can't have a contract, since nothing calls it: use `assert`"));
                    }
                    let body = self.block()?;
                    items.push(Item::Fn(FnDef { name: fname, params: vec![], ret: None, body, span, where_: vec![], origin: FnOrigin::User, yields: None, contracts: vec![] }));
                }
                Tok::Ident(w) if w == "pub" => {
                    self.advance();
                    match self.peek() {
                        Tok::Ident(w) if w == "async" && matches!(self.peek_at(1), Tok::Fn) => {
                            let f = self.asyncdef()?;
                            self.public.push(f.name.clone());
                            items.push(Item::Fn(f));
                        }
                        Tok::Ident(w) if w == "const" => {
                            let f = self.constdef()?;
                            self.public.push(f.name.clone());
                            items.push(Item::Fn(f));
                        }
                        Tok::Ident(w) if w == "extern" => {
                            let f = self.externdef()?;
                            self.public.push(f.name.clone());
                            items.push(Item::Fn(f));
                        }
                        Tok::Type => {
                            let t = self.typedef()?;
                            self.public.push(t.name.clone());
                            items.push(Item::Type(t));
                        }
                        Tok::Fn => {
                            let f = self.fndef()?;
                            self.public.push(f.name.clone());
                            items.push(Item::Fn(f));
                        }
                        Tok::Trait => {
                            let t = self.traitdef()?;
                            self.public.push(t.name.clone());
                            items.push(Item::Trait(t));
                        }
                        _ => return Err(self.err("`pub` goes before `fn`, `type` or `trait`")),
                    }
                }
                other => {
                    return Err(self.err(format!("expected `fn`, `type`, `trait` or `impl` at top level, found {}", describe(other))));
                }
            }
        }
        Ok(Program { items })
    }

    fn typedef(&mut self) -> PResult<TypeDef> {
        let span = self.expect(Tok::Type, "`type`")?.span;
        let name = self.ident("type name")?;
        let mut params = Vec::new();
        if self.at(&Tok::LBracket) {
            self.advance();
            while !self.at(&Tok::RBracket) {
                let pspan = self.span();
                let p = self.ident("type parameter")?;
                if !p.chars().next().map_or(false, |c| c.is_lowercase()) {
                    return Err(Error::new(pspan, format!("type parameter `{}` must start with a lowercase letter", p)));
                }
                if params.contains(&p) {
                    return Err(Error::new(pspan, format!("type parameter `{}` is listed twice", p)));
                }
                params.push(p);
                if !self.at(&Tok::RBracket) {
                    self.expect(Tok::Comma, "',' or ']'")?;
                }
            }
            self.advance();
        }
        self.expect(Tok::Assign, "'=' after type name")?;
        let mut variants = Vec::new();
        if self.at(&Tok::Newline) {
            self.advance();
            self.expect(Tok::Indent, "indented list of variants")?;
            while !self.at(&Tok::Dedent) {
                self.expect(Tok::Pipe, "'|' before variant")?;
                variants.push(self.variant()?);
                self.expect(Tok::Newline, "end of line after variant")?;
            }
            self.advance();
        } else {
            if self.at(&Tok::Pipe) {
                self.advance();
            }
            variants.push(self.variant()?);
            while self.at(&Tok::Pipe) {
                self.advance();
                variants.push(self.variant()?);
            }
        }
        Ok(TypeDef { name, params, variants, span })
    }

    fn variant(&mut self) -> PResult<Variant> {
        let span = self.span();
        let name = self.ident("variant name")?;
        let mut fields = Vec::new();
        let mut names = Vec::new();
        if self.at(&Tok::LParen) {
            self.advance();
            while !self.at(&Tok::RParen) {
                // optional field name: `r: Float` (all fields named, or none)
                let fspan = self.span();
                let named = matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == &Tok::Colon;
                if named {
                    let n = self.ident("field name")?;
                    self.advance();
                    if n == "with" {
                        return Err(Error::new(fspan, "`with` can't be a field name (it is used for updates: `p.with(x: 1)`)"));
                    }
                    if names.contains(&n) {
                        return Err(Error::new(fspan, format!("field `{}` appears twice in `{}`", n, name)));
                    }
                    names.push(n);
                }
                if names.len() != if named { fields.len() + 1 } else { 0 } {
                    return Err(Error::new(fspan, format!("name all fields of `{}` or none of them", name)));
                }
                fields.push(self.type_expr()?);
                if !self.at(&Tok::RParen) {
                    self.expect(Tok::Comma, "',' or ')'")?;
                }
            }
            self.advance();
        }
        Ok(Variant { name, fields, names, span })
    }

    fn type_expr(&mut self) -> PResult<TypeExpr> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(self.err(format!("type nested more than {} levels deep", MAX_NESTING)));
        }
        let t = self.type_expr_in()?;
        self.depth -= 1;
        Ok(t)
    }

    fn type_expr_in(&mut self) -> PResult<TypeExpr> {
        if self.at(&Tok::LParen) {
            self.advance();
            let mut args = Vec::new();
            while !self.at(&Tok::RParen) {
                args.push(self.type_expr()?);
                if !self.at(&Tok::RParen) {
                    self.expect(Tok::Comma, "',' or ')'")?;
                }
            }
            self.advance();
            if !self.at(&Tok::Arrow) {
                // `(A, B)`: a tuple type; `(A)` is A, `()` is Unit
                return Ok(match args.len() {
                    0 => TypeExpr::Named("Unit".into(), vec![]),
                    1 => args.pop().unwrap(),
                    n => TypeExpr::Named(tuple_name(n), args),
                });
            }
            self.expect(Tok::Arrow, "'->' in function type")?;
            let ret = self.type_expr()?;
            return Ok(TypeExpr::Func(args, Box::new(ret)));
        }
        let name = self.dotted("type")?;
        let mut args = Vec::new();
        if self.at(&Tok::LBracket) {
            self.advance();
            while !self.at(&Tok::RBracket) {
                args.push(self.type_expr()?);
                if !self.at(&Tok::RBracket) {
                    self.expect(Tok::Comma, "',' or ']'")?;
                }
            }
            self.advance();
        }
        Ok(TypeExpr::Named(name, args))
    }

    fn params(&mut self) -> PResult<Vec<Param>> {
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        while !self.at(&Tok::RParen) {
            let name = if self.at(&Tok::LParen) {
                // `fn((name, age)) => age`: a tuple parameter, taken apart in the body
                let span = self.span();
                let pat = self.pattern()?;
                let d = self.hidden_var();
                self.param_pats.push((d.clone(), pat, span));
                d
            } else {
                self.ident("parameter name")?
            };
            let ty = if self.at(&Tok::Colon) {
                self.advance();
                Some(self.type_expr()?)
            } else {
                None
            };
            params.push(Param { name, ty });
            if !self.at(&Tok::RParen) {
                self.expect(Tok::Comma, "',' or ')'")?;
            }
        }
        self.advance();
        Ok(params)
    }

    /// `async fn ...` (20d): an ordinary function, marked; calls to it start tasks (asyncs.rs)
    fn asyncdef(&mut self) -> PResult<FnDef> {
        self.advance();
        let mut f = self.fndef()?;
        let sp = f.span;
        let mark = Expr { kind: ExprKind::Var(crate::asyncs::MARK.into()), span: sp };
        f.body.insert(0, Stmt::Expr(Expr { kind: ExprKind::Call(Box::new(mark), vec![]), span: sp }));
        Ok(f)
    }

    fn fndef(&mut self) -> PResult<FnDef> {
        let span = self.expect(Tok::Fn, "`fn`")?.span;
        let name = self.ident("function name")?;
        let params = self.params()?;
        let ret = if self.at(&Tok::Arrow) {
            self.advance();
            Some(self.type_expr()?)
        } else {
            None
        };
        // `yields T` (20a): a generator
        let yields = if matches!(self.peek(), Tok::Ident(w) if w == "yields") {
            self.advance();
            Some(self.type_expr()?)
        } else {
            None
        };
        let where_ = self.where_clause()?;
        self.expect(Tok::Colon, "':' before function body")?;
        let pats = std::mem::take(&mut self.param_pats);
        let mut contracts = Vec::new();
        let mut body = if self.contract_at(2) {
            if name == "main" && !self.in_impl {
                return Err(self.err("`main` can't have a contract: nothing calls it, so nobody could break or rely on it"));
            }
            if yields.is_some() {
                return Err(self.err(format!("a generator can't have a contract (`{}` gives its values one at a time)", name)));
            }
            self.block_with_contracts(&name, &mut contracts)?
        } else {
            self.block()?
        };
        if contracts.iter().any(|c| c.ensures) {
            let result = crate::contracts::RESULT;
            if params.iter().any(|p| p.name == result) || pats.iter().any(|(_, p, _)| crate::contracts::pattern_binds(p, result)) {
                return Err(Error::new(span, format!("`{}` has an `ensures`, where `result` is the value returned, so it can't have a parameter named `result`", name)).kind("syntax error"));
            }
        }
        for (d, pat, sp) in pats.into_iter().rev() {
            body = vec![destructure(&pat, &d, false, sp, body)?];
        }
        Ok(FnDef { name, params, ret, body, span, where_, origin: FnOrigin::User, yields, contracts })
    }

    /// Does the token `n` ahead start a contract? (Only asked where a statement starts.)
    fn contract_at(&self, n: usize) -> bool {
        self.bound.starts(self.peek_at(n), self.peek_at(n + 1))
    }

    /// The indented block of a function whose first lines are contracts (K1).
    fn block_with_contracts(&mut self, name: &str, contracts: &mut Vec<Contract>) -> PResult<Block> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(self.err(format!("blocks nested more than {} levels deep", MAX_NESTING)));
        }
        self.expect(Tok::Newline, "a new line")?;
        self.expect(Tok::Indent, "an indented block")?;
        let mut body = Vec::new();
        while self.contract_at(0) {
            let ensures = matches!(self.advance().tok, Tok::Ident(w) if w == "ensures");
            let span = self.span();
            let cond = self.expr()?;
            if self.prev_tok() == Some(&Tok::Dedent) {
                return Err(Error::new(span, "a contract must fit on one line, or continue inside brackets: put the longer check in a function").kind("syntax error"));
            }
            contracts.push(Contract { ensures, text: self.text(span, self.span()), span });
            let message = if self.at(&Tok::Comma) {
                self.advance();
                Some(self.expr()?)
            } else {
                None
            };
            self.end_stmt()?;
            body.push(crate::contracts::marker(ensures, cond, message, span));
        }
        if matches!(self.peek(), Tok::Dedent | Tok::Eof) {
            return Err(self.err(format!("`{}` has a contract but no body: say what it does after its contracts", name)));
        }
        body.extend(self.stmts()?);
        self.advance();
        self.depth -= 1;
        Ok(body)
    }

    /// The source from `a` up to `b`, on one line and without comments
    fn text(&self, a: Span, b: Span) -> String {
        let line = |s: Span| (s.line % crate::modules::LINE_BASE) as usize;
        let mut out = String::new();
        for (i, l) in self.src.lines().enumerate().take(line(b)).skip(line(a) - 1) {
            let from = if i + 1 == line(a) { a.col as usize - 1 } else { 0 };
            let to = if i + 1 == line(b) { b.col as usize - 1 } else { usize::MAX };
            out.extend(l.chars().take(to).skip(from));
            out.push('\n');
        }
        crate::fmt::one_line(&out)
    }

    /// `extern fn name(p: T, ...) -> R` (36a): a C function on numbers (see ffi.rs). Becomes a
    /// function whose body is `#extern("name:params:result", p, ...)`.
    fn externdef(&mut self) -> PResult<FnDef> {
        let span = self.span();
        self.advance();
        // `extern "z" fn ...` (36b): a function of another C library (libz)
        let lib = if let Tok::Str(l) = self.peek().clone() {
            self.advance();
            if l.is_empty() || !l.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.') {
                return Err(self.err("a C library is named like \"z\" (libz) or \"sqlite3\""));
            }
            Some(l)
        } else {
            None
        };
        if !self.at(&Tok::Fn) {
            return Err(self.err("expected `fn` after `extern`, like `extern fn hypot(x: Float, y: Float) -> Float`"));
        }
        self.advance();
        let nspan = self.span();
        let name = self.ident("C function name")?;
        // parameters: `name: Type` or `name: var Type` (C writes through a pointer to it)
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        let mut vars = Vec::new();
        while !self.at(&Tok::RParen) {
            let pname = self.ident("parameter name")?;
            self.expect(Tok::Colon, "':' and the parameter's type (C has no type inference)")?;
            let var = self.at(&Tok::Var);
            if var {
                self.advance();
            }
            let ty = self.type_expr()?;
            vars.push(var);
            params.push(Param { name: pname, ty: Some(ty) });
            if !self.at(&Tok::RParen) {
                self.expect(Tok::Comma, "',' or ')'")?;
            }
        }
        self.advance();
        let mut sig = String::new();
        for (p, var) in params.iter().zip(&vars) {
            match crate::ffi::param_letter(p.ty.as_ref().unwrap(), *var) {
                Some(l) => sig.push(l as char),
                None => {
                    return Err(Error::new(
                        nspan,
                        format!("parameter `{}` of extern fn `{}`: C takes Int, Float, Bool (int64_t, double, int), Str (const char *), List[Int] (bytes: const uint8_t *), var List[Int] (uint8_t *, written) or var Int (int64_t *)", p.name, name),
                    ))
                }
            }
        }
        let ret = if self.at(&Tok::Arrow) {
            self.advance();
            Some(self.type_expr()?)
        } else {
            None
        };
        let rl = match &ret {
            None => b'v',
            Some(r) => crate::ffi::result_letter(r).ok_or_else(|| Error::new(nspan, format!("extern fn `{}` returns Int, Float, Bool, Unit, Str (a C string, copied) or Option[Str] (NULL is None)", name)))?,
        };
        if sig.len() > crate::ffi::MAX_ARGS {
            return Err(Error::new(nspan, format!("extern fn `{}` takes too many arguments (at most {})", name, crate::ffi::MAX_ARGS)));
        }
        if !crate::ffi::supported_arch() {
            return Err(Error::new(span, "extern fn needs an x86-64 or arm64 machine"));
        }
        if !crate::ffi::available_in(&name, &sig, rl, lib.as_deref()) {
            return Err(Error::new(nspan, match &lib {
                Some(l) => format!("no C function `{}` in the library `{}` (or the library isn't installed)", name, l),
                None => format!("no C function `{}` in the C library or libm (another library: `extern \"z\" fn ...`)", name),
            }));
        }
        if !self.at(&Tok::Eof) {
            self.expect(Tok::Newline, "end of line after the extern declaration")?;
        }
        let mk = |kind| Expr { kind, span: nspan };
        let sigtext = match &lib {
            Some(l) => format!("{}:{}:{}:{}", name, sig, rl as char, l),
            None => format!("{}:{}:{}", name, sig, rl as char),
        };
        let mut args = vec![mk(ExprKind::Str(sigtext))];
        args.extend(params.iter().map(|p| mk(ExprKind::Var(p.name.clone()))));
        let body = vec![Stmt::Expr(mk(ExprKind::Call(Box::new(mk(ExprKind::Var("#extern".into()))), args)))];
        let ret = ret.unwrap_or(TypeExpr::Named("Unit".into(), vec![]));
        // with `var` parameters the call gives back their new values too: (result, var1, ...),
        // which each call site assigns to its variables (externs.rs)
        let var_tys: Vec<TypeExpr> = params.iter().zip(&vars).filter(|(_, v)| **v).map(|(p, _)| p.ty.clone().unwrap()).collect();
        let ret = if var_tys.is_empty() {
            ret
        } else {
            let mut all = vec![ret];
            all.extend(var_tys);
            TypeExpr::Named(tuple_name(all.len()), all)
        };
        Ok(FnDef { name: name.clone(), params, ret: Some(ret), body, span, where_: WhereClause::default(), origin: FnOrigin::Extern { symbol: name, lib }, yields: None, contracts: vec![] })
    }

    /// `where a: Show, b: Ord` (optional).
    /// `const NAME = expr` (22a): an UPPER_CASE name for a value computed once, at compile time.
    fn constdef(&mut self) -> PResult<FnDef> {
        let span = self.span();
        self.advance();
        let nspan = self.span();
        let name = self.ident("constant name")?;
        if !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') || !name.chars().next().map_or(false, |c| c.is_ascii_uppercase()) {
            return Err(Error::new(nspan, format!("constant names are UPPER_CASE: `{}`", name.to_uppercase())));
        }
        let ty = if self.at(&Tok::Colon) {
            self.advance();
            Some(self.type_expr()?)
        } else {
            None
        };
        self.expect(Tok::Assign, "'=' after the constant's name")?;
        let value = self.expr()?;
        if !self.at(&Tok::Eof) {
            self.expect(Tok::Newline, "end of line after the constant")?;
        }
        self.consts.push(name.clone());
        Ok(FnDef { name, params: vec![], ret: ty, body: vec![Stmt::Expr(value)], span, where_: vec![], origin: FnOrigin::User, yields: None, contracts: vec![] })
    }

    /// A name, possibly qualified by a module: `Shape` or `geo.Shape`.
    fn dotted(&mut self, what: &str) -> PResult<String> {
        let mut n = self.ident(what)?;
        while self.at(&Tok::Dot) && matches!(self.peek_at(1), Tok::Ident(_)) {
            self.advance();
            n = format!("{}.{}", n, self.ident(what)?);
        }
        Ok(n)
    }

    fn where_clause(&mut self) -> PResult<WhereClause> {
        let mut out = Vec::new();
        if !self.at(&Tok::Where) {
            return Ok(out);
        }
        self.advance();
        loop {
            let sp = self.span();
            let v = self.ident("type variable")?;
            self.expect(Tok::Colon, "':' after the type variable")?;
            let t = self.dotted("trait name")?;
            out.push((v, t, sp));
            if self.at(&Tok::Comma) {
                self.advance();
            } else {
                return Ok(out);
            }
        }
    }

    fn traitdef(&mut self) -> PResult<TraitDef> {
        let span = self.expect(Tok::Trait, "`trait`")?.span;
        let name = self.ident("trait name")?;
        self.expect(Tok::Colon, "':' after the trait name")?;
        self.expect(Tok::Newline, "a new line after `trait Name:`")?;
        self.expect(Tok::Indent, "indented method signatures")?;
        let mut methods = Vec::new();
        while !self.at(&Tok::Dedent) && !self.at(&Tok::Eof) {
            let msp = self.expect(Tok::Fn, "`fn` (a method signature)")?.span;
            let mname = self.ident("method name")?;
            let params = self.params()?;
            if !std::mem::take(&mut self.param_pats).is_empty() {
                return Err(Error::new(msp, "a method signature's parameters are names (take tuples apart in the impl)").kind("syntax error"));
            }
            if params.first().map_or(true, |p| p.name != "self") {
                return Err(Error::new(msp, format!("trait method `{}` must take `self` as its first parameter", mname)));
            }
            let ret = if self.at(&Tok::Arrow) {
                self.advance();
                Some(self.type_expr()?)
            } else {
                None
            };
            if self.at(&Tok::Colon) {
                return Err(Error::new(msp, format!("trait method `{}`: default bodies are not supported yet; give the body in each `impl`", mname)));
            }
            self.expect(Tok::Newline, "end of line after the method signature")?;
            methods.push(MethodSig { name: mname, params, ret, span: msp });
        }
        self.advance();
        Ok(TraitDef { name, methods, span })
    }

    fn impldef(&mut self) -> PResult<(ImplDef, Vec<FnDef>)> {
        let span = self.expect(Tok::Impl, "`impl`")?.span;
        let trait_name = self.dotted("trait name")?;
        self.expect(Tok::For, "`for` (impl Trait for Type)")?;
        let ty = self.type_expr()?;
        let head = match &ty {
            TypeExpr::Named(n, _) => n.clone(),
            TypeExpr::Func(..) => return Err(Error::new(span, "traits can't be implemented for function types")),
        };
        let where_ = self.where_clause()?;
        self.expect(Tok::Colon, "':' after the impl header")?;
        self.expect(Tok::Newline, "a new line after the impl header")?;
        self.expect(Tok::Indent, "indented method definitions")?;
        let mut fns = Vec::new();
        let mut methods = Vec::new();
        while !self.at(&Tok::Dedent) && !self.at(&Tok::Eof) {
            self.in_impl = true;
            let f = self.fndef();
            self.in_impl = false;
            let mut f = f?;
            if !f.where_.is_empty() {
                return Err(Error::new(f.span, "put `where` on the impl, not on its methods"));
            }
            methods.push((f.name.clone(), f.span));
            f.name = format!("{}@{}", f.name, head);
            f.origin = FnOrigin::Impl { trait_name: trait_name.clone(), head: head.clone() };
            fns.push(f);
            while self.at(&Tok::Newline) {
                self.advance();
            }
        }
        self.advance();
        Ok((ImplDef { trait_name, ty, where_, methods, span }, fns))
    }

    /// After a ':' — either an indented block, or a single expression on the same line.
    fn block(&mut self) -> PResult<Block> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(self.err(format!("blocks nested more than {} levels deep", MAX_NESTING)));
        }
        let r = self.block_inner();
        self.depth -= 1;
        r
    }

    fn block_inner(&mut self) -> PResult<Block> {
        if self.at(&Tok::Newline) {
            self.advance();
            self.expect(Tok::Indent, "an indented block")?;
            let stmts = self.stmts()?;
            self.advance();
            Ok(stmts)
        } else {
            // on the same line: an expression, or one of the statements that leave
            // (`if x < 0: break`, `if done: return total`)
            let span = self.span();
            match self.peek() {
                Tok::Break => {
                    self.advance();
                    return Ok(vec![Stmt::Break { span }]);
                }
                Tok::Continue => {
                    self.advance();
                    return Ok(vec![Stmt::Continue { span }]);
                }
                Tok::Return => {
                    self.advance();
                    let value = if matches!(self.peek(), Tok::Newline | Tok::Dedent | Tok::Eof | Tok::Else | Tok::Elif) { None } else { Some(self.expr()?) };
                    return Ok(vec![Stmt::Return { value, span }]);
                }
                // `Some(x) => yield x`
                Tok::Ident(w) if w == "yield" && !matches!(self.peek_at(1), Tok::Assign | Tok::Newline | Tok::Dot | Tok::LBracket | Tok::Else | Tok::Elif) => {
                    self.advance();
                    let e = self.expr()?;
                    let sp = e.span;
                    let call = Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var("#yield".into()), span }), vec![e]), span: sp };
                    return Ok(vec![Stmt::Expr(call)]);
                }
                Tok::Ident(w) if self.contract_at(0) => {
                    return Err(self.err(format!("`{}` goes on a line of its own, at the top of the function's body", w)));
                }
                _ => {}
            }
            let e = self.expr()?;
            if self.at(&Tok::Assign) {
                // `if x < lo: lo = x`
                let aspan = self.span();
                self.advance();
                let value = self.expr()?;
                return Ok(vec![assignment(e, value, span, aspan)?]);
            }
            if let Some(op) = self.compound_op() {
                let aspan = self.span();
                self.advance();
                self.advance();
                let value = self.expr()?;
                return Ok(vec![compound(e, op, value, span, aspan)?]);
            }
            Ok(vec![Stmt::Expr(e)])
        }
    }

    fn end_stmt(&mut self) -> PResult<()> {
        match self.peek() {
            Tok::Newline => {
                self.advance();
                Ok(())
            }
            Tok::Dedent | Tok::Eof => Ok(()),
            _ if self.prev_tok() == Some(&Tok::Dedent) => Ok(()),
            other => Err(self.err(format!("expected end of line, found {}", describe(other)))),
        }
    }

    /// The statements of an indented block, up to its end. After `let (a, b) = e`, the rest of
    /// the block is the body of the `match` that takes the tuple apart (see `destructure`).
    fn stmts(&mut self) -> PResult<Vec<Stmt>> {
        let mut stmts = Vec::new();
        while !self.at(&Tok::Dedent) && !self.at(&Tok::Eof) {
            stmts.push(self.stmt()?);
            if let Some((pat, d, mutable, span)) = self.pending.take() {
                self.depth += 1;
                if self.depth > MAX_NESTING {
                    return Err(Error::new(span, format!("more than {} tuples taken apart in one block", MAX_NESTING)).kind("syntax error"));
                }
                let rest = self.stmts();
                self.depth -= 1;
                stmts.push(destructure(&pat, &d, mutable, span, rest?)?);
                break;
            }
        }
        Ok(stmts)
    }

    /// `[e for x in xs if c for y in ys ...]` (after `e`): a loop that pushes onto a hidden
    /// list, as a block expression (`match (): _ => ...`), so `?` and `return` inside `e` act
    /// on the enclosing function, as in a written-out loop. `{k: v for ...}` (item `Err((k, v))`)
    /// builds a Map.
    fn comprehension(&mut self, item: Result<Expr, (Expr, Expr)>, span: Span) -> PResult<Expr> {
        let close = if item.is_ok() { Tok::RBracket } else { Tok::RBrace };
        enum Clause {
            For(String, Option<Pattern>, Expr, Span),
            If(Expr, Span),
        }
        let mut clauses = Vec::new();
        while !self.at(&close) {
            let sp = self.span();
            if self.at(&Tok::For) {
                self.advance();
                let pat = if self.at(&Tok::LParen) { Some(self.pattern()?) } else { None };
                let var = match &pat {
                    Some(_) => self.hidden_var(),
                    None if self.at(&Tok::Underscore) => {
                        self.advance();
                        self.hidden_var()
                    }
                    None => self.ident("loop variable")?,
                };
                self.expect(Tok::In, "`in`")?;
                let iter = self.expr()?;
                clauses.push(Clause::For(var, pat, iter, sp));
            } else if self.at(&Tok::If) {
                self.advance();
                clauses.push(Clause::If(self.expr()?, sp));
            } else {
                let what = if item.is_ok() { "']' in a list" } else { "'}' in a map" };
                return Err(self.err(format!("expected `for`, `if` or {} comprehension, found {}", what, describe(self.peek()))));
            }
        }
        self.advance();
        let acc = self.hidden_var();
        let var = |n: &str, sp: Span| Expr { kind: ExprKind::Var(n.to_string()), span: sp };
        let (step, empty) = match item {
            Ok(item) => {
                let isp = item.span;
                let push = Expr { kind: ExprKind::Call(Box::new(var(&crate::hygiene::builtin_ref("push"), isp)), vec![var(&acc, isp), item]), span: isp };
                (Stmt::Assign { target: acc.clone(), index: None, value: push, span: isp }, ExprKind::List(vec![]))
            }
            Err((k, v)) => {
                let ksp = k.span;
                (Stmt::Assign { target: acc.clone(), index: Some(k), value: v, span: ksp }, ExprKind::Map(vec![]))
            }
        };
        let mut body = vec![step];
        for c in clauses.into_iter().rev() {
            body = vec![match c {
                Clause::For(v, pat, iter, sp) => {
                    if let Some(p) = pat {
                        body = vec![destructure(&p, &v, false, sp, body)?];
                    }
                    Stmt::For { var: v, iter, body, span: sp }
                }
                Clause::If(cond, sp) => Stmt::Expr(Expr { kind: ExprKind::If(vec![(cond, body)], None), span: sp }),
            }];
        }
        let block = vec![
            Stmt::Let { name: acc.clone(), mutable: true, ty: None, value: Expr { kind: empty, span }, span },
            body.pop().expect("one statement"),
            Stmt::Expr(var(&acc, span)),
        ];
        let unit = Expr { kind: ExprKind::Unit, span };
        Ok(Expr { kind: ExprKind::Match(Box::new(unit), vec![Arm { pattern: Pattern::Wildcard, body: block, span }]), span })
    }

    /// `+=`, `-=`, `*=`, `/=`, `%=` (an operator token followed by `=`)
    fn compound_op(&self) -> Option<BinOp> {
        let op = match self.peek() {
            Tok::Plus => BinOp::Add,
            Tok::Minus => BinOp::Sub,
            Tok::Star => BinOp::Mul,
            Tok::Slash => BinOp::Div,
            Tok::SlashSlash => BinOp::FloorDiv,
            Tok::Percent => BinOp::Mod,
            _ => return None,
        };
        matches!(self.peek_at(1), Tok::Assign).then_some(op)
    }

    fn hidden_var(&mut self) -> String {
        self.hidden += 1;
        format!("#d{}", self.hidden - 1)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let span = self.span();
        // `unsafe:` (36c): a block that may call C functions taking pointers (externs.rs)
        if matches!(self.peek(), Tok::Ident(w) if w == "unsafe") && matches!(self.peek_at(1), Tok::Colon) {
            self.advance();
            self.advance();
            let mut body = self.block()?;
            let mark = Expr { kind: ExprKind::Var(crate::externs::UNSAFE.into()), span };
            body.insert(0, Stmt::Expr(Expr { kind: ExprKind::Call(Box::new(mark), vec![]), span }));
            let unit = Expr { kind: ExprKind::Unit, span };
            return Ok(Stmt::Expr(Expr { kind: ExprKind::Match(Box::new(unit), vec![Arm { pattern: Pattern::Wildcard, body, span }]), span }));
        }
        match self.peek() {
            Tok::Let | Tok::Var => {
                let mutable = self.at(&Tok::Var);
                self.advance();
                if self.at(&Tok::LBracket) {
                    return Err(self.err("a list pattern can only be used in a `match` arm (`match xs: [a, b] => ...`)"));
                }
                if self.at(&Tok::LParen) {
                    // `let (a, b) = e`: `let #d = e`, then one `let` per name (see `destructure`)
                    let pat = self.pattern()?;
                    self.expect(Tok::Assign, "'='")?;
                    let value = self.expr()?;
                    self.end_stmt()?;
                    let d = self.hidden_var();
                    self.pending = Some((pat, d.clone(), mutable, span));
                    return Ok(Stmt::Let { name: d, mutable: false, ty: None, value, span });
                }
                // `let _ = e` runs `e` and ignores its value
                let name = if !mutable && self.at(&Tok::Underscore) {
                    self.advance();
                    self.hidden_var()
                } else {
                    self.ident("variable name")?
                };
                let ty = if self.at(&Tok::Colon) {
                    self.advance();
                    Some(self.type_expr()?)
                } else {
                    None
                };
                self.expect(Tok::Assign, "'='")?;
                let value = self.expr()?;
                self.end_stmt()?;
                Ok(Stmt::Let { name, mutable, ty, value, span })
            }
            Tok::While => {
                self.advance();
                let cond = self.expr()?;
                self.expect(Tok::Colon, "':' after while condition")?;
                let body = self.block()?;
                self.end_stmt()?;
                Ok(Stmt::While { cond, body, span })
            }
            Tok::For => {
                self.advance();
                // `for (k, v) in xs:` takes each element apart at the top of the body
                let pat = if self.at(&Tok::LParen) { Some(self.pattern()?) } else { None };
                let var = match &pat {
                    Some(_) => self.hidden_var(),
                    // `for _ in range(n):` repeats without naming the element
                    None if self.at(&Tok::Underscore) => {
                        self.advance();
                        self.hidden_var()
                    }
                    None => self.ident("loop variable")?,
                };
                self.expect(Tok::In, "`in`")?;
                let iter = self.expr()?;
                self.expect(Tok::Colon, "':' after for clause")?;
                let mut body = self.block()?;
                self.end_stmt()?;
                if let Some(p) = pat {
                    body = vec![destructure(&p, &var, false, span, body)?];
                }
                Ok(Stmt::For { var, iter, body, span })
            }
            // (`yield (a, b)` yields a tuple; `yield(x)` is `yield x`)
            Tok::Ident(w) if w == "yield" && !matches!(self.peek_at(1), Tok::Assign | Tok::Newline | Tok::Dot | Tok::LBracket) => {
                // `yield e` (20a): `#yield(e)`, checked against the generator's `yields T`
                self.advance();
                let e = self.expr()?;
                self.end_stmt()?;
                let sp = e.span;
                let call = Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var("#yield".into()), span }), vec![e]), span: sp };
                Ok(Stmt::Expr(call))
            }
            Tok::Ident(w) if self.contract_at(0) => {
                Err(self.err(format!("a contract is part of what a function promises, so it comes before its code: move this `{}` to the top of the function's body", w)))
            }
            Tok::Break | Tok::Continue => {
                let brk = matches!(self.peek(), Tok::Break);
                self.advance();
                self.end_stmt()?;
                Ok(if brk { Stmt::Break { span } } else { Stmt::Continue { span } })
            }
            Tok::Return => {
                self.advance();
                let value = if matches!(self.peek(), Tok::Newline | Tok::Dedent | Tok::Eof) {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.end_stmt()?;
                Ok(Stmt::Return { value, span })
            }
            _ => {
                let e = self.expr()?;
                if let Some(op) = self.compound_op() {
                    let aspan = self.span();
                    self.advance();
                    self.advance();
                    let value = self.expr()?;
                    self.end_stmt()?;
                    return compound(e, op, value, span, aspan);
                }
                if self.at(&Tok::Assign) {
                    let aspan = self.span();
                    self.advance();
                    let value = self.expr()?;
                    self.end_stmt()?;
                    return assignment(e, value, span, aspan);
                }
                self.end_stmt()?;
                Ok(Stmt::Expr(e))
            }
        }
    }

    // ---------- expressions ----------

    pub fn expr(&mut self) -> PResult<Expr> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(self.err(format!("expression nested more than {} levels deep", MAX_NESTING)));
        }
        let r = self.or_expr();
        self.depth -= 1;
        r
    }

    fn bin(l: Expr, op: BinOp, r: Expr, span: Span) -> Expr {
        Expr { kind: ExprKind::Binary(op, Box::new(l), Box::new(r)), span }
    }

    fn or_expr(&mut self) -> PResult<Expr> {
        let mut l = self.and_expr()?;
        let mut n = 0;
        while self.at(&Tok::Or) && !self.after_block() {
            self.chain(&mut n)?;
            let sp = self.advance().span;
            let r = self.and_expr()?;
            l = Self::bin(l, BinOp::Or, r, sp);
        }
        Ok(l)
    }

    fn and_expr(&mut self) -> PResult<Expr> {
        let mut l = self.not_expr()?;
        let mut n = 0;
        while self.at(&Tok::And) && !self.after_block() {
            self.chain(&mut n)?;
            let sp = self.advance().span;
            let r = self.not_expr()?;
            l = Self::bin(l, BinOp::And, r, sp);
        }
        Ok(l)
    }

    fn not_expr(&mut self) -> PResult<Expr> {
        if self.at(&Tok::Not) {
            self.depth += 1;
            if self.depth > MAX_NESTING {
                return Err(self.err(format!("expression nested more than {} levels deep", MAX_NESTING)));
            }
            let sp = self.advance().span;
            let e = self.not_expr();
            self.depth -= 1;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(e?)), span: sp });
        }
        self.cmp_expr()
    }

    /// Operator chains build left-deep trees; bound their length like nesting.
    fn chain(&self, n: &mut usize) -> PResult<()> {
        *n += 1;
        if *n > MAX_CHAIN {
            return Err(self.err(format!("expression has more than {} operators in a row; split it into smaller parts", MAX_CHAIN)));
        }
        Ok(())
    }

    fn cmp_expr(&mut self) -> PResult<Expr> {
        let l = self.coalesce_expr()?;
        if self.after_block() {
            return Ok(l);
        }
        let op = match self.peek() {
            Tok::EqEq => BinOp::Eq,
            Tok::Ne => BinOp::Ne,
            Tok::Lt => BinOp::Lt,
            Tok::Le => BinOp::Le,
            Tok::Gt => BinOp::Gt,
            Tok::Ge => BinOp::Ge,
            Tok::In => BinOp::In,
            _ => return Ok(l),
        };
        let sp = self.advance().span;
        let r = self.coalesce_expr()?;
        if matches!(self.peek(), Tok::EqEq | Tok::Ne | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge | Tok::In) {
            return Err(self.err("comparisons can't be chained; use `and`"));
        }
        Ok(Self::bin(l, op, r, sp))
    }

    /// `opt ?? default` (M2): the value inside a `Some`, else `default` (evaluated only then).
    /// Binds looser than `+` and tighter than comparisons, and groups to the right.
    fn coalesce_expr(&mut self) -> PResult<Expr> {
        let l = self.add_expr()?;
        if !self.at(&Tok::Coalesce) || self.after_block() {
            return Ok(l);
        }
        let sp = self.advance().span;
        let r = self.coalesce_expr()?;
        let v = self.hidden_var();
        let span = l.span;
        let arm = |pattern: Pattern, e: Expr| Arm { pattern, body: vec![Stmt::Expr(e)], span: sp };
        let some = arm(Pattern::Ctor("Some".into(), vec![Pattern::Bind(v.clone())], sp), Expr { kind: ExprKind::Var(v), span: sp });
        let none = arm(Pattern::Ctor("None".into(), vec![], sp), r);
        Ok(Expr { kind: ExprKind::Match(Box::new(l), vec![some, none]), span })
    }

    fn add_expr(&mut self) -> PResult<Expr> {
        let mut l = self.mul_expr()?;
        let mut n = 0;
        loop {
            if self.after_block() {
                return Ok(l);
            }
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => return Ok(l),
            };
            if matches!(self.peek_at(1), Tok::Assign) {
                // `x += 1`: the statement's operator, not this expression's
                return Ok(l);
            }
            self.chain(&mut n)?;
            let sp = self.advance().span;
            let r = self.mul_expr()?;
            l = Self::bin(l, op, r, sp);
        }
    }

    fn mul_expr(&mut self) -> PResult<Expr> {
        let mut l = self.unary_expr()?;
        let mut n = 0;
        loop {
            if self.after_block() {
                return Ok(l);
            }
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::SlashSlash => BinOp::FloorDiv,
                Tok::Percent => BinOp::Mod,
                _ => return Ok(l),
            };
            if matches!(self.peek_at(1), Tok::Assign) {
                // `x += 1`: the statement's operator, not this expression's
                return Ok(l);
            }
            self.chain(&mut n)?;
            let sp = self.advance().span;
            let r = self.unary_expr()?;
            l = Self::bin(l, op, r, sp);
        }
    }

    fn unary_expr(&mut self) -> PResult<Expr> {
        // `await t` (20d): `wait(t)`
        if matches!(self.peek(), Tok::Ident(w) if w == "await") && matches!(self.peek_at(1), Tok::Ident(_) | Tok::LParen) {
            let sp = self.advance().span;
            self.depth += 1;
            if self.depth > MAX_NESTING {
                return Err(self.err(format!("expression nested more than {} levels deep", MAX_NESTING)));
            }
            let e = self.unary_expr();
            self.depth -= 1;
            let wait = Expr { kind: ExprKind::Var("wait".into()), span: sp };
            return Ok(Expr { kind: ExprKind::Call(Box::new(wait), vec![e?]), span: sp });
        }
        if self.at(&Tok::Minus) || self.at(&Tok::Not) {
            // prefix chains (- - - x) recurse without passing through expr(): count them too
            self.depth += 1;
            if self.depth > MAX_NESTING {
                return Err(self.err(format!("expression nested more than {} levels deep", MAX_NESTING)));
            }
            let r = self.unary_inner();
            self.depth -= 1;
            return r;
        }
        self.postfix_expr()
    }

    fn unary_inner(&mut self) -> PResult<Expr> {
        if self.at(&Tok::Minus) {
            let sp = self.advance().span;
            let e = self.unary_expr()?;
            return Ok(Expr { kind: ExprKind::Unary(UnOp::Neg, Box::new(e)), span: sp });
        }
        self.postfix_expr()
    }

    fn postfix_expr(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        let mut n = 0;
        loop {
            if self.after_block() {
                return Ok(e);
            }
            if matches!(self.peek(), Tok::LParen | Tok::LBracket) {
                self.chain(&mut n)?;
            }
            match self.peek() {
                Tok::LParen => {
                    let sp = self.advance().span;
                    let args = self.call_args()?;
                    e = if args.iter().any(|(n, _)| n.is_some()) {
                        Expr { kind: ExprKind::CallNamed(Box::new(e), args), span: sp }
                    } else {
                        Expr { kind: ExprKind::Call(Box::new(e), args.into_iter().map(|(_, a)| a).collect()), span: sp }
                    };
                }
                Tok::Dot => {
                    self.chain(&mut n)?;
                    let sp = self.advance().span;
                    let f = self.ident("field name after '.'")?;
                    if f == "with" && self.at(&Tok::LParen) {
                        self.advance();
                        let mut ups: Vec<(String, Expr)> = Vec::new();
                        for (name, v) in self.call_args()? {
                            let Some(name) = name else {
                                return Err(Error::new(v.span, "`with` takes named fields: `p.with(x: 1.0)`"));
                            };
                            if ups.iter().any(|(u, _)| *u == name) {
                                return Err(Error::new(v.span, format!("field `{}` is updated twice", name)));
                            }
                            ups.push((name, v));
                        }
                        if ups.is_empty() {
                            return Err(Error::new(sp, "`with` needs at least one field: `p.with(x: 1.0)`"));
                        }
                        e = Expr { kind: ExprKind::With(Box::new(e), ups), span: sp };
                    } else {
                        e = Expr { kind: ExprKind::Field(Box::new(e), f), span: sp };
                    }
                }
                Tok::LBracket => {
                    let sp = self.advance().span;
                    // `x[a:b]`, `x[:b]`, `x[a:]`, `x[:]`: a slice, the builtin `#slice(x, a, b)` or
                    // `#slice_from(x, a)` (a List or a Str; 0 <= a <= b <= len(x), or an error)
                    let lo = if self.at(&Tok::Colon) { None } else { Some(self.expr()?) };
                    if self.at(&Tok::Colon) {
                        self.advance();
                        let hi = if self.at(&Tok::RBracket) { None } else { Some(self.expr()?) };
                        self.expect(Tok::RBracket, "']'")?;
                        let lo = lo.unwrap_or(Expr { kind: ExprKind::Int(0), span: sp });
                        let (f, args) = match hi {
                            Some(h) => ("#slice", vec![e, lo, h]),
                            None => ("#slice_from", vec![e, lo]),
                        };
                        e = Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var(f.into()), span: sp }), args), span: sp };
                        continue;
                    }
                    let idx = lo.expect("an index");
                    self.expect(Tok::RBracket, "']'")?;
                    e = Expr { kind: ExprKind::Index(Box::new(e), Box::new(idx)), span: sp };
                }
                Tok::Question => {
                    self.chain(&mut n)?;
                    let sp = self.advance().span;
                    e = Expr { kind: ExprKind::Try(Box::new(e)), span: sp };
                }
                _ => return Ok(e),
            }
        }
    }

    /// `else` / `elif` may follow on the same line, or on the next line at the same indentation.
    fn continues_with(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            return true;
        }
        if self.at(&Tok::Newline) && self.peek_at(1) == t {
            self.advance();
            return true;
        }
        false
    }

    /// `f"a{x}b{y:.2}"` becomes `"a" + str(x) + "b" + format_float(y, 2)`; a width pads:
    /// `{n:>6}` is `#pad(n, 6, 2)` (align: 0 numbers right and the rest left, 1 `<`, 2 `>`, 3 `^`).
    fn fstring(&mut self, parts: Vec<crate::lexer::FPart>, span: Span) -> PResult<Expr> {
        use crate::lexer::FPart;
        let mut acc: Option<Expr> = None;
        for p in parts {
            let piece = match p {
                FPart::Lit(t) => Expr { kind: ExprKind::Str(t), span },
                FPart::Expr { src, line, col, decimals, width, align } => {
                    let mut toks = crate::lexer::lex(&src).map_err(|e| Error::new(Span { line, col: col + e.span.col - 1 }, e.msg))?;
                    for t in &mut toks {
                        t.span = Span { line, col: col + t.span.col.saturating_sub(1) };
                    }
                    let mut sub = parser(toks, self.depth);
                    let e = sub.expr()?;
                    if !matches!(sub.peek(), Tok::Newline | Tok::Eof) {
                        return Err(sub.err("expected `}` after the expression in an f-string"));
                    }
                    let esp = e.span;
                    let call = |name: &str, args: Vec<Expr>| Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var(name.into()), span: esp }), args), span: esp };
                    let int = |v: i64| Expr { kind: ExprKind::Int(v), span: esp };
                    let text = match decimals {
                        Some(n) => call("format_float", vec![e, int(n as i64)]),
                        None if width.is_some() => e,
                        None => call("#b.str", vec![e]),
                    };
                    match width {
                        Some(w) => {
                            let code = match align {
                                Some('<') => 1,
                                Some('>') => 2,
                                Some('^') => 3,
                                _ if decimals.is_some() => 2, // a formatted number
                                _ => 0,
                            };
                            call("#pad", vec![text, int(w as i64), int(code)])
                        }
                        None => text,
                    }
                }
            };
            acc = Some(match acc {
                None => piece,
                Some(a) => Expr { kind: ExprKind::Binary(BinOp::Add, Box::new(a), Box::new(piece)), span },
            });
        }
        Ok(acc.unwrap_or(Expr { kind: ExprKind::Str(String::new()), span }))
    }

    fn primary(&mut self) -> PResult<Expr> {
        let span = self.span();
        let mk = |kind| Ok(Expr { kind, span });
        match self.peek().clone() {
            Tok::Int(v) => {
                self.advance();
                mk(ExprKind::Int(v))
            }
            Tok::Float(v) => {
                self.advance();
                mk(ExprKind::Float(v))
            }
            Tok::Str(s) => {
                self.advance();
                mk(ExprKind::Str(s))
            }
            Tok::FStr(parts) => {
                self.advance();
                self.fstring(parts, span)
            }
            Tok::True => {
                self.advance();
                mk(ExprKind::Bool(true))
            }
            Tok::False => {
                self.advance();
                mk(ExprKind::Bool(false))
            }
            Tok::Ident(n) => {
                self.advance();
                mk(ExprKind::Var(n))
            }
            Tok::LParen => {
                self.advance();
                if self.at(&Tok::RParen) {
                    self.advance();
                    return mk(ExprKind::Unit);
                }
                let e = self.expr()?;
                if self.at(&Tok::Comma) {
                    // `(a, b, ...)`: a tuple (a trailing comma is allowed)
                    let mut xs = vec![e];
                    while self.at(&Tok::Comma) {
                        self.advance();
                        if self.at(&Tok::RParen) {
                            break;
                        }
                        xs.push(self.expr()?);
                    }
                    self.expect(Tok::RParen, "')'")?;
                    let ctor = Expr { kind: ExprKind::Var(tuple_name(xs.len())), span };
                    return mk(ExprKind::Call(Box::new(ctor), xs));
                }
                self.expect(Tok::RParen, "')'")?;
                Ok(e)
            }
            Tok::LBrace => {
                self.advance();
                let mut pairs = Vec::new();
                while !self.at(&Tok::RBrace) {
                    let k = self.expr()?;
                    self.expect(Tok::Colon, "':' between a key and its value (`{key: value}`)")?;
                    let v = self.expr()?;
                    if pairs.is_empty() && self.at(&Tok::For) {
                        return self.comprehension(Err((k, v)), span);
                    }
                    pairs.push((k, v));
                    if !self.at(&Tok::RBrace) {
                        self.expect(Tok::Comma, "',' or '}'")?;
                    }
                }
                self.advance();
                mk(ExprKind::Map(pairs))
            }
            Tok::LBracket => {
                self.advance();
                let mut items = Vec::new();
                while !self.at(&Tok::RBracket) {
                    items.push(self.expr()?);
                    if items.len() == 1 && self.at(&Tok::For) {
                        let e = items.pop().expect("just pushed");
                        return self.comprehension(Ok(e), span);
                    }
                    if !self.at(&Tok::RBracket) {
                        self.expect(Tok::Comma, "',' or ']'")?;
                    }
                }
                self.advance();
                mk(ExprKind::List(items))
            }
            Tok::Fn => {
                self.advance();
                let saved = std::mem::take(&mut self.param_pats);
                let params = self.params()?;
                let pats = std::mem::replace(&mut self.param_pats, saved);
                self.expect(Tok::FatArrow, "'=>' after lambda parameters")?;
                let mut body = self.expr()?;
                for (d, pat, sp) in pats.into_iter().rev() {
                    match destructure(&pat, &d, false, sp, vec![Stmt::Expr(body)])? {
                        Stmt::Expr(e) => body = e,
                        _ => unreachable!("destructure gives a match"),
                    }
                }
                mk(ExprKind::Lambda(params, Box::new(body)))
            }
            Tok::If => {
                self.advance();
                let mut branches = Vec::new();
                let cond = self.expr()?;
                self.expect(Tok::Colon, "':' after if condition")?;
                let body = self.block()?;
                branches.push((cond, body));
                let mut else_body = None;
                loop {
                    if self.continues_with(&Tok::Elif) {
                        self.advance();
                        let c = self.expr()?;
                        self.expect(Tok::Colon, "':' after elif condition")?;
                        let b = self.block()?;
                        branches.push((c, b));
                    } else if self.continues_with(&Tok::Else) {
                        self.advance();
                        self.expect(Tok::Colon, "':' after else")?;
                        else_body = Some(self.block()?);
                        break;
                    } else {
                        break;
                    }
                }
                mk(ExprKind::If(branches, else_body))
            }
            Tok::Match => {
                self.advance();
                let scrut = self.expr()?;
                self.expect(Tok::Colon, "':' after match subject")?;
                self.expect(Tok::Newline, "end of line after `match ...:`")?;
                self.expect(Tok::Indent, "indented match arms")?;
                let mut arms = Vec::new();
                while !self.at(&Tok::Dedent) {
                    let aspan = self.span();
                    self.in_arm = true;
                    let pattern = self.pattern();
                    self.in_arm = false;
                    let pattern = pattern?;
                    self.expect(Tok::FatArrow, "'=>' after pattern")?;
                    // (on the same line: an expression, or `return x` / `break` / `x = v`)
                    let body = self.block()?;
                    if self.at(&Tok::Newline) {
                        self.advance();
                    }
                    arms.push(Arm { pattern, body, span: aspan });
                }
                self.advance();
                if arms.iter().any(|a| has_list(&a.pattern)) {
                    return self.list_match(scrut, arms, span);
                }
                mk(ExprKind::Match(Box::new(scrut), arms))
            }
            Tok::SlashSlash => Err(self.err("expected an expression, found `//` (a comment starts with `#`)")),
            other => Err(self.err(format!("expected an expression, found {}", describe(&other)))),
        }
    }

    /// `(a, b, name: c)`: positional arguments first, then named ones.
    fn call_args(&mut self) -> PResult<Vec<(Option<String>, Expr)>> {
        let mut args: Vec<(Option<String>, Expr)> = Vec::new();
        while !self.at(&Tok::RParen) {
            if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == &Tok::Colon {
                let f = self.ident("argument name")?;
                self.advance();
                args.push((Some(f), self.expr()?));
            } else {
                let sp = self.span();
                let a = self.expr()?;
                if args.iter().any(|(n, _)| n.is_some()) {
                    return Err(Error::new(sp, "positional arguments must come before named ones"));
                }
                args.push((None, a));
            }
            if !self.at(&Tok::RParen) {
                self.expect(Tok::Comma, "',' or ')'")?;
            }
        }
        self.advance();
        Ok(args)
    }

    fn pattern(&mut self) -> PResult<Pattern> {
        let span = self.span();
        match self.peek().clone() {
            Tok::LBracket => {
                // `[p, q]`, with at most one `..` or `..name` among them (#15)
                if !self.in_arm {
                    return Err(Error::new(span, "a list pattern can only be used in a `match` arm"));
                }
                self.advance();
                let mut elems = Vec::new();
                let mut rest: Option<(usize, Option<String>)> = None;
                while !self.at(&Tok::RBracket) {
                    if self.at(&Tok::Dot) && self.peek_at(1) == &Tok::Dot {
                        let rspan = self.span();
                        self.advance();
                        self.advance();
                        if rest.is_some() {
                            return Err(Error::new(rspan, "a list pattern can have only one `..`"));
                        }
                        let name = match self.peek().clone() {
                            Tok::Ident(n) => {
                                self.advance();
                                Some(n)
                            }
                            Tok::Underscore => {
                                self.advance();
                                None
                            }
                            _ => None,
                        };
                        rest = Some((elems.len(), name));
                    } else {
                        elems.push(self.pattern()?);
                    }
                    if !self.at(&Tok::RBracket) {
                        self.expect(Tok::Comma, "',' or ']'")?;
                    }
                }
                self.advance();
                Ok(Pattern::List(elems, rest, span))
            }
            Tok::LParen => {
                // `(p, q, ...)`: a tuple; `(p)` is just p; `()` is the unit value (matches it)
                self.advance();
                if self.at(&Tok::RParen) {
                    self.advance();
                    return Ok(Pattern::Wildcard);
                }
                let mut subs = vec![self.pattern()?];
                let mut tuple = false;
                while self.at(&Tok::Comma) {
                    tuple = true;
                    self.advance();
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    subs.push(self.pattern()?);
                }
                self.expect(Tok::RParen, "')'")?;
                if !tuple {
                    return Ok(subs.pop().unwrap());
                }
                Ok(Pattern::Ctor(tuple_name(subs.len()), subs, span))
            }
            Tok::Underscore => {
                self.advance();
                Ok(Pattern::Wildcard)
            }
            Tok::Int(v) => {
                self.advance();
                Ok(Pattern::Int(v))
            }
            Tok::Minus => {
                self.advance();
                match self.peek().clone() {
                    Tok::Int(v) => {
                        self.advance();
                        Ok(Pattern::Int(-v))
                    }
                    _ => Err(self.err("expected integer after '-' in pattern")),
                }
            }
            Tok::Str(s) => {
                self.advance();
                Ok(Pattern::Str(s))
            }
            Tok::True => {
                self.advance();
                Ok(Pattern::Bool(true))
            }
            Tok::False => {
                self.advance();
                Ok(Pattern::Bool(false))
            }
            Tok::Ident(n) => {
                self.advance();
                // `geo.Circle(r)`: a constructor from a module
                let mut n = n;
                if self.at(&Tok::Dot) && matches!(self.peek_at(1), Tok::Ident(c) if c.chars().next().map_or(false, |c| c.is_uppercase())) {
                    self.advance();
                    n = format!("{}.{}", n, self.ident("constructor")?);
                }
                if n.rsplit('.').next().unwrap_or("").chars().next().map_or(false, |c| c.is_uppercase()) {
                    let mut subs = Vec::new();
                    let mut named: Vec<(String, Pattern)> = Vec::new();
                    if self.at(&Tok::LParen) {
                        self.advance();
                        while !self.at(&Tok::RParen) {
                            if matches!(self.peek(), Tok::Ident(_)) && self.peek_at(1) == &Tok::Colon {
                                let fspan = self.span();
                                let f = self.ident("field name")?;
                                self.advance();
                                if named.iter().any(|(g, _)| *g == f) {
                                    return Err(Error::new(fspan, format!("field `{}` appears twice in this pattern", f)));
                                }
                                named.push((f, self.pattern()?));
                            } else {
                                if !named.is_empty() {
                                    return Err(self.err("positional patterns must come before named ones"));
                                }
                                subs.push(self.pattern()?);
                            }
                            if !self.at(&Tok::RParen) {
                                self.expect(Tok::Comma, "',' or ')'")?;
                            }
                        }
                        self.advance();
                    }
                    if !named.is_empty() {
                        if !subs.is_empty() {
                            return Err(Error::new(span, "use either positions or field names in a pattern, not both"));
                        }
                        return Ok(Pattern::CtorNamed(n, named, span));
                    }
                    Ok(Pattern::Ctor(n, subs, span))
                } else {
                    Ok(Pattern::Bind(n))
                }
            }
            other => Err(self.err(format!("expected a pattern, found {}", describe(&other)))),
        }
    }
}

/// `let (a, (b, _)) = #d` followed by the rest of the block, as one `match` that takes the
/// tuple apart and holds the rest: `match #d: (#a, (#b, _)) => let a = #a; let b = #b; rest`.
/// A tuple always matches; taking it apart once lets its parts move into the names (no counts
/// change). The hidden binders make `var` possible (match binders are immutable). Names, `_`
/// and tuples only.
fn destructure(pat: &Pattern, src: &str, mutable: bool, span: Span, rest: Vec<Stmt>) -> PResult<Stmt> {
    fn names(p: &Pattern, out: &mut Vec<String>, span: Span) -> PResult<()> {
        match p {
            Pattern::Bind(n) => {
                if out.contains(n) {
                    return Err(Error::new(span, format!("`{}` appears twice in this pattern", n)).kind("syntax error"));
                }
                out.push(n.clone());
                Ok(())
            }
            Pattern::Wildcard => Ok(()),
            Pattern::Ctor(c, subs, _) if tuple_size(c).is_some() => subs.iter().try_for_each(|q| names(q, out, span)),
            _ => Err(Error::new(span, "only names, `_` and tuples can be taken apart here (use `match` for other patterns)").kind("syntax error")),
        }
    }
    let mut ns = Vec::new();
    names(pat, &mut ns, span)?;
    if !matches!(pat, Pattern::Ctor(..)) {
        return Err(Error::new(span, "expected a tuple pattern like `(a, b)`").kind("syntax error"));
    }
    Ok(flat(pat, src, mutable, span, rest))
}

/// One level of `destructure`: a flat pattern (names and `_`), so the tuple's parts move out
/// (drop specialization handles flat patterns); a nested tuple gets a hidden name and its own
/// `match` inside.
fn flat(pat: &Pattern, src: &str, mutable: bool, span: Span, rest: Vec<Stmt>) -> Stmt {
    let var = |n: &str| Expr { kind: ExprKind::Var(n.to_string()), span };
    let Pattern::Ctor(c, subs, sp) = pat else { unreachable!("checked: a tuple pattern") };
    let mut lets = Vec::new();
    let mut inner: Vec<(&Pattern, String)> = Vec::new();
    let flat_subs: Vec<Pattern> = subs
        .iter()
        .enumerate()
        .map(|(i, q)| match q {
            // `let`: the name is bound by the pattern itself (so it can borrow from a tuple that
            // stays alive); `var`: a hidden binder, then a mutable copy
            Pattern::Bind(n) if !mutable => Pattern::Bind(n.clone()),
            Pattern::Bind(n) => {
                lets.push(Stmt::Let { name: n.clone(), mutable, ty: None, value: var(&format!("#{}", n)), span });
                Pattern::Bind(format!("#{}", n))
            }
            Pattern::Ctor(..) => {
                let h = format!("{}.{}", src, i);
                inner.push((q, h.clone()));
                Pattern::Bind(h)
            }
            _ => Pattern::Wildcard,
        })
        .collect();
    let mut body = rest;
    for (q, h) in inner.into_iter().rev() {
        body = vec![flat(q, &h, mutable, span, body)];
    }
    lets.extend(body);
    if lets.is_empty() {
        lets.push(Stmt::Expr(Expr { kind: ExprKind::Unit, span }));
    }
    let arm = Arm { pattern: Pattern::Ctor(c.clone(), flat_subs, *sp), body: lets, span };
    Stmt::Expr(Expr { kind: ExprKind::Match(Box::new(var(src)), vec![arm]), span })
}

/// `target = value` where target is `name`, `name[index]`, or a tuple of targets:
/// `(a, b) = (b, a + b)` evaluates the right side first, then assigns each part
/// (`match value: (#a.0, #a.1) => a = #a.0; b = #a.1`).
fn assignment(target: Expr, value: Expr, span: Span, aspan: Span) -> PResult<Stmt> {
    assign_at(target, value, span, aspan, "#a")
}

/// `t op= v` is `t = t op v` (the target, with any indexes, is read and then written)
fn compound(target: Expr, op: BinOp, value: Expr, span: Span, aspan: Span) -> PResult<Stmt> {
    fn place(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Var(_) => true,
            ExprKind::Index(b, _) => place(b),
            _ => false,
        }
    }
    if !place(&target) {
        return Err(Error::new(aspan, "can only update `name` or `name[index]` with an operator like `+=`").kind("syntax error"));
    }
    let read = Expr { kind: ExprKind::Binary(op, Box::new(target.clone()), Box::new(value)), span: aspan };
    assignment(target, read, span, aspan)
}

fn assign_at(target: Expr, value: Expr, span: Span, aspan: Span, path: &str) -> PResult<Stmt> {
    let bad = || Err(Error::new(aspan, "can only assign to `name`, `name[index]` or a tuple of those").kind("syntax error"));
    if let ExprKind::Call(f, parts) = &target.kind {
        if let ExprKind::Var(c) = &f.kind {
            if tuple_size(c).is_some() {
                let names: Vec<String> = (0..parts.len()).map(|k| format!("{}.{}", path, k)).collect();
                let mut body = Vec::new();
                for (p, n) in parts.iter().zip(&names) {
                    body.push(assign_at(p.clone(), Expr { kind: ExprKind::Var(n.clone()), span }, span, aspan, n)?);
                }
                body.push(Stmt::Expr(Expr { kind: ExprKind::Unit, span }));
                let arm = Arm { pattern: Pattern::Ctor(c.clone(), names.into_iter().map(Pattern::Bind).collect(), span), body, span };
                return Ok(Stmt::Expr(Expr { kind: ExprKind::Match(Box::new(value), vec![arm]), span }));
            }
        }
    }
    match target.kind {
        ExprKind::Var(name) => Ok(Stmt::Assign { target: name, index: None, value, span }),
        ExprKind::Index(base, idx) => match base.kind {
            ExprKind::Var(name) => Ok(Stmt::Assign { target: name, index: Some(*idx), value, span }),
            ExprKind::Index(..) => nested_assign(Expr { kind: ExprKind::Index(base, idx), span: target.span }, value, span, path).ok_or(()).or_else(|_| bad()),
            _ => bad(),
        },
        _ => bad(),
    }
}

/// A container `nested_assign` takes a row into (`#a.r1`, `#a.r2`, ...): the interpreter moves
/// the row out of its container instead of sharing it, since it is put back right after.
pub fn is_row_take(name: &str) -> bool {
    name.starts_with('#') && name.rsplit_once(".r").map_or(false, |(_, k)| !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit()))
}

/// `g[r][c] = v`: the value, then the indexes left to right, then the row is taken out
/// (`var row = g[r]`: a take, so a unique row is updated in place), updated and put back.
fn nested_assign(target: Expr, value: Expr, span: Span, path: &str) -> Option<Stmt> {
    let mut idxs = Vec::new();
    let mut t = target;
    let root = loop {
        match t.kind {
            ExprKind::Index(b, i) => {
                idxs.push(*i);
                t = *b;
            }
            ExprKind::Var(n) => break n,
            _ => return None,
        }
    };
    idxs.reverse();
    let ex = |k: ExprKind| Expr { kind: k, span };
    let var = |n: &str| ex(ExprKind::Var(n.to_string()));
    let mut block = vec![Stmt::Let { name: format!("{}.v", path), mutable: false, ty: None, value, span }];
    let names: Vec<String> = (0..idxs.len()).map(|k| format!("{}.i{}", path, k)).collect();
    for (i, n) in idxs.into_iter().zip(&names) {
        block.push(Stmt::Let { name: n.clone(), mutable: false, ty: None, value: i, span });
    }
    // containers: root, #a.r1, #a.r2, ...; the last index assigns the value
    let conts: Vec<String> = std::iter::once(root).chain((1..names.len()).map(|k| format!("{}.r{}", path, k))).collect();
    for k in 1..names.len() {
        let read = ex(ExprKind::Index(Box::new(var(&conts[k - 1])), Box::new(var(&names[k - 1]))));
        block.push(Stmt::Let { name: conts[k].clone(), mutable: true, ty: None, value: read, span });
    }
    let last = names.len() - 1;
    block.push(Stmt::Assign { target: conts[last].clone(), index: Some(var(&names[last])), value: var(&format!("{}.v", path)), span });
    for k in (1..names.len()).rev() {
        block.push(Stmt::Assign { target: conts[k - 1].clone(), index: Some(var(&names[k - 1])), value: var(&conts[k]), span });
    }
    block.push(Stmt::Expr(ex(ExprKind::Unit)));
    Some(Stmt::Expr(ex(ExprKind::Match(Box::new(ex(ExprKind::Unit)), vec![Arm { pattern: Pattern::Wildcard, body: block, span }]))))
}

/// Library functions written in Trine (M1), added to a program that uses them and doesn't
/// define them itself. They run like the program's own code in every engine (steps included).
/// Trine's library, written in Trine: each group is added, whole, to a program that uses one of
/// its names and doesn't define it (a program's own `enumerate` wins). Spans inside a group are
/// numbered as a module named after it, so a message in library code shows where.
const LIBRARY: &[(&str, &str)] = &[
    ("enumerate.tr", "fn enumerate(xs):\n  var out = []\n  var i = 0\n  for x in xs:\n    out = push(out, (i, x))\n    i = i + 1\n  out\n"),
    ("zip.tr", "fn zip(xs, ys):\n  var out = []\n  for i in range(min(len(xs), len(ys))):\n    out = push(out, (xs[i], ys[i]))\n  out\n"),
    ("json.tr", include_str!("std/json.tr")),
    ("time.tr", include_str!("std/time.tr")),
    ("io.tr", include_str!("std/io.tr")),
    ("python.tr", include_str!("std/python.tr")),
    ("fake.tr", include_str!("std/fake.tr")),
    ("db.tr", include_str!("std/db.tr")),
    ("web.tr", include_str!("std/web.tr")),
];

/// The names a library group defines (functions, types, constructors)
fn group_names(p: &Program) -> Vec<String> {
    let mut out = Vec::new();
    for it in &p.items {
        match it {
            Item::Fn(f) => out.push(f.name.clone()),
            Item::Type(t) => {
                out.push(t.name.clone());
                out.extend(t.variants.iter().map(|v| v.name.clone()));
            }
            _ => {}
        }
    }
    out
}

/// Built-in constants: `PI`, `TAU`, `E` (a program's own definition wins).
const CONSTANTS: &[(&str, f64)] = &[("PI", std::f64::consts::PI), ("TAU", std::f64::consts::TAU), ("E", std::f64::consts::E)];

/// The loop for `sum(xs)` (from the first element; an empty list stops with an error),
/// `sum(xs, start)`, `min(xs)` or `max(xs)`, as a block expression
fn list_fold(which: &str, mut args: Vec<Expr>, span: Span, fresh: &mut usize) -> ExprKind {
    let mut name = || {
        *fresh += 1;
        format!("#f{}", *fresh - 1)
    };
    let (xs, acc, i) = (name(), name(), name());
    let ex = |k: ExprKind| Expr { kind: k, span };
    let var = |n: &str| ex(ExprKind::Var(n.to_string()));
    let call = |f: &str, a: Vec<Expr>| ex(ExprKind::Call(Box::new(var(f)), a));
    let start = if args.len() == 2 { args.pop() } else { None };
    let list = args.pop().expect("one argument");
    let elem = ex(ExprKind::Index(Box::new(var(&xs)), Box::new(var(&i))));
    let mut body = Vec::new();
    let (init, from) = match start {
        Some(s) => (s, ex(ExprKind::Int(0))),
        None => {
            let msg = match which {
                "sum" => "sum of an empty list (give a start value: `sum(xs, 0)` or `sum(xs, 0.0)`)".to_string(),
                w => format!("{} of an empty list", w),
            };
            let empty = ex(ExprKind::Binary(BinOp::Eq, Box::new(call("#b.len", vec![var(&xs)])), Box::new(ex(ExprKind::Int(0)))));
            body.push(Stmt::Expr(ex(ExprKind::If(vec![(empty, vec![Stmt::Expr(call("#fail", vec![ex(ExprKind::Str(msg))]))])], None))));
            (ex(ExprKind::Index(Box::new(var(&xs)), Box::new(ex(ExprKind::Int(0))))), ex(ExprKind::Int(1)))
        }
    };
    body.push(Stmt::Let { name: acc.clone(), mutable: true, ty: None, value: init, span });
    let step = match which {
        "sum" => Stmt::Assign { target: acc.clone(), index: None, value: ex(ExprKind::Binary(BinOp::Add, Box::new(var(&acc)), Box::new(elem))), span },
        w => {
            let op = if w == "min" { BinOp::Lt } else { BinOp::Gt };
            let better = ex(ExprKind::Binary(op, Box::new(elem.clone()), Box::new(var(&acc))));
            Stmt::Expr(ex(ExprKind::If(vec![(better, vec![Stmt::Assign { target: acc.clone(), index: None, value: elem, span }])], None)))
        }
    };
    let range = call("#b.range", vec![from, call("#b.len", vec![var(&xs)])]);
    body.push(Stmt::For { var: i, iter: range, body: vec![step], span });
    body.push(Stmt::Expr(var(&acc)));
    ExprKind::Match(Box::new(list), vec![Arm { pattern: Pattern::Bind(xs), body, span }])
}

/// Library groups parsed once per process (the language server loads programs again and
/// again): the names each group defines, and its items for a given module number
struct LibCache {
    names: Vec<Option<Vec<String>>>,
    items: HashMap<(usize, u32), (Vec<Item>, Vec<usize>)>,
}
static LIB_CACHE: std::sync::Mutex<Option<LibCache>> = std::sync::Mutex::new(None);

fn library_group(g: usize, k: u32) -> PResult<Vec<Item>> {
    let mut c = LIB_CACHE.lock().unwrap();
    let c = c.get_or_insert_with(|| LibCache { names: vec![None; LIBRARY.len()], items: HashMap::new() });
    if let Some((items, sizes)) = c.items.get(&(g, k)) {
        for n in sizes {
            tuple_name(*n);
        }
        return Ok(items.clone());
    }
    let mut toks = crate::lexer::lex(LIBRARY[g].1)?;
    for t in &mut toks {
        t.span.line += k * crate::modules::LINE_BASE;
    }
    let (raw, sizes) = with_tuple_sizes(|| parse_raw(toks, LIBRARY[g].1));
    let raw = raw?;
    c.names[g] = Some(group_names(&raw.prog));
    c.items.insert((g, k), (raw.prog.items.clone(), sizes));
    Ok(raw.prog.items)
}

/// The names a library group defines, read off its text (functions, types, constructors at the
/// left margin) without parsing it: every load asks, so this stays cheap
fn scan_names(src: &str) -> Vec<String> {
    let ident = |t: &str| -> String { t.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect() };
    let mut out = Vec::new();
    for l in src.lines() {
        if let Some(r) = l.strip_prefix("fn ") {
            out.push(ident(r));
        } else if let Some(r) = l.strip_prefix("type ") {
            out.push(ident(r));
            if let Some((_, ctors)) = r.split_once('=') {
                out.extend(ctors.split('|').map(ident).filter(|n| !n.is_empty()));
            }
        } else if let Some(r) = l.trim_start().strip_prefix("| ") {
            if l.starts_with("  ") {
                out.push(ident(r));
            }
        }
    }
    out
}

fn library_names(g: usize) -> PResult<Vec<String>> {
    let names = scan_names(LIBRARY[g].1);
    #[cfg(debug_assertions)]
    {
        let toks = crate::lexer::lex(LIBRARY[g].1)?;
        let (raw, _) = with_tuple_sizes(|| parse_raw(toks, LIBRARY[g].1));
        let mut a = group_names(&raw?.prog);
        let mut b = names.clone();
        a.sort();
        b.sort();
        assert_eq!(a, b, "library {}: scanned names differ from parsed ones", LIBRARY[g].0);
    }
    Ok(names)
}

/// The types that signatures and type definitions name: `fn f(db: Db)` uses the library's `Db`
fn types_named(prog: &Program, out: &mut HashSet<String>) {
    fn ty(t: &TypeExpr, out: &mut HashSet<String>) {
        match t {
            TypeExpr::Named(n, args) => {
                if n.starts_with(|c: char| c.is_uppercase()) {
                    out.insert(n.clone());
                }
                args.iter().for_each(|a| ty(a, out));
            }
            TypeExpr::Func(args, ret) => {
                args.iter().for_each(|a| ty(a, out));
                ty(ret, out);
            }
        }
    }
    for i in &prog.items {
        match i {
            Item::Fn(f) => f.params.iter().filter_map(|p| p.ty.as_ref()).chain(f.ret.as_ref()).for_each(|t| ty(t, out)),
            Item::Type(d) => d.variants.iter().flat_map(|v| &v.fields).for_each(|t| ty(t, out)),
            _ => {}
        }
    }
}

fn add_library(prog: &mut Program) -> PResult<()> {
    let defined = |prog: &Program, n: &str| {
        prog.items.iter().any(|i| match i {
            Item::Fn(f) => f.name == n,
            Item::Type(t) => t.name == n || t.variants.iter().any(|v| v.name == n),
            _ => false,
        })
    };
    let mut added = vec![false; LIBRARY.len()];
    loop {
        let mut changed = false;
        // every name the program (as it grows) uses, and defines: one walk per round
        let mut used_names = crate::types::names_used(prog);
        // the program's own variables aren't the library's: `let query = ...` doesn't bring in db.tr,
        // whose types could then clash with the program's
        let free: HashSet<String> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(crate::graph::free_names(f)) } else { None }).flatten().collect();
        used_names.retain(|n| free.contains(n) || n.starts_with(|c: char| c.is_uppercase()));
        types_named(prog, &mut used_names);
        let mut own: HashSet<&str> = HashSet::new();
        for i in &prog.items {
            match i {
                Item::Fn(f) => {
                    own.insert(&f.name);
                }
                Item::Type(t) => {
                    own.insert(&t.name);
                    own.extend(t.variants.iter().map(|v| v.name.as_str()));
                }
                _ => {}
            }
        }
        let mut new_items = Vec::new();
        for (g, (file, src)) in LIBRARY.iter().enumerate() {
            if added[g] {
                continue;
            }
            let names = library_names(g)?;
            let used = names.iter().any(|n| !own.contains(n.as_str()) && used_names.contains(n));
            if !used {
                continue;
            }
            let k = crate::modules::register_library(&format!("<library>/{}", file), src);
            let items = library_group(g, k)?;
            if let Some(n) = names.iter().find(|n| defined(prog, n)) {
                let at = prog.items.iter().find_map(|i| match i {
                    Item::Fn(f) if &f.name == n => Some(f.span),
                    Item::Type(t) if &t.name == n || t.variants.iter().any(|v| &v.name == n) => Some(t.span),
                    _ => None,
                });
                let public: Vec<&String> = names.iter().filter(|m| !m.contains('_') || !m.starts_with(file.trim_end_matches(".tr"))).take(4).collect();
                return Err(Error::new(
                    at.unwrap_or_default(),
                    format!(
                        "`{}` is also defined by Trine's library ({}: {}, ...), which this program uses: rename yours",
                        n,
                        file,
                        public.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            for mut item in items {
                match &mut item {
                    // (line 0: not the program's own code, for docs, lint and the editor)
                    Item::Fn(f) => f.span = Span::default(),
                    Item::Type(t) => t.span = Span::default(),
                    _ => {}
                }
                new_items.push(item);
            }
            added[g] = true;
            changed = true;
        }
        prog.items.append(&mut new_items);
        if !changed {
            // a pretend world is for tests: a program that ran with one would only look as if it worked
            const FAKES: &[&str] = &["fake_sys", "fake_dir", "fake_sys_from", "fake_dir_from"];
            if FAKES.iter().any(|n| used_names.contains(*n)) {
                for i in &prog.items {
                    let Item::Fn(f) = i else { continue };
                    if f.span.line == 0 || test_name(&f.name).is_some() {
                        continue;
                    }
                    let free = crate::graph::free_names(f);
                    let mine = |n: &str| prog.items.iter().any(|i| matches!(i, Item::Fn(g) if g.name == n && g.span.line > 0));
                    if let Some(n) = FAKES.iter().find(|n| free.contains(**n) && !mine(n)) {
                        return Err(Error::new(f.span, format!("`{}` works only in a `test` block: make it there, and pass it to `{}`", n, f.name)));
                    }
                }
            }
            break;
        }
    }
    // `sum(xs)`, `sum(xs, start)`, `min(xs)`, `max(xs)` over a list: loops at the call site (so
    // an empty list's error points at the call); the builtin forms (`sum(n, zero, f)`,
    // `min(a, b)`) keep their arity
    let mut fresh = 0;
    let own: Vec<&str> = ["sum", "min", "max"].into_iter().filter(|n| defined(prog, n)).collect();
    let own_assert = (defined(prog, "assert"), defined(prog, "assert_eq"));
    for item in prog.items.iter_mut() {
        if let Item::Fn(f) = item {
            crate::consts::walk_block(&mut f.body, &mut |e: &mut Expr| {
                let ExprKind::Call(callee, args) = &mut e.kind else { return };
                let ExprKind::Var(name) = &callee.kind else { return };
                // `print(a, b, c)`: the parts' text joined by spaces; `print()`: an empty line
                if name == "print" && args.len() != 1 {
                    let sp = e.span;
                    let ex = |k: ExprKind| Expr { kind: k, span: sp };
                    let text = std::mem::take(args)
                        .into_iter()
                        .map(|a| {
                            let asp = a.span;
                            Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var("#b.str".into()), span: asp }), vec![a]), span: asp }
                        })
                        .reduce(|x, y| ex(ExprKind::Binary(BinOp::Add, Box::new(ex(ExprKind::Binary(BinOp::Add, Box::new(x), Box::new(ex(ExprKind::Str(" ".into())))))), Box::new(y))))
                        .unwrap_or_else(|| ex(ExprKind::Str(String::new())));
                    *args = vec![text];
                    return;
                }
                // `assert(c)`, `assert(c, "why")`, `assert_eq(a, b)` (M7): checks at the call, so a
                // failure points there
                if (name == "assert" && (args.len() == 1 || args.len() == 2) && !own_assert.0) || (name == "assert_eq" && args.len() == 2 && !own_assert.1) {
                    let sp = e.span;
                    let ex = |k: ExprKind| Expr { kind: k, span: sp };
                    let var = |n: &str| ex(ExprKind::Var(n.into()));
                    let call = |f: &str, a: Vec<Expr>| ex(ExprKind::Call(Box::new(var(f)), a));
                    let fail = |m: Expr| Stmt::Expr(call("#fail", vec![m]));
                    let add = |a: Expr, b: Expr| ex(ExprKind::Binary(BinOp::Add, Box::new(a), Box::new(b)));
                    let lit = |s: &str| ex(ExprKind::Str(s.into()));
                    let mut a = std::mem::take(args);
                    let body = if name == "assert" {
                        let msg = if a.len() == 2 { add(lit("assertion failed: "), a.pop().unwrap()) } else { lit("assertion failed") };
                        let c = a.pop().unwrap();
                        vec![Stmt::Expr(ex(ExprKind::If(vec![(ex(ExprKind::Unary(UnOp::Not, Box::new(c))), vec![fail(msg)])], None)))]
                    } else {
                        let r = a.pop().unwrap();
                        let l = a.pop().unwrap();
                        let (lv, rv) = (format!("#al{}", fresh), format!("#ar{}", fresh));
                        fresh += 1;
                        let msg = add(add(add(lit("assertion failed: "), call("#b.str", vec![var(&lv)])), lit(" != ")), call("#b.str", vec![var(&rv)]));
                        vec![
                            Stmt::Let { name: lv.clone(), mutable: false, ty: None, value: l, span: sp },
                            Stmt::Let { name: rv.clone(), mutable: false, ty: None, value: r, span: sp },
                            Stmt::Expr(ex(ExprKind::If(vec![(ex(ExprKind::Binary(BinOp::Ne, Box::new(var(&lv)), Box::new(var(&rv)))), vec![fail(msg)])], None))),
                        ]
                    };
                    e.kind = ExprKind::Match(Box::new(ex(ExprKind::Unit)), vec![Arm { pattern: Pattern::Wildcard, body, span: sp }]);
                    return;
                }
                let which = match (name.as_str(), args.len()) {
                    ("sum", 1) | ("sum", 2) | ("min", 1) | ("max", 1) if !own.contains(&name.as_str()) => name.clone(),
                    _ => return,
                };
                let args = std::mem::take(args);
                e.kind = list_fold(&which, args, e.span, &mut fresh);
            });
        }
    }
    for (name, v) in CONSTANTS {
        if defined(prog, name) {
            continue;
        }
        for item in prog.items.iter_mut() {
            if let Item::Fn(f) = item {
                crate::consts::walk_block(&mut f.body, &mut |e: &mut Expr| {
                    if matches!(&e.kind, ExprKind::Var(n) if n == name) {
                        e.kind = ExprKind::Float(*v);
                    }
                });
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- list patterns (#15)

fn has_list(p: &Pattern) -> bool {
    match p {
        Pattern::List(..) => true,
        Pattern::Ctor(_, ps, _) => ps.iter().any(has_list),
        Pattern::CtorNamed(_, ps, _) => ps.iter().any(|(_, q)| has_list(q)),
        _ => false,
    }
}

/// a pattern that matches anything of its type (tuples of such included; another constructor
/// can't be known to be the only one of its type here)
fn irrefutable(p: &Pattern) -> bool {
    match p {
        Pattern::Wildcard | Pattern::Bind(_) => true,
        Pattern::Ctor(c, ps, _) => tuple_size(c).is_some() && ps.iter().all(irrefutable),
        _ => false,
    }
}

impl Parser {
    /// `match s:` with list patterns, rewritten into constructs every engine already runs:
    ///
    /// ```text
    /// let #s = s                         # the subject, evaluated once
    /// if <arm 1's test>: <arm 1's bindings> <body>
    /// elif ...
    /// else: <the first arm that always matches>, or an error no program reaches
    /// ```
    ///
    /// A list pattern tests the length (exactly, or at least, with a `..`) and then each element;
    /// a constructor pattern tests with a `match` that gives false for other variants. A match
    /// is exhaustive when an arm always matches, or when its arms are list patterns of names and
    /// `_` that cover every length; otherwise it needs a catch-all arm.
    fn list_match(&mut self, scrut: Expr, arms: Vec<Arm>, span: Span) -> PResult<Expr> {
        let mk = |k: ExprKind| Expr { kind: k, span };
        let s = self.hidden_var();
        let mut stmts = vec![Stmt::Let { name: s.clone(), mutable: false, ty: None, value: scrut, span }];
        let mut chain = Vec::new();
        let mut last = None;
        for arm in &arms {
            let at = |e: &str| Expr { kind: ExprKind::Var(e.to_string()), span: arm.span };
            let body = self.bind_pattern(&arm.pattern, at(&s), arm.body.clone(), arm.span);
            match self.test_pattern(&arm.pattern, at(&s), arm.span) {
                None => {
                    last = Some(body);
                    break;
                }
                Some(t) => chain.push((t, body)),
            }
        }
        let els = match last {
            Some(b) => b,
            None => {
                if let Some(missing) = uncovered_lengths(&arms) {
                    return Err(Error::new(span, format!("match with list patterns is not exhaustive: {} (add the case, or `_ => ...`)", missing)).kind("type error"));
                }
                vec![Stmt::Expr(call_hidden("#fail", vec![mk(ExprKind::Str("no match arm matched".into()))], span))]
            }
        };
        stmts.push(Stmt::Expr(if chain.is_empty() { block_expr(els, span) } else { mk(ExprKind::If(chain, Some(els))) }));
        Ok(block_expr(stmts, span))
    }

    /// a boolean expression that is true when `p` matches `e`; None when it always does
    fn test_pattern(&mut self, p: &Pattern, e: Expr, sp: Span) -> Option<Expr> {
        let mk = |k: ExprKind| Expr { kind: k, span: sp };
        let and = |a: Option<Expr>, b: Option<Expr>| match (a, b) {
            (Some(a), Some(b)) => Some(Expr { kind: ExprKind::Binary(BinOp::And, Box::new(a), Box::new(b)), span: sp }),
            (a, None) => a,
            (None, b) => b,
        };
        match p {
            Pattern::Wildcard | Pattern::Bind(_) => None,
            Pattern::Int(k) => Some(mk(ExprKind::Binary(BinOp::Eq, Box::new(e), Box::new(mk(ExprKind::Int(*k)))))),
            Pattern::Str(k) => Some(mk(ExprKind::Binary(BinOp::Eq, Box::new(e), Box::new(mk(ExprKind::Str(k.clone())))))),
            Pattern::Bool(k) => Some(mk(ExprKind::Binary(BinOp::Eq, Box::new(e), Box::new(mk(ExprKind::Bool(*k)))))),
            Pattern::Ctor(c, ps, _) => {
                let names: Vec<String> = ps.iter().map(|_| self.hidden_var()).collect();
                let mut t = None;
                for (q, n) in ps.iter().zip(&names) {
                    t = and(t, self.test_pattern(q, mk(ExprKind::Var(n.clone())), sp));
                }
                if t.is_none() && tuple_size(c).is_some() {
                    return None;
                }
                let yes = Arm { pattern: Pattern::Ctor(c.clone(), names.into_iter().map(Pattern::Bind).collect(), sp), body: vec![Stmt::Expr(t.unwrap_or(mk(ExprKind::Bool(true))))], span: sp };
                let no = Arm { pattern: Pattern::Wildcard, body: vec![Stmt::Expr(mk(ExprKind::Bool(false)))], span: sp };
                Some(mk(ExprKind::Match(Box::new(e), vec![yes, no])))
            }
            Pattern::CtorNamed(..) => unreachable!("named patterns are resolved before list patterns"),
            Pattern::List(elems, rest, _) => {
                // `len(if false: [] else: e)`: the `[]` makes e a List (a Str has a length and
                // indexes too, but a list pattern doesn't take one apart)
                let list = mk(ExprKind::If(vec![(mk(ExprKind::Bool(false)), vec![Stmt::Expr(mk(ExprKind::List(vec![])))])], Some(vec![Stmt::Expr(e.clone())])));
                let len = call_hidden(&crate::hygiene::builtin_ref("len"), vec![list], sp);
                let n = mk(ExprKind::Int(elems.len() as i64));
                let op = if rest.is_some() { BinOp::Ge } else { BinOp::Eq };
                let mut t = Some(mk(ExprKind::Binary(op, Box::new(len), Box::new(n))));
                for (i, q) in elems.iter().enumerate() {
                    let at = element(&e, i, elems.len(), rest.as_ref().map(|r| r.0), sp);
                    t = and(t, self.test_pattern(q, at, sp));
                }
                t
            }
        }
    }

    /// `body` with the names `p` binds (matching `e`) defined first
    fn bind_pattern(&mut self, p: &Pattern, e: Expr, body: Block, sp: Span) -> Block {
        let mk = |k: ExprKind| Expr { kind: k, span: sp };
        match p {
            Pattern::Wildcard | Pattern::Int(_) | Pattern::Str(_) | Pattern::Bool(_) => body,
            Pattern::Bind(n) => {
                let mut b = vec![Stmt::Let { name: n.clone(), mutable: false, ty: None, value: e, span: sp }];
                b.extend(body);
                b
            }
            Pattern::Ctor(c, ps, _) => {
                if !ps.iter().any(binds_any) {
                    return body;
                }
                let names: Vec<String> = ps.iter().map(|_| self.hidden_var()).collect();
                let mut b = body;
                for (q, n) in ps.iter().zip(&names).rev() {
                    b = self.bind_pattern(q, mk(ExprKind::Var(n.clone())), b, sp);
                }
                let yes = Arm { pattern: Pattern::Ctor(c.clone(), names.into_iter().map(Pattern::Bind).collect(), sp), body: b, span: sp };
                let mut arms = vec![yes];
                if tuple_size(c).is_none() {
                    // tested already: the other variants never get here
                    arms.push(Arm { pattern: Pattern::Wildcard, body: vec![Stmt::Expr(call_hidden("#fail", vec![mk(ExprKind::Str("no match arm matched".into()))], sp))], span: sp });
                }
                vec![Stmt::Expr(mk(ExprKind::Match(Box::new(e), arms)))]
            }
            Pattern::CtorNamed(..) => unreachable!("named patterns are resolved before list patterns"),
            Pattern::List(elems, rest, _) => {
                let mut b = body;
                for (i, q) in elems.iter().enumerate().rev() {
                    let at = element(&e, i, elems.len(), rest.as_ref().map(|r| r.0), sp);
                    b = self.bind_pattern(q, at, b, sp);
                }
                if let Some((r, Some(name))) = rest {
                    // the elements between the ones named before and after the `..`
                    let len = call_hidden(&crate::hygiene::builtin_ref("len"), vec![e.clone()], sp);
                    let hi = mk(ExprKind::Binary(BinOp::Sub, Box::new(len), Box::new(mk(ExprKind::Int((elems.len() - r) as i64)))));
                    let slice = call_hidden("#slice", vec![e, mk(ExprKind::Int(*r as i64)), hi], sp);
                    let mut with = vec![Stmt::Let { name: name.clone(), mutable: false, ty: None, value: slice, span: sp }];
                    with.extend(b);
                    b = with;
                }
                b
            }
        }
    }
}

fn binds_any(p: &Pattern) -> bool {
    match p {
        Pattern::Bind(_) => true,
        Pattern::Ctor(_, ps, _) => ps.iter().any(binds_any),
        Pattern::CtorNamed(_, ps, _) => ps.iter().any(|(_, q)| binds_any(q)),
        Pattern::List(ps, rest, _) => ps.iter().any(binds_any) || matches!(rest, Some((_, Some(_)))),
        _ => false,
    }
}

/// element i of a list pattern's elements on `e`: from the front before the `..` (at `rest`),
/// from the back after it
fn element(e: &Expr, i: usize, n: usize, rest: Option<usize>, sp: Span) -> Expr {
    let mk = |k: ExprKind| Expr { kind: k, span: sp };
    let idx = match rest {
        Some(r) if i >= r => {
            let len = call_hidden(&crate::hygiene::builtin_ref("len"), vec![e.clone()], sp);
            mk(ExprKind::Binary(BinOp::Sub, Box::new(len), Box::new(mk(ExprKind::Int((n - i) as i64)))))
        }
        _ => mk(ExprKind::Int(i as i64)),
    };
    mk(ExprKind::Index(Box::new(e.clone()), Box::new(idx)))
}

fn call_hidden(f: &str, args: Vec<Expr>, sp: Span) -> Expr {
    Expr { kind: ExprKind::Call(Box::new(Expr { kind: ExprKind::Var(f.to_string()), span: sp }), args), span: sp }
}

/// a block of statements as an expression (its last statement's value)
fn block_expr(body: Block, sp: Span) -> Expr {
    let ex = |k: ExprKind| Expr { kind: k, span: sp };
    ex(ExprKind::Match(Box::new(ex(ExprKind::Unit)), vec![Arm { pattern: Pattern::Wildcard, body, span: sp }]))
}

/// Without an arm that always matches: when every arm is a list pattern of names and `_`, the
/// lengths they leave out ("missing []"); None when they cover every length. Anything else needs
/// a catch-all.
fn uncovered_lengths(arms: &[Arm]) -> Option<String> {
    let mut exact = std::collections::BTreeSet::new();
    let mut from: Option<usize> = None;
    for a in arms {
        match &a.pattern {
            Pattern::List(ps, rest, _) if ps.iter().all(irrefutable) => match rest {
                None => {
                    exact.insert(ps.len());
                }
                Some(_) => from = Some(from.map_or(ps.len(), |f| f.min(ps.len()))),
            },
            _ => {}
        }
    }
    let shape = |n: usize| format!("[{}]", vec!["_"; n].join(", "));
    match from {
        None if arms.iter().all(|a| matches!(a.pattern, Pattern::List(..))) => {
            let n = (0..).find(|k| !exact.contains(k)).unwrap_or(0);
            Some(format!("missing {} and other lengths", shape(n)))
        }
        None => Some("list patterns nested in other patterns need a catch-all arm".into()),
        Some(f) => {
            let missing: Vec<String> = (0..f).filter(|n| !exact.contains(n)).map(shape).collect();
            if missing.is_empty() {
                None
            } else {
                Some(format!("missing {}", missing.join(", ")))
            }
        }
    }
}
