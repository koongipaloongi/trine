//! `trine lsp`: a language server over stdio (32a diagnostics, 32b hover, 33a inlay hints).
//!
//! Full-document sync: every change re-checks the buffer (imports are read from disk) and
//! publishes the first error plus lint warnings. Hover and inlay hints use the last buffer that
//! checked successfully, so they keep working while the code is briefly broken. The diagnostics
//! are the ones `trine check --json` prints (same codes and messages), parsed back from JSON so
//! there is exactly one place that decides what an error says.

use crate::ast::{FnOrigin, Item};
use std::collections::HashMap;
use std::io::{BufRead, Write};

// ---------------- a small JSON value ----------------

#[derive(Clone, Debug, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn get(&self, k: &str) -> &J {
        match self {
            J::Obj(kv) => kv.iter().find(|(n, _)| n == k).map(|(_, v)| v).unwrap_or(&J::Null),
            _ => &J::Null,
        }
    }
    pub fn str(&self) -> Option<&str> {
        if let J::Str(s) = self { Some(s) } else { None }
    }
    pub fn num(&self) -> Option<f64> {
        if let J::Num(n) = self { Some(*n) } else { None }
    }
    pub fn dump(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => b.to_string(),
            J::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            J::Num(n) => n.to_string(),
            J::Str(s) => crate::fixes::json_str(s),
            J::Arr(xs) => format!("[{}]", xs.iter().map(|x| x.dump()).collect::<Vec<_>>().join(",")),
            J::Obj(kv) => format!("{{{}}}", kv.iter().map(|(k, v)| format!("{}:{}", crate::fixes::json_str(k), v.dump())).collect::<Vec<_>>().join(",")),
        }
    }
}

pub fn obj(kv: Vec<(&str, J)>) -> J {
    J::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}
pub fn num(n: usize) -> J {
    J::Num(n as f64)
}
pub fn s(x: &str) -> J {
    J::Str(x.to_string())
}

pub fn parse(text: &str) -> Option<J> {
    let b = text.as_bytes();
    let mut i = 0;
    let v = value(b, &mut i)?;
    ws(b, &mut i);
    if i == b.len() { Some(v) } else { None }
}
fn ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}
fn value(b: &[u8], i: &mut usize) -> Option<J> {
    ws(b, i);
    match *b.get(*i)? {
        b'n' if b[*i..].starts_with(b"null") => {
            *i += 4;
            Some(J::Null)
        }
        b't' if b[*i..].starts_with(b"true") => {
            *i += 4;
            Some(J::Bool(true))
        }
        b'f' if b[*i..].starts_with(b"false") => {
            *i += 5;
            Some(J::Bool(false))
        }
        b'"' => string(b, i).map(J::Str),
        b'[' => {
            *i += 1;
            let mut xs = Vec::new();
            ws(b, i);
            if b.get(*i) == Some(&b']') {
                *i += 1;
                return Some(J::Arr(xs));
            }
            loop {
                xs.push(value(b, i)?);
                ws(b, i);
                match b.get(*i)? {
                    b',' => *i += 1,
                    b']' => {
                        *i += 1;
                        return Some(J::Arr(xs));
                    }
                    _ => return None,
                }
            }
        }
        b'{' => {
            *i += 1;
            let mut kv = Vec::new();
            ws(b, i);
            if b.get(*i) == Some(&b'}') {
                *i += 1;
                return Some(J::Obj(kv));
            }
            loop {
                ws(b, i);
                let k = string(b, i)?;
                ws(b, i);
                if b.get(*i)? != &b':' {
                    return None;
                }
                *i += 1;
                kv.push((k, value(b, i)?));
                ws(b, i);
                match b.get(*i)? {
                    b',' => *i += 1,
                    b'}' => {
                        *i += 1;
                        return Some(J::Obj(kv));
                    }
                    _ => return None,
                }
            }
        }
        _ => {
            let st = *i;
            while *i < b.len() && (b[*i].is_ascii_digit() || matches!(b[*i], b'-' | b'+' | b'.' | b'e' | b'E')) {
                *i += 1;
            }
            std::str::from_utf8(&b[st..*i]).ok()?.parse().ok().map(J::Num)
        }
    }
}
fn string(b: &[u8], i: &mut usize) -> Option<String> {
    if b.get(*i)? != &b'"' {
        return None;
    }
    *i += 1;
    let mut out: Vec<u16> = Vec::new();
    let mut bytes: Vec<u8> = Vec::new();
    let flush = |bytes: &mut Vec<u8>, out: &mut Vec<u16>| {
        if !bytes.is_empty() {
            out.extend(String::from_utf8_lossy(bytes).encode_utf16());
            bytes.clear();
        }
    };
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        match c {
            b'"' => {
                flush(&mut bytes, &mut out);
                return Some(String::from_utf16_lossy(&out));
            }
            b'\\' => {
                flush(&mut bytes, &mut out);
                let e = *b.get(*i)?;
                *i += 1;
                match e {
                    b'n' => out.push(10),
                    b't' => out.push(9),
                    b'r' => out.push(13),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'u' => {
                        let h = std::str::from_utf8(b.get(*i..*i + 4)?).ok()?;
                        out.push(u16::from_str_radix(h, 16).ok()?);
                        *i += 4;
                    }
                    other => out.push(other as u16),
                }
            }
            c => bytes.push(c),
        }
    }
}

