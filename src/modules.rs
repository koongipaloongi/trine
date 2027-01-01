//! Modules (roadmap #18a/b): `import "util.tr"` (or `import "lib/geometry.tr" as geo`) makes the
//! file's `pub` definitions available as `util.parse`, `util.Shape`, `util.Circle(...)`.
//!
//! Each module is loaded once, its definitions renamed to `<module>.<name>` (the module name is
//! the file's stem, made unique), and merged into one program, so the checker, the engines and the
//! tools see an ordinary program. Inside a module its own names are used unqualified.
//!
//! Positions: module k's lines are numbered from k × 1,000,000, so every span stays unique;
//! `Error::render` maps such a line back to the module's file and source.
//!
//! Visibility: only `pub` names can be used from outside (a type's constructors are public with
//! the type, a trait's methods with the trait). Impls are always visible.

use crate::ast::*;
use crate::error::Error;
use crate::parser::{Import, RawFile};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const LINE_BASE: u32 = 1_000_000;

/// Loaded modules: (path as written for messages, source). Module k (1-based) is entry k-1.
static MODULES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// The program's own file, as written: the path in its messages
static MAIN: Mutex<String> = Mutex::new(String::new());

pub fn main_path() -> String {
    MAIN.lock().unwrap().clone()
}

/// The file and source for a module line (`line >= LINE_BASE`), and the line within the file.
pub fn locate(line: u32) -> Option<(String, String, u32)> {
    if line < LINE_BASE {
        return None;
    }
    let k = (line / LINE_BASE) as usize;
    let m = MODULES.lock().ok()?;
    let (p, s) = m.get(k - 1)?;
    Some((p.clone(), s.clone(), line % LINE_BASE))
}

/// What other files can see of a module.
#[derive(Clone)]
struct ModInfo {
    canon: String,
    file: String,
    path: PathBuf,
    /// every top-level name (unqualified) -> whether it is public
    names: HashMap<String, bool>,
    /// trait name -> its method names (for impls of the trait elsewhere)
    traits: HashMap<String, Vec<String>>,
}

struct Loader {
    done: HashMap<PathBuf, ModInfo>,
    stack: Vec<PathBuf>,
    items: Vec<Item>,
    used_canons: HashSet<String>,
    /// every constant (canonical names), folded after merging
    consts: HashSet<String>,
}

/// The files registered so far (module k is entry k - 1): display path and source
pub fn sources() -> Vec<(String, String)> {
    MODULES.lock().unwrap().clone()
}

/// 32d: the language server loads the same files again and again; with this set, each file's
/// parse (by content and module number) is kept and reused
pub static INCREMENTAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
thread_local! {
    static PARSED: std::cell::RefCell<HashMap<(u64, u32), (RawFile, Vec<usize>)>> = std::cell::RefCell::new(HashMap::new());
}

fn content_key(src: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut h);
    h.finish()
}

/// lex and parse `src` as module `k` (its lines offset by k * LINE_BASE), through the cache when
/// incremental
fn parse_file(src: &str, k: u32, edition: &str) -> Result<RawFile, Error> {
    let inc = INCREMENTAL.load(std::sync::atomic::Ordering::Relaxed);
    let key = (content_key(src) ^ content_key(edition), k);
    if inc {
        if let Some((r, sizes)) = PARSED.with(|p| p.borrow().get(&key).cloned()) {
            for n in sizes {
                crate::parser::tuple_name(n);
            }
            return Ok(r);
        }
    }
    let mut toks = crate::lexer::lex(src)?;
    if k > 0 {
        for t in &mut toks {
            t.span.line += k * LINE_BASE;
        }
    }
    // M9: the file's edition decides how it is read
    crate::editions::check(&toks, edition)?;
    if !inc {
        return crate::parser::parse_raw(toks, src);
    }
    let (raw, sizes) = crate::parser::with_tuple_sizes(|| crate::parser::parse_raw(toks, src));
    let raw = raw?;
    PARSED.with(|p| {
        let mut p = p.borrow_mut();
        if p.len() > 256 {
            p.clear(); // (old versions of edited files)
        }
        p.insert(key, (raw.clone(), sizes));
    });
    Ok(raw)
}

