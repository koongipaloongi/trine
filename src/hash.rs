//! Content-addressed semantic codebase (the Foundation).
//!
//! Every definition is identified by a hash of its *meaning*:
//! - function and local names are erased (locals become de Bruijn levels),
//! - references to other definitions are replaced by their hashes,
//! - mutually recursive definitions are hashed together as one component.
//! Renaming a function or a local variable therefore keeps its hash; changing behaviour changes
//! its hash and the hash of everything that depends on it.

use crate::ast::*;
use crate::graph;
use std::collections::{BTreeMap, HashMap};

// ---------------- SHA-256 ----------------

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    let mut out = [0u8; 32];
    for i in 0..8 {
        out[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn h(s: &str) -> String {
    hex(&sha256(s.as_bytes()))
}

// ---------------- canonical form ----------------

#[derive(Clone, Debug)]
pub struct Def {
    pub name: String,
    pub kind: &'static str, // "fn" | "type"
    pub hash: String,
    pub canonical: String,
    pub deps: Vec<String>, // names of definitions this one refers to
}

struct Ctx<'a> {
    type_hash: &'a HashMap<String, String>,
    fn_hash: &'a HashMap<String, String>,
    ctor_of: &'a HashMap<String, (String, usize)>, // ctor -> (type, variant index)
    rec: &'a HashMap<String, usize>,               // names in the current component -> index
    locals: Vec<String>,
}

impl<'a> Ctx<'a> {
    fn ty(&self, t: &TypeExpr) -> String {
        match t {
            TypeExpr::Func(args, ret) => format!("(-> {} {})", args.iter().map(|a| self.ty(a)).collect::<Vec<_>>().join(" "), self.ty(ret)),
            TypeExpr::Named(n, args) => {
                let head = if let Some(i) = self.rec.get(n) {
                    format!("rec{}", i)
                } else if let Some(hh) = self.type_hash.get(n) {
                    format!("#{}", hh)
                } else {
                    n.clone() // primitive or type variable
                };
                if args.is_empty() { head } else { format!("({} {})", head, args.iter().map(|a| self.ty(a)).collect::<Vec<_>>().join(" ")) }
            }
        }
    }

    fn name_ref(&self, n: &str) -> String {
        if let Some(pos) = self.locals.iter().rposition(|l| l == n) {
            return format!("L{}", pos);
        }
        if let Some(i) = self.rec.get(n) {
            return format!("rec{}", i);
        }
        if let Some(hh) = self.fn_hash.get(n) {
            return format!("#{}", hh);
        }
        if let Some((t, i)) = self.ctor_of.get(n) {
            let th = self.rec.get(t).map(|r| format!("rec{}", r)).or_else(|| self.type_hash.get(t).map(|x| format!("#{}", x))).unwrap_or_default();
            return format!("(ctor {} {})", th, i);
        }
        format!("builtin:{}", n)
    }

    fn block(&mut self, b: &Block) -> String {
        let mark = self.locals.len();
        let parts: Vec<String> = b.iter().map(|s| self.stmt(s)).collect();
        self.locals.truncate(mark);
        format!("(block {})", parts.join(" "))
    }

    fn opt_ty(&self, t: &Option<TypeExpr>) -> String {
        t.as_ref().map_or("_".into(), |t| self.ty(t))
    }

    fn stmt(&mut self, s: &Stmt) -> String {
        match s {
            Stmt::Let { name, mutable, ty, value, .. } => {
                let v = self.expr(value);
                self.locals.push(name.clone());
                format!("({} {} {})", if *mutable { "var" } else { "let" }, self.opt_ty(ty), v)
            }
            Stmt::Assign { target, index, value, .. } => {
                let t = self.name_ref(target);
                match index {
                    Some(i) => format!("(set-index {} {} {})", t, self.expr(i), self.expr(value)),
                    None => format!("(set {} {})", t, self.expr(value)),
                }
            }
            Stmt::While { cond, body, .. } => format!("(while {} {})", self.expr(cond), self.block(body)),
            Stmt::For { var, iter, body, .. } => {
                let it = self.expr(iter);
                self.locals.push(var.clone());
                let b = self.block(body);
                self.locals.pop();
                format!("(for {} {})", it, b)
            }
            Stmt::Return { value, .. } => format!("(return {})", value.as_ref().map_or("()".into(), |v| self.expr(v))),
            Stmt::Break { .. } => "(break)".into(),
            Stmt::Continue { .. } => "(continue)".into(),
            Stmt::Expr(e) => self.expr(e),
        }
    }

    fn pattern(&mut self, p: &Pattern) -> String {
        match p {
            Pattern::Wildcard => "_".into(),
            Pattern::Bind(n) => {
                self.locals.push(n.clone());
                "bind".into()
            }
            Pattern::Int(i) => format!("{}", i),
            Pattern::Str(s) => format!("{:?}", s),
            Pattern::Bool(b) => b.to_string(),
            Pattern::Ctor(c, subs, _) => {
                let head = self.name_ref(c);
                let ss: Vec<String> = subs.iter().map(|q| self.pattern(q)).collect();
                format!("(pat {} {})", head, ss.join(" "))
            }
            Pattern::CtorNamed(..) => unreachable!("named patterns are resolved at parse time"),
            Pattern::List(..) => unreachable!("list patterns are rewritten by the parser"),
        }
    }

    fn expr(&mut self, e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(v) => format!("{}", v),
            ExprKind::Float(v) => format!("{:?}f", v),
            ExprKind::Str(s) => format!("{:?}", s),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Unit => "()".into(),
            ExprKind::Var(n) => self.name_ref(n),
            ExprKind::List(xs) => format!("(list {})", xs.iter().map(|x| self.expr(x)).collect::<Vec<_>>().join(" ")),
            ExprKind::Map(ps) => format!("(map {})", ps.iter().map(|(k, v)| format!("({} {})", self.expr(k), self.expr(v))).collect::<Vec<_>>().join(" ")),
            ExprKind::Binary(op, a, b) => format!("({:?} {} {})", op, self.expr(a), self.expr(b)),
            ExprKind::Unary(op, a) => format!("({:?} {})", op, self.expr(a)),
            ExprKind::Call(f, args) => {
                let fs = self.expr(f);
                format!("(call {} {})", fs, args.iter().map(|x| self.expr(x)).collect::<Vec<_>>().join(" "))
            }
            ExprKind::Index(a, b) => format!("(index {} {})", self.expr(a), self.expr(b)),
            // field names are part of a record's interface, like constructor names
            ExprKind::Field(r, f) => format!("(field {} {})", self.expr(r), f),
            ExprKind::With(r, ups) => {
                let rs = self.expr(r);
                format!("(with {} {})", rs, ups.iter().map(|(f, u)| format!("({} {})", f, self.expr(u))).collect::<Vec<_>>().join(" "))
            }
            ExprKind::CallNamed(..) => unreachable!("named arguments are resolved at parse time"),
            ExprKind::If(branches, els) => {
                let mut s = String::from("(if");
                for (c, b) in branches {
                    let cs = self.expr(c);
                    let bs = self.block(b);
                    s.push_str(&format!(" {} {}", cs, bs));
                }
                if let Some(b) = els {
                    s.push_str(&format!(" else {}", self.block(b)));
                }
                s.push(')');
                s
            }
            ExprKind::Match(sc, arms) => {
                let mut s = format!("(match {}", self.expr(sc));
                for a in arms {
                    let mark = self.locals.len();
                    let p = self.pattern(&a.pattern);
                    let b = self.block(&a.body);
                    self.locals.truncate(mark);
                    s.push_str(&format!(" ({} {})", p, b));
                }
                s.push(')');
                s
            }
            ExprKind::Lambda(params, body) => {
                let mark = self.locals.len();
                let tys: Vec<String> = params.iter().map(|p| self.opt_ty(&p.ty)).collect();
                for p in params {
                    self.locals.push(p.name.clone());
                }
                let b = self.expr(body);
                self.locals.truncate(mark);
                format!("(lambda ({}) {})", tys.join(" "), b)
            }
            ExprKind::Try(x) => format!("(try {})", self.expr(x)),
        }
    }
}

