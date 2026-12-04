//! Editions (M9): how a package opts into the language's breaking changes, one at a time, with
//! an automatic migration for each (`trine migrate`, proven meaning-preserving by semdiff).
//!
//! ```text
//! # trine.toml
//! [package]
//! name = "app"
//! edition = "1.0"
//! ```
//!
//! - `0.9`: the language before 1.0. `async`, `await`, `test` and `unsafe` are keywords only where
//!   they start their construct, and names everywhere else (`let test = 3`).
//! - `1.0`: they are reserved: a name can't be one of them.
//!
//! A file's edition is its package's: the `edition` in the nearest `trine.toml` above it, else
//! `--edition`, else 0.9 (a program written before editions existed keeps compiling as it did).
//! Every compiler from 1.0 on compiles every edition, and packages of different editions are
//! used together: the edition only changes how a file is read.

use crate::ast::Span;
use crate::lexer::{FPart, Tok, Token};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const EDITIONS: [&str; 2] = ["0.9", "1.0"];
pub const LATEST: &str = "1.0";
/// for a file whose package names none
pub const DEFAULT: &str = "0.9";

/// The words edition 1.0 reserves
pub const RESERVED_1_0: [&str; 4] = ["async", "await", "test", "unsafe"];

/// `--edition` (for files outside any package)
static OVERRIDE: Mutex<Option<String>> = Mutex::new(None);

pub fn set_override(e: &str) -> Result<(), String> {
    check_name(e)?;
    *OVERRIDE.lock().unwrap() = Some(e.to_string());
    Ok(())
}

fn check_name(e: &str) -> Result<(), String> {
    if EDITIONS.contains(&e) {
        Ok(())
    } else {
        Err(format!("unknown edition \"{}\": this trine knows {} (docs/COMPATIBILITY.md)", e, EDITIONS.map(|x| format!("\"{}\"", x)).join(" and ")))
    }
}

/// `edition = "..."` in a manifest's [package] section
pub fn manifest_edition(text: &str) -> Result<Option<String>, String> {
    let mut section = String::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            continue;
        }
        if section != "package" {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "edition" {
                let e = v.trim().trim_matches('"').to_string();
                check_name(&e).map_err(|m| format!("line {}: {}", i + 1, m))?;
                return Ok(Some(e));
            }
        }
    }
    Ok(None)
}

/// The edition of the file at `path`
pub fn edition_of(path: &Path) -> Result<String, String> {
    static CACHE: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    if let Some(m) = crate::packages::find_manifest(dir) {
        if let Some((_, e)) = CACHE.lock().unwrap().iter().find(|(p, _)| *p == m) {
            return Ok(e.clone());
        }
        let text = std::fs::read_to_string(&m).map_err(|e| format!("can't read {}: {}", m.display(), e))?;
        if let Some(e) = manifest_edition(&text).map_err(|e| format!("{}: {}", m.display(), e))? {
            CACHE.lock().unwrap().push((m, e.clone()));
            return Ok(e);
        }
    }
    Ok(OVERRIDE.lock().unwrap().clone().unwrap_or_else(|| DEFAULT.to_string()))
}

/// How a reserved word is used
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Use {
    /// a name of a variable, parameter, function or type: not allowed in 1.0
    Name,
    /// after a `.`: a field, or a module's function (allowed: it may be another edition's)
    Member,
    /// `word:` inside a constructor's or a call's parentheses: a field name (allowed: fields are
    /// part of what a value prints as)
    Field,
    /// a declaration: `fn word(` (a function's own name)
    FnName,
}

/// Every reserved word in these tokens that isn't starting its construct (the same rules the
/// parser reads them by), with how it is used
pub fn reserved_uses(toks: &[Token]) -> Vec<(Span, String, Use)> {
    let mut out = Vec::new();
    // per open parenthesis: is it a function's parameter list?
    let mut parens: Vec<bool> = Vec::new();
    for i in 0..toks.len() {
        match &toks[i].tok {
            Tok::LParen => {
                let fn_params = (i >= 1 && matches!(toks[i - 1].tok, Tok::Fn)) || (i >= 2 && matches!(toks[i - 1].tok, Tok::Ident(_)) && matches!(toks[i - 2].tok, Tok::Fn));
                parens.push(fn_params);
            }
            Tok::RParen => {
                parens.pop();
            }
            Tok::FStr(parts) => {
                for p in parts {
                    if let FPart::Expr { src, line, col, .. } = p {
                        if let Ok(inner) = crate::lexer::lex(src) {
                            for (sp, w, u) in reserved_uses(&inner) {
                                out.push((Span { line: line + sp.line - 1, col: if sp.line == 1 { col + sp.col - 1 } else { sp.col } }, w, u));
                            }
                        }
                    }
                }
            }
            Tok::Ident(w) if RESERVED_1_0.contains(&w.as_str()) => {
                let next = toks.get(i + 1).map(|t| &t.tok);
                let prev = if i > 0 { Some(&toks[i - 1].tok) } else { None };
                let line_start = i == 0 || matches!(prev, Some(Tok::Newline | Tok::Indent | Tok::Dedent));
                let keyword = match w.as_str() {
                    "async" => matches!(next, Some(Tok::Fn)),
                    "await" => matches!(next, Some(Tok::Ident(_)) | Some(Tok::LParen)),
                    "test" => line_start && matches!(next, Some(Tok::Str(_))),
                    "unsafe" => line_start && matches!(next, Some(Tok::Colon)),
                    _ => false,
                };
                if keyword {
                    continue;
                }
                let u = if matches!(prev, Some(Tok::Dot)) {
                    Use::Member
                } else if matches!(prev, Some(Tok::Fn)) {
                    Use::FnName
                } else if matches!(next, Some(Tok::Colon)) && parens.last() == Some(&false) {
                    Use::Field
                } else {
                    Use::Name
                };
                out.push((toks[i].span, w.clone(), u));
            }
            _ => {}
        }
    }
    out
}

