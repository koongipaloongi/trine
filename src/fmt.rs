//! `trine fmt` (roadmap #34): one canonical layout, so code from different people and agents
//! looks the same and diffs show only real changes.
//!
//! Line-based and comment-preserving: each line is split into raw tokens (literals are kept
//! exactly as written), re-spaced by a few rules, and re-indented by block depth (2 spaces per
//! level; lines continuing inside brackets get one more level). Blank lines collapse to one, and every
//! top-level definition is separated from the previous one by a blank line.
//!
//! Safety: the result must lex to exactly the same tokens as the input, and formatting it again
//! must not change it. Otherwise `fmt` refuses (an internal error), so it can never change what a
//! program means.

use crate::lexer::{lex, Tok};

#[derive(Debug, Clone, PartialEq)]
enum R {
    Word(String),
    Lit(String),
    Op(String),
    Open(char),
    Close(char),
    Comma,
    Colon,
    Dot,
    Question,
}

const KEYWORDS: &[&str] = &["fn", "let", "var", "if", "elif", "else", "while", "for", "in", "return", "break", "continue", "match", "type", "trait", "impl", "where", "and", "or", "not"];

/// Raw tokens of one line and its trailing comment (with its column).
fn split(line: &str) -> (Vec<R>, Option<(usize, String)>) {
    let cs: Vec<char> = line.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if c == ' ' {
            i += 1;
            continue;
        }
        if c == '#' {
            return (out, Some((i, cs[i..].iter().collect::<String>().trim_end().to_string())));
        }
        if c == 'f' && cs.get(i + 1) == Some(&'"') {
            // an f-string, kept verbatim: quotes inside `{...}` don't end it
            let start = i;
            i += 2;
            let mut depth = 0;
            let mut in_str = false;
            while i < cs.len() {
                let d = cs[i];
                if in_str {
                    if d == '\\' {
                        i += 1;
                    } else if d == '"' {
                        in_str = false;
                    }
                } else if depth > 0 {
                    match d {
                        '"' => in_str = true,
                        '{' | '(' | '[' => depth += 1,
                        '}' | ')' | ']' => depth -= 1,
                        _ => {}
                    }
                } else if d == '\\' {
                    i += 1;
                } else if d == '{' && cs.get(i + 1) == Some(&'{') || d == '}' && cs.get(i + 1) == Some(&'}') {
                    i += 1;
                } else if d == '{' {
                    depth = 1;
                } else if d == '"' {
                    break;
                }
                i += 1;
            }
            i = (i + 1).min(cs.len());
            out.push(R::Lit(cs[start..i].iter().collect()));
            continue;
        }
        if c == '"' {
            let start = i;
            i += 1;
            while i < cs.len() && cs[i] != '"' {
                if cs[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(cs.len());
            out.push(R::Lit(cs[start..i].iter().collect()));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '_') {
                i += 1;
            }
            if i + 1 < cs.len() && cs[i] == '.' && cs[i + 1].is_ascii_digit() {
                i += 1;
                while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '_') {
                    i += 1;
                }
            }
            // an exponent (as the lexer reads it)
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                let d = if i + 1 < cs.len() && (cs[i + 1] == '+' || cs[i + 1] == '-') { i + 2 } else { i + 1 };
                if d < cs.len() && cs[d].is_ascii_digit() {
                    i = d;
                    while i < cs.len() && cs[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            out.push(R::Lit(cs[start..i].iter().collect()));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            out.push(R::Word(cs[start..i].iter().collect()));
            continue;
        }
        if cs[i..].starts_with(&['/', '/', '=']) {
            out.push(R::Op("//=".into()));
            i += 3;
            continue;
        }
        let two: String = cs[i..(i + 2).min(cs.len())].iter().collect();
        if ["->", "=>", "==", "!=", "<=", ">=", "+=", "-=", "*=", "/=", "%=", "??", "//"].contains(&two.as_str()) {
            out.push(R::Op(two));
            i += 2;
            continue;
        }
        out.push(match c {
            '(' | '[' | '{' => R::Open(c),
            ')' | ']' | '}' => R::Close(c),
            ',' => R::Comma,
            ':' => R::Colon,
            '.' => R::Dot,
            '?' => R::Question,
            _ => R::Op(c.to_string()),
        });
        i += 1;
    }
    (out, None)
}

fn is_kw(r: &R) -> bool {
    matches!(r, R::Word(w) if KEYWORDS.contains(&w.as_str()))
}

fn text(r: &R) -> String {
    match r {
        R::Word(s) | R::Lit(s) | R::Op(s) => s.clone(),
        R::Open(c) | R::Close(c) => c.to_string(),
        R::Comma => ",".into(),
        R::Colon => ":".into(),
        R::Dot => ".".into(),
        R::Question => "?".into(),
    }
}

/// Join a line's tokens with canonical spacing.
/// `contract`: the line starts with `requires` or `ensures` as a contract (K1), which is spaced like
/// a keyword.
fn respace(toks: &[R], contract: bool) -> String {
    let mut s = String::new();
    let mut unary_prev = false;
    // open brackets, innermost last: (kind, an `if` seen inside it); a colon directly in `[...]`
    // with no `if` is a slice's, and has no spaces: `xs[a:b]`, `s[:3]`
    let mut open: Vec<(char, bool)> = Vec::new();
    for (k, t) in toks.iter().enumerate() {
        let p = if k == 0 { None } else { Some(&toks[k - 1]) };
        let head = contract && k == 1;
        let slice_colon = |c: &R| matches!(c, R::Colon) && matches!(open.last(), Some(('[', false)));
        let space = match (p, t) {
            (None, _) => false,
            (Some(q), _) if slice_colon(q) => false,
            // a list pattern's `..` after a comma: `[first, ..rest]` (#15)
            (Some(R::Comma), R::Dot) => true,
            (_, R::Comma | R::Close(_) | R::Dot | R::Question | R::Colon) => false,
            (Some(R::Open(_) | R::Dot), _) => false,
            _ if unary_prev => false,
            (Some(q), R::Open('(' | '[')) => {
                // a call or index: `f(x)`, `xs[i]`, `"s"[0]`, `g(x)(y)`, lambda `fn(x)`
                // (`yield (a, b)` and `yields (Int, Int)` aren't calls: they keep the space)
                let contextual = matches!(q, R::Word(w) if (w == "yield" || w == "yields") && k >= 1) || head;
                !(matches!(q, R::Word(w) if !KEYWORDS.contains(&w.as_str()) || w == "fn") || matches!(q, R::Close(_) | R::Lit(_) | R::Question)) || contextual
            }
            _ => true,
        };
        if space {
            s.push(' ');
        }
        s.push_str(&text(t));
        match t {
            R::Open(c) => open.push((*c, false)),
            R::Close(_) => {
                open.pop();
            }
            R::Word(w) if w == "if" => {
                if let Some(top) = open.last_mut() {
                    top.1 = true;
                }
            }
            _ => {}
        }
        // a minus is unary after nothing, an operator, an opening bracket, a comma, a colon or a keyword
        unary_prev = matches!(t, R::Op(o) if o == "-") && (p.is_none() || matches!(p, Some(R::Op(_) | R::Open(_) | R::Comma | R::Colon)) || p.map_or(false, is_kw) || head);
    }
    s
}

/// An expression's source, maybe over several lines, on one line and without its comments.
pub fn one_line(src: &str) -> String {
    let toks: Vec<R> = src.lines().flat_map(|l| split(l).0).collect();
    respace(&toks, false)
}

fn depth_change(toks: &[R]) -> i32 {
    toks.iter().map(|t| match t {
        R::Open(_) => 1,
        R::Close(_) => -1,
        _ => 0,
    }).sum()
}

fn same_tokens(a: &str, b: &str) -> Result<bool, String> {
    let ta = lex(a).map_err(|e| e.render("<input>", a))?;
    let tb = lex(b).map_err(|e| e.render("<formatted>", b))?;
    let strip = |v: Vec<crate::lexer::Token>| v.into_iter().map(|t| t.tok).collect::<Vec<Tok>>();
    Ok(strip(ta) == strip(tb))
}

/// Format a whole file. Errors: the source doesn't lex, or (a bug) formatting would change it.
pub fn format(src: &str) -> Result<String, String> {
    let out = format_once(src)?;
    if !same_tokens(src, &out)? {
        return Err("internal error: formatting would change the program's tokens; file left unchanged".into());
    }
    if format_once(&out)? != out {
        return Err("internal error: formatting is not stable on this file; file left unchanged".into());
    }
    Ok(out)
}

struct Line {
    /// None: blank
    toks: Option<Vec<R>>,
    comment: Option<(usize, String)>,
    width: usize,
    /// inside brackets opened on an earlier line
    cont: bool,
    level: usize,
}

fn format_once(src: &str) -> Result<String, String> {
    let bound = crate::contracts::Bound::of(&lex(src).map_err(|e| e.render("<input>", src))?);
    let mut lines: Vec<Line> = Vec::new();
    let mut depth = 0;
    for raw in src.lines() {
        let width = raw.len() - raw.trim_start().len();
        let (toks, comment) = split(raw);
        let cont = depth > 0;
        depth += depth_change(&toks);
        let blank = toks.is_empty() && comment.is_none();
        lines.push(Line { toks: if blank { None } else { Some(toks) }, comment, width, cont, level: 0 });
    }
    // block levels of code lines (as the lexer measures indentation)
    let mut stack = vec![0usize];
    for l in lines.iter_mut() {
        let code = l.toks.as_ref().map_or(false, |t| !t.is_empty());
        if !code || l.cont {
            continue;
        }
        while l.width < *stack.last().unwrap() {
            stack.pop();
        }
        if l.width > *stack.last().unwrap() {
            stack.push(l.width);
        }
        l.level = stack.len() - 1;
    }
    // continuation lines: the level of the line that opened the bracket
    let mut last = 0;
    for l in lines.iter_mut() {
        let code = l.toks.as_ref().map_or(false, |t| !t.is_empty());
        if code && !l.cont {
            last = l.level;
        } else if l.cont {
            l.level = last;
        }
    }
    // comment-only lines: the level of the code around them whose indentation is closest
    let code_idx: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].toks.as_ref().map_or(false, |t| !t.is_empty())).collect();
    for i in 0..lines.len() {
        let only_comment = lines[i].toks.as_ref().map_or(false, |t| t.is_empty()) && !lines[i].cont;
        if !only_comment {
            continue;
        }
        let prev = code_idx.iter().rev().find(|&&j| j < i).copied();
        let next = code_idx.iter().find(|&&j| j > i).copied();
        let mut cands: Vec<(usize, usize)> = Vec::new(); // (original width, level)
        if let Some(n) = next {
            cands.push((lines[n].width, lines[n].level));
        }
        if let Some(p) = prev {
            let opens = matches!(lines[p].toks.as_ref().and_then(|t| t.last()), Some(R::Colon));
            if opens {
                cands.push((lines[p].width + 2, lines[p].level + 1));
            }
            cands.push((lines[p].width, lines[p].level));
        }
        let w = lines[i].width;
        lines[i].level = cands.iter().min_by_key(|(cw, _)| (*cw as i64 - w as i64).abs()).map(|c| c.1).unwrap_or(0);
    }
    // render
    let mut out: Vec<String> = Vec::new();
    let mut top_start: Vec<bool> = Vec::new();
    for l in &lines {
        let Some(toks) = &l.toks else {
            if out.last().map_or(false, |x: &String| !x.is_empty()) {
                out.push(String::new());
                top_start.push(false);
            }
            continue;
        };
        let closes_first = matches!(toks.first(), Some(R::Close(_)));
        let ind = if l.cont && !closes_first { l.level * 2 + 2 } else { l.level * 2 };
        let mut s = " ".repeat(ind);
        let contract = match toks.first() {
            Some(R::Word(w)) if !l.cont && (w == "requires" || w == "ensures") => {
                let next = match toks.get(1) {
                    Some(R::Open('(')) => Tok::LParen,
                    Some(R::Open('[')) => Tok::LBracket,
                    Some(R::Op(o)) if o == "-" => Tok::Minus,
                    _ => Tok::Eof, // (spaced as a contract anyway)
                };
                bound.starts(&Tok::Ident(w.clone()), &next)
            }
            _ => false,
        };
        s.push_str(&respace(toks, contract));
        if let Some((col, c)) = &l.comment {
            if toks.is_empty() {
                s.push_str(c);
            } else {
                // keep a trailing comment's column when the code still fits before it (aligned comments)
                let pad = if *col > s.chars().count() + 1 { col - s.chars().count() } else { 2 };
                s.push_str(&" ".repeat(pad));
                s.push_str(c);
            }
        }
        let starts_item = !l.cont && l.level == 0 && matches!(toks.first(), Some(R::Word(w)) if ["fn", "type", "trait", "impl"].contains(&w.as_str()));
        out.push(s.trim_end().to_string());
        top_start.push(starts_item);
    }
    // a blank line before each top-level definition (before the comments attached to it)
    let mut res: Vec<String> = Vec::new();
    for i in 0..out.len() {
        if top_start[i] {
            let mut j = res.len();
            while j > 0 && res[j - 1].starts_with('#') {
                j -= 1;
            }
            if j > 0 && !res[j - 1].is_empty() {
                res.insert(j, String::new());
            }
        }
        res.push(out[i].clone());
    }
    while res.last().map_or(false, |l| l.is_empty()) {
        res.pop();
    }
    while res.first().map_or(false, |l| l.is_empty()) {
        res.remove(0);
    }
    Ok(res.join("\n") + "\n")
}