fn erase_params(t: &TypeExpr, params: &[String]) -> TypeExpr {
    match t {
        TypeExpr::Named(n, args) if args.is_empty() && params.contains(n) => {
            TypeExpr::Named(format!("${}", params.iter().position(|p| p == n).unwrap()), vec![])
        }
        TypeExpr::Named(n, args) => TypeExpr::Named(n.clone(), args.iter().map(|a| erase_params(a, params)).collect()),
        TypeExpr::Func(args, r) => TypeExpr::Func(args.iter().map(|a| erase_params(a, params)).collect(), Box::new(erase_params(r, params))),
    }
}

fn type_refs(t: &TypeExpr, out: &mut Vec<String>) {
    match t {
        TypeExpr::Named(n, args) => {
            out.push(n.clone());
            args.iter().for_each(|a| type_refs(a, out));
        }
        TypeExpr::Func(args, r) => {
            args.iter().for_each(|a| type_refs(a, out));
            type_refs(r, out);
        }
    }
}

/// Hash every definition in the program. Returns definitions in source order.
pub fn hash_program(prog: &Program) -> Vec<Def> {
    let types: Vec<&TypeDef> = prog.items.iter().filter_map(|i| if let Item::Type(t) = i { Some(t) } else { None }).collect();
    let fns: Vec<&FnDef> = prog.items.iter().filter_map(|i| if let Item::Fn(f) = i { Some(f) } else { None }).collect();

    let mut ctor_of = HashMap::new();
    for t in &types {
        for (i, v) in t.variants.iter().enumerate() {
            ctor_of.insert(v.name.clone(), (t.name.clone(), i));
        }
    }
    let mut type_hash: HashMap<String, String> = HashMap::new();
    let mut fn_hash: HashMap<String, String> = HashMap::new();
    let mut defs: BTreeMap<String, Def> = BTreeMap::new();

    // ---- types, by SCC of the type-reference graph
    let tindex: HashMap<String, usize> = types.iter().enumerate().map(|(i, t)| (t.name.clone(), i)).collect();
    let tdeps: Vec<Vec<String>> = types
        .iter()
        .map(|t| {
            let mut refs = Vec::new();
            for v in &t.variants {
                v.fields.iter().for_each(|f| type_refs(f, &mut refs));
            }
            refs.sort();
            refs.dedup();
            refs.into_iter().filter(|r| tindex.contains_key(r)).collect()
        })
        .collect();
    let tedges: Vec<Vec<usize>> = tdeps.iter().map(|d| d.iter().map(|n| tindex[n]).collect()).collect();
    for comp in graph::scc(types.len(), &tedges) {
        let mut members: Vec<usize> = comp.clone();
        members.sort_by_key(|&i| types[i].name.clone());
        let rec: HashMap<String, usize> = members.iter().enumerate().map(|(k, &i)| (types[i].name.clone(), k)).collect();
        let empty = HashMap::new();
        let ctx = Ctx { type_hash: &type_hash, fn_hash: &empty, ctor_of: &ctor_of, rec: &rec, locals: vec![] };
        let canon: Vec<String> = members
            .iter()
            .map(|&i| {
                let vs: Vec<String> = types[i]
                    .variants
                    .iter()
                    .map(|v| {
                        let fs: Vec<String> = v.fields.iter().map(|f| ctx.ty(&erase_params(f, &types[i].params))).collect();
                        // field names are interface, like constructor names
                        let fs: Vec<String> = if v.names.is_empty() { fs } else { v.names.iter().zip(fs).map(|(n, t)| format!("{}:{}", n, t)).collect() };
                        format!("({} {})", v.name, fs.join(" "))
                    })
                    .collect();
                // type parameter names are local, like variable names: only their positions count
                format!("(type {} {})", types[i].params.len(), vs.join(" "))
            })
            .collect();
        let comp_hash = h(&canon.join("\n"));
        for (k, &i) in members.iter().enumerate() {
            let hh = h(&format!("{}:{}", comp_hash, k));
            type_hash.insert(types[i].name.clone(), hh.clone());
            if types[i].span.line == 0 {
                continue; // prelude type (Option, Result): standard, hashed but not listed or stored
            }
            defs.insert(
                types[i].name.clone(),
                Def { name: types[i].name.clone(), kind: "type", hash: hh, canonical: canon[k].clone(), deps: tdeps[i].clone() },
            );
        }
    }

    // ---- functions, by SCC of the call graph
    let findex: HashMap<String, usize> = fns.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
    let fdeps: Vec<Vec<String>> = fns
        .iter()
        .map(|f| {
            let mut d: Vec<String> = graph::free_names(f).into_iter().filter(|n| findex.contains_key(n)).collect();
            for p in &f.params {
                if let Some(t) = &p.ty {
                    type_refs(t, &mut d);
                }
            }
            d.retain(|n| findex.contains_key(n) || tindex.contains_key(n) || ctor_of.contains_key(n));
            // depend on the type of any constructor used
            let ctor_types: Vec<String> = d.iter().filter_map(|n| ctor_of.get(n).map(|(t, _)| t.clone())).collect();
            d.extend(ctor_types);
            d.retain(|n| !ctor_of.contains_key(n));
            d.sort();
            d.dedup();
            d
        })
        .collect();
    let fedges: Vec<Vec<usize>> = fdeps.iter().map(|d| d.iter().filter_map(|n| findex.get(n).copied()).collect()).collect();
    for comp in graph::scc(fns.len(), &fedges) {
        let mut members: Vec<usize> = comp.clone();
        members.sort_by_key(|&i| fns[i].name.clone());
        let rec: HashMap<String, usize> = members.iter().enumerate().map(|(k, &i)| (fns[i].name.clone(), k)).collect();
        let canon: Vec<String> = members
            .iter()
            .map(|&i| {
                let f = fns[i];
                let mut ctx = Ctx { type_hash: &type_hash, fn_hash: &fn_hash, ctor_of: &ctor_of, rec: &rec, locals: vec![] };
                let ptys: Vec<String> = f.params.iter().map(|p| ctx.opt_ty(&p.ty)).collect();
                let ret = ctx.opt_ty(&f.ret);
                for p in &f.params {
                    ctx.locals.push(p.name.clone());
                }
                let body = ctx.block(&f.body);
                format!("(fn ({}) {} {})", ptys.join(" "), ret, body)
            })
            .collect();
        let comp_hash = h(&canon.join("\n"));
        for (k, &i) in members.iter().enumerate() {
            let hh = h(&format!("{}:{}", comp_hash, k));
            fn_hash.insert(fns[i].name.clone(), hh.clone());
            defs.insert(fns[i].name.clone(), Def { name: fns[i].name.clone(), kind: "fn", hash: hh, canonical: canon[k].clone(), deps: fdeps[i].clone() });
        }
    }

    // source order
    let mut out = Vec::new();
    for item in &prog.items {
        let n = match item {
            Item::Type(t) => &t.name,
            Item::Fn(f) => &f.name,
            // a trait's meaning lives in its dispatcher and impl functions, which are hashed
            Item::Trait(_) | Item::Impl(_) => continue,
        };
        if let Some(d) = defs.remove(n) {
            out.push(d);
        }
    }
    out
}