// ---------------- the server ----------------

/// What the last successful check of a document found.
#[derive(Default, Clone)]
struct Analysis {
    fn_types: Vec<(String, String)>,
    ctors: HashMap<String, (String, usize)>,
    locals: Vec<(u32, u32, String, String)>,
    /// unannotated user functions in this file: (line, name)
    fns: Vec<(u32, String)>,
    /// top-level definitions (functions, types, constructors, traits) with where they are:
    /// name, file, line, column (1-based); imported modules' too (32c)
    defs: Vec<(String, String, u32, u32)>,
    /// every function header in this file: line and parameter names (definitions of parameters)
    headers: Vec<(u32, Vec<String>)>,
    /// function name -> its contracts, a line each
    contracts: HashMap<String, String>,
}

struct Doc {
    text: String,
    last_good: Option<Analysis>,
    /// ownership/copy/check hints (33b) for the text with this hash, from `trine hints`
    owned_hints: Option<(u64, Vec<J>)>,
    /// the text these were last asked for
    hints_for: Option<u64>,
}

fn text_hash(t: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

/// 33b: the ownership, copy and check hints come from the same pipeline native code is
/// compiled by (borrow inference, the bounds verifier), which takes longer than a keystroke on
/// a big project; so they are computed by `trine hints` in another process once the buffer has
/// been still for a moment, and shown when they arrive (the client is asked to refresh).
fn start_hints(uri: &str, path: &str, text: &str, tx: std::sync::mpsc::Sender<J>) {
    let Ok(exe) = std::env::current_exe() else { return };
    let (uri, text, path) = (uri.to_string(), text.to_string(), path.to_string());
    std::thread::spawn(move || {
        let hash = text_hash(&text);
        let child = std::process::Command::new(exe)
            .args(["hints", &path, "--stdin", "--json"])
            .env("TRINE_NO_STORE", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        let mut hints = Vec::new();
        if let Ok(mut c) = child {
            if let Some(mut i) = c.stdin.take() {
                let _ = i.write_all(text.as_bytes());
            }
            if let Ok(o) = c.wait_with_output() {
                for l in String::from_utf8_lossy(&o.stdout).lines() {
                    if let Some(h) = parse(l) {
                        hints.push(h);
                    }
                }
            }
        }
        let msg = obj(vec![("method", s("$/trine/hints")), ("params", obj(vec![("uri", s(&uri)), ("hash", s(&hash.to_string())), ("hints", J::Arr(hints))]))]);
        let _ = tx.send(msg);
    });
}

/// the hints as LSP inlay hints (positions converted to UTF-16)
fn owned_inlays(hints: &[J], text: &str) -> Vec<J> {
    let lines: Vec<&str> = text.lines().collect();
    hints
        .iter()
        .filter_map(|h| {
            let line = h.get("line").num()? as usize;
            let col = h.get("col").num()? as usize;
            let lt = lines.get(line.checked_sub(1)?)?;
            let byte = (col.saturating_sub(1)).min(lt.len());
            let ch: usize = lt.get(..byte).unwrap_or(lt).chars().map(|c| c.len_utf16()).sum();
            Some(obj(vec![
                ("position", obj(vec![("line", num(line - 1)), ("character", num(ch))])),
                ("label", s(h.get("label").str()?)),
                ("tooltip", s(h.get("tip").str().unwrap_or(""))),
                ("paddingLeft", J::Bool(true)),
                ("paddingRight", J::Bool(true)),
            ]))
        })
        .collect()
}

/// `file:///home/x/a.tr` → `/home/x/a.tr`; on Windows `file:///C:/x/a.tr` → `C:/x/a.tr`.
fn uri_to_path(uri: &str) -> String {
    let mut p = uri.strip_prefix("file://").unwrap_or(uri);
    let b = p.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b[2] == b':' || p[2..].starts_with("%3A") || p[2..].starts_with("%3a")) {
        p = &p[1..];
    }
    // percent-decoding (spaces and the like)
    let b = p.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&p[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A path → a `file://` URI (forward slashes; a Windows drive gets the leading `/`).
pub fn path_to_uri(p: &str) -> String {
    let p = p.replace('\\', "/");
    let mut out = String::from("file://");
    if !p.starts_with('/') {
        out.push('/');
    }
    for ch in p.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '#' => out.push_str("%23"),
            '%' => out.push_str("%25"),
            c => out.push(c),
        }
    }
    out
}

/// Character column (1-based) on `line_text` → UTF-16 offset (0-based), as LSP counts.
fn utf16_col(line_text: &str, col: u32) -> usize {
    line_text.chars().take(col.saturating_sub(1) as usize).map(|c| c.len_utf16()).sum()
}
fn char_col(line_text: &str, utf16: usize) -> usize {
    let mut n = 0;
    for (k, c) in line_text.chars().enumerate() {
        if n >= utf16 {
            return k;
        }
        n += c.len_utf16();
    }
    line_text.chars().count()
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

fn range(text: &str, line: u32, col: u32) -> J {
    let lt = text.lines().nth(line.saturating_sub(1) as usize).unwrap_or("");
    let start = utf16_col(lt, col);
    let chars: Vec<char> = lt.chars().collect();
    let mut k = col.saturating_sub(1) as usize;
    while k < chars.len() && is_word(chars[k]) {
        k += 1;
    }
    let end_chars = if k == col.saturating_sub(1) as usize { k + 1 } else { k };
    let end: usize = chars.iter().take(end_chars.min(chars.len())).map(|c| c.len_utf16()).sum::<usize>().max(start + 1);
    let l = line.saturating_sub(1) as usize;
    obj(vec![("start", obj(vec![("line", num(l)), ("character", num(start))])), ("end", obj(vec![("line", num(l)), ("character", num(end))]))])
}

/// Check one buffer: (diagnostics, analysis when it checked).
fn analyze(path: &str, text: &str) -> (Vec<J>, Option<Analysis>) {
    crate::error::JSON.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::modules::reset();
    let mut diags = Vec::new();
    let diag_from = |rendered: &str, diags: &mut Vec<J>| {
        for l in rendered.lines() {
            let Some(j) = parse(l) else {
                diags.push(obj(vec![("range", range(text, 1, 1)), ("severity", num(1)), ("source", s("trine")), ("message", s(l))]));
                continue;
            };
            let file = j.get("file").str().unwrap_or(path);
            let (mut line, mut col) = (j.get("line").num().unwrap_or(1.0) as u32, j.get("col").num().unwrap_or(1.0) as u32);
            let mut msg = j.get("message").str().unwrap_or("").to_string();
            if file != path {
                // in an imported file: shown on line 1, naming where
                msg = format!("{}:{}:{}: {}", file, line, col, msg);
                line = 1;
                col = 1;
            }
            let sev = if j.get("severity").str() == Some("warning") { 2 } else { 1 };
            let code = j.get("code").str().unwrap_or("").to_string();
            diags.push(obj(vec![("range", range(text, line.max(1), col.max(1))), ("severity", num(sev)), ("code", s(&code)), ("source", s("trine")), ("message", s(&msg))]));
        }
    };
    let timing = std::env::var_os("TRINE_LSP_TIMING").is_some();
    let t0 = std::time::Instant::now();
    let lap = |what: &str| {
        if timing {
            eprintln!("lsp: {:<8} {:>7.2} ms", what, t0.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let prog = match crate::modules::load_src(path, text.to_string()) {
        Ok((_, p)) => p,
        Err(r) => {
            diag_from(&r, &mut diags);
            return (diags, None);
        }
    };
    lap("load");
    for w in crate::lint::lint(&prog) {
        diag_from(&w.render(path, text), &mut diags);
    }
    lap("lint");
    // 32d: the modules' types are reused while the modules are unchanged
    let before = t0.elapsed();
    let checked = crate::types::check_incremental(&prog, crate::modules::modules_fingerprint());
    let took = t0.elapsed() - before;
    lap("check");
    match checked {
        Err(e) => {
            // a check is repeated for each further error. Someone may be typing: only while one more
            // as long as this one still fits in 40 ms, counted from the keystroke
            let key = crate::modules::modules_fingerprint();
            let errors = crate::every::type_errors(&prog, e, std::time::Duration::from_millis(40).saturating_sub(t0.elapsed()), took, &|p| crate::types::check_holes(p, Some(key)));
            diag_from(&crate::every::render(&errors, path, text), &mut diags);
            (diags, None)
        }
        Ok(c) => {
            let base = crate::modules::LINE_BASE;
            let locals = c.locals.iter().filter(|(sp, _, _)| sp.line < base).map(|(sp, n, t)| (sp.line, sp.col, n.clone(), t.clone())).collect();
            let fns = prog
                .items
                .iter()
                .filter_map(|it| match it {
                    Item::Fn(f) if f.origin == FnOrigin::User && f.span.line < base && crate::parser::test_name(&f.name).is_none() && (f.ret.is_none() || f.params.iter().any(|p| p.ty.is_none())) => Some((f.span.line, f.name.clone())),
                    _ => None,
                })
                .collect();
            let mut defs = Vec::new();
            let mut add = |name: &str, sp: crate::ast::Span| {
                if sp.line == 0 {
                    return; // the prelude
                }
                let (file, line) = match crate::modules::locate(sp.line) {
                    Some((p, _, l)) => (p, l),
                    None => (path.to_string(), sp.line),
                };
                defs.push((name.to_string(), file, line, sp.col));
            };
            let mut headers = Vec::new();
            let mut contracts = HashMap::new();
            for it in &prog.items {
                match it {
                    Item::Fn(f) if matches!(f.origin, FnOrigin::User | FnOrigin::Extern { .. }) => {
                        add(&f.name, f.span);
                        if !f.contracts.is_empty() {
                            contracts.insert(f.name.clone(), f.contracts.iter().map(|c| format!("\n{} {}", c.word(), c.text)).collect::<String>());
                        }
                        if f.span.line < base {
                            headers.push((f.span.line, f.params.iter().map(|p| p.name.clone()).collect()));
                        }
                    }
                    Item::Type(t) => {
                        add(&t.name, t.span);
                        for v in &t.variants {
                            add(&v.name, v.span);
                        }
                    }
                    Item::Trait(t) => add(&t.name, t.span),
                    _ => {}
                }
            }
            (diags, Some(Analysis { fn_types: c.fn_types.clone(), ctors: c.ctors.clone(), locals, fns, defs, headers, contracts }))
        }
    }
}

fn word_at(text: &str, line: usize, utf16: usize) -> Option<String> {
    let lt = text.lines().nth(line)?;
    let chars: Vec<char> = lt.chars().collect();
    let k = char_col(lt, utf16).min(chars.len());
    let mut a = k;
    while a > 0 && is_word(chars[a - 1]) {
        a -= 1;
    }
    let mut b = k;
    while b < chars.len() && is_word(chars[b]) {
        b += 1;
    }
    let w: String = chars[a..b].iter().collect();
    let w = w.trim_matches('.').to_string();
    if w.is_empty() { None } else { Some(w) }
}

fn hover(a: &Analysis, word: &str, line1: u32) -> Option<String> {
    // the nearest binding above the cursor with this name
    if let Some((_, _, n, t)) = a.locals.iter().filter(|(l, _, n, _)| n == word && *l <= line1).max_by_key(|(l, c, _, _)| (*l, *c)) {
        return Some(format!("{} : {}", n, t));
    }
    if let Some((n, t)) = a.fn_types.iter().find(|(n, _)| n == word) {
        return Some(format!("fn {} : {}{}", n, t, a.contracts.get(n).map_or("", |c| c)));
    }
    if let Some((ty, arity)) = a.ctors.get(word) {
        return Some(format!("{} : a constructor of {} ({} field(s))", word, ty, arity));
    }
    None
}

/// Where `word` (under the cursor on 0-based `line`) is defined: (file, line, column), 1-based.
fn definition(a: &Analysis, text: &str, path: &str, word: &str, line1: u32) -> Option<(String, u32, u32)> {
    let lines: Vec<&str> = text.lines().collect();
    let col_in = |lines: &[&str], line: u32, from: usize, name: &str| -> u32 {
        let lt = lines.get(line as usize - 1).copied().unwrap_or("");
        let chars: Vec<char> = lt.chars().collect();
        let n: Vec<char> = name.chars().collect();
        (from..chars.len().saturating_sub(n.len() - 1).max(from))
            .find(|&k| chars[k..].starts_with(&n) && (k == 0 || !is_word(chars[k - 1])) && chars.get(k + n.len()).map_or(true, |c| !is_word(*c)))
            .map_or(from as u32 + 1, |k| k as u32 + 1)
    };
    let col_of = |line: u32, from: usize, name: &str| col_in(&lines, line, from, name);
    if !word.contains('.') {
        // the nearest binding above, unless the enclosing function's parameter is nearer
        let local = a.locals.iter().filter(|(l, _, n, _)| n == word && *l <= line1).max_by_key(|(l, c, _, _)| (*l, *c));
        let header = a.headers.iter().filter(|(l, _)| *l <= line1).max_by_key(|(l, _)| *l);
        match (local, header) {
            (Some((l, c, _, _)), Some((hl, _))) if l >= hl => {
                // the name, not the `let`
                let k = (*c as usize).saturating_sub(1);
                return Some((path.to_string(), *l, col_of(*l, k, word)));
            }
            (_, Some((hl, ps))) if ps.iter().any(|p| p == word) => return Some((path.to_string(), *hl, col_of(*hl, 0, word).max(1))),
            (Some((l, c, _, _)), None) => return Some((path.to_string(), *l, col_of(*l, (*c as usize).saturating_sub(1), word))),
            _ => {}
        }
    }
    // a top-level name: exact, or `alias.name` for an imported module's `name`
    let last = word.rsplit('.').next().unwrap_or(word);
    let found = a.defs.iter().find(|(n, ..)| n == word).or_else(|| if word.contains('.') { a.defs.iter().find(|(n, ..)| n.rsplit('.').next() == Some(last) && n.contains('.')) } else { None });
    found.map(|(n, f, l, c)| {
        // point at the name in its definition line when the file is the open buffer
        let short = n.rsplit('.').next().unwrap_or(n);
        let c = if f == path {
            col_of(*l, (*c as usize).saturating_sub(1), short)
        } else {
            let other = std::fs::read_to_string(f).unwrap_or_default();
            let ls: Vec<&str> = other.lines().collect();
            col_in(&ls, *l, (*c as usize).saturating_sub(1), short)
        };
        (f.clone(), *l, c)
    })
}

fn inlay_hints(a: &Analysis, text: &str) -> Vec<J> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (line, col, name, ty) in &a.locals {
        let Some(lt) = lines.get(*line as usize - 1) else { continue };
        let chars: Vec<char> = lt.chars().collect();
        // the name after `let`/`var`/`for`, at the statement's position
        let from = (*col as usize).saturating_sub(1);
        let rest: String = chars.iter().skip(from).collect();
        let Some(kw) = ["let ", "var ", "for "].iter().find(|k| rest.starts_with(**k)) else { continue };
        let after_kw = from + kw.len();
        let tail: String = chars.iter().skip(after_kw).collect();
        let lead = tail.len() - tail.trim_start().len();
        let start = after_kw + lead;
        if !chars.iter().skip(start).collect::<String>().starts_with(name.as_str()) {
            continue;
        }
        let end = start + name.chars().count();
        // already annotated: `let x: Int = ...`
        if chars.get(end) == Some(&':') {
            continue;
        }
        let pos: usize = chars.iter().take(end).map(|c| c.len_utf16()).sum();
        out.push(obj(vec![("position", obj(vec![("line", num(*line as usize - 1)), ("character", num(pos))])), ("label", s(&format!(": {}", ty))), ("kind", num(1))]));
    }
    for (line, name) in &a.fns {
        let Some((_, t)) = a.fn_types.iter().find(|(n, _)| n == name) else { continue };
        let Some(lt) = lines.get(*line as usize - 1) else { continue };
        let pos: usize = lt.trim_end().chars().map(|c| c.len_utf16()).sum();
        out.push(obj(vec![("position", obj(vec![("line", num(*line as usize - 1)), ("character", num(pos))])), ("label", s(&format!("{}", t))), ("kind", num(1)), ("paddingLeft", J::Bool(true))]));
    }
    out
}

fn send(out: &mut impl Write, msg: &J) {
    let body = msg.dump();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{}", body.len(), body);
    let _ = out.flush();
}

fn read_msg(inp: &mut impl BufRead) -> Option<J> {
    let mut len = None;
    loop {
        let mut h = String::new();
        if inp.read_line(&mut h).ok()? == 0 {
            return None;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some(v) = h.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut buf = vec![0u8; len?];
    inp.read_exact(&mut buf).ok()?;
    parse(&String::from_utf8_lossy(&buf))
}

pub fn serve() -> Result<(), String> {
    // 32d: files are parsed once per version, module types reused, only the open file linted
    crate::modules::INCREMENTAL.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::lint::ONLY_MAIN.store(true, std::sync::atomic::Ordering::Relaxed);
    // messages are read on their own thread, so a burst of keystrokes is checked once, at its end
    let (tx, rx) = std::sync::mpsc::channel::<J>();
    let hints_tx = tx.clone();
    let mut hints_running = false;
    let mut refresh_ok = false;
    let mut next_id = 0usize;
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut inp = stdin.lock();
        while let Some(m) = read_msg(&mut inp) {
            if tx.send(m).is_err() {
                break;
            }
        }
    });
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut docs: HashMap<String, Doc> = HashMap::new();
    let mut shutdown = false;
    let mut queue: std::collections::VecDeque<J> = std::collections::VecDeque::new();
    let changes_uri = |m: &J| -> Option<String> {
        match m.get("method").str() {
            Some("textDocument/didOpen") | Some("textDocument/didChange") => m.get("params").get("textDocument").get("uri").str().map(|s| s.to_string()),
            _ => None,
        }
    };
    loop {
        if queue.is_empty() {
            // idle for a moment: compute the hints of a document whose text has none yet
            let wait = if hints_running { None } else { docs.iter().find(|(_, d)| d.last_good.is_some() && d.hints_for != Some(text_hash(&d.text))).map(|(u, _)| u.clone()) };
            let got = match &wait {
                Some(_) => rx.recv_timeout(std::time::Duration::from_millis(300)),
                None => rx.recv().map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected),
            };
            match got {
                Ok(m) => queue.push_back(m),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    let uri = wait.unwrap();
                    let d = docs.get_mut(&uri).unwrap();
                    d.hints_for = Some(text_hash(&d.text));
                    hints_running = true;
                    start_hints(&uri, &uri_to_path(&uri), &d.text, hints_tx.clone());
                    continue;
                }
                Err(_) => break,
            }
        }
        while let Ok(m) = rx.try_recv() {
            queue.push_back(m);
        }
        let m = queue.pop_front().unwrap();
        // superseded: a later change to the same document is already waiting
        let stale = changes_uri(&m).map_or(false, |u| queue.iter().any(|n| changes_uri(n).as_deref() == Some(u.as_str())));
        let method = m.get("method").str().unwrap_or("").to_string();
        let id = m.get("id").clone();
        let params = m.get("params").clone();
        let reply = |out: &mut std::io::StdoutLock, result: J| send(out, &obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("result", result)]));
        match method.as_str() {
            "$/trine/hints" => {
                hints_running = false;
                let uri = params.get("uri").str().unwrap_or("").to_string();
                let hash: u64 = params.get("hash").str().and_then(|h| h.parse().ok()).unwrap_or(0);
                if let (Some(d), J::Arr(hs)) = (docs.get_mut(&uri), params.get("hints")) {
                    d.owned_hints = Some((hash, hs.clone()));
                    if refresh_ok && text_hash(&d.text) == hash {
                        next_id += 1;
                        send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("id", s(&format!("trine-refresh-{}", next_id))), ("method", s("workspace/inlayHint/refresh"))]));
                    }
                }
            }
            "" => {} // a response to one of our requests
            "initialize" => {
                refresh_ok = !matches!(params.get("capabilities").get("workspace").get("inlayHint").get("refreshSupport"), J::Bool(false) | J::Null);
                reply(
                &mut out,
                obj(vec![
                    ("capabilities", obj(vec![("textDocumentSync", num(1)), ("hoverProvider", J::Bool(true)), ("inlayHintProvider", J::Bool(true)), ("definitionProvider", J::Bool(true))])),
                    ("serverInfo", obj(vec![("name", s("trine")), ("version", s(env!("CARGO_PKG_VERSION")))])),
                ]),
            )
            }
            "shutdown" => {
                shutdown = true;
                reply(&mut out, J::Null)
            }
            "exit" => return if shutdown { Ok(()) } else { Err("exit without shutdown".into()) },
            "textDocument/didOpen" | "textDocument/didChange" => {
                let td = params.get("textDocument");
                let uri = td.get("uri").str().unwrap_or("").to_string();
                let text = match method.as_str() {
                    "textDocument/didOpen" => td.get("text").str().unwrap_or("").to_string(),
                    _ => match params.get("contentChanges") {
                        J::Arr(cs) => cs.last().map(|c| c.get("text").str().unwrap_or("").to_string()).unwrap_or_default(),
                        _ => String::new(),
                    },
                };
                let d = docs.entry(uri.clone()).or_insert(Doc { text: String::new(), last_good: None, owned_hints: None, hints_for: None });
                if stale {
                    d.text = text;
                    continue;
                }
                let (diags, an) = analyze(&uri_to_path(&uri), &text);
                let d = docs.get_mut(&uri).unwrap();
                d.text = text;
                if an.is_some() {
                    d.last_good = an;
                }
                send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("method", s("textDocument/publishDiagnostics")), ("params", obj(vec![("uri", s(&uri)), ("diagnostics", J::Arr(diags))]))]));
            }
            "textDocument/didClose" => {
                let uri = params.get("textDocument").get("uri").str().unwrap_or("").to_string();
                docs.remove(&uri);
                send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("method", s("textDocument/publishDiagnostics")), ("params", obj(vec![("uri", s(&uri)), ("diagnostics", J::Arr(vec![]))]))]));
            }
            "textDocument/hover" => {
                let uri = params.get("textDocument").get("uri").str().unwrap_or("");
                let line = params.get("position").get("line").num().unwrap_or(0.0) as usize;
                let ch = params.get("position").get("character").num().unwrap_or(0.0) as usize;
                let res = docs
                    .get(uri)
                    .and_then(|d| Some((d, word_at(&d.text, line, ch)?)))
                    .and_then(|(d, w)| hover(d.last_good.as_ref()?, &w, line as u32 + 1))
                    .map(|h| obj(vec![("contents", obj(vec![("kind", s("markdown")), ("value", s(&format!("```trine\n{}\n```", h)))]))]))
                    .unwrap_or(J::Null);
                reply(&mut out, res)
            }
            "textDocument/definition" => {
                let uri = params.get("textDocument").get("uri").str().unwrap_or("").to_string();
                let line = params.get("position").get("line").num().unwrap_or(0.0) as usize;
                let ch = params.get("position").get("character").num().unwrap_or(0.0) as usize;
                let path = uri_to_path(&uri);
                let res = docs
                    .get(&uri)
                    .and_then(|d| Some((d, word_at(&d.text, line, ch)?)))
                    .and_then(|(d, w)| definition(d.last_good.as_ref()?, &d.text, &path, &w, line as u32 + 1).map(|r| (d, r)))
                    .map(|(d, (file, l, c))| {
                        let (target, text) = if file == path {
                            (uri.clone(), d.text.clone())
                        } else {
                            let abs = crate::modules::canonical(std::path::Path::new(&file)).display().to_string();
                            (path_to_uri(&abs), std::fs::read_to_string(&file).unwrap_or_default())
                        };
                        let lt = text.lines().nth(l as usize - 1).unwrap_or("");
                        let ch = utf16_col(lt, c);
                        let pos = obj(vec![("line", num(l as usize - 1)), ("character", num(ch))]);
                        obj(vec![("uri", s(&target)), ("range", obj(vec![("start", pos.clone()), ("end", pos)]))])
                    })
                    .unwrap_or(J::Null);
                reply(&mut out, res)
            }
            "textDocument/inlayHint" => {
                let uri = params.get("textDocument").get("uri").str().unwrap_or("");
                let mut res = docs.get(uri).and_then(|d| Some(inlay_hints(d.last_good.as_ref()?, &d.text))).unwrap_or_default();
                if let Some(d) = docs.get(uri) {
                    if let Some((h, hs)) = &d.owned_hints {
                        if *h == text_hash(&d.text) {
                            res.extend(owned_inlays(hs, &d.text));
                        }
                    }
                }
                reply(&mut out, J::Arr(res))
            }
            _ => {
                // unknown requests get an error; unknown notifications are ignored
                if id != J::Null {
                    send(&mut out, &obj(vec![("jsonrpc", s("2.0")), ("id", id.clone()), ("error", obj(vec![("code", J::Num(-32601.0)), ("message", s(&format!("unsupported: {}", method)))]))]));
                }
            }
        }
    }
    Ok(())
}