/// What every file but the main one contributed to the last load: the modules' and library
/// groups' paths and sources, in order. Equal fingerprints mean equal module definitions
/// (modules can't see the main file), which lets the checker reuse their types (32d).
pub fn modules_fingerprint() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (p, s) in MODULES.lock().unwrap().iter() {
        p.hash(&mut h);
        content_key(s).hash(&mut h);
    }
    h.finish()
}

/// The public names of the modules loaded (`geometry.area`), for `trine lint`
pub static PUBLIC: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Module number -> its file (as opened), for the tools that work across a project's files
static FILES: Mutex<Vec<(u32, PathBuf)>> = Mutex::new(Vec::new());
/// The project's root directory (the main file's `trine.toml`, else the main file's directory)
static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The files of the project loaded last, main file first: those under its root, not packages
/// fetched into the cache nor path dependencies outside it (18d: fmt, lint and doc cover these).
/// Each with its module number (0 for the main file).
pub fn project_files(main: &Path) -> Vec<(u32, PathBuf)> {
    let mut out = vec![(0, main.to_path_buf())];
    for (k, f) in FILES.lock().unwrap().iter() {
        if in_project(f) {
            out.push((*k, f.clone()));
        }
    }
    out
}

fn in_project(f: &Path) -> bool {
    let Some(root) = ROOT.lock().unwrap().clone() else { return false };
    let f = canonical(f);
    f.starts_with(canonical(&root)) && !f.starts_with(canonical(&crate::packages::cache_home()))
}

/// Whether a position is in the project's own files (not a package or the library)
pub fn line_in_project(line: u32) -> bool {
    if line == 0 {
        return false;
    }
    if line < LINE_BASE {
        return true;
    }
    let k = line / LINE_BASE;
    FILES.lock().unwrap().iter().find(|(n, _)| *n == k).map_or(false, |(_, f)| in_project(f))
}

/// The last "module has no `name`" error: (module file, alias, name), for the store's rename hint
pub static MISSING: Mutex<Option<(PathBuf, String, String)>> = Mutex::new(None);

/// Load `path` and everything it imports into one program (completed: prelude, names resolved).
pub fn load(path: &str) -> Result<(String, Program), String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("can't read {}: {}", path, e))?;
    load_src(path, src)
}

/// A library group's source (`<library>/json.tr`), numbered like a module so that positions in
/// it render with its own text; registered once per load.
pub fn register_library(path: &str, src: &str) -> u32 {
    let mut m = MODULES.lock().unwrap();
    if let Some(i) = m.iter().position(|(p, _)| p == path) {
        return i as u32 + 1;
    }
    m.push((path.to_string(), src.to_string()));
    m.len() as u32
}

/// Forget the modules of earlier loads (a long-running process, like the language server, loads
/// the same files again and again; module numbers must start from 1 each time).
pub fn reset() {
    if let Ok(mut m) = MODULES.lock() {
        m.clear();
    }
    FILES.lock().unwrap().clear();
    PUBLIC.lock().unwrap().clear();
}