// ---------------- the on-disk store ----------------

/// The program's definitions under their store keys (18c): a definition in the main file keeps
/// its name; one in an imported module is `path:name`, with the module's path relative to the
/// project root (`modules/geometry.tr:area`, `../geometry/lib.tr:area`, `shapes@v1/lib.tr:area`),
/// so each module's names are tracked on their own, whatever the importing file calls it.
/// Library definitions (written in Trine, part of the compiler) aren't the project's: left out.
/// `types` is re-keyed the same way.
pub fn store_defs(prog: &Program, root: &std::path::Path, types: &HashMap<String, String>) -> (Vec<Def>, HashMap<String, String>) {
    let mut line_of: HashMap<&str, u32> = HashMap::new();
    for it in &prog.items {
        match it {
            Item::Fn(f) => {
                line_of.insert(&f.name, f.span.line);
            }
            Item::Type(t) => {
                line_of.insert(&t.name, t.span.line);
            }
            _ => {}
        }
    }
    let mut keyed = Vec::new();
    let mut ktypes = HashMap::new();
    for mut d in hash_program(prog) {
        let line = line_of.get(d.name.as_str()).copied().unwrap_or(1);
        if line == 0 {
            continue; // library
        }
        let key = match crate::modules::locate(line) {
            Some((file, _, _)) if file.starts_with('<') => continue, // <library>/...
            Some((file, _, _)) => {
                let rel = relative_to(std::path::Path::new(&file), root);
                // `canon.name` -> `name` (impl methods keep the rest of their name)
                let local = d.name.split_once('.').map_or(d.name.as_str(), |(_, r)| r).to_string();
                format!("{}:{}", rel, local)
            }
            None => d.name.clone(),
        };
        if let Some(t) = types.get(&d.name) {
            ktypes.insert(key.clone(), t.clone());
        }
        d.name = key;
        keyed.push(d);
    }
    (keyed, ktypes)
}