/// The reserved words used where 1.0 doesn't allow them
pub fn reserved_names(toks: &[Token]) -> Vec<(Span, String)> {
    reserved_uses(toks).into_iter().filter(|(_, _, u)| matches!(u, Use::Name | Use::FnName)).map(|(s, w, _)| (s, w)).collect()
}

/// Edition rules for a file's tokens: an error if they break them
pub fn check(toks: &[Token], edition: &str) -> Result<(), crate::error::Error> {
    if edition == "0.9" {
        return Ok(());
    }
    if let Some((sp, w)) = reserved_names(toks).into_iter().next() {
        return Err(crate::error::Error::new(sp, format!("`{}` is a keyword in edition {}: rename it (`trine migrate` does it for the whole package, like `{}_`)", w, edition, w)).kind("syntax error"));
    }
    Ok(())
}

/// One file migrated to `to`: its text with every reserved word used as a name renamed (`test`
/// -> `test_`, or `test_2` if that is taken), and the renames done
/// What a migration needs to know about the whole package
#[derive(Default)]
pub struct Package {
    /// every identifier in it (new names avoid them)
    pub taken: std::collections::HashSet<String>,
    /// reserved words some file declares a function by (`fn test(`)
    pub renamed_fns: std::collections::HashSet<String>,
    /// reserved words used as field names
    pub fields: std::collections::HashSet<String>,
}

impl Package {
    pub fn add(&mut self, src: &str) {
        let mut cur = String::new();
        for c in src.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                cur.push(c);
            } else if !cur.is_empty() {
                self.taken.insert(std::mem::take(&mut cur));
            }
        }
        if let Ok(toks) = crate::lexer::lex(src) {
            for (_, w, u) in reserved_uses(&toks) {
                match u {
                    Use::FnName => {
                        self.renamed_fns.insert(w);
                    }
                    Use::Field => {
                        self.fields.insert(w);
                    }
                    _ => {}
                }
            }
        }
    }
}

pub fn migrate_text(src: &str, to: &str, package: &Package) -> Result<(String, Vec<(String, String)>), String> {
    if to == "0.9" {
        return Ok((src.to_string(), vec![]));
    }
    let toks = crate::lexer::lex(src).map_err(|e| e.to_string())?;
    let all = reserved_uses(&toks);
    let uses: Vec<(Span, String)> = all
        .iter()
        .filter(|(_, w, u)| match u {
            Use::Name | Use::FnName => true,
            // `util.test(...)`: the module's `fn test` is renamed too, unless `test` is a field
            Use::Member => package.renamed_fns.contains(w) && !package.fields.contains(w),
            Use::Field => false,
        })
        .map(|(s, w, _)| (*s, w.clone()))
        .collect();
    if uses.is_empty() {
        return Ok((src.to_string(), vec![]));
    }
    let words = &package.taken;
    let mut renames: Vec<(String, String)> = Vec::new();
    for (_, w) in &uses {
        if renames.iter().any(|(o, _)| o == w) {
            continue;
        }
        let mut n = format!("{}_", w);
        let mut k = 2;
        while words.contains(&n) {
            n = format!("{}_{}", w, k);
            k += 1;
        }
        renames.push((w.clone(), n));
    }
    // edit from the end, so earlier positions stay right (columns count bytes, from 1)
    let mut lines: Vec<String> = src.split('\n').map(|l| l.to_string()).collect();
    let mut spots: Vec<(Span, String)> = uses;
    spots.sort_by(|a, b| (b.0.line, b.0.col).cmp(&(a.0.line, a.0.col)));
    for (sp, w) in spots {
        let new = &renames.iter().find(|(o, _)| *o == w).unwrap().1;
        let l = &mut lines[sp.line as usize - 1];
        // (the lexer counts columns in characters)
        let at = l.char_indices().nth(sp.col as usize - 1).map_or(l.len(), |(b, _)| b);
        if l.get(at..at + w.len()) == Some(w.as_str()) {
            l.replace_range(at..at + w.len(), new);
        } else {
            return Err(format!("line {}: can't find `{}` where the lexer put it", sp.line, w));
        }
    }
    Ok((lines.join("\n"), renames))
}