/// `load` with the main file's text given (an editor buffer); imports are read from disk.
pub fn load_src(path: &str, src: String) -> Result<(String, Program), String> {
    *MAIN.lock().unwrap() = path.to_string();
    crate::stack::set_main(path, &src);
    crate::packages::set_root(Path::new(path));
    {
        let dir = Path::new(path).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        *ROOT.lock().unwrap() = Some(crate::packages::find_manifest(dir).map(|m| m.parent().unwrap().to_path_buf()).unwrap_or_else(|| dir.to_path_buf()));
    }
    let edition = crate::editions::edition_of(Path::new(path))?;
    let raw = parse_file(&src, 0, &edition).map_err(|e| crate::every::render(&crate::every::syntax_errors(&src, e), path, &src))?;
    if raw.imports.is_empty() {
        let consts: HashSet<String> = raw.consts.iter().cloned().collect();
        let mut prog = raw.prog;
        crate::consts::calls(&mut prog, &consts);
        let mut prog = crate::parser::finish(prog).map_err(|e| e.render(path, &src))?;
        crate::consts::fold(&mut prog, &consts).map_err(|es| crate::every::render(&es, path, &src))?;
        crate::sqltext::check(&prog).map_err(|e| e.render(path, &src))?;
        return Ok((src, prog));
    }
    let mut l = Loader { done: HashMap::new(), stack: vec![canonical(Path::new(path))], items: vec![], used_canons: HashSet::new(), consts: HashSet::new() };
    let render = |e: Error| e.render(path, &src);
    let base = Path::new(path).parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let aliases = l.imports(&raw.imports, &base).map_err(|e| match e {
        LoadErr::Diag(d) => render(d),
        LoadErr::Msg(m) => m,
    })?;
    let mut prog = raw.prog;
    rename(&mut prog, "", &HashMap::new(), &aliases).map_err(render)?;
    let mut items = std::mem::take(&mut l.items);
    items.append(&mut prog.items);
    let mut consts = std::mem::take(&mut l.consts);
    consts.extend(raw.consts.iter().cloned());
    let mut prog = Program { items };
    crate::consts::calls(&mut prog, &consts);
    let mut prog = crate::parser::finish(prog).map_err(render)?;
    crate::consts::fold(&mut prog, &consts).map_err(|es| crate::every::render(&es, path, &src))?;
    crate::sqltext::check(&prog).map_err(|e| e.render(path, &src))?;
    Ok((src, prog))
}

enum LoadErr {
    Diag(Error),
    Msg(String),
}