/// `file` relative to `root`, with `/` (`..` when it is outside it); as given otherwise
fn relative_to(file: &std::path::Path, root: &std::path::Path) -> String {
    use std::path::Component;
    let norm = |p: &std::path::Path| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in p.components() {
            match c {
                Component::CurDir => {}
                Component::ParentDir if out.last().map_or(false, |l| l != "..") => {
                    out.pop();
                }
                c => out.push(c.as_os_str().to_string_lossy().into_owned()),
            }
        }
        out
    };
    let (f, r) = (norm(file), norm(root));
    if file.is_absolute() != root.is_absolute() || r.iter().any(|c| c == "..") {
        return f.join("/");
    }
    let common = f.iter().zip(&r).take_while(|(a, b)| a == b).count();
    let mut out: Vec<String> = std::iter::repeat("..".to_string()).take(r.len() - common).collect();
    out.extend(f[common..].iter().cloned());
    out.join("/")
}

pub struct StoreReport {
    pub lines: Vec<String>,
}

/// Write definitions and facts into `<root>/.trine`, and report what changed since the last store.
///
/// Layout:
///   .trine/defs/<hash>        canonical form (the meaning)
///   .trine/facts/<hash>       facts about that meaning (inferred type, ...)
///   .trine/names              name -> hash  (names are metadata, not identity)
pub fn store(root: &std::path::Path, defs: &[Def], types: &HashMap<String, String>) -> std::io::Result<StoreReport> {
    let base = open_store(root)?;
    record(&base, defs, types)?;

    let names_path = base.join("names");
    let old: BTreeMap<String, String> = read_name_lines(&names_path).into_iter().collect();
    let old_by_hash: HashMap<&String, &String> = old.iter().map(|(n, hh)| (hh, n)).collect();

    let mut lines = Vec::new();
    let mut new_names = BTreeMap::new();
    let mut new_defs = 0;
    for d in defs {
        if !old.values().any(|h| h == &d.hash) {
            new_defs += 1;
        }
        new_names.insert(d.name.clone(), d.hash.clone());

        let short = &d.hash[..12];
        let status = match old.get(&d.name) {
            Some(prev) if *prev == d.hash => continue, // unchanged: say nothing
            Some(prev) => format!("changed   {:<16} {} -> {}", d.name, &prev[..12], short),
            None => match old_by_hash.get(&d.hash) {
                Some(prev_name) if !defs.iter().any(|x| &x.name == *prev_name) => {
                    format!("renamed   {} -> {}  (same hash {}, nothing to rebuild)", prev_name, d.name, short)
                }
                _ => format!("new       {:<16} {}", d.name, short),
            },
        };
        lines.push(status);
    }
    for (n, hh) in &old {
        if !new_names.contains_key(n) && !defs.iter().any(|d| &d.hash == hh) {
            lines.push(format!("removed   {:<16} {}", n, &hh[..12]));
        }
    }
    let unchanged = defs.iter().filter(|d| old.get(&d.name) == Some(&d.hash)).count();
    let names_txt: String = new_names.iter().map(|(n, hh)| format!("{} {}\n", n, hh)).collect();
    write_atomic(&names_path, &names_txt)?;
    lines.push(format!("{} definitions, {} unchanged, {} new meanings written to .trine/defs", defs.len(), unchanged, new_defs));
    Ok(StoreReport { lines })
}

// The store is a cache beside the source: git never sees it (it ignores itself), it can be
// deleted or corrupted at any time (everything in it is re-derived from the source, and unreadable
// entries are skipped), and nothing the compiler outputs depends on it. It only adds information:
// rename history for error hints, and the checkpoint `trine store` reports against.

/// Create `.trine/` (ignored by git through its own `.gitignore`) and return its path.
pub fn open_store(root: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let base = root.join(".trine");
    std::fs::create_dir_all(base.join("defs"))?;
    std::fs::create_dir_all(base.join("facts"))?;
    let gi = base.join(".gitignore");
    if std::fs::read_to_string(&gi).map_or(true, |t| t != "*\n") {
        write_atomic(&gi, "*\n")?;
    }
    Ok(base)
}

/// Write a file so that a crash or a concurrent run never leaves it half written.
fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        std::fs::remove_file(&tmp).ok();
        e
    })
}

fn is_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `name hash` lines; anything malformed (garbage, truncation, merge markers) is skipped.
fn read_name_lines(path: &std::path::Path) -> Vec<(String, String)> {
    let Ok(bytes) = std::fs::read(path) else { return vec![] };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|l| {
            let (n, h) = l.split_once(' ')?;
            // names, and module keys like `modules/geo.tr:area` or `shapes@v1/lib.tr:Show@Int`
            let ok = !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || "_.:/@-+<>".contains(c)) && is_hash(h);
            ok.then(|| (n.to_string(), h.to_string()))
        })
        .collect()
}