/// The canonical path, without Windows' `\\?\` prefix when the path doesn't need it (so messages
/// show `C:\x\a.tr`, as the user wrote it).
pub fn canonical(p: &Path) -> PathBuf {
    plain(&std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// A path without that prefix, when it doesn't need it
pub fn plain(c: &Path) -> PathBuf {
    let s = c.to_string_lossy();
    if cfg!(windows) && s.starts_with(r"\\?\") && !s.starts_with(r"\\?\UNC\") && s.len() < 260 {
        return PathBuf::from(&s[4..]);
    }
    c.to_path_buf()
}

impl Loader {
    /// Load the imports of one file; returns alias -> module.
    fn imports(&mut self, imports: &[Import], base: &Path) -> Result<HashMap<String, ModInfo>, LoadErr> {
        let mut aliases = HashMap::new();
        for imp in imports {
            let file = match resolve(base, &imp.path) {
                Ok(f) => f,
                Err(m) => return Err(LoadErr::Diag(Error::new(imp.span, m))),
            };
            let stem = Path::new(&imp.path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let alias = imp.alias.clone().unwrap_or_else(|| stem.clone());
            if !alias.chars().next().map_or(false, |c| c.is_lowercase()) || !alias.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Err(LoadErr::Diag(Error::new(imp.span, format!("module name `{}` must be a lowercase identifier: write `import \"{}\" as name`", alias, imp.path))));
            }
            if aliases.contains_key(&alias) {
                return Err(LoadErr::Diag(Error::new(imp.span, format!("two imports are both named `{}`: rename one with `as`", alias))));
            }
            if !file.exists() {
                return Err(LoadErr::Diag(Error::new(imp.span, format!("can't find module `{}` (looked for {})", imp.path, file.display()))));
            }
            let info = self.module(&file, &imp.path, &stem, imp.span)?;
            aliases.insert(alias, info);
        }
        Ok(aliases)
    }

    fn module(&mut self, file: &Path, shown: &str, stem: &str, at: Span) -> Result<ModInfo, LoadErr> {
        let key = canonical(file);
        if let Some(m) = self.done.get(&key) {
            return Ok(m.clone());
        }
        if self.stack.contains(&key) {
            let chain: Vec<String> = self.stack.iter().chain(std::iter::once(&key)).map(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()).collect();
            return Err(LoadErr::Diag(Error::new(at, format!("import cycle: {}", chain.join(" → ")))));
        }
        let src = std::fs::read_to_string(file).map_err(|e| LoadErr::Msg(format!("can't read {}: {}", file.display(), e)))?;
        let k = {
            let mut m = MODULES.lock().unwrap();
            m.push((crate::packages::display(file), src.clone()));
            m.len() as u32
        };
        let render_here = |e: Error| -> LoadErr {
            let mut e = e;
            if e.span.line < LINE_BASE {
                e.span.line += k * LINE_BASE;
            }
            LoadErr::Diag(e)
        };
        let edition = crate::editions::edition_of(file).map_err(LoadErr::Msg)?;
        let raw: RawFile = parse_file(&src, k, &edition).map_err(render_here)?;
        self.stack.push(key.clone());
        let base = file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        let aliases = self.imports(&raw.imports, &base)?;
        self.stack.pop();
        // a unique module name
        let mut canon = stem.to_string();
        let mut n = 2;
        while self.used_canons.contains(&canon) {
            canon = format!("{}{}", stem, n);
            n += 1;
        }
        self.used_canons.insert(canon.clone());
        let public: HashSet<String> = raw.public.iter().cloned().collect();
        let mut names = HashMap::new();
        let mut traits = HashMap::new();
        for it in &raw.prog.items {
            match it {
                Item::Fn(f) if f.origin == FnOrigin::User => {
                    names.insert(f.name.clone(), public.contains(&f.name));
                }
                Item::Type(t) => {
                    let p = public.contains(&t.name);
                    names.insert(t.name.clone(), p);
                    for v in &t.variants {
                        names.insert(v.name.clone(), p);
                    }
                }
                Item::Trait(t) => {
                    let p = public.contains(&t.name);
                    names.insert(t.name.clone(), p);
                    for m in &t.methods {
                        names.insert(m.name.clone(), p);
                    }
                    traits.insert(t.name.clone(), t.methods.iter().map(|m| m.name.clone()).collect());
                }
                _ => {}
            }
        }
        for c in &raw.consts {
            self.consts.insert(format!("{}.{}", canon, c));
        }
        PUBLIC.lock().unwrap().extend(names.iter().filter(|(_, p)| **p).map(|(n, _)| format!("{}.{}", canon, n)));
        FILES.lock().unwrap().push((k, file.to_path_buf()));
        let info = ModInfo { canon: canon.clone(), file: shown.to_string(), path: file.to_path_buf(), names, traits };
        let mut prog = raw.prog;
        let own: HashMap<String, bool> = info.names.clone();
        rename(&mut prog, &canon, &own, &aliases).map_err(LoadErr::Diag)?;
        self.items.append(&mut prog.items);
        self.done.insert(key, info.clone());
        Ok(info)
    }
}

/// Rename a file's definitions to `canon.name` (unless canon is empty: the main file) and resolve
/// `alias.name` references to other modules' canonical names, checking visibility.
fn rename(prog: &mut Program, canon: &str, own: &HashMap<String, bool>, aliases: &HashMap<String, ModInfo>) -> Result<(), Error> {
    let r = R { canon, own, aliases };
    // trait name (canonical) -> canonical prefix of its methods, for impls
    let mut trait_prefix: HashMap<String, String> = HashMap::new();
    for it in &prog.items {
        if let Item::Trait(t) = it {
            trait_prefix.insert(r.own_name(&t.name), r.prefix());
        }
    }
    for it in prog.items.iter_mut() {
        match it {
            Item::Type(t) => {
                t.name = r.own_name(&t.name);
                for v in &mut t.variants {
                    v.name = r.own_name(&v.name);
                    for f in &mut v.fields {
                        r.ty(f, v.span)?;
                    }
                }
            }
            Item::Trait(t) => {
                t.name = r.own_name(&t.name);
                for m in &mut t.methods {
                    m.name = r.own_name(&m.name);
                    for p in &mut m.params {
                        if let Some(ty) = &mut p.ty {
                            r.ty(ty, m.span)?;
                        }
                    }
                    if let Some(ty) = &mut m.ret {
                        r.ty(ty, m.span)?;
                    }
                }
            }
            Item::Impl(imp) => {
                let (tname, mprefix) = r.trait_ref(&imp.trait_name, imp.span)?;
                imp.trait_name = tname;
                r.ty(&mut imp.ty, imp.span)?;
                for (_, t, sp) in imp.where_.iter_mut() {
                    *t = r.trait_ref(t, *sp)?.0;
                }
                for (m, _) in imp.methods.iter_mut() {
                    *m = format!("{}{}", mprefix, m);
                }
            }
            Item::Fn(f) => {
                match &mut f.origin {
                    FnOrigin::User => f.name = r.own_name(&f.name),
                    FnOrigin::Impl { trait_name, head } => {
                        let (tname, mprefix) = r.trait_ref(trait_name, f.span)?;
                        let mut hty = TypeExpr::Named(head.clone(), vec![]);
                        r.ty(&mut hty, f.span)?;
                        let TypeExpr::Named(h, _) = hty else { unreachable!() };
                        let method = f.name.split('@').next().unwrap_or("").to_string();
                        f.name = format!("{}{}@{}", mprefix, method, h);
                        *trait_name = tname;
                        *head = h;
                    }
                    FnOrigin::Dispatch { .. } => {}
                    FnOrigin::Extern { .. } => f.name = r.own_name(&f.name),
                }
                for (_, t, sp) in f.where_.iter_mut() {
                    *t = r.trait_ref(t, *sp)?.0;
                }
                let mut scope: Vec<HashSet<String>> = vec![f.params.iter().map(|p| p.name.clone()).collect()];
                for p in &mut f.params {
                    if let Some(ty) = &mut p.ty {
                        r.ty(ty, f.span)?;
                    }
                }
                if let Some(ty) = &mut f.ret {
                    r.ty(ty, f.span)?;
                }
                r.block(&mut f.body, &mut scope)?;
            }
        }
    }
    let _ = trait_prefix;
    Ok(())
}

struct R<'a> {
    canon: &'a str,
    own: &'a HashMap<String, bool>,
    aliases: &'a HashMap<String, ModInfo>,
}

impl R<'_> {
    fn prefix(&self) -> String {
        if self.canon.is_empty() { String::new() } else { format!("{}.", self.canon) }
    }
    fn own_name(&self, n: &str) -> String {
        if !self.canon.is_empty() && self.own.contains_key(n) {
            format!("{}.{}", self.canon, n)
        } else {
            n.to_string()
        }
    }
    /// `alias.name` -> the canonical name, checking it exists and is public
    fn qualified(&self, alias: &str, name: &str, sp: Span) -> Result<String, Error> {
        let m = &self.aliases[alias];
        match m.names.get(name) {
            None => {
                *MISSING.lock().unwrap() = Some((m.path.clone(), alias.to_string(), name.to_string()));
                Err(Error::new(sp, format!("module `{}` ({}) has no `{}`", alias, m.file, name)))
            }
            Some(false) => Err(Error::new(sp, format!("`{}` is private to {}: mark it `pub` there to use it here", name, m.file))),
            Some(true) => Ok(format!("{}.{}", m.canon, name)),
        }
    }
    fn resolve(&self, n: &str, sp: Span) -> Result<String, Error> {
        if let Some((a, rest)) = n.split_once('.') {
            if self.aliases.contains_key(a) {
                return self.qualified(a, rest, sp);
            }
            return Err(Error::new(sp, format!("unknown module `{}` (import it first: `import \"{}.tr\"`)", a, a)));
        }
        Ok(self.own_name(n))
    }
    /// a trait reference -> (canonical trait name, prefix for its method names)
    fn trait_ref(&self, t: &str, sp: Span) -> Result<(String, String), Error> {
        if let Some((a, name)) = t.split_once('.') {
            let c = self.resolve(t, sp)?;
            let m = &self.aliases[a];
            if !m.traits.contains_key(name) {
                return Err(Error::new(sp, format!("`{}` in {} is not a trait", name, m.file)));
            }
            return Ok((c, format!("{}.", m.canon)));
        }
        if self.own.contains_key(t) {
            Ok((self.own_name(t), self.prefix()))
        } else {
            Ok((t.to_string(), String::new()))
        }
    }
    fn ty(&self, t: &mut TypeExpr, sp: Span) -> Result<(), Error> {
        match t {
            TypeExpr::Named(n, args) => {
                *n = self.resolve(n, sp)?;
                for a in args {
                    self.ty(a, sp)?;
                }
            }
            TypeExpr::Func(args, ret) => {
                for a in args {
                    self.ty(a, sp)?;
                }
                self.ty(ret, sp)?;
            }
        }
        Ok(())
    }
    fn bound(scope: &[HashSet<String>], n: &str) -> bool {
        scope.iter().any(|s| s.contains(n))
    }
    fn pattern(&self, p: &mut Pattern, scope: &mut Vec<HashSet<String>>) -> Result<(), Error> {
        match p {
            Pattern::Bind(n) => {
                scope.last_mut().unwrap().insert(n.clone());
            }
            Pattern::Ctor(n, subs, sp) => {
                *n = self.resolve(n, *sp)?;
                for q in subs {
                    self.pattern(q, scope)?;
                }
            }
            Pattern::CtorNamed(n, subs, sp) => {
                *n = self.resolve(n, *sp)?;
                for (_, q) in subs {
                    self.pattern(q, scope)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn block(&self, b: &mut Block, scope: &mut Vec<HashSet<String>>) -> Result<(), Error> {
        scope.push(HashSet::new());
        for s in b.iter_mut() {
            self.stmt(s, scope)?;
        }
        scope.pop();
        Ok(())
    }
    fn stmt(&self, s: &mut Stmt, scope: &mut Vec<HashSet<String>>) -> Result<(), Error> {
        match s {
            Stmt::Let { name, ty, value, span, .. } => {
                self.expr(value, scope)?;
                if let Some(t) = ty {
                    self.ty(t, *span)?;
                }
                scope.last_mut().unwrap().insert(name.clone());
            }
            Stmt::Assign { index, value, .. } => {
                if let Some(i) = index {
                    self.expr(i, scope)?;
                }
                self.expr(value, scope)?;
            }
            Stmt::While { cond, body, .. } => {
                self.expr(cond, scope)?;
                self.block(body, scope)?;
            }
            Stmt::For { var, iter, body, .. } => {
                self.expr(iter, scope)?;
                scope.push([var.clone()].into_iter().collect());
                self.block(body, scope)?;
                scope.pop();
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.expr(v, scope)?;
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Expr(e) => self.expr(e, scope)?,
        }
        Ok(())
    }
    fn expr(&self, e: &mut Expr, scope: &mut Vec<HashSet<String>>) -> Result<(), Error> {
        let sp = e.span;
        // `alias.name` on an import (not shadowed by a local): a name from that module
        if let ExprKind::Field(base, name) = &e.kind {
            if let ExprKind::Var(a) = &base.kind {
                if self.aliases.contains_key(a) && !Self::bound(scope, a) {
                    let c = self.qualified(a, name, sp)?;
                    e.kind = ExprKind::Var(c);
                    return Ok(());
                }
            }
        }
        match &mut e.kind {
            ExprKind::Var(n) => {
                if !Self::bound(scope, n) {
                    if self.aliases.contains_key(n.as_str()) {
                        return Err(Error::new(sp, format!("`{}` is a module: use one of its names, like `{}.name`", n, n)));
                    }
                    *n = self.own_name(n);
                }
            }
            ExprKind::List(xs) => {
                for x in xs {
                    self.expr(x, scope)?;
                }
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                self.expr(a, scope)?;
                self.expr(b, scope)?;
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::Field(a, _) => self.expr(a, scope)?,
            ExprKind::Call(f, args) => {
                self.expr(f, scope)?;
                for a in args {
                    self.expr(a, scope)?;
                }
            }
            ExprKind::CallNamed(f, args) => {
                self.expr(f, scope)?;
                for (_, a) in args {
                    self.expr(a, scope)?;
                }
            }
            ExprKind::With(a, fs) => {
                self.expr(a, scope)?;
                for (_, x) in fs {
                    self.expr(x, scope)?;
                }
            }
            ExprKind::If(arms, els) => {
                for (c, b) in arms {
                    self.expr(c, scope)?;
                    self.block(b, scope)?;
                }
                if let Some(b) = els {
                    self.block(b, scope)?;
                }
            }
            ExprKind::Match(x, arms) => {
                self.expr(x, scope)?;
                for a in arms {
                    scope.push(HashSet::new());
                    self.pattern(&mut a.pattern, scope)?;
                    self.block(&mut a.body, scope)?;
                    scope.pop();
                }
            }
            ExprKind::Lambda(ps, body) => {
                scope.push(ps.iter().map(|p| p.name.clone()).collect());
                for p in ps.iter_mut() {
                    if let Some(t) = &mut p.ty {
                        self.ty(t, sp)?;
                    }
                }
                self.expr(body, scope)?;
                scope.pop();
            }
            ExprKind::Map(kvs) => {
                for (k, v) in kvs {
                    self.expr(k, scope)?;
                    self.expr(v, scope)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Every file `path` imports, directly or not, with its contents, found by scanning for
/// `import "..."` lines (no parsing: the run cache uses this before anything is parsed, so a
/// change in any imported file means a new build).
pub fn import_closure(path: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut todo = vec![PathBuf::from(path)];
    let mut seen = HashSet::new();
    while let Some(p) = todo.pop() {
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let base = p.parent().map(|b| b.to_path_buf()).unwrap_or_default();
        for line in text.lines() {
            let Some(rest) = line.trim_start().strip_prefix("import ") else { continue };
            let Some(name) = rest.trim_start().strip_prefix('"').and_then(|r| r.split('"').next()) else { continue };
            let Ok(f) = resolve(&base, name) else { continue };
            let key = canonical(&f);
            if seen.insert(key.clone()) {
                out.push((f.clone(), std::fs::read(&f).unwrap_or_default()));
                todo.push(f);
            }
        }
    }
    out.sort();
    out
}

/// Where an import points: `"util.tr"` / `"lib/x.tr"` is a file relative to the importing file;
/// a bare name (`"geometry"`) is a package from the nearest `trine.toml`'s `[dependencies]`:
/// `geometry = { path = "../geometry" }` (35a) means `../geometry/lib.tr` (or the file itself if
/// the path ends in `.tr`), relative to the manifest; `shapes = { git = "URL", rev = "v1" }` (35b)
/// means `lib.tr` of that repository at the commit `trine.lock` pins (see packages.rs).
pub fn resolve(base: &Path, name: &str) -> Result<PathBuf, String> {
    let file = import_file(base, name)?;
    crate::packages::check_import(base, name, &file)?;
    Ok(file)
}

fn import_file(base: &Path, name: &str) -> Result<PathBuf, String> {
    use crate::packages::{manifest_deps, Dep};
    if name.ends_with(".tr") || name.contains('/') {
        return Ok(base.join(name));
    }
    let dir = if base.as_os_str().is_empty() { Path::new(".") } else { base };
    let Some(manifest) = crate::packages::find_manifest(dir) else {
        return Err(format!("`{}` is not a file (no `.tr`) and there is no trine.toml listing it as a package", name));
    };
    let d = manifest.parent().unwrap();
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("can't read {}: {}", manifest.display(), e))?;
    let deps = manifest_deps(&text).map_err(|e| format!("{}: {}", manifest.display(), e))?;
    if let Some((n, dep)) = deps.iter().find(|(n, _)| n == name) {
        crate::packages::check_package_dep(&manifest, n, dep)?;
    }
    match deps.into_iter().find(|(n, _)| n == name) {
        Some((_, Dep::Path(p))) => {
            let target = d.join(&p);
            Ok(if p.ends_with(".tr") { target } else { target.join("lib.tr") })
        }
        Some((_, Dep::Git { url, rev })) => {
            let pkg = crate::packages::git_package(name, &url, &rev, &manifest.with_file_name("trine.lock"))?;
            let lib = pkg.join("lib.tr");
            if !lib.is_file() {
                return Err(format!("package `{}` ({} at {}) has no lib.tr", name, url, rev));
            }
            Ok(lib)
        }
        None => Err(format!("unknown package `{}`: add it to [dependencies] in {} (like `{} = {{ path = \"../{}\" }}`)", name, manifest.display(), name, name)),
    }
}