/// Add these definitions' meanings, facts and names to the store (no report).
fn record(base: &std::path::Path, defs: &[Def], types: &HashMap<String, String>) -> std::io::Result<()> {
    for d in defs {
        let dpath = base.join("defs").join(&d.hash);
        // content-addressed: an existing, intact entry never needs rewriting
        if std::fs::read_to_string(&dpath).map_or(true, |t| t != d.canonical) {
            write_atomic(&dpath, &d.canonical)?;
        }
        let mut facts = format!("kind: {}\n", d.kind);
        if let Some(t) = types.get(&d.name) {
            facts.push_str(&format!("type: {}\n", t));
        }
        let fpath = base.join("facts").join(&d.hash);
        if std::fs::read_to_string(&fpath).map_or(true, |t| t != facts) {
            write_atomic(&fpath, &facts)?;
        }
    }
    // every (name, meaning) pair ever seen here: lets errors explain renames after a merge
    let hpath = base.join("history");
    let mut hist = read_name_lines(&hpath);
    let before = hist.len();
    for d in defs {
        if !hist.iter().any(|(n, h)| *n == d.name && *h == d.hash) {
            hist.push((d.name.clone(), d.hash.clone()));
        }
    }
    if hist.len() != before || std::fs::metadata(&hpath).is_err() {
        let txt: String = hist.iter().map(|(n, h)| format!("{} {}\n", n, h)).collect();
        write_atomic(&hpath, &txt)?;
    }
    Ok(())
}

/// Silent upkeep after a successful check or build. Failures are ignored: the store is optional.
pub fn refresh(root: &std::path::Path, defs: &[Def], types: &HashMap<String, String>) {
    if let Ok(base) = open_store(root) {
        let _ = record(&base, defs, types);
    }
}

/// For "unknown name `old`": if `old` once named a meaning that a definition in this program
/// still has under another name, it was renamed (typically on a branch that was just merged).
pub fn rename_hint(root: &std::path::Path, defs: &[Def], old: &str) -> Option<String> {
    let hist = read_name_lines(&root.join(".trine").join("history"));
    // `geo.area` in the program is `<file>:area` in the store: compare the part after the module
    let (prefix, local) = match old.rsplit_once('.') {
        Some((p, l)) => (format!("{}.", p), l),
        None => (String::new(), old),
    };
    let local_of = |n: &str| n.rsplit_once(':').map_or(n.to_string(), |(_, l)| l.to_string());
    let module_of = |n: &str| n.rsplit_once(':').map(|(m, _)| m.to_string());
    for (n, h) in hist.iter().rev() {
        let same = if prefix.is_empty() { n == old } else { n.contains(':') && local_of(n) == local };
        if !same {
            continue;
        }
        if let Some(d) = defs.iter().find(|d| &d.hash == h && d.name != *n && module_of(&d.name) == module_of(n)) {
            let new = format!("{}{}", prefix, local_of(&d.name));
            return Some(format!("`{}` was renamed to `{}`: same definition (hash {}), so `{}` here can be replaced safely", old, new, &h[..12], new));
        }
    }
    None
}

/// For "module `geo` has no `old`": if the store saw `old` in that module file with a meaning
/// the file now has under another name, it was renamed
pub fn module_rename_hint(root: &std::path::Path, file: &std::path::Path, alias: &str, old: &str) -> Option<String> {
    let key = format!("{}:{}", relative_to(file, root), old);
    let hist = read_name_lines(&root.join(".trine").join("history"));
    let h = hist.iter().rev().find(|(n, _)| *n == key)?.1.clone();
    // the module as an import of an empty program: its definitions hash as they do in any
    // program that imports it
    let rel = relative_to(file, root);
    let host = root.join("__trine_rename_hint__.tr");
    let (_, prog) = crate::modules::load_src(&host.to_string_lossy(), format!("import \"{}\"\n", rel)).ok()?;
    let (defs, _) = store_defs(&prog, root, &HashMap::new());
    let prefix = format!("{}:", rel);
    let d = defs.into_iter().find(|d| d.hash == h && d.name != key && d.name.starts_with(&prefix))?;
    let new = &d.name[prefix.len()..];
    Some(format!("`{}` was renamed to `{}`: same definition (hash {}), so `{}.{}` here can be replaced safely", old, new, &h[..12], alias, new))
}

/// Meaning-level diff of two versions of a program, for review.
pub fn semdiff(old: &[Def], new: &[Def]) -> Vec<String> {
    let mut out = Vec::new();
    let strip = |c: &str| -> String {
        // canonical forms refer to other definitions by hash; blank those out to tell
        // "its own code changed" from "only something it uses changed"
        let mut r = String::new();
        let b = c.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if i + 64 <= b.len() && b[i..i + 64].iter().all(|x| x.is_ascii_hexdigit()) && (i == 0 || !b[i - 1].is_ascii_hexdigit()) {
                r.push('#');
                i += 64;
            } else {
                r.push(b[i] as char);
                i += 1;
            }
        }
        r
    };
    let (mut same, mut renamed, mut body, mut deps_only, mut added, mut removed) = (0, 0, 0, 0, 0, 0);
    for d in new {
        match old.iter().find(|o| o.name == d.name) {
            Some(o) if o.hash == d.hash => same += 1,
            Some(o) if strip(&o.canonical) == strip(&d.canonical) => {
                deps_only += 1;
                out.push(format!("  changed   {:<16} only through what it uses ({})", d.name, d.deps.iter().filter(|x| new.iter().any(|n| &n.name == *x)).cloned().collect::<Vec<_>>().join(", ")));
            }
            Some(_) => {
                body += 1;
                out.push(format!("  changed   {:<16} its own code", d.name));
            }
            None => match old.iter().find(|o| o.hash == d.hash && !new.iter().any(|n| n.name == o.name)) {
                Some(o) => {
                    renamed += 1;
                    out.push(format!("  renamed   {} -> {}  (same meaning)", o.name, d.name));
                }
                None => {
                    added += 1;
                    out.push(format!("  added     {}", d.name));
                }
            },
        }
    }
    for o in old {
        if !new.iter().any(|d| d.name == o.name) && !new.iter().any(|d| d.hash == o.hash) {
            removed += 1;
            out.push(format!("  removed   {}", o.name));
        }
    }
    out.sort_by_key(|l| l.trim_start().starts_with("renamed").then_some(0).unwrap_or(1));
    out.insert(
        0,
        format!(
            "{} definition(s): {} unchanged, {} renamed, {} with code changes, {} changed only through dependencies, {} added, {} removed",
            new.len(),
            same,
            renamed,
            body,
            deps_only,
            added,
            removed
        ),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sha256_known_vectors() {
        assert_eq!(hex(&sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1000];
        assert_eq!(hex(&sha256(&long)), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }
}
